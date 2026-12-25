use crate::{CancelFlag, FsError};
use file_explorer_core::batch_rename::EntryIdentity;
use file_explorer_core::{Entry, EntryKind, Metadata};
use std::fs::{self, FileType};
use std::path::Path;
use std::sync::atomic::Ordering;

/// First pass: names and kinds from the directory read alone. On Linux the kind comes
/// from `d_type`, so this does not `stat` regular files. Symlinks are resolved so a
/// link to a folder navigates like one.
pub fn list_directory(dir: &Path, cancel: &CancelFlag) -> Result<Vec<Entry>, FsError> {
    list_with_preview(dir, cancel, |_| {})
}

/// Invoke the preview callback inline for at most one bounded prefix. The pane sends it without waiting for the UI.
pub(crate) fn list_with_preview(
    dir: &Path,
    cancel: &CancelFlag,
    preview: impl FnOnce(&[Entry]),
) -> Result<Vec<Entry>, FsError> {
    collect_entries(fs::read_dir(dir)?, cancel, preview)
}

fn collect_entries(
    items: impl Iterator<Item = std::io::Result<fs::DirEntry>>,
    cancel: &CancelFlag,
    preview: impl FnOnce(&[Entry]),
) -> Result<Vec<Entry>, FsError> {
    let mut preview = Some(preview);
    let mut entries = Vec::new();
    for item in items {
        if cancel.load(Ordering::Relaxed) {
            return Err(FsError::Cancelled);
        }
        let item = item?;
        let kind = item
            .file_type()
            .map_or(EntryKind::Other, |ty| kind_of(ty, &item));
        entries.push(Entry::from_raw(item.file_name(), kind));
        if entries.len() == 256
            && let Some(show) = preview.take()
        {
            show(&entries);
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(FsError::Cancelled);
    }
    Ok(entries)
}

fn kind_of(file_type: FileType, item: &fs::DirEntry) -> EntryKind {
    if file_type.is_dir() {
        EntryKind::Directory
    } else if file_type.is_file() {
        EntryKind::File
    } else if file_type.is_symlink() {
        // Only links need a full path, so plain entries skip the allocation.
        match fs::metadata(item.path()) {
            Ok(target) if target.is_dir() => EntryKind::SymlinkToDirectory,
            _ => EntryKind::Symlink,
        }
    } else {
        EntryKind::Other
    }
}

/// Second pass: size and modified time for each entry, in the same order. Symlinks
/// report their target; broken links report the link itself. An entry that vanished
/// since the first pass gets `None`.
pub fn read_metadata(
    dir: &Path,
    entries: &[Entry],
    cancel: &CancelFlag,
) -> Result<Vec<Option<Metadata>>, FsError> {
    let mut entries = entries.to_vec();
    populate_metadata(dir, &mut entries, cancel)?;
    Ok(entries.into_iter().map(|entry| entry.metadata).collect())
}

/// Below this many entries per thread, starting threads costs more than it saves.
const MIN_STATS_PER_THREAD: usize = 512;
/// Bounds how many threads a stalled drive can hold.
const MAX_STAT_THREADS: usize = 8;

pub(crate) fn populate_metadata(
    dir: &Path,
    entries: &mut [Entry],
    cancel: &CancelFlag,
) -> Result<(), FsError> {
    populate_with_report(dir, entries, cancel).map(drop)
}

/// On refresh only, verify folders with a cached recursive total before
/// publishing the new rows. Cold loads and regular files pay no extra stat.
pub fn carry_verified_sizes(
    dir: &Path,
    previous: &[Entry],
    entries: &mut [Entry],
    cancel: &CancelFlag,
) -> Result<(), FsError> {
    let cached: std::collections::HashSet<_> = previous
        .iter()
        .filter(|entry| entry.dir_size.is_some() && entry.identity.is_some())
        .map(|entry| entry.raw_name.as_os_str())
        .collect();
    if cached.is_empty() {
        return Ok(());
    }
    for entry in entries
        .iter_mut()
        .filter(|e| e.kind == EntryKind::Directory && cached.contains(e.raw_name.as_os_str()))
    {
        match read_details(dir, entry, cancel) {
            Ok((_, identity)) => entry.identity = identity,
            Err(FsError::Io(_)) => entry.identity = None,
            Err(error) => return Err(error),
        }
    }
    Entry::carry_dir_sizes(previous, entries);
    Ok(())
}

pub(crate) fn populate_with_report(
    dir: &Path,
    entries: &mut [Entry],
    cancel: &CancelFlag,
) -> Result<Option<String>, FsError> {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(MAX_STAT_THREADS)
        .min(entries.len() / MIN_STATS_PER_THREAD)
        .max(1);
    let mut chunks = entries.chunks_mut(entries.len().div_ceil(threads).max(1));
    let own = chunks.next().unwrap_or_default();
    let results: Vec<_> = std::thread::scope(|scope| {
        let others: Vec<_> = chunks
            .map(|chunk| scope.spawn(move || populate_chunk(dir, chunk, cancel)))
            .collect();
        std::iter::once(populate_chunk(dir, own, cancel))
            .chain(others.into_iter().map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            }))
            .collect()
    });
    // Chunks are merged in listing order, so the reported entry is the first failure.
    let mut first = None;
    let mut failures = 0;
    for result in results {
        let (count, message) = result?;
        failures += count;
        first = first.or(message);
    }
    Ok(first.map(|message| format!("Could not read details for {failures} entries. {message}")))
}

/// Returns how many entries failed and the first failure.
fn populate_chunk(
    dir: &Path,
    entries: &mut [Entry],
    cancel: &CancelFlag,
) -> Result<(usize, Option<String>), FsError> {
    let mut first = None;
    let mut failures = 0;
    for entry in entries {
        match read_details(dir, entry, cancel) {
            Ok((metadata, identity)) => {
                if entry.identity != identity {
                    entry.dir_size = None;
                }
                entry.metadata = Some(metadata);
                entry.identity = identity;
            }
            Err(FsError::Io(error)) => {
                entry.metadata = None;
                entry.dir_size = None;
                entry.identity = None;
                failures += 1;
                first.get_or_insert_with(|| {
                    format!("{}: {error}", dir.join(&entry.raw_name).display())
                });
            }
            Err(error) => return Err(error),
        }
    }
    Ok((failures, first))
}

fn read_details(
    dir: &Path,
    entry: &Entry,
    cancel: &CancelFlag,
) -> Result<(Metadata, Option<EntryIdentity>), FsError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FsError::Cancelled);
    }
    let path = dir.join(&entry.raw_name);
    let stat = fs::symlink_metadata(&path)?;
    // A name whose type changed since the first pass now holds a different
    // entry than the row shows, so it gets no identity until a fresh listing.
    #[cfg(unix)]
    let identity = same_type(entry.kind, stat.file_type()).then(|| identity_from_metadata(&stat));
    #[cfg(not(unix))]
    let identity = None;
    let target = stat
        .is_symlink()
        .then(|| fs::metadata(&path).ok())
        .flatten();
    let stat = target.as_ref().unwrap_or(&stat);
    let metadata = Metadata {
        size: stat.len(),
        modified: stat.modified().ok(),
    };
    Ok((metadata, identity))
}

#[cfg(unix)]
fn same_type(kind: EntryKind, file_type: FileType) -> bool {
    match kind {
        EntryKind::Directory => file_type.is_dir(),
        EntryKind::File => file_type.is_file(),
        EntryKind::Symlink | EntryKind::SymlinkToDirectory => file_type.is_symlink(),
        EntryKind::Other => !file_type.is_dir() && !file_type.is_file() && !file_type.is_symlink(),
    }
}

#[cfg(unix)]
pub(crate) fn identity_from_metadata(stat: &fs::Metadata) -> EntryIdentity {
    use std::os::unix::fs::MetadataExt as _;

    EntryIdentity {
        dev: stat.dev(),
        ino: stat.ino(),
        birth: stat.created().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[cfg(unix)]
    #[test]
    fn a_name_whose_type_changed_between_passes_gets_no_identity() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), b"a").unwrap();
        fs::write(dir.path().join("b.txt"), b"b").unwrap();
        let cancel = AtomicBool::new(false);
        let mut entries = list_directory(dir.path(), &cancel).unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        fs::remove_file(dir.path().join("a.txt")).unwrap();
        fs::create_dir(dir.path().join("a.txt")).unwrap();

        populate_metadata(dir.path(), &mut entries, &cancel).unwrap();
        assert_eq!(entries[0].kind, EntryKind::File);
        assert_eq!(entries[0].identity, None);
        assert!(entries[1].identity.is_some());
    }

    #[test]
    fn preview_precedes_the_rest_and_an_iteration_error_cannot_look_complete() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..300 {
            fs::write(dir.path().join(n.to_string()), []).unwrap();
        }
        let count = std::cell::Cell::new(0);
        let previewed = std::cell::Cell::new(false);
        let items = fs::read_dir(dir.path()).unwrap().inspect(|_| {
            count.set(count.get() + 1);
            if count.get() > 256 {
                assert!(previewed.get());
            }
        });
        let result = collect_entries(
            items.chain(std::iter::once(Err(
                std::io::ErrorKind::PermissionDenied.into()
            ))),
            &CancelFlag::default(),
            |first| {
                assert_eq!(first.len(), 256);
                assert_eq!(count.get(), 256);
                assert!(first.iter().all(|e| e.metadata.is_none()));
                assert!(!previewed.replace(true));
            },
        );
        assert!(previewed.get());
        assert!(
            matches!(result,Err(FsError::Io(e)) if e.kind()==std::io::ErrorKind::PermissionDenied)
        );
    }

    #[test]
    fn missing_metadata_clears_the_old_value_and_reports_the_path() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("good"), b"retained").unwrap();
        let mut entries = [
            Entry::new("gone", EntryKind::File).with_metadata(Metadata::default()),
            Entry::new("good", EntryKind::File),
        ];
        let report = populate_with_report(dir.path(), &mut entries, &CancelFlag::default())
            .unwrap()
            .unwrap();
        assert!(report.contains("gone"));
        assert!(entries[0].metadata.is_none());
        assert_eq!(entries[1].metadata.unwrap().size, 8);
    }

    #[test]
    fn metadata_read_in_parallel_keeps_order_and_reports_the_first_failure() {
        let dir = tempfile::tempdir().unwrap();
        let count = 2 * MIN_STATS_PER_THREAD;
        let mut entries: Vec<_> = (0..count)
            .map(|n| Entry::new(format!("gone {n}"), EntryKind::File))
            .collect();
        for (index, name) in [(0, "first"), (count - 1, "last")] {
            fs::write(dir.path().join(name), name).unwrap();
            entries[index] = Entry::new(name, EntryKind::File);
        }
        let report = populate_with_report(dir.path(), &mut entries, &CancelFlag::default())
            .unwrap()
            .unwrap();
        assert!(report.contains(&format!("for {} entries", count - 2)));
        assert!(report.contains("gone 1:"), "{report}");
        assert_eq!(entries[0].metadata.unwrap().size, 5);
        assert_eq!(entries[count - 1].metadata.unwrap().size, 4);

        let cancelled = CancelFlag::new(true);
        assert!(matches!(
            populate_with_report(dir.path(), &mut entries, &cancelled),
            Err(FsError::Cancelled)
        ));
    }

    #[test]
    fn lists_kinds_and_metadata_in_two_passes() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("folder")).unwrap();
        fs::write(dir.path().join("file.txt"), b"hello").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("folder"), dir.path().join("link")).unwrap();
            std::os::unix::fs::symlink(dir.path().join("missing"), dir.path().join("broken"))
                .unwrap();
        }

        let cancel = AtomicBool::new(false);
        let mut entries = list_directory(dir.path(), &cancel).unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let kind = |name: &str| entries.iter().find(|e| e.name == name).unwrap().kind;
        assert_eq!(kind("folder"), EntryKind::Directory);
        assert_eq!(kind("file.txt"), EntryKind::File);
        assert!(entries.iter().all(|entry| entry.metadata.is_none()));
        #[cfg(unix)]
        {
            assert_eq!(kind("link"), EntryKind::SymlinkToDirectory);
            assert_eq!(kind("broken"), EntryKind::Symlink);
        }

        let metadata = read_metadata(dir.path(), &entries, &cancel).unwrap();
        let file_index = entries.iter().position(|e| e.name == "file.txt").unwrap();
        assert_eq!(metadata[file_index].unwrap().size, 5);
        assert!(metadata.iter().all(Option::is_some));
    }

    #[cfg(unix)]
    #[test]
    fn keeps_raw_names_that_display_alike_apart() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;
        let dir = tempfile::tempdir().unwrap();
        let invalid = OsString::from_vec(b"bad\xff".to_vec());
        fs::write(dir.path().join(&invalid), b"1").unwrap();
        fs::write(dir.path().join("bad\u{FFFD}"), b"22").unwrap();

        let cancel = AtomicBool::new(false);
        let entries = list_directory(dir.path(), &cancel).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, entries[1].name);
        let metadata = read_metadata(dir.path(), &entries, &cancel).unwrap();
        for (entry, metadata) in entries.iter().zip(metadata) {
            let expected = if entry.raw_name == invalid { 1 } else { 2 };
            assert_eq!(metadata.unwrap().size, expected);
        }
    }

    #[test]
    fn cancelled_listing_stops() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), b"").unwrap();
        let cancel = AtomicBool::new(true);
        assert!(matches!(
            list_directory(dir.path(), &cancel),
            Err(FsError::Cancelled)
        ));
    }

    #[test]
    fn missing_directory_is_an_io_error() {
        let cancel = AtomicBool::new(false);
        let result = list_directory(Path::new("/definitely/not/here"), &cancel);
        assert!(matches!(result, Err(FsError::Io(_))));
    }
}
