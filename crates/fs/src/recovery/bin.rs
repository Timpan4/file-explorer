//! Preserve the original XDG path when a verified entry has already been
//! moved out of a contested namespace. Never copy and remove as a fallback.
use super::{Stamp, guarded};
use crate::{
    FsError,
    transfer::publish::{fd_path, rename_noreplace},
};
use file_explorer_core::clipboard_formats::file_uri;
use rustix::fs::AtFlags;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(crate) fn mount_id(path: &Path, flags: AtFlags) -> io::Result<u64> {
    use rustix::fs::{CWD, StatxFlags, statx};
    let info = statx(CWD, path, flags, StatxFlags::MNT_ID)?;
    if !StatxFlags::from_bits_retain(info.stx_mask).contains(StatxFlags::MNT_ID) {
        return Err(io::Error::other("filesystem mount identity is unavailable"));
    }
    Ok(info.stx_mnt_id)
}

fn data_home() -> io::Result<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| io::Error::other("cannot locate the home Trash"))
}

pub(super) fn resolve_data_home() -> io::Result<(PathBuf, PathBuf)> {
    let data = data_home()?;
    // Only the configured prefix may be a symlink. Missing directories
    // and the entire Trash subtree still go through guarded::directory.
    for parent in data.ancestors() {
        match parent.canonicalize() {
            Ok(base) => {
                let resolved = base.join(data.strip_prefix(parent).map_err(io::Error::other)?);
                return Ok((data, resolved));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("cannot resolve the home data directory"))
}

fn trash_root(original: &Path, mount: u64) -> io::Result<PathBuf> {
    let home = resolve_data_home()?.1.join("Trash");
    for parent in home.ancestors() {
        match mount_id(parent, AtFlags::empty()) {
            Ok(id) if id == mount => return Ok(home),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    let top = original
        .ancestors()
        .skip(1)
        .take_while(|dir| mount_id(dir, AtFlags::empty()).is_ok_and(|id| id == mount))
        .last()
        .ok_or_else(|| io::Error::other("cannot locate the drive Trash"))?;
    let uid = rustix::process::geteuid().as_raw();
    let shared = top.join(".Trash");
    if shared
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0)
    {
        Ok(shared.join(uid.to_string()))
    } else {
        Ok(top.join(format!(".Trash-{uid}")))
    }
}

fn open_bin(path: &Path, mount: u64) -> io::Result<File> {
    let dir = guarded::directory(path, true)?;
    let stat = dir.metadata()?;
    if stat.uid() != rustix::process::geteuid().as_raw()
        || stat.mode() & 0o022 != 0
        || mount_id(&fd_path(&dir), AtFlags::empty())? != mount
    {
        return Err(io::Error::other(format!(
            "cannot use Trash directory {}",
            path.display()
        )));
    }
    Ok(dir)
}

pub(crate) struct Bin {
    pub(crate) original: PathBuf,
    files: File,
    info: File,
}

impl Bin {
    pub(crate) fn for_entry(path: &Path, stamp: Stamp) -> io::Result<Self> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let original = parent.canonicalize()?.join(
            path.file_name()
                .ok_or_else(|| io::Error::other("missing file name"))?,
        );
        stamp.check(&original)?;
        let mount = mount_id(&original, AtFlags::SYMLINK_NOFOLLOW)?;
        let root = trash_root(&original, mount)?;
        if original.starts_with(&root) || root.starts_with(&original) {
            return Err(io::Error::other("cannot put Trash inside itself"));
        }
        let _root = open_bin(&root, mount)?;
        let files = open_bin(&root.join("files"), mount)?;
        let info = open_bin(&root.join("info"), mount)?;
        Ok(Self {
            original,
            files,
            info,
        })
    }

    pub(crate) fn store(&self, staged: &Path) -> Result<(), FsError> {
        let uri = file_uri(&self.original).map_err(FsError::InvalidName)?;
        let encoded = uri
            .strip_prefix("file://")
            .ok_or(FsError::InvalidName("not a local file"))?;
        let date = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let base = self
            .original
            .file_name()
            .ok_or(FsError::InvalidName("missing file name"))?;
        for i in 1..=10_000 {
            let mut name = base.to_owned();
            if i > 1 {
                name.push(format!(".{i}"));
            }
            if name.len() > 245 {
                name = format!("file-explorer-{}-{i}", std::process::id()).into();
            }
            let target = fd_path(&self.files).join(&name);
            name.push(".trashinfo");
            let info = fd_path(&self.info).join(&name);
            let mut record = match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&info)
            {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            };
            let publish = (|| {
                writeln!(record, "[Trash Info]\nPath={encoded}\nDeletionDate={date}")?;
                record.sync_all()?;
                File::open(fd_path(&self.info))?.sync_all()?;
                rename_noreplace(staged, &target)
            })();
            match publish {
                Ok(()) => return Ok(()),
                Err(error) => {
                    if let Ok(meta) = record.metadata()
                        && Stamp::from(&meta).check(&info).is_ok()
                    {
                        fs::remove_file(&info)?;
                    }
                    if error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(error.into());
                    }
                }
            }
        }
        Err(io::Error::other("no unused Trash name").into())
    }
}
