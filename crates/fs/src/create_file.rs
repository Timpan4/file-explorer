use crate::FsError;
use crate::ops::MAX_NAME_ATTEMPTS;
use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::Path;

const NEW_FILE_NAME: &str = "New file";

/// Creates an empty file without replacing an existing entry, and returns its name.
pub fn create_file(parent: &Path) -> Result<String, FsError> {
    for suffix in 1..=MAX_NAME_ATTEMPTS {
        let name = if suffix == 1 {
            NEW_FILE_NAME.to_string()
        } else {
            format!("{NEW_FILE_NAME} ({suffix})")
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(parent.join(&name))
        {
            Ok(_) => return Ok(name),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(FsError::AlreadyExists(format!(
        "{NEW_FILE_NAME} ({MAX_NAME_ATTEMPTS})"
    )))
}
