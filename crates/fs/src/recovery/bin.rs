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

fn home_root(mount: u64) -> io::Result<Option<PathBuf>> {
    let home = resolve_data_home()?.1.join("Trash");
    for parent in home.ancestors() {
        match mount_id(parent, AtFlags::empty()) {
            Ok(id) => return Ok((id == mount).then_some(home)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

fn drive_root(original: &Path, mount: u64) -> io::Result<PathBuf> {
    let mut top = None;
    for dir in original.ancestors().skip(1) {
        if mount_id(dir, AtFlags::empty())? != mount {
            break;
        }
        top = Some(dir);
    }
    top.map(Path::to_owned)
        .ok_or_else(|| io::Error::other("cannot locate the drive Trash"))
}

fn validate(dir: File, path: &Path, mount: u64) -> io::Result<File> {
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
    original: PathBuf,
    parent_id: (u64, u64),
    selected: Stamp,
    path: PathBuf,
    files: File,
    info: File,
}

pub(crate) struct Stored {
    pub(crate) entry: Box<super::TrashEntry>,
    pub(crate) warning: Option<String>,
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
        let parent_id = Stamp::from(&parent.metadata()?).id;
        stamp.check(&original)?;
        let mount = mount_id(&original, AtFlags::SYMLINK_NOFOLLOW)?;
        let open = |root: PathBuf| {
            if original.starts_with(&root) || root.starts_with(&original) {
                return Err(io::Error::other("cannot put Trash inside itself"));
            }
            let dir = validate(guarded::directory(&root, true)?, &root, mount)?;
            let child = |name: &str| {
                validate(
                    guarded::child_directory(&dir, name.as_ref(), true)?,
                    &root.join(name),
                    mount,
                )
            };
            let files = child("files")?;
            let info = child("info")?;
            let bin = Self {
                original: original.clone(),
                parent_id,
                selected: stamp,
                path: root,
                files,
                info,
            };
            bin.check_dirs()?;
            Ok(bin)
        };
        let home_error = match home_root(mount) {
            Ok(Some(root)) => return open(root),
            Ok(None) => None,
            Err(error) => Some(error),
        };
        let drive = || {
            let top = drive_root(&original, mount)?;
            let uid = rustix::process::geteuid().as_raw();
            let shared = top.join(".Trash");
            if shared
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0)
                && let Ok(bin) = open(shared.join(uid.to_string()))
            {
                return Ok(bin);
            }
            open(top.join(format!(".Trash-{uid}")))
        };
        drive().map_err(|why| match home_error {
            Some(home) => io::Error::other(format!("Home Trash: {home}. Drive Trash: {why}")),
            None => why,
        })
    }

    pub(crate) fn check_parent(&self, parent: &Path) -> io::Result<()> {
        if Stamp::from(&parent.metadata()?).id != self.parent_id {
            return Err(io::Error::other("original folder changed"));
        }
        Ok(())
    }

    fn check_dirs(&self) -> io::Result<()> {
        for (dir, name) in [(&self.files, "files"), (&self.info, "info")] {
            if Stamp::from(&dir.metadata()?).id != Stamp::read(&self.path.join(name))?.id {
                return Err(io::Error::other("Trash folder changed"));
            }
        }
        Ok(())
    }

    pub(crate) fn store(&self, staged: &Path) -> Result<Stored, FsError> {
        use rustix::fs::{Mode, OFlags, open};
        let payload = File::from(
            open(
                staged,
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)?,
        );
        let before = Stamp::from(&payload.metadata()?);
        if !before.same_after_move(self.selected) {
            return Err(io::Error::other("entry changed before Trash publication").into());
        }
        let staging = File::open(
            staged
                .parent()
                .ok_or_else(|| io::Error::other("missing staging directory"))?,
        )?;
        let files = File::open(fd_path(&self.files))?;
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
                let info_stamp = Stamp::from(&record.metadata()?);
                self.check_dirs()?;
                self.check_parent(
                    self.original
                        .parent()
                        .ok_or_else(|| io::Error::other("missing original parent"))?,
                )?;
                info_stamp.check(&info)?;
                before.check(staged)?;
                rename_noreplace(staged, &target)?;
                Ok::<_, io::Error>(info_stamp)
            })();
            match publish {
                Ok(info_stamp) => {
                    // The move is committed. A later error must never cause the
                    // holding guard to try to roll back an empty staging slot.
                    let mut entry = Box::new(super::TrashEntry {
                        original: self.original.clone(),
                        original_parent: Some(self.parent_id),
                        info: self.path.join("info").join(&name),
                        file: self
                            .path
                            .join("files")
                            .join(target.file_name().expect("named target")),
                        info_stamp,
                        stamp: before,
                        deleted: 0,
                        tree: None,
                        purge_blocked: None,
                    });
                    let mut finish = || -> io::Result<()> {
                        let after = Stamp::from(&payload.metadata()?);
                        if after.same_after_move(before) {
                            entry.stamp = after;
                        }
                        let synced = files.sync_all();
                        let removed = staging.sync_all();
                        synced?;
                        removed?;
                        if !after.same_after_move(before) {
                            return Err(io::Error::other("payload changed after the move"));
                        }
                        entry.verify()
                    };
                    let warning = finish().err().map(|error| {
                        format!(
                            "Moved {} to Trash. Could not confirm the stored item at {}. {error}",
                            self.original.display(),
                            entry.file.display()
                        )
                    });
                    return Ok(Stored { entry, warning });
                }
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
