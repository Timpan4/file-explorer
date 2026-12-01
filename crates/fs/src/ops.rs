use crate::FsError;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const NEW_FOLDER_NAME: &str = "New folder";

/// Creates "New folder", or "New folder 2", "New folder 3", ... when taken.
/// Returns the created name. `create_dir` fails atomically on an existing name, so a
/// concurrent creator just pushes us to the next number.
pub fn create_folder(parent: &Path) -> Result<String, FsError> {
    for attempt in 1.. {
        let name = if attempt == 1 {
            NEW_FOLDER_NAME.to_string()
        } else {
            format!("{NEW_FOLDER_NAME} {attempt}")
        };
        match fs::create_dir(parent.join(&name)) {
            Ok(()) => return Ok(name),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    unreachable!("the attempt counter is unbounded")
}

/// Renames `old_name`, the raw name on disk, to `new_name` inside `dir`. Refuses names
/// that would move the entry elsewhere and never overwrites an existing entry.
pub fn rename(dir: &Path, old_name: impl AsRef<OsStr>, new_name: &str) -> Result<PathBuf, FsError> {
    let old_name = old_name.as_ref();
    let new_name = validate_name(new_name)?;
    let target = dir.join(new_name);
    if old_name == new_name {
        return Ok(target);
    }
    let source = dir.join(old_name);
    // On a case-insensitive filesystem a case-only rename finds the source itself at
    // the target path; that is not a collision.
    if fs::symlink_metadata(&target).is_ok() && !same_entry(&source, &target) {
        return Err(FsError::AlreadyExists(new_name.to_string()));
    }
    fs::rename(source, &target)?;
    Ok(target)
}

#[cfg(unix)]
fn same_entry(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::symlink_metadata(left), fs::symlink_metadata(right)) {
        (Ok(left), Ok(right)) => left.dev() == right.dev() && left.ino() == right.ino(),
        _ => false,
    }
}

// TODO(windows): compare file IDs (GetFileInformationByHandle) for the Windows port.
#[cfg(not(unix))]
fn same_entry(_left: &Path, _right: &Path) -> bool {
    false
}

fn validate_name(name: &str) -> Result<&str, FsError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(FsError::InvalidName("name cannot be empty"));
    }
    if name == "." || name == ".." {
        return Err(FsError::InvalidName("name cannot be . or .."));
    }
    if name.contains('/') || name.contains('\0') {
        return Err(FsError::InvalidName("name cannot contain / or NUL"));
    }
    Ok(name)
}

/// Moves paths to the desktop trash. Errors name the first failure.
pub fn trash(paths: &[PathBuf]) -> Result<(), FsError> {
    trash::delete_all(paths).map_err(|error| FsError::Trash(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_folder_numbers_collisions() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(create_folder(dir.path()).unwrap(), "New folder");
        assert_eq!(create_folder(dir.path()).unwrap(), "New folder 2");
        assert!(dir.path().join("New folder 2").is_dir());
    }

    #[test]
    fn rename_validates_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), b"a").unwrap();
        fs::write(dir.path().join("b"), b"b").unwrap();

        assert!(matches!(
            rename(dir.path(), "a", "../x"),
            Err(FsError::InvalidName(_))
        ));
        assert!(matches!(
            rename(dir.path(), "a", "  "),
            Err(FsError::InvalidName(_))
        ));
        assert!(matches!(
            rename(dir.path(), "a", ".."),
            Err(FsError::InvalidName(_))
        ));
        assert!(matches!(
            rename(dir.path(), "a", "b"),
            Err(FsError::AlreadyExists(_))
        ));
        assert_eq!(fs::read(dir.path().join("b")).unwrap(), b"b");

        let target = rename(dir.path(), "a", " c ").unwrap();
        assert_eq!(target, dir.path().join("c"));
        assert_eq!(fs::read(target).unwrap(), b"a");
    }
}
