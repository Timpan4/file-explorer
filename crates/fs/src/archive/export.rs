//! New archives and extracted trees are published under unused names only.
use super::{Format, Key, Stamp, check_cancel, open_archive, readers, resolve};
use crate::transfer::publish::fd_path;
use crate::{CancelFlag, FsError, transfer::publish::rename_noreplace};
use file_explorer_core::keep_both_name;
use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use tempfile::{Builder, TempDir};
use zip::{ZipWriter, write::SimpleFileOptions};

/// Pin the actual output until Undo has inspected it, even if a parent
/// directory is renamed and the old path is reused.
pub struct Published {
    path: PathBuf,
    pub(crate) proof: crate::recovery::OutputProof,
}

impl Published {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn publish(
    staged: &Path,
    folder: &Path,
    parent: &fs::File,
    name: OsString,
    is_dir: bool,
    cancel: &CancelFlag,
) -> Result<Published, FsError> {
    let proof = crate::recovery::OutputProof::prepare(fs::File::open(staged)?, cancel)?;
    for i in 1..=10_000 {
        check_cancel(cancel)?;
        let output = if i == 1 {
            folder.join(&name)
        } else {
            folder.join(keep_both_name(&name, is_dir, i))
        };
        let current = folder.metadata()?;
        let pinned = parent.metadata()?;
        if (pinned.dev(), pinned.ino()) != (current.dev(), current.ino()) {
            return Err(FsError::InvalidName("output folder changed"));
        }
        let target = fd_path(parent).join(
            output
                .file_name()
                .ok_or(FsError::InvalidName("missing output name"))?,
        );
        match rename_noreplace(staged, &target) {
            Ok(()) => {
                return Ok(Published {
                    proof: proof.published(&output)?,
                    path: output,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(FsError::AlreadyExists(name.to_string_lossy().into_owned()))
}

fn verify_input(file: &fs::File, key: &Key) -> Result<(), FsError> {
    let stat = file.metadata()?;
    if !stat.is_file() || Stamp::of(&stat) != key.stamp {
        return Err(key.error("archive changed while reading"));
    }
    Ok(())
}

fn unpack(
    key: &Key,
    format: Format,
    dir: &Path,
    only: Option<&Path>,
    cancel: &CancelFlag,
) -> Result<(), FsError> {
    let file = open_archive(&key.path)?;
    verify_input(&file, key)?;
    let result = readers::unpack(&file, format, dir, only, cancel);
    check_cancel(cancel)?;
    result.map_err(|e| key.error(e))?;
    verify_input(&file, key)?;
    if Stamp::of(&key.path.metadata()?) != key.stamp {
        return Err(key.error("archive path changed while reading"));
    }
    Ok(())
}

pub fn extract(path: &Path, cancel: &CancelFlag) -> Result<PathBuf, FsError> {
    Ok(extract_tracked(path, cancel)?.path)
}

pub fn extract_tracked(path: &Path, cancel: &CancelFlag) -> Result<Published, FsError> {
    check_cancel(cancel)?;
    let (key, format) = resolve(path)
        .filter(|(k, _)| k.path == path)
        .ok_or(FsError::InvalidName("select a ZIP or TAR archive"))?;
    extract_tree(path, cancel, |staged| {
        unpack(&key, format, staged, None, cancel)
    })
}

fn extract_tree(
    path: &Path,
    cancel: &CancelFlag,
    fill: impl FnOnce(&Path) -> Result<(), FsError>,
) -> Result<Published, FsError> {
    let folder = path
        .parent()
        .ok_or(FsError::InvalidName("missing parent"))?;
    let parent = fs::File::open(folder)?;
    let temp = Builder::new()
        .prefix(".file-explorer-extract-")
        .tempdir_in(fd_path(&parent))?;
    let staged = temp.path().join("tree");
    fs::create_dir(&staged)?;
    fill(&staged)?;
    let mut name = path.file_stem().unwrap_or_default();
    if let Some(stem) = Path::new(name).file_stem()
        && Path::new(name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("tar"))
    {
        name = stem;
    }
    let name = if Path::new(name).file_name() != Some(name) {
        OsString::from("Extracted")
    } else {
        name.to_owned()
    };
    publish(&staged, folder, &parent, name, true, cancel)
}

pub struct OpenCopy {
    _dir: TempDir,
    version: super::Key,
    copy_stamp: Stamp,
    pub source: PathBuf,
    pub path: PathBuf,
}

impl OpenCopy {
    /// The archive can be rewritten or the temporary file replaced while the
    /// app stays open. Check both versions before launching an earlier copy.
    pub fn current(&self) -> bool {
        resolve(&self.source).is_some_and(|(key, _)| key == self.version)
            && self
                .path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && Stamp::of(&m) == self.copy_stamp)
    }
}

pub fn open_member(path: &Path, cancel: &CancelFlag) -> Result<OpenCopy, FsError> {
    check_cancel(cancel)?;
    let (key, format) = resolve(path).ok_or(FsError::InvalidName("archive not found"))?;
    let member = path
        .strip_prefix(&key.path)
        .map_err(|_| FsError::InvalidName("invalid member"))?;
    if member.as_os_str().is_empty()
        || member
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(FsError::InvalidName("invalid member"));
    }
    let dir = Builder::new().prefix("file-explorer-view-").tempdir()?;
    unpack(&key, format, dir.path(), Some(member), cancel)?;
    let source = path.to_owned();
    let path = dir.path().join(member);
    let mut permissions = path.metadata()?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions)?;
    Ok(OpenCopy {
        _dir: dir,
        version: key,
        copy_stamp: Stamp::of(&path.symlink_metadata()?),
        path,
        source,
    })
}

#[derive(Default)]
struct Inputs {
    pending: Vec<(PathBuf, Stamp)>,
    count: usize,
    names: usize,
    total: u64,
}

impl Inputs {
    fn push(&mut self, relative: PathBuf, stat: &fs::Metadata) -> Result<(), FsError> {
        let name = relative
            .to_str()
            .filter(|s| {
                !s.contains('\\')
                    && super::index::safe_member_path(
                        s.as_bytes(),
                        super::index::Separators::SlashOrBackslash,
                    )
            })
            .ok_or(FsError::InvalidName(
                "ZIP needs unambiguous UTF-8 filenames",
            ))?;
        if !stat.is_dir() && !stat.is_file() {
            return Err(FsError::InvalidName(
                "ZIP creation skips no items. Deselect links or special files",
            ));
        }
        // ZipWriter appends a slash to directory names.
        let bytes = name.len().saturating_add(usize::from(stat.is_dir()));
        self.count += 1;
        self.names = self.names.saturating_add(bytes);
        if self.count > readers::ENTRY_LIMIT
            || bytes > readers::PATH_BYTES_LIMIT
            || relative.components().count() > readers::DEPTH_LIMIT
            || self.names > super::index::NAME_BYTES_LIMIT
        {
            return Err(FsError::InvalidName("archive entry or name limit exceeded"));
        }
        if stat.is_file() {
            self.total = self
                .total
                .checked_add(stat.len())
                .filter(|n| *n <= readers::DECODED_LIMIT)
                .ok_or(FsError::InvalidName(
                    "files exceed the archive extraction limit",
                ))?;
        }
        self.pending.push((relative, Stamp::of(stat)));
        Ok(())
    }

    fn open(
        root: &fs::File,
        relative: &Path,
        stamp: Stamp,
    ) -> Result<(fs::File, fs::Metadata), FsError> {
        let file = fs::File::from(
            openat2(
                root,
                relative,
                OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
            )
            .map_err(crate::openat2_error)?,
        );
        let stat = file.metadata()?;
        if Stamp::of(&stat) != stamp || !(stat.is_dir() || stat.is_file()) {
            return Err(FsError::InvalidName("input changed during compression"));
        }
        Ok((file, stat))
    }
}

pub fn compress(sources: &[PathBuf], cancel: &CancelFlag) -> Result<PathBuf, FsError> {
    Ok(compress_tracked(sources, cancel)?.path)
}

pub fn compress_tracked(sources: &[PathBuf], cancel: &CancelFlag) -> Result<Published, FsError> {
    check_cancel(cancel)?;
    let first = sources
        .first()
        .ok_or(FsError::InvalidName("select files to compress"))?;
    let folder = first
        .parent()
        .ok_or(FsError::InvalidName("missing parent folder"))?;
    if sources
        .iter()
        .any(|p| p.parent() != Some(folder) || p.file_name().is_none())
    {
        return Err(FsError::InvalidName("select items in one folder"));
    }
    let parent = fs::File::open(folder)?;
    let root = fd_path(&parent);
    let temp = Builder::new()
        .prefix(".file-explorer-zip-")
        .tempfile_in(&root)?;
    let mut zip = ZipWriter::new(BufWriter::new(temp.as_file()));
    let mut inputs = Inputs::default();
    for source in sources {
        check_cancel(cancel)?;
        let name = source
            .file_name()
            .ok_or(FsError::InvalidName("missing input name"))?;
        inputs.push(PathBuf::from(name), &root.join(name).symlink_metadata()?)?;
    }
    while let Some((relative, stamp)) = inputs.pending.pop() {
        check_cancel(cancel)?;
        let (pinned, metadata) = Inputs::open(&parent, &relative, stamp)?;
        let name = relative
            .to_str()
            .ok_or(FsError::InvalidName("invalid ZIP name"))?;
        let options = SimpleFileOptions::default().unix_permissions(metadata.mode() & 0o777);
        if metadata.is_dir() {
            zip.add_directory(name, options).map_err(io::Error::other)?;
            for entry in fs::read_dir(fd_path(&pinned))? {
                check_cancel(cancel)?;
                let entry = entry?;
                inputs.push(relative.join(entry.file_name()), &entry.metadata()?)?;
            }
            if Stamp::of(&pinned.metadata()?) != stamp {
                return Err(FsError::InvalidName("directory changed during compression"));
            }
        } else {
            zip.start_file(
                name,
                options.large_file(metadata.len() >= u64::from(u32::MAX)),
            )
            .map_err(io::Error::other)?;
            let file = fs::File::open(fd_path(&pinned))?;
            let mut reader = BufReader::new(file);
            if Stamp::of(&reader.get_ref().metadata()?) != Stamp::of(&metadata) {
                return Err(FsError::InvalidName("input changed"));
            }
            let mut buffer = [0; 65536];
            let mut remaining = metadata.len();
            loop {
                check_cancel(cancel)?;
                let n = reader.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                remaining = remaining
                    .checked_sub(n as u64)
                    .ok_or(FsError::InvalidName("file grew during compression"))?;
                zip.write_all(&buffer[..n])?;
            }
            if remaining != 0 || Stamp::of(&reader.get_ref().metadata()?) != Stamp::of(&metadata) {
                return Err(FsError::InvalidName("input changed during compression"));
            }
        }
    }
    zip.finish().map_err(io::Error::other)?.flush()?;
    temp.as_file().sync_all()?;
    let mut name = if sources.len() == 1 {
        first.file_name().unwrap_or_default().to_owned()
    } else {
        OsString::from("Archive")
    };
    name.push(".zip");
    publish(temp.path(), folder, &parent, name, false, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_after_unpacking_removes_only_staged_output() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("entry");
        fs::write(&source, b"contents").unwrap();
        let cancel = CancelFlag::default();
        let zip = compress(&[source], &cancel).unwrap();
        let (key, format) = resolve(&zip).unwrap();
        let result = extract_tree(&zip, &cancel, |staged| {
            unpack(&key, format, staged, None, &cancel)?;
            assert_eq!(fs::read(staged.join("entry")).unwrap(), b"contents");
            cancel.store(true, std::sync::atomic::Ordering::Release);
            Ok(())
        });
        assert!(matches!(result, Err(FsError::Cancelled)));
        assert_eq!(dir.path().read_dir().unwrap().count(), 2);
        assert!(zip.is_file());
    }

    #[test]
    fn writer_enforces_reader_limits_before_copying_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("input");
        fs::write(&file, b"data").unwrap();
        let stat = file.metadata().unwrap();
        let mut inputs = Inputs {
            total: readers::DECODED_LIMIT - 3,
            ..Default::default()
        };
        assert!(inputs.push("data".into(), &stat).is_err());
        let mut inputs = Inputs {
            names: super::super::index::NAME_BYTES_LIMIT - 4,
            ..Default::default()
        };
        assert!(
            inputs
                .push("data".into(), &dir.path().metadata().unwrap())
                .is_err()
        );
    }

    #[test]
    fn an_intermediate_symlink_cannot_redirect_a_queued_input_even_to_the_same_inode() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("dir");
        fs::create_dir(&folder).unwrap();
        let file = folder.join("file");
        fs::write(&file, b"data").unwrap();
        let stamp = Stamp::of(&file.metadata().unwrap());
        let root = fs::File::open(dir.path()).unwrap();
        let relative = Path::new("dir/file");
        assert!(Inputs::open(&root, relative, stamp).is_ok());
        fs::rename(&folder, dir.path().join("moved")).unwrap();
        std::os::unix::fs::symlink("moved", &folder).unwrap();
        assert!(Inputs::open(&root, relative, stamp).is_err());
    }

    #[test]
    fn a_different_open_handle_cannot_pass_a_path_check() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("one.zip");
        let second = dir.path().join("two.zip");
        fs::write(&first, b"one").unwrap();
        fs::write(&second, b"two").unwrap();
        let (key, _) = resolve(&first).unwrap();
        let original = fs::File::open(&first).unwrap();
        verify_input(&original, &key).unwrap();
        assert!(verify_input(&fs::File::open(second).unwrap(), &key).is_err());
        fs::write(&first, b"changed").unwrap();
        assert!(verify_input(&original, &key).is_err());
    }
}
