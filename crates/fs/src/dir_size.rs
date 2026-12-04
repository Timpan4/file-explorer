use crate::{CancelFlag, FsError};
use std::io;
use std::path::Path;
use std::sync::atomic::Ordering;

pub use file_explorer_core::DirSize;

// The walk keeps one open handle per level, so a deeper tree is counted only to
// this depth and reported as a lower bound rather than exhausting descriptors.
const MAX_OPEN_DIRS: usize = 256;

/// Sums the apparent sizes of regular files below a directory.
pub fn dir_size(path: &Path, cancel: &CancelFlag) -> Result<DirSize, FsError> {
    check_cancel(cancel)?;
    // Trailing slashes or dots would otherwise make the final link an ancestor.
    let result = walk(path.components().as_path(), cancel, MAX_OPEN_DIRS)?;
    check_cancel(cancel)?;
    Ok(result)
}

fn check_cancel(cancel: &CancelFlag) -> Result<(), FsError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FsError::Cancelled);
    }
    Ok(())
}

fn add_bytes(size: &mut DirSize, bytes: u64) {
    match size.bytes.checked_add(bytes) {
        Some(total) => size.bytes = total,
        None => {
            size.bytes = u64::MAX;
            size.partial = true;
        }
    }
}

#[cfg(unix)]
fn walk(path: &Path, cancel: &CancelFlag, max_open: usize) -> Result<DirSize, FsError> {
    use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, openat, statat};
    use std::collections::HashSet;

    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let open = |fd| Dir::new(fd).map_err(io::Error::from);
    let root = open(openat(CWD, path, flags, Mode::empty()).map_err(io::Error::from)?)?;
    let root_stat = root.stat().map_err(io::Error::from)?;
    let mut seen = HashSet::from([(root_stat.st_dev, root_stat.st_ino)]);
    let mut dirs = vec![root];
    let mut size = DirSize::default();

    loop {
        let depth = dirs.len();
        let Some(dir) = dirs.last_mut() else {
            break;
        };
        check_cancel(cancel)?;
        let Some(entry) = dir.next() else {
            dirs.pop();
            continue;
        };
        let (Ok(parent), Ok(entry)) = (dir.fd(), entry) else {
            size.partial = true;
            continue;
        };
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let Ok(stat) = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) else {
            size.partial = true;
            continue;
        };
        if stat.st_dev != root_stat.st_dev {
            // Another filesystem is mounted here. Its contents are not counted, so
            // the total is a lower bound.
            size.partial = true;
            continue;
        }
        let identity = (stat.st_dev, stat.st_ino);
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory if depth >= max_open => size.partial = true,
            FileType::Directory if seen.insert(identity) => {
                // Open relative to the parent so a renamed ancestor or symlink
                // replacement cannot redirect traversal.
                let child = openat(parent, name, flags, Mode::empty())
                    .map_err(io::Error::from)
                    .and_then(open);
                match child.and_then(|child| Ok((child.stat().map_err(io::Error::from)?, child))) {
                    Ok((stat, child)) if (stat.st_dev, stat.st_ino) == identity => dirs.push(child),
                    _ => size.partial = true,
                }
            }
            FileType::RegularFile if stat.st_nlink <= 1 || seen.insert(identity) => {
                if let Ok(bytes) = u64::try_from(stat.st_size) {
                    add_bytes(&mut size, bytes);
                } else {
                    size.partial = true;
                }
            }
            _ => {}
        }
    }
    Ok(size)
}

#[cfg(not(unix))]
fn walk(path: &Path, cancel: &CancelFlag, max_open: usize) -> Result<DirSize, FsError> {
    use std::fs;

    if !path.symlink_metadata()?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotADirectory, "expected a directory").into());
    }
    let mut dirs = vec![fs::read_dir(path)?];
    let mut size = DirSize::default();
    loop {
        let depth = dirs.len();
        let Some(dir) = dirs.last_mut() else {
            break;
        };
        check_cancel(cancel)?;
        let Some(entry) = dir.next() else {
            dirs.pop();
            continue;
        };
        let Ok(entry) = entry else {
            size.partial = true;
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            size.partial = true;
            continue;
        };
        if metadata.is_dir() && depth >= max_open {
            size.partial = true;
        } else if metadata.is_dir() {
            match fs::read_dir(entry.path()) {
                Ok(child) => dirs.push(child),
                Err(_) => size.partial = true,
            }
        } else if metadata.is_file() {
            add_bytes(&mut size, metadata.len());
        }
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn sums_nested_files_without_counting_directory_entries() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("nested/empty")).unwrap();
        fs::write(root.path().join("top"), b"12").unwrap();
        fs::write(root.path().join("nested/child"), b"345").unwrap();
        assert_eq!(
            dir_size(root.path(), &CancelFlag::default()).unwrap(),
            DirSize {
                bytes: 5,
                partial: false
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlinks_and_counts_hard_links_once() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("nested");
        fs::create_dir(&nested).unwrap();
        fs::write(root.path().join("file"), b"123").unwrap();
        fs::hard_link(root.path().join("file"), nested.join("hard")).unwrap();
        symlink(root.path(), nested.join("loop")).unwrap();
        symlink(root.path().join("file"), nested.join("link")).unwrap();
        assert_eq!(
            dir_size(root.path(), &CancelFlag::default()).unwrap(),
            DirSize {
                bytes: 3,
                partial: false
            }
        );
        assert!(dir_size(&nested.join("loop"), &CancelFlag::default()).is_err());
        assert!(dir_size(&nested.join("loop/"), &CancelFlag::default()).is_err());
    }

    #[test]
    fn folders_below_the_open_handle_limit_make_a_partial_size() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("one/two")).unwrap();
        fs::write(root.path().join("one/a"), b"12").unwrap();
        fs::write(root.path().join("one/two/b"), b"345").unwrap();
        let cancel = CancelFlag::default();
        assert_eq!(
            walk(root.path(), &cancel, 3).unwrap(),
            DirSize {
                bytes: 5,
                partial: false
            }
        );
        assert_eq!(
            walk(root.path(), &cancel, 2).unwrap(),
            DirSize {
                bytes: 2,
                partial: true
            }
        );
    }

    #[test]
    fn cancelled_walk_does_not_open_the_root() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            dir_size(&root.path().join("missing"), &CancelFlag::new(true)),
            Err(FsError::Cancelled)
        ));
    }

    #[test]
    fn a_size_above_the_representable_limit_remains_a_lower_bound() {
        let mut size = DirSize::default();
        add_bytes(&mut size, u64::MAX);
        add_bytes(&mut size, 1);
        assert_eq!(
            size,
            DirSize {
                bytes: u64::MAX,
                partial: true
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subfolder_yields_a_partial_size() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().unwrap();
        let blocked = root.path().join("blocked");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("unreadable"), b"1234").unwrap();
        fs::write(root.path().join("readable"), b"12").unwrap();
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = fs::read_dir(&blocked).is_err();
        let result = dir_size(root.path(), &CancelFlag::default());
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();
        if unreadable {
            assert_eq!(
                result.unwrap(),
                DirSize {
                    bytes: 2,
                    partial: true
                }
            );
        }
    }
}
