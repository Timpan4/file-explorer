//! Explicit, single-entry changes and streaming checksums for the inspector.
use crate::{CancelFlag, FsError, inspector::open_regular};
use sha2::{Digest, Sha256};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    device: u64,
    inode: u64,
    change: (i64, i64),
    size: u64,
    mode: u32,
}

impl Identity {
    pub(crate) fn from_metadata(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            change: (meta.ctime(), meta.ctime_nsec()),
            size: meta.len(),
            mode: meta.mode(),
        }
    }

    fn verify(&self, meta: &Metadata) -> io::Result<()> {
        if *self == Self::from_metadata(meta) {
            Ok(())
        } else {
            Err(io::Error::other("the entry changed. Refresh and try again"))
        }
    }
}

pub fn sha256(path: &Path, identity: Identity, cancel: &CancelFlag) -> Result<String, FsError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FsError::Cancelled);
    }
    let mut file = open_regular(path)?;
    identity.verify(&file.metadata()?)?;
    let mut digest = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    let mut remaining = identity.size;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(FsError::Cancelled);
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        remaining = remaining
            .checked_sub(n as u64)
            .ok_or_else(|| io::Error::other("file grew during hashing"))?;
        digest.update(&buf[..n]);
    }
    if remaining != 0 {
        return Err(io::Error::other("short read during hashing").into());
    }
    identity.verify(&file.metadata()?)?;
    identity.verify(&fs::symlink_metadata(path)?)?;
    Ok(hex(&digest.finalize()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut result = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(result, "{b:02x}");
    }
    result
}

#[derive(Clone, Debug)]
pub struct Permissions {
    pub path: PathBuf,
    id: Identity,
    directory: bool,
}

impl Permissions {
    pub fn read(path: PathBuf) -> io::Result<Self> {
        Self::read_expected(path, None)
    }

    pub fn read_expected(path: PathBuf, expected: Option<Identity>) -> io::Result<Self> {
        let meta = fs::symlink_metadata(&path)?;
        if let Some(expected) = expected {
            expected.verify(&meta)?;
        }
        if !meta.is_file() && !meta.is_dir() {
            return Err(io::Error::other("select an ordinary file or folder"));
        }
        if meta.mode() & 0o7000 != 0 {
            return Err(io::Error::other("special permission bits are read-only"));
        }
        Ok(Self {
            path,
            id: Identity::from_metadata(&meta),
            directory: meta.is_dir(),
        })
    }

    pub fn mode(&self) -> u32 {
        self.id.mode & 0o777
    }

    pub fn toggle_executable(&self) -> io::Result<u32> {
        if self.directory {
            return Err(io::Error::other("select an ordinary file"));
        }
        Ok(self.mode() ^ 0o100)
    }

    pub fn set(&self, mode: u32) -> io::Result<()> {
        self.apply(mode).map(|_| ())
    }

    pub fn apply(&self, mode: u32) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags};
        if mode > 0o777 {
            return Err(io::Error::other("expected three octal digits"));
        }
        #[cfg(target_os = "linux")]
        let flags = OFlags::PATH;
        #[cfg(not(target_os = "linux"))]
        let flags = OFlags::RDONLY | OFlags::NONBLOCK;
        let fd = rustix::fs::open(
            &self.path,
            flags | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let file = File::from(fd);
        self.id.verify(&file.metadata()?)?;
        let permissions = fs::Permissions::from_mode(mode);
        // O_PATH also works on a mode-000 entry. The proc link is pinned to our
        // open descriptor even if the original path is concurrently replaced.
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            fs::set_permissions(format!("/proc/self/fd/{}", file.as_raw_fd()), permissions)?;
        }
        #[cfg(not(target_os = "linux"))]
        file.set_permissions(permissions)?;
        let id = Identity::from_metadata(&file.metadata()?);
        if self
            .path
            .symlink_metadata()
            .and_then(|meta| id.verify(&meta))
            .is_err()
        {
            return Err(io::Error::other(format!(
                "Permissions were changed, but {} moved or changed. Refresh before editing again.",
                self.path.display()
            )));
        }
        Ok(Self {
            path: self.path.clone(),
            id,
            directory: self.directory,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permission_edits_are_pinned_to_the_original_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        fs::write(&path, "abc").unwrap();
        let read = || Permissions::read(path.clone()).unwrap();
        read().set(0o640).unwrap();
        read().set(read().toggle_executable().unwrap()).unwrap();
        assert_eq!(read().mode(), 0o740);
        assert!(read().set(0o4755).is_err());
        let target = read();
        let moved = dir.path().join("b");
        fs::rename(&path, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &path).unwrap();
        assert!(target.set(0o644).is_err());
        assert!(Permissions::read(path).is_err());
        assert_eq!(Permissions::read(moved).unwrap().mode(), 0o740);
    }
    #[test]
    fn checksum_respects_size_identity_and_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        fs::write(&path, "abc").unwrap();
        let id = Identity::from_metadata(&fs::metadata(&path).unwrap());
        assert_eq!(
            sha256(&path, id, &CancelFlag::default()).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(matches!(
            sha256(&path, id, &CancelFlag::new(true)),
            Err(FsError::Cancelled)
        ));
        fs::write(&path, "two changed").unwrap();
        assert!(sha256(&path, id, &CancelFlag::default()).is_err());
    }
}
