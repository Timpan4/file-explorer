use super::*;
use rustix::fs::{Access, AtFlags, accessat};
use std::collections::{HashMap, HashSet};
use std::fs::File;

pub fn purge_entries(
    entries: &[TrashEntry],
    cancel: &CancelFlag,
    mut removed: impl FnMut(),
) -> Result<(), FsError> {
    purge_entries_tracked(entries, cancel, |_| removed())
}

pub fn purge_entries_tracked(
    entries: &[TrashEntry],
    cancel: &CancelFlag,
    mut removed: impl FnMut(&Path),
) -> Result<(), FsError> {
    let mut links = LinkUpdates::default();
    for entry in entries {
        check(cancel)?;
        entry
            .with_links(&links)
            .purge_batch(cancel, &mut || removed(entry.id()), &mut links)
            .map_err(|error| match error {
                FsError::Cancelled | FsError::TrashCleanup(_) => error,
                _ => FsError::Trash(format!(
                    "Cannot remove {} from Trash. {error}",
                    entry.original().display()
                )),
            })?;
    }
    Ok(())
}

pub fn trash_entries() -> Result<Vec<TrashEntry>, FsError> {
    let mut entries = records()?;
    let mut remaining = MAX_STAMPS;
    for entry in &mut entries {
        if let Err(error) = entry.prepare_purge(&mut remaining) {
            entry.purge_blocked = Some(error.to_string());
        }
    }
    Ok(entries)
}

fn check(cancel: &CancelFlag) -> Result<(), FsError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FsError::Cancelled);
    }
    Ok(())
}

fn preflight(root: &File, tree: &BTreeMap<PathBuf, Stamp>, cancel: &CancelFlag) -> io::Result<()> {
    // Every child is staged inside its own parent. Check all of them before
    // permanently removing even the first writable sibling.
    let mut checked = HashSet::new();
    let mut sticky = HashSet::new();
    let uid = rustix::process::geteuid().as_raw();
    for relative in tree.keys() {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("verification cancelled"));
        }
        let Some(parent) = relative.parent() else {
            continue;
        };
        if checked.insert(parent) {
            let dir = guarded::descendant_parent(root, relative)?;
            let stamp = tree
                .get(parent)
                .ok_or_else(|| io::Error::other("missing parent in Trash"))?;
            let meta = dir.metadata()?;
            if uid != 0 && meta.uid() != uid && meta.mode() & 0o1000 != 0 {
                sticky.insert(parent);
            }
            if stamp.id != Stamp::from(&meta).id {
                return Err(io::Error::other("folder changed in Trash"));
            }
            accessat(
                &dir,
                ".",
                Access::WRITE_OK | Access::EXEC_OK,
                AtFlags::EACCESS,
            )
            .map_err(|_| io::Error::other("folder is not writable"))?;
        }
        if sticky.contains(parent) && fd_path(root).join(relative).symlink_metadata()?.uid() != uid
        {
            return Err(io::Error::other(
                "a sticky folder contains an entry owned by another user",
            ));
        }
    }
    Ok(())
}

impl TrashEntry {
    fn prepare_purge(&mut self, remaining: &mut usize) -> io::Result<()> {
        self.verify()?;
        if self.file.symlink_metadata()?.is_dir() {
            if *remaining == 0 {
                return Err(io::Error::other("verification limit reached"));
            }
            let cancel = CancelFlag::default();
            let root = File::open(&self.file)?;
            let tree = snapshot_pinned(&root, remaining, &cancel)?;
            if tree.get(Path::new("")) != Some(&self.stamp) {
                return Err(io::Error::other("folder changed in Trash"));
            }
            preflight(&root, &tree, &cancel)?;
            self.tree = Some(Arc::new(tree));
        }
        Ok(())
    }

    pub fn purge_blocker(&self) -> Option<&str> {
        self.purge_blocked.as_deref()
    }

    /// The caller confirms the displayed snapshot before invoking this.
    pub fn purge(&self) -> Result<(), FsError> {
        self.purge_with_cancel(&CancelFlag::default())
    }

    pub fn purge_with_cancel(&self, cancel: &CancelFlag) -> Result<(), FsError> {
        self.purge_with_progress(cancel, || {})
    }

    /// Signal every permanent removal, even when a later step fails.
    pub fn purge_with_progress(
        &self,
        cancel: &CancelFlag,
        removed: impl FnMut(),
    ) -> Result<(), FsError> {
        self.purge_batch(cancel, removed, &mut LinkUpdates::default())
    }

    fn purge_batch(
        &self,
        cancel: &CancelFlag,
        mut removed: impl FnMut(),
        links: &mut LinkUpdates,
    ) -> Result<(), FsError> {
        check(cancel)?;
        if let Some(reason) = self.purge_blocker() {
            return Err(FsError::Trash(reason.to_owned()));
        }
        self.verify()?;
        let (_files, source) = guarded::target(&self.file, false)?;
        if source.symlink_metadata()?.is_dir() {
            let tree = self
                .tree
                .as_deref()
                .ok_or_else(|| io::Error::other("cannot verify every item in this folder"))?;
            let result = verify_tree(&source, tree, false, cancel);
            check(cancel)?;
            result?;
        }
        let pin = self.pin_link()?;
        let mut count = 0;
        let result = guarded::take(&source, self.stamp, |slot| {
            self.info_stamp.check(&self.info)?;
            if let Some(tree) = self.tree.as_deref() {
                let root = File::open(slot)?;
                let verified = verify_tree(slot, tree, true, cancel)
                    .and_then(|_| preflight(&root, tree, cancel));
                check(cancel)?;
                verified?;
                let mut aliases = HashMap::new();
                for (relative, stamp) in tree.iter().rev() {
                    if relative.as_os_str().is_empty() {
                        continue;
                    }
                    check(cancel)?;
                    let expected = *aliases.get(&stamp.id).unwrap_or(stamp);
                    if let Some(updated) =
                        guarded::remove_descendant(&root, relative, expected, tree, || {
                            count += 1;
                            removed();
                        })?
                    {
                        aliases.insert(stamp.id, updated);
                        links.record(*stamp, updated);
                    }
                }
                check(cancel)?;
                fs::remove_dir(slot)?;
            } else {
                check(cancel)?;
                fs::remove_file(slot)?;
            }
            Ok(())
        });
        if let Err(error) = result {
            if count > 0 {
                return Err(FsError::Trash(format!(
                    "Purge stopped after permanently removing {count} entries. {error}"
                )));
            }
            return Err(error);
        }
        removed();
        // The payload is gone regardless of a concurrent edit to another name.
        self.remove_info().map_err(|error| {
            FsError::TrashCleanup(format!(
                "Permanently removed {}. Cannot remove the Trash record {}. {error}",
                self.original.display(),
                self.info.display()
            ))
        })?;
        links.finish(pin, self.stamp, true).map_err(|error| {
            FsError::TrashCleanup(format!(
                "Permanently removed {}. Stopped emptying Trash. {error}",
                self.original.display()
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_changed_alias_after_unlink_still_reports_the_permanent_removal() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tree");
        let alias = dir.path().join("survivor");
        let info = dir.path().join("tree.trashinfo");
        fs::create_dir(&file).unwrap();
        fs::write(&info, "metadata").unwrap();
        fs::write(&alias, "old").unwrap();
        fs::hard_link(&alias, file.join("child")).unwrap();
        let mut entry = TrashEntry {
            original: dir.path().join("original"),
            deleted: 0,
            stamp: Stamp::read(&file).unwrap(),
            info_stamp: Stamp::read(&info).unwrap(),
            file,
            info,
            tree: None,
            purge_blocked: None,
            original_parent: None,
        };
        let mut budget = MAX_STAMPS;
        entry.prepare_purge(&mut budget).unwrap();
        let mut removed = 0;
        let error = entry
            .purge_with_progress(&CancelFlag::default(), || {
                removed += 1;
                fs::write(&alias, "outside change").unwrap();
            })
            .unwrap_err();
        assert_eq!(removed, 1);
        assert!(
            error.to_string().contains("permanently removing 1"),
            "{error}"
        );
        assert_eq!(fs::read(&alias).unwrap(), b"outside change");
        assert!(!entry.file.join("child").exists());
    }
    #[test]
    fn editing_a_surviving_link_never_leaves_a_record_for_a_removed_payload() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("payload");
        let alias = home.path().join("sibling");
        let info = home.path().join("payload.trashinfo");
        fs::write(&file, b"before").unwrap();
        fs::hard_link(&file, &alias).unwrap();
        fs::write(&info, b"metadata").unwrap();
        let entry = TrashEntry {
            original: home.path().join("original"),
            deleted: 0,
            stamp: Stamp::read(&file).unwrap(),
            info_stamp: Stamp::read(&info).unwrap(),
            file,
            info,
            tree: None,
            purge_blocked: None,
            original_parent: None,
        };
        let error = purge_entries(std::slice::from_ref(&entry), &CancelFlag::default(), || {
            fs::write(&alias, b"external edit").unwrap();
        })
        .unwrap_err();
        assert!(!entry.file.exists() && !entry.info.exists());
        assert_eq!(fs::read(alias).unwrap(), b"external edit");
        assert!(error.to_string().contains("Permanently removed"), "{error}");
    }

    #[test]
    fn cancellation_after_one_removal_preserves_and_reports_the_remainder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tree");
        let info = dir.path().join("tree.trashinfo");
        fs::create_dir(&file).unwrap();
        fs::write(&info, "metadata").unwrap();
        for name in ["a", "b", "c"] {
            fs::write(file.join(name), name).unwrap();
        }
        let mut entry = TrashEntry {
            original: dir.path().join("original"),
            deleted: 0,
            stamp: Stamp::read(&file).unwrap(),
            info_stamp: Stamp::read(&info).unwrap(),
            file,
            info,
            tree: None,
            purge_blocked: None,
            original_parent: None,
        };
        let mut remaining = 1;
        assert!(entry.prepare_purge(&mut remaining).is_err());
        assert_eq!(remaining, 0);
        let mut remaining = MAX_STAMPS;
        entry.prepare_purge(&mut remaining).unwrap();
        let cancel = CancelFlag::new(true);
        assert!(matches!(
            entry.purge_with_cancel(&cancel),
            Err(FsError::Cancelled)
        ));
        assert_eq!(fs::read_dir(&entry.file).unwrap().count(), 3);
        cancel.store(false, Ordering::Relaxed);
        let error = entry
            .purge_with_progress(&cancel, || cancel.store(true, Ordering::Relaxed))
            .unwrap_err();
        assert!(
            error.to_string().contains("permanently removing 1"),
            "{error}"
        );
        assert_eq!(fs::read_dir(&entry.file).unwrap().count(), 2);
        assert!(entry.info.exists());
    }
}
