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
use std::os::unix::fs::{MetadataExt, PermissionsExt};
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
        dir = child_directory(&dir, name, create)?;
    }
    Ok(dir)
}

pub(super) fn child_directory(
    dir: &File,
    name: &std::ffi::OsStr,
    create: bool,
) -> io::Result<File> {
    let open = || openat(dir, name, DIRECTORY, Mode::empty());
    let next = match open() {
        Err(Errno::NOENT) if create => {
            match mkdirat(dir, name, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(e) => return Err(e.into()),
            }
            open()?
        }
        other => other?,
    };
    Ok(File::from(next))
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

pub(super) struct Holding {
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
    pub(super) fn new(parent: &File) -> io::Result<Self> {
        let parent_meta = parent.metadata()?;
        // A non-sticky shared parent does not protect the name between mkdir
        // and open. Prefer a trusted temporary parent on the same mount.
        let base = fd_path(parent);
        if !protected_parent(&parent_meta) {
            let temporary = directory(&std::env::temp_dir().canonicalize()?, false)?;
            if !protected_parent(&temporary.metadata()?)
                || super::mount_id(&fd_path(&temporary), rustix::fs::AtFlags::empty())?
                    != super::mount_id(&base, rustix::fs::AtFlags::empty())?
            {
                return Err(io::Error::other(
                    "no protected staging folder on this drive",
                ));
            }
            return Self::create(&temporary);
        }
        Self::create(parent)
    }

    fn create(parent: &File) -> io::Result<Self> {
        let path = tempfile::Builder::new()
            .prefix(".file-explorer-hold-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(fd_path(parent))?
            .keep();
        let dir = rustix::fs::open(&path, DIRECTORY, Mode::empty())
            .map(File::from)
            .map_err(|error| {
                let retained = durable_path(&path);
                io::Error::other(format!(
                    "Cannot open staging folder {}. {error}",
                    retained.display()
                ))
            })?;
        let meta = dir.metadata()?;
        if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(io::Error::other(format!(
                "Unexpected staging folder {}",
                durable_path(&path).display()
            )));
        }
        let holding = Self {
            path: durable_path(&path),
            dir,
        };
        if meta.mode() & 0o700 != 0o700 {
            fs::set_permissions(fd_path(&holding.dir), fs::Permissions::from_mode(0o700))?;
        }
        Ok(holding)
    }

    pub(super) fn slot(&self) -> PathBuf {
        fd_path(&self.dir).join("item")
    }
}

fn protected_parent(meta: &fs::Metadata) -> bool {
    (meta.uid() == rustix::process::geteuid().as_raw() || meta.uid() == 0)
        && (meta.mode() & 0o022 == 0 || meta.mode() & 0o1000 != 0)
}

pub(super) fn durable_path(path: &Path) -> PathBuf {
    path.parent()
        .and_then(|dir| fs::read_link(dir).ok())
        .zip(path.file_name())
        .map(|(dir, name)| dir.join(name))
        .unwrap_or_else(|| path.to_owned())
}

pub(crate) fn take<T>(
    source: &Path,
    expected: Stamp,
    commit: impl FnOnce(&Path) -> Result<T, FsError>,
) -> Result<T, FsError> {
    let mut stamp = expected;
    take_retryable(source, &mut stamp, commit)
}

/// A rollback changes ctime twice. Only the pinned, unmodified entry may
/// supply a replacement stamp for the next Undo attempt.
pub(crate) fn take_retryable<T>(
    source: &Path,
    retry: &mut Stamp,
    commit: impl FnOnce(&Path) -> Result<T, FsError>,
) -> Result<T, FsError> {
    let expected = *retry;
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
    let slot = holding.slot();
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
            return Err(FsError::InHolding(format!(
                "{error}. Cannot restore {}. {rollback}. Recover the held item at {}",
                durable_path(source).display(),
                location.display()
            )));
        }
        if let Ok(meta) = pinned.metadata() {
            let restored = Stamp::from(&meta);
            if restored.same_after_move(expected) && restored.check(&original).is_ok() {
                *retry = restored;
            }
        }
        return Err(error);
    }
    result
}

pub(super) fn recreate(path: &Path, mode: u32) -> Result<(u64, u64), FsError> {
    let (parent, dest) = target(path, false)?;
    let holding = Holding::new(&parent)?;
    let slot = holding.slot();
    fs::create_dir(&slot)?;
    let publish = || -> io::Result<(u64, u64)> {
        let folder = File::from(rustix::fs::open(&slot, DIRECTORY, Mode::empty())?);
        let mode = mode & 0o7777;
        fs::set_permissions(fd_path(&folder), fs::Permissions::from_mode(mode))?;
        if folder.metadata()?.permissions().mode() & 0o7777 != mode {
            return Err(io::Error::other(
                "cannot restore the original directory permissions",
            ));
        }
        let id = Stamp::from(&folder.metadata()?).id;
        rename_noreplace(&slot, &dest)?;
        Ok(id)
    };
    publish().map_err(|error| {
        let _ = fs::remove_dir(&slot);
        error.into()
    })
}

/// Resolve each descendant beneath the staged tree, pin its immediate parent,
/// then move and re-check the child before unlinking it. Only empty directories
/// can be removed, so a newly arrived child survives even a late change.
pub(super) fn remove_descendant(
    root: &File,
    relative: &Path,
    expected: Stamp,
    tree: &std::collections::BTreeMap<PathBuf, Stamp>,
    removed: impl FnOnce(),
) -> Result<Option<Stamp>, FsError> {
    let dir = verified_parent(root, relative, tree)?;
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
        removed();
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

fn verified_parent(
    root: &File,
    relative: &Path,
    tree: &std::collections::BTreeMap<PathBuf, Stamp>,
) -> io::Result<File> {
    use rustix::fs::{ResolveFlags, openat2};
    let mut parent = root.try_clone()?;
    let mut walked = PathBuf::new();
    for part in relative.parent().into_iter().flat_map(Path::components) {
        let Component::Normal(name) = part else {
            return Err(io::Error::other("unexpected parent in Trash"));
        };
        parent = File::from(
            openat2(
                &parent,
                name,
                DIRECTORY,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
            )
            .map_err(crate::openat2_error)?,
        );
        walked.push(name);
        if tree.get(&walked).map(|s| s.id) != Some(Stamp::from(&parent.metadata()?).id) {
            return Err(io::Error::other(format!(
                "{} changed in Trash",
                walked.display()
            )));
        }
    }
    Ok(parent)
}

pub(super) fn descendant_parent(root: &File, relative: &Path) -> io::Result<File> {
    use rustix::fs::{ResolveFlags, openat2};
    let parent = relative
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(File::from(
        openat2(
            root,
            parent,
            DIRECTORY,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
        .map_err(crate::openat2_error)?,
    ))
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
    fn successful_rollback_refreshes_only_the_original_entry() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("entry");
        fs::write(&path, "original").unwrap();
        let mut stamp = Stamp::read(&path).unwrap();
        let result = take_retryable(&path, &mut stamp, |_| Err::<(), _>(FsError::Cancelled));
        assert!(matches!(result, Err(FsError::Cancelled)));
        assert_eq!(stamp, Stamp::read(&path).unwrap());
        let prior = stamp;
        let result = take_retryable(&path, &mut stamp, |slot| {
            fs::write(slot, "new contents").unwrap();
            Err::<(), _>(FsError::Cancelled)
        });
        assert!(result.is_err());
        assert_eq!(stamp, prior);
        assert!(stamp.check(&path).is_err());
    }

    #[test]
    fn recreate_with_restrictive_umask() {
        use crate::transfer::fixture;
        const TEST: &str = "recovery::guarded::tests::recreate_with_restrictive_umask";
        let Some(base) = fixture::child(TEST) else {
            let temp = tempfile::tempdir().unwrap();
            fixture::run(&mut fixture::command(TEST, temp.path()));
            return;
        };
        let path = base.join("folder");
        let prior = rustix::process::umask(Mode::RWXU);
        let result = recreate(&path, 0o751);
        rustix::process::umask(prior);
        result.unwrap();
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o751);
    }

    #[test]
    fn recreated_folders_retain_exact_mode_and_cannot_replace_arrivals() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("folder");
        recreate(&path, 0o3775).unwrap();
        assert_eq!(
            path.metadata().unwrap().permissions().mode() & 0o7777,
            0o3775
        );
        assert!(recreate(&path, 0o700).is_err());
        assert_eq!(
            path.metadata().unwrap().permissions().mode() & 0o7777,
            0o3775
        );
    }

    #[test]
    fn purge_refuses_a_confirmed_leaf_in_a_replaced_parent() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        fs::create_dir_all(base.join("parent/item")).unwrap();
        let snapshot = super::super::snapshot(base, 8, &Default::default()).unwrap();
        fs::rename(base.join("parent"), base.join("away")).unwrap();
        fs::create_dir(base.join("parent")).unwrap();
        fs::rename(base.join("away/item"), base.join("parent/item")).unwrap();
        let leaf = Path::new("parent/item");
        let failure = remove_descendant(
            &File::open(base).unwrap(),
            leaf,
            snapshot[leaf],
            &snapshot,
            || panic!("removed a leaf from a replacement parent"),
        )
        .unwrap_err();
        assert!(failure.to_string().contains("parent changed"));
        assert!(base.join(leaf).is_dir());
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
