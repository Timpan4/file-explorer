use crate::FsError;
use crate::transfer::publish::rename_noreplace;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const NEW_FOLDER_NAME: &str = "New folder";
/// How many numbered names "New folder" and "New file" try before giving up.
pub(crate) const MAX_NAME_ATTEMPTS: u32 = 10_000;

/// Creates "New folder", or "New folder 2", "New folder 3", ... when taken.
/// Returns the created name. `create_dir` fails atomically on an existing name, so a
/// concurrent creator just pushes us to the next number.
pub fn create_folder(parent: &Path) -> Result<String, FsError> {
    create_folder_with(parent, |path| fs::create_dir(path))
}

pub(crate) fn create_folder_with(
    parent: &Path,
    mut create: impl FnMut(&Path) -> std::io::Result<()>,
) -> Result<String, FsError> {
    for attempt in 1..=MAX_NAME_ATTEMPTS {
        let name = if attempt == 1 {
            NEW_FOLDER_NAME.to_string()
        } else {
            format!("{NEW_FOLDER_NAME} {attempt}")
        };
        match create(&parent.join(&name)) {
            Ok(()) => return Ok(name),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(FsError::AlreadyExists(format!(
        "{NEW_FOLDER_NAME} {MAX_NAME_ATTEMPTS}"
    )))
}

/// Renames `old_name`, the raw name on disk, to `new_name` inside `dir`. Refuses names
/// that would move the entry elsewhere and never overwrites an existing entry.
pub fn rename(dir: &Path, old_name: impl AsRef<OsStr>, new_name: &str) -> Result<PathBuf, FsError> {
    let old_name = old_name.as_ref();
    // A single raw name; `file_name` rejects `..`, `/a`, `a/` and `x/a` alike.
    if Path::new(old_name).file_name() != Some(old_name) {
        return Err(FsError::InvalidName(
            "source must be a name inside the folder",
        ));
    }
    let new_name = validate_name(new_name)?;
    let target = dir.join(new_name);
    if old_name == new_name {
        return Ok(target);
    }
    let source = dir.join(old_name);
    match rename_noreplace(&source, &target) {
        Ok(()) => Ok(target),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            Err(FsError::AlreadyExists(new_name.to_string()))
        }
        Err(error) => Err(error.into()),
    }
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

    #[cfg(target_os = "linux")]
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

        for source in ["../a", "/a", "a/", ".", "..", "", "x/a"] {
            assert!(
                matches!(
                    rename(dir.path(), source, "moved"),
                    Err(FsError::InvalidName(_))
                ),
                "{source:?} must be rejected"
            );
        }
        let raw = <OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"caf\xe9");
        fs::write(dir.path().join(raw), b"raw").unwrap();
        assert_eq!(
            rename(dir.path(), raw, "raw").unwrap(),
            dir.path().join("raw")
        );

        let target = rename(dir.path(), "a", " c ").unwrap();
        assert_eq!(target, dir.path().join("c"));
        assert_eq!(fs::read(target).unwrap(), b"a");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn concurrent_renames_to_one_name_have_one_winner() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("first"), b"first").unwrap();
        fs::write(dir.path().join("second"), b"second").unwrap();
        let start = std::sync::Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let rename_from = |name| {
                start.wait();
                rename(dir.path(), name, "winner")
            };
            let first = scope.spawn(move || rename_from("first"));
            let second = scope.spawn(move || rename_from("second"));
            [first.join().unwrap(), second.join().unwrap()]
        });
        let [first, second] = results;
        let (winner, loser) = match (first, second) {
            (Ok(_), Err(FsError::AlreadyExists(_))) => ("first", "second"),
            (Err(FsError::AlreadyExists(_)), Ok(_)) => ("second", "first"),
            other => panic!("expected one atomic winner, got {other:?}"),
        };
        assert_eq!(
            fs::read(dir.path().join("winner")).unwrap(),
            winner.as_bytes()
        );
        assert_eq!(fs::read(dir.path().join(loser)).unwrap(), loser.as_bytes());
    }
}
