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
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)? {
        if cancel.load(Ordering::Relaxed) {
            return Err(FsError::Cancelled);
        }
        let item = item?;
        let kind = match item.file_type() {
            Ok(file_type) => kind_of(file_type, &item),
            Err(_) => EntryKind::Other,
        };
        entries.push(Entry::from_raw(item.file_name(), kind));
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
    entries
        .iter()
        .map(|entry| read_details(dir, entry, cancel).map(|(metadata, _)| metadata))
        .collect()
}

pub(crate) fn populate_metadata(
    dir: &Path,
    entries: &mut [Entry],
    cancel: &CancelFlag,
) -> Result<(), FsError> {
    for entry in entries {
        (entry.metadata, entry.identity) = read_details(dir, entry, cancel)?;
    }
    Ok(())
}

fn read_details(
    dir: &Path,
    entry: &Entry,
    cancel: &CancelFlag,
) -> Result<(Option<Metadata>, Option<EntryIdentity>), FsError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FsError::Cancelled);
    }
    let path = dir.join(&entry.raw_name);
    let stat = fs::symlink_metadata(&path).ok();
    // A name whose type changed since the first pass now holds a different
    // entry than the row shows, so it gets no identity until a fresh listing.
    #[cfg(unix)]
    let identity = stat
        .as_ref()
        .filter(|stat| same_type(entry.kind, stat.file_type()))
        .map(identity_from_metadata);
    #[cfg(not(unix))]
    let identity = None;
    let target = stat
        .as_ref()
        .filter(|stat| stat.is_symlink())
        .and_then(|_| fs::metadata(&path).ok());
    let metadata = target.as_ref().or(stat.as_ref()).map(|stat| Metadata {
        size: stat.len(),
        modified: stat.modified().ok(),
    });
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
