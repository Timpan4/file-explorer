//! Virtual, read-only directory listings backed by an archive's member headers.

#[cfg(target_os = "linux")]
mod export;
mod index;
#[cfg(target_os = "linux")]
pub use export::{
    OpenCopy, Published, compress, compress_tracked, extract, extract_tracked, open_member,
};
mod readers;
mod restore;
pub use restore::{mount_path, restored_folder};

use self::index::Index;
use crate::{CancelFlag, FsError, read_metadata};
use file_explorer_core::{Entry, Metadata};
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[derive(Clone, Copy)]
enum Format {
    Zip,
    Tar,
    Gzip,
    Xz,
    Zstd,
}

impl Format {
    fn of(name: &OsStr) -> Option<Self> {
        let name = name.as_encoded_bytes();
        let ends = |suffix: &[u8]| {
            name.len() >= suffix.len()
                && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        };
        if ends(b".zip") {
            Some(Self::Zip)
        } else if ends(b".tar") {
            Some(Self::Tar)
        } else if ends(b".tar.gz") || ends(b".tgz") {
            Some(Self::Gzip)
        } else if ends(b".tar.xz") || ends(b".txz") {
            Some(Self::Xz)
        } else if ends(b".tar.zst") || ends(b".tzst") {
            Some(Self::Zstd)
        } else {
            None
        }
    }
}

/// Matches supported archive suffixes without touching the filesystem.
pub fn is_archive_name(name: &OsStr) -> bool {
    Format::of(name).is_some()
}

/// Whether a path could name an archive location before filesystem resolution.
pub fn could_be_archive(path: &Path) -> bool {
    path.ancestors()
        .any(|ancestor| ancestor.file_name().is_some_and(is_archive_name))
}

/// The archive file that holds a virtual path, found with `stat` alone. The archive is
/// not read, so a missing inner folder surfaces as a listing error later.
pub fn containing_archive(path: &Path) -> Option<PathBuf> {
    resolve(path).map(|(key, _)| key.path)
}

/// The source of a directory's first pass. The second pass reads the same archive
/// snapshot even if the file changed or its index has since been evicted.
pub struct ListingSource(Source);

// Pin the directory used for enumeration through enrichment. A later
// rename must not attribute the rows to a new directory at the old name.
struct Directory {
    path: PathBuf,
    #[cfg(target_os = "linux")]
    handle: fs::File,
}
impl Directory {
    fn open(path: &Path) -> Result<Self, FsError> {
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{Mode, OFlags, open};
            let handle = fs::File::from(
                open(
                    path,
                    OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::RDONLY,
                    Mode::empty(),
                )
                .map_err(std::io::Error::from)?,
            );
            let pinned = crate::transfer::publish::fd_path(&handle);
            static PROC: std::sync::LazyLock<bool> =
                std::sync::LazyLock::new(|| Path::new("/proc/self/fd").is_dir());
            let path = if *PROC { pinned } else { path.to_owned() };
            Ok(Self { path, handle })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(Self {
                path: path.to_owned(),
            })
        }
    }
}
impl std::ops::Deref for Directory {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}

enum Source {
    Directory(Directory),
    Archive {
        path: PathBuf,
        index: Arc<Index>,
        folder: usize,
    },
}

impl ListingSource {
    /// Read during enrichment, so the first rows do not wait for folder metadata.
    #[cfg(unix)]
    pub fn directory_id(&self) -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let Source::Directory(path) = &self.0 else {
            return None;
        };
        #[cfg(target_os = "linux")]
        let metadata = path.handle.metadata().ok()?;
        #[cfg(not(target_os = "linux"))]
        let metadata = path.metadata().ok()?;
        Some((metadata.dev(), metadata.ino()))
    }

    pub fn archive_path(&self) -> Option<&Path> {
        match &self.0 {
            Source::Directory(_) => None,
            Source::Archive { path, .. } => Some(path),
        }
    }

    pub fn read_metadata(
        &self,
        entries: &[Entry],
        cancel: &CancelFlag,
    ) -> Result<Vec<Option<Metadata>>, FsError> {
        check_cancel(cancel)?;
        match &self.0 {
            Source::Directory(path) => read_metadata(path, entries, cancel),
            Source::Archive { index, folder, .. } => index.metadata(*folder, entries, cancel),
        }
    }

    /// Keeps readable entries available when individual metadata reads fail.
    pub fn populate_with_report(
        &self,
        entries: &mut [Entry],
        cancel: &CancelFlag,
    ) -> Result<Option<String>, FsError> {
        check_cancel(cancel)?;
        match &self.0 {
            Source::Directory(path) => crate::listing::populate_with_report(path, entries, cancel),
            Source::Archive { .. } => self.populate_metadata(entries, cancel).map(|()| None),
        }
    }

    /// Fills display metadata and identities for the entries of this listing.
    pub fn populate_metadata(
        &self,
        entries: &mut [Entry],
        cancel: &CancelFlag,
    ) -> Result<(), FsError> {
        check_cancel(cancel)?;
        match &self.0 {
            Source::Directory(path) => crate::listing::populate_metadata(path, entries, cancel),
            Source::Archive { .. } => {
                let metadata = self.read_metadata(entries, cancel)?;
                for (entry, metadata) in entries.iter_mut().zip(metadata) {
                    entry.metadata = metadata;
                    entry.identity = None;
                }
                Ok(())
            }
        }
    }
}

/// Resolves a real folder or a virtual archive path and lists its names and kinds.
pub fn list_location(
    path: &Path,
    cancel: &CancelFlag,
) -> Result<(Vec<Entry>, ListingSource), FsError> {
    list_location_with_preview(path, cancel, |_| {})
}

/// A directory may offer a provisional first batch. Archive rows require the
/// complete index to distinguish implicit folders and ambiguous member names.
pub fn list_location_with_preview(
    path: &Path,
    cancel: &CancelFlag,
    preview: impl FnOnce(&[Entry]),
) -> Result<(Vec<Entry>, ListingSource), FsError> {
    check_cancel(cancel)?;
    let Some((key, format)) = resolve(path) else {
        let directory = Directory::open(path)?;
        let entries = crate::listing::list_with_preview(&directory, cancel, preview)?;
        return Ok((entries, ListingSource(Source::Directory(directory))));
    };
    let inner = path
        .strip_prefix(&key.path)
        .map_err(|error| key.error(error))?;
    let index = CACHE.index(&key, format, cancel)?;
    let folder = index.folder(inner).ok_or_else(|| {
        key.error(format!(
            "{} is not a folder in the archive",
            inner.display()
        ))
    })?;
    let entries = index.list(folder, cancel)?;
    Ok((
        entries,
        ListingSource(Source::Archive {
            path: key.path,
            index,
            folder,
        }),
    ))
}

fn resolve(path: &Path) -> Option<(Key, Format)> {
    if !could_be_archive(path) || path.is_dir() {
        return None;
    }
    path.ancestors().find_map(|ancestor| {
        let format = Format::of(ancestor.file_name()?)?;
        let stat = fs::metadata(ancestor).ok()?;
        stat.is_file().then(|| {
            (
                Key {
                    path: ancestor.to_path_buf(),
                    stamp: Stamp::of(&stat),
                },
                format,
            )
        })
    })
}

pub(super) fn check_cancel(cancel: &CancelFlag) -> Result<(), FsError> {
    if cancel.load(Ordering::Relaxed) {
        Err(FsError::Cancelled)
    } else {
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    path: PathBuf,
    stamp: Stamp,
}

/// What identifies one version of an archive file. Size and modification time can
/// both be kept across a replacement, so Unix also compares the file's identity and
/// change time, which a writer cannot set.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn of(stat: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Self {
            len: stat.len(),
            modified: stat.modified().ok(),
            #[cfg(unix)]
            identity: (stat.dev(), stat.ino(), stat.ctime(), stat.ctime_nsec()),
        }
    }
}

impl Key {
    fn error(&self, reason: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> FsError {
        FsError::Archive {
            action: "open archive",
            path: self.path.clone(),
            reason: reason.into(),
        }
    }
}

#[cfg(unix)]
fn open_archive(path: &Path) -> std::io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags, open};

    // The path can be replaced after resolution. A FIFO must not block the open.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    Ok(fs::File::from(open(path, flags, Mode::empty())?))
}

#[cfg(not(unix))]
fn open_archive(path: &Path) -> std::io::Result<fs::File> {
    fs::File::open(path)
}

static CACHE: Cache = Cache(Mutex::new(VecDeque::new()));

struct Cache(Mutex<VecDeque<(Key, Arc<Index>)>>);

#[cfg(test)]
thread_local! { static DISPATCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

impl Cache {
    fn index(&self, key: &Key, format: Format, cancel: &CancelFlag) -> Result<Arc<Index>, FsError> {
        check_cancel(cancel)?;
        if let Some(index) = self.take_cached(key) {
            return Ok(index);
        }
        // Key the index by the file actually read, so a replacement between the
        // lookup and the open is cached under its own stamp.
        let file = open_archive(&key.path).map_err(|error| key.error(error))?;
        let stat = file.metadata().map_err(|error| key.error(error))?;
        if !stat.is_file() {
            return Err(key.error("expected a regular file"));
        }
        let key = &Key {
            path: key.path.clone(),
            stamp: Stamp::of(&stat),
        };
        if let Some(index) = self.take_cached(key) {
            return Ok(index);
        }
        // A second handle on the same open file sees an in-place rewrite made while
        // parsing, which could otherwise publish an index mixing old and new headers.
        let reopened = file.try_clone().map_err(|error| key.error(error))?;
        #[cfg(test)]
        DISPATCHES.with(|n| n.set(n.get() + 1));
        let result = readers::read(file, &key.path, format, cancel);
        check_cancel(cancel)?;
        let index = Arc::new(result.map_err(|error| key.error(error))?);
        let after = reopened
            .metadata()
            .map(|stat| Stamp::of(&stat))
            .map_err(|error| key.error(error))?;
        if after != key.stamp {
            return Err(key.error("the archive changed while it was being read"));
        }
        if let Ok(mut cache) = self.0.lock() {
            cache.retain(|(old, _)| old.path != key.path);
            cache.push_back((key.clone(), index.clone()));
            if cache.len() > 4 {
                cache.pop_front();
            }
        }
        Ok(index)
    }

    fn take_cached(&self, key: &Key) -> Option<Arc<Index>> {
        let mut cache = self.0.lock().ok()?;
        let position = cache.iter().position(|(cached, _)| cached == key)?;
        let item = cache.remove(position)?;
        let index = item.1.clone();
        cache.push_back(item);
        Some(index)
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, target_os = "linux"))]
#[test]
fn listing_and_enrichment_use_the_directory_that_produced_the_rows() {
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("at");
    let original = temp.path().join("original");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("item"), "one").unwrap();
    let cancel = CancelFlag::default();
    let (entries, source) = list_location(&path, &cancel).unwrap();
    fs::rename(&path, &original).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("item"), "replacement").unwrap();
    let meta = original.metadata().unwrap();
    assert_eq!(source.directory_id(), Some((meta.dev(), meta.ino())));
    let metadata = source.read_metadata(&entries, &cancel).unwrap();
    assert_eq!(metadata[0].as_ref().unwrap().size, 3);
}
