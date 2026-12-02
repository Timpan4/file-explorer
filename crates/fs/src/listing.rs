use crate::{CancelFlag, FsError};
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
    let mut metadata = Vec::with_capacity(entries.len());
    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(FsError::Cancelled);
        }
        let path = dir.join(&entry.raw_name);
        let stat = fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path));
        metadata.push(stat.ok().map(|stat| Metadata {
            size: stat.len(),
            modified: stat.modified().ok(),
        }));
    }
    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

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
