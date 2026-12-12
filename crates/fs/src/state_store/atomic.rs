use super::LoadOutcome;
use crate::FsError;
use serde::{Deserialize, Serialize, de, de::DeserializeOwned};
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA_VERSION: u32 = 1;

#[derive(Deserialize, Serialize)]
struct Versioned<T> {
    #[serde(deserialize_with = "check_version")]
    schema_version: u32,
    #[serde(flatten)]
    data: T,
}

fn check_version<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let version = u32::deserialize(deserializer)?;
    if version != SCHEMA_VERSION {
        return Err(de::Error::custom(format_args!(
            "unsupported schema_version {version}"
        )));
    }
    Ok(version)
}

fn read_state<D: DeserializeOwned, T>(
    path: &Path,
    decode: fn(D) -> io::Result<(T, usize)>,
) -> io::Result<Option<(T, usize)>> {
    let Some(mut file) = open_store(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let stored: Versioned<D> = serde_json::from_slice(&bytes)?;
    decode(stored.data).map(Some)
}

/// Refuses anything but a regular file before opening it. That precheck is best
/// effort: a swap between it and the open can still reach a device's open. The open
/// then neither follows a final symlink nor blocks on a FIFO, and the descriptor is
/// checked again, so a swap cannot make the read come from anything but a regular
/// file.
fn open_store(path: &Path) -> io::Result<Option<File>> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    let not_regular = || io::Error::new(io::ErrorKind::InvalidData, "expected a regular file");
    match path.symlink_metadata() {
        Ok(metadata) if !metadata.is_file() => return Err(not_regular()),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(not_regular()),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(not_regular());
    }
    Ok(Some(file))
}

pub(super) fn load<D: DeserializeOwned, T: Default>(
    path: &Path,
    decode: fn(D) -> io::Result<(T, usize)>,
) -> LoadOutcome<T> {
    match read_state(path, decode) {
        Ok(Some((value, dropped))) => LoadOutcome {
            value,
            warning: (dropped > 0).then(|| {
                format!(
                    "Some data in {} could not be restored ({dropped} invalid entries)",
                    path.display(),
                )
            }),
        },
        Ok(None) => LoadOutcome {
            value: T::default(),
            warning: None,
        },
        Err(error) => LoadOutcome {
            value: T::default(),
            warning: Some(format!("Could not load {}: {error}", path.display())),
        },
    }
}

pub(super) fn save<D: DeserializeOwned + Serialize, T>(
    path: &Path,
    data: D,
    decode: fn(D) -> io::Result<(T, usize)>,
) -> io::Result<()> {
    save_if_enabled(path, data, decode, &crate::WritePermit::default())
}

pub(super) fn save_if_enabled<D: DeserializeOwned + Serialize, T>(
    path: &Path,
    data: D,
    decode: fn(D) -> io::Result<(T, usize)>,
    permit: &crate::WritePermit,
) -> io::Result<()> {
    if !permit.active() {
        return Ok(());
    }
    let json = serde_json::to_vec_pretty(&Versioned {
        schema_version: SCHEMA_VERSION,
        data,
    })?;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing store directory"))?;
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    fs::create_dir_all(dir)?;
    let parent = File::open(dir)?;
    let (temporary, mut file) = open_temporary(dir)?;
    let publish = (|| {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(&json)?;
        file.sync_all()?;
        if read_state(path, decode).is_err() {
            if !permit.publish(|| preserve_corrupt(path))? {
                return Ok(false);
            }
            // The backup must survive even a failed or revoked replacement.
            // Never make a foreground settings change wait for fsync.
            parent.sync_all()?;
        }
        permit.publish(|| fs::rename(&temporary, path))
    })();
    if !matches!(publish, Ok(true)) {
        let _ = fs::remove_file(temporary);
    }
    if publish? {
        parent.sync_all()?;
    }
    Ok(())
}

fn open_temporary(dir: &Path) -> io::Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    loop {
        let nonce = RandomState::new().hash_one(());
        let path = dir.join(format!(
            ".file-explorer-state-{}-{nonce:x}",
            std::process::id()
        ));
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

fn preserve_corrupt(path: &Path) -> io::Result<()> {
    let metadata = path.symlink_metadata()?;
    if !(metadata.is_file() || metadata.is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file",
        ));
    }
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".corrupt-{seconds}"));
    let backup = PathBuf::from(name);
    // Do not move the primary away during the gap before publishing. Revoking
    // permission or losing power must leave it available to other readers.
    fs::hard_link(path, &backup).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not preserve it as {}: {error}", backup.display()),
        )
    })
}

pub(super) fn save_error(path: &Path, error: io::Error) -> FsError {
    io::Error::new(
        error.kind(),
        format!("Could not save {}: {error}", path.display()),
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WritePermit;

    #[test]
    fn revoking_after_preservation_leaves_the_primary_and_backup() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("session.json");
        let previous = br#"{"windows":["recoverable"],"panels":null}"#;
        fs::write(&path, previous).unwrap();
        let permit = WritePermit::default();
        assert!(permit.publish(|| preserve_corrupt(&path)).unwrap());
        permit.revoke();
        assert!(!permit.publish(|| fs::write(&path, b"new")).unwrap());
        assert_eq!(fs::read(&path).unwrap(), previous);
        let files = fs::read_dir(root.path())
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(files.len(), 2);
        for file in files {
            assert_eq!(fs::read(file.path()).unwrap(), previous);
        }
    }

    #[test]
    fn revocation_after_serialization_starts_prevents_publication() {
        #[derive(Deserialize)]
        struct Snapshot {
            #[serde(skip)]
            permit: WritePermit,
        }
        impl Serialize for Snapshot {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                self.permit.revoke();
                serde_json::json!({"open":true}).serialize(serializer)
            }
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("session.json");
        fs::write(&path, br#"{"schema_version":1,"open":false}"#).unwrap();
        let permit = WritePermit::default();
        let original = fs::read(&path).unwrap();
        save_if_enabled(
            &path,
            Snapshot {
                permit: permit.clone(),
            },
            |_| Ok(((), 0)),
            &permit,
        )
        .unwrap();
        assert!(!permit.active());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
