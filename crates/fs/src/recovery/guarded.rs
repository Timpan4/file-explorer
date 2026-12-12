//! Move entries into private holding space before acting on them. A pathname
//! check alone cannot determine what a concurrent rename actually displaced.
use super::Stamp;
use crate::{
    FsError,
    transfer::publish::{fd_path, rename_noreplace},
};
use rustix::fs::{Mode, OFlags, mkdirat, openat};
use rustix::io::Errno;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

const DIRECTORY: OFlags = OFlags::PATH
    .union(OFlags::CLOEXEC)
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW);

/// Restore targets must never follow a link that appeared while an item was in Trash.
pub(super) fn directory(path: &Path, create: bool) -> io::Result<File> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(io::Error::other("expected an absolute directory"));
    }
    let mut dir = File::open("/")?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(io::Error::other("unexpected parent directory"));
        };
        let open = || openat(&dir, name, DIRECTORY, Mode::empty());
        let next = match open() {
            Err(Errno::NOENT) if create => {
                match mkdirat(&dir, name, Mode::RWXU) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(e) => return Err(e.into()),
                }
                open()?
            }
            other => other?,
        };
        dir = File::from(next);
    }
    Ok(dir)
}

pub(crate) fn target(path: &Path, create: bool) -> io::Result<(File, PathBuf)> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("missing filename"))?;
    let dir = directory(parent, create)?;
    let target = fd_path(&dir).join(name);
    Ok((dir, target))
}

struct Holding {
    path: PathBuf,
    dir: File,
}
impl Drop for Holding {
    fn drop(&mut self) {
        // Never let a temporary-directory destructor delete a displaced file.
        if self
            .path
            .symlink_metadata()
            .ok()
            .zip(self.dir.metadata().ok())
            .is_some_and(|(current, pinned)| Stamp::from(&current).id == Stamp::from(&pinned).id)
        {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

impl Holding {
    fn new(parent: &File) -> io::Result<Self> {
        let path = tempfile::Builder::new()
            .prefix(".file-explorer-hold-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(fd_path(parent))?
            .keep();
        let dir = File::from(rustix::fs::open(&path, DIRECTORY, Mode::empty())?);
        Ok(Self { path, dir })
    }
}

pub(crate) fn take<T>(
    source: &Path,
    expected: Stamp,
    commit: impl FnOnce(&Path) -> Result<T, FsError>,
) -> Result<T, FsError> {
    let parent = source
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = source
        .file_name()
        .ok_or(FsError::InvalidName("missing entry name"))?;
    let parent = File::from(
        rustix::fs::open(
            parent,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?,
    );
    let pinned = File::from(
        openat(
            &parent,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?,
    );
    if Stamp::from(&pinned.metadata()?) != expected {
        return Err(io::Error::other(format!("{} changed", source.display())).into());
    }
    let holding = Holding::new(&parent)?;
    let slot = fd_path(&holding.dir).join("item");
    let original = fd_path(&parent).join(name);
    expected.check(&original)?;
    rename_noreplace(&original, &slot)?;
    let result = (|| {
        let current = Stamp::read(&slot)?;
        if !current.same_after_move(expected) || current.id != Stamp::from(&pinned.metadata()?).id {
            return Err(io::Error::other(format!(
                "{} changed before it could be moved",
                source.display()
            ))
            .into());
        }
        commit(&slot)
    })();
    if let Err(error) = result {
        if let Err(rollback) = rename_noreplace(&slot, &original) {
            let location = fs::read_link(fd_path(&holding.dir))
                .unwrap_or_else(|_| holding.path.clone())
                .join("item");
            return Err(io::Error::other(format!(
                "{error}. Cannot restore {}. {rollback}. Check {}",
                source.display(),
                location.display()
            ))
            .into());
        }
        return Err(error);
    }
    result
}

/// Resolve each descendant beneath the staged tree, pin its immediate parent,
/// then move and re-check the child before unlinking it. Only empty directories
/// can be removed, so a newly arrived child survives even a late change.
pub(super) fn remove_descendant(
    root: &File,
    relative: &Path,
    expected: Stamp,
) -> Result<Option<Stamp>, FsError> {
    let dir = descendant_parent(root, relative)?;
    let name = relative
        .file_name()
        .ok_or(FsError::InvalidName("missing entry name"))?;
    let path = fd_path(&dir).join(name);
    let meta = path.symlink_metadata()?;
    let current = Stamp::from(&meta);
    // Removing the children changes the parent directory's timestamps.
    if current.id != expected.id || (!meta.is_dir() && current != expected) {
        return Err(io::Error::other(format!("{} changed in Trash", relative.display())).into());
    }
    let alias = take(&path, current, |slot| {
        let alias = if !meta.is_dir() && current.links > 1 {
            Some(File::from(
                rustix::fs::open(
                    slot,
                    OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(io::Error::from)?,
            ))
        } else {
            None
        };
        if meta.is_dir() {
            fs::remove_dir(slot)?;
        } else {
            fs::remove_file(slot)?;
        }
        Ok(alias)
    })?;
    let Some(file) = alias else {
        return Ok(None);
    };
    // Moving and unlinking one name changes ctime on every surviving link.
    let now = Stamp::from(&file.metadata()?);
    if !now.same_after_move(Stamp {
        links: current.links - 1,
        ..current
    }) {
        return Err(io::Error::other("a linked file changed in Trash").into());
    }
    Ok(Some(now))
}

pub(super) fn descendant_parent(root: &File, relative: &Path) -> io::Result<File> {
    use rustix::fs::{ResolveFlags, openat2};
    let parent = relative
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(File::from(openat2(
        root,
        parent,
        DIRECTORY,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_commit_restores_the_claimed_entry_or_reports_the_retained_path() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("entry");
        fs::write(&path, "selected").unwrap();
        let result = take(&path, Stamp::read(&path).unwrap(), |_| {
            Err::<(), _>(FsError::Cancelled)
        });
        assert!(matches!(result, Err(FsError::Cancelled)));
        assert_eq!(fs::read(&path).unwrap(), b"selected");
        assert_eq!(temp.path().read_dir().unwrap().count(), 1);
        let mut retained = None;
        let result = take(&path, Stamp::read(&path).unwrap(), |slot| {
            retained = Some(slot.canonicalize().unwrap());
            fs::write(&path, b"arrival").unwrap();
            Err::<(), _>(FsError::Cancelled)
        });
        let saved = retained.unwrap();
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains(saved.to_str().unwrap())
        );
        assert_eq!(fs::read(saved).unwrap(), b"selected");
        assert_eq!(fs::read(path).unwrap(), b"arrival");
    }

    #[test]
    fn parent_swap_during_a_failed_commit_never_targets_the_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("folder");
        let old = temp.path().join("old");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("item");
        fs::write(&path, "selected").unwrap();
        let result = take(&path, Stamp::read(&path).unwrap(), |_| {
            fs::rename(&folder, &old).unwrap();
            fs::create_dir(&folder).unwrap();
            fs::write(&path, "other").unwrap();
            Err::<(), _>(FsError::Cancelled)
        });
        assert!(matches!(result, Err(FsError::Cancelled)));
        assert_eq!(fs::read(path).unwrap(), b"other");
        assert_eq!(fs::read(old.join("item")).unwrap(), b"selected");
    }
}
