use std::io;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

pub fn location() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".cache"))
        })?;
    Some(base.join("file-explorer"))
}

pub(crate) fn prepare(dir: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() {
        return Err(io::Error::other("expected a local cache directory"));
    }
    Ok(())
}

/// Pin each component relative to the verified parent. Sticky ancestors
/// such as /tmp protect user-owned entries. The cache itself must be private.
pub(crate) fn private_directory(path: &Path) -> io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, mkdirat, openat};
    use rustix::io::Errno;
    use std::{fs::File, os::unix::fs::MetadataExt, path::Component};
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY;
    let uid = rustix::process::geteuid().as_raw();
    let mut parts = path.components().peekable();
    if parts.next() != Some(Component::RootDir) || parts.peek().is_none() {
        return Err(io::Error::other("expected an absolute cache directory"));
    }
    let mut dir = File::open("/")?;
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(io::Error::other("invalid cache directory"));
        };
        let open = || openat(&dir, name, flags, Mode::empty());
        let next = match open() {
            Err(Errno::NOENT) => {
                match mkdirat(&dir, name, Mode::RWXU) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
                open()?
            }
            other => other?,
        };
        dir = File::from(next);
        let meta = dir.metadata()?;
        let trusted = meta.uid() == uid || meta.uid() == 0;
        let shared = meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0;
        let private = meta.uid() == uid && meta.mode() & 0o077 == 0;
        if !trusted || shared || (parts.peek().is_none() && !private) {
            return Err(io::Error::other("expected a private cache directory"));
        }
    }
    Ok(dir)
}
