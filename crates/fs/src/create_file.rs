use crate::FsError;
use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::Path;

const NEW_FILE_NAME: &str = "New file";

/// Creates an empty file without replacing an existing entry, and returns its name.
pub fn create_file(parent: &Path) -> Result<String, FsError> {
    let mut suffix = 1_u64;
    loop {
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
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                suffix = suffix.checked_add(1).ok_or(error)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
}
