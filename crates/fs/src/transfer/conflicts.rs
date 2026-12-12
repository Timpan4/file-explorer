//! Resolve existing names before handing publication to the no-replace engine.
//! If a new conflict appears at publish time only Skip or Keep Both is safe.
#[cfg(test)]
#[path = "conflict_tests.rs"]
mod tests;
use super::{check_cancel, publish::rename_noreplace, transfer_item, trash};
use crate::{
    CancelFlag, FsError,
    recovery::{Bin, ReturnPath, Stamp, TrashEntry, Undo, guarded},
    transfer::publish::fd_path,
};
use file_explorer_core::{ConflictChoice, ItemOutcome, TransferKind};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Keep both directory descriptors alive while a prompt is open. If a folder
/// moves or is redirected, never apply a user's answer to its replacement.
struct PromptFolder<'a> {
    path: &'a Path,
    directory: fs::File,
    link: Option<Stamp>,
}

impl<'a> PromptFolder<'a> {
    fn open(path: &'a Path, approved: Option<&fs::File>) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags, open};
        let path = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        };
        let entry = path.symlink_metadata()?;
        if approved.is_some() && !entry.is_dir() {
            return Err(io::Error::other("a merge folder is no longer a directory"));
        }
        let directory = if let Some(approved) = approved {
            approved.try_clone()?
        } else {
            fs::File::from(open(
                path,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )?)
        };
        Ok(Self {
            path,
            directory,
            link: entry.is_symlink().then(|| Stamp::from(&entry)),
        })
    }

    fn verify(&self) -> io::Result<()> {
        if let Some(link) = self.link {
            link.check(self.path)?;
        } else if !self.path.symlink_metadata()?.is_dir() {
            return Err(io::Error::other("folder changed while waiting"));
        }
        if Stamp::from(&self.path.metadata()?).id != Stamp::from(&self.directory.metadata()?).id {
            return Err(io::Error::other("folder changed while waiting"));
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn pin(path: &Path, stamp: Stamp) -> io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags, open};
    let file = fs::File::from(open(
        path,
        OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?);
    if Stamp::from(&file.metadata()?) != stamp {
        return Err(io::Error::other("entry changed before the prompt"));
    }
    Ok(file)
}

pub(super) struct Job<'a> {
    pub track: bool,
    pub kind: TransferKind,
    pub cancel: &'a CancelFlag,
    pub copied: &'a mut dyn FnMut(u64),
    pub conflict: &'a mut dyn FnMut(&Path, &Path, Option<ConflictChoice>) -> ConflictChoice,
    pub undo: &'a mut Undo,
    pub changed: &'a mut std::collections::BTreeSet<std::path::PathBuf>,
    pub merged_children: &'a mut bool,
}

impl Job<'_> {
    pub fn run(
        &mut self,
        source: &Path,
        folder: Option<&Path>,
        depth: u16,
    ) -> Result<ItemOutcome, FsError> {
        self.run_at(source, folder, depth, None)
    }

    fn run_at(
        &mut self,
        source: &Path,
        folder: Option<&Path>,
        depth: u16,
        parents: Option<(&fs::File, &fs::File)>,
    ) -> Result<ItemOutcome, FsError> {
        check_cancel(self.cancel)?;
        if depth > 128 {
            return Err(FsError::InvalidName("too many nested folders to merge"));
        }
        let name = source
            .file_name()
            .ok_or(FsError::InvalidName("missing source name"))?;
        let source_anchor = parents.map(|(from, _)| fd_path(from).join(name));
        let selected = source_anchor.as_deref().unwrap_or(source);
        let source_meta = selected.symlink_metadata()?;
        let source_stamp = Stamp::from(&source_meta);
        if self.kind == TransferKind::Trash {
            let stored = trash::retire_checked(selected, source, source_stamp, self.cancel)?;
            self.undo.trashed(stored.entry, source_stamp);
            if let Some(message) = stored.warning {
                return Err(FsError::TrashCleanup(message));
            }
            return Ok(ItemOutcome::Completed { dest: None });
        }
        let mut keep_both = None;
        if self.kind != TransferKind::Duplicate
            && let Some(folder) = folder
        {
            let dest = folder.join(name);
            let dest_anchor = parents.map(|(_, to)| fd_path(to).join(name));
            let existing_path = dest_anchor.as_deref().unwrap_or(&dest);
            let existing = match existing_path.symlink_metadata() {
                Ok(metadata) => Some(metadata),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => {
                    return Err(io::Error::new(
                        error.kind(),
                        format!("Cannot check {}. {error}", dest.display()),
                    )
                    .into());
                }
            };
            if let Some(existing) = existing {
                let stamp = Stamp::from(&existing);
                let same = source_stamp.id == stamp.id;
                let is_move = self.kind == TransferKind::Move;
                if same
                    && is_move
                    && let Some(parent) = source.parent()
                    && parent.canonicalize()? == folder.canonicalize()?
                {
                    return Ok(ItemOutcome::Skipped);
                }
                let extra = if same {
                    None
                } else if existing.is_dir() && source_meta.is_dir() {
                    Some(ConflictChoice::Merge)
                } else if existing.is_file() && source_meta.is_file() {
                    Some(ConflictChoice::Replace)
                } else {
                    None
                };
                let source_dir = PromptFolder::open(
                    source.parent().unwrap_or(Path::new(".")),
                    parents.map(|(from, _)| from),
                )?;
                let dest_dir = PromptFolder::open(folder, parents.map(|(_, to)| to))?;
                let source_pin = pin(selected, source_stamp)?;
                let dest_pin = pin(existing_path, stamp)?;
                let prompt = folder.canonicalize()?.join(name);
                source_dir.verify()?;
                dest_dir.verify()?;
                let choice = (self.conflict)(source, &prompt, extra);
                check_cancel(self.cancel)?;
                if choice == ConflictChoice::Skip {
                    return Ok(ItemOutcome::Skipped);
                }
                source_dir.verify()?;
                dest_dir.verify()?;
                source_stamp
                    .check(selected)
                    .map_err(|_| io::Error::other("source changed while waiting"))?;
                match choice {
                    ConflictChoice::KeepBoth => keep_both = Some((source_dir, dest_dir)),
                    ConflictChoice::Replace if extra == Some(choice) => {
                        return self.replace(
                            source,
                            &dest,
                            source_stamp,
                            stamp,
                            &source_dir,
                            &dest_dir,
                        );
                    }
                    ConflictChoice::Merge if extra == Some(choice) => {
                        stamp.check(existing_path)?;
                        return self.merge(
                            PromptFolder {
                                path: source,
                                directory: source_pin,
                                link: None,
                            },
                            PromptFolder {
                                path: &dest,
                                directory: dest_pin,
                                link: None,
                            },
                            depth,
                            source_meta.mode(),
                        );
                    }
                    _ => return Err(FsError::InvalidName("incompatible conflict choice")),
                }
            }
        }
        let approved = keep_both
            .as_ref()
            .map(|(from, to)| (&from.directory, &to.directory))
            .or(parents);
        let outcome = transfer_item(
            self.kind,
            (source, source_stamp, self.track),
            folder,
            approved,
            self.cancel,
            &mut self.copied,
            &mut |dest| {
                if keep_both.is_some() {
                    ConflictChoice::KeepBoth
                } else {
                    (self.conflict)(source, dest, None)
                }
            },
        )?;
        match outcome {
            Some(published) => published.record(source, self.undo),
            None => Ok(ItemOutcome::Skipped),
        }
    }

    fn replace(
        &mut self,
        source: &Path,
        dest: &Path,
        source_stamp: Stamp,
        old: Stamp,
        from: &PromptFolder<'_>,
        guard: &PromptFolder<'_>,
    ) -> Result<ItemOutcome, FsError> {
        let name = dest
            .file_name()
            .ok_or(FsError::InvalidName("missing destination name"))?;
        let original = guard.path.canonicalize()?.join(name);
        let source_name = source
            .file_name()
            .ok_or(FsError::InvalidName("missing source name"))?;
        let selected = fd_path(&from.directory).join(source_name);
        let folder = fd_path(&guard.directory);
        let target = folder.join(name);
        let mount =
            |path: &Path| crate::recovery::mount_id(path, rustix::fs::AtFlags::SYMLINK_NOFOLLOW);
        let direct = self.kind == TransferKind::Move && mount(&selected)? == mount(&target)?;
        let back = direct
            .then(|| ReturnPath::new(&from.directory, source_name))
            .transpose()?;
        let staged = if direct {
            None
        } else {
            let temp = tempfile::Builder::new()
                .prefix(".file-explorer-replace-")
                .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
                .tempdir_in(&folder)?;
            let staging = fs::File::open(temp.path())?;
            let result = transfer_item(
                TransferKind::Copy,
                (source, source_stamp, false),
                Some(temp.path()),
                Some((&from.directory, &staging)),
                self.cancel,
                &mut self.copied,
                &mut |_| ConflictChoice::Skip,
            )?;
            if result.is_none() {
                return Err(io::Error::other("cannot stage replacement").into());
            }
            let path = temp.path().join(name);
            if self.kind == TransferKind::Move {
                fs::File::open(&path)?.sync_all()?;
                fs::File::open(temp.path())?.sync_all()?;
            }
            let stamp = Stamp::read(&path)?;
            Some((temp, path, stamp))
        };
        check_cancel(self.cancel)?;
        guard.verify()?;
        from.verify()?;
        source_stamp.check(&selected)?;
        old.check(&target)?;
        let (replacement, expected) = staged
            .as_ref()
            .map_or((selected.as_path(), source_stamp), |(_, path, stamp)| {
                (path.as_path(), *stamp)
            });
        let published = pin(replacement, expected)?;
        let bin = Bin::for_entry(&original, old)?;
        bin.check_parent(&folder)?;
        let stored = guarded::take(&target, old, |slot| {
            guard.verify()?;
            from.verify()?;
            source_stamp.check(&selected)?;
            bin.store(slot)
        })?;
        if let Some(warning) = stored.warning {
            return Err(self.rollback_replacement(
                guard.path,
                stored.entry,
                old,
                FsError::TrashCleanup(warning),
            ));
        }
        let publish = || -> Result<(), FsError> {
            guard.verify()?;
            from.verify()?;
            source_stamp.check(&selected)?;
            guarded::take(replacement, expected, |slot| {
                guard.verify()?;
                from.verify()?;
                rename_noreplace(slot, &target)?;
                Ok(())
            })
        };
        if let Err(error) = publish() {
            return Err(self.rollback_replacement(guard.path, stored.entry, old, error));
        }
        // The holding rename changes ctime. Capture the new stamp before
        // syncing, and never adopt a later edit as the replacement to undo.
        let current = Stamp::from(&published.metadata()?);
        if !current.same_after_move(expected) || current.check(&target).is_err() {
            self.undo.invalidate();
            return Err(FsError::PublishedElsewhere(original));
        }
        if self.kind == TransferKind::Move && !direct {
            let retire = || -> Result<crate::recovery::Stored, FsError> {
                fs::File::open(&folder)?.sync_all()?;
                guard.verify()?;
                from.verify()?;
                source_stamp.check(&selected)?;
                current
                    .check(&target)
                    .map_err(|_| FsError::PublishedElsewhere(original.clone()))?;
                trash::retire_checked(&selected, source, source_stamp, self.cancel)
            };
            match retire() {
                Ok(retired) => {
                    self.undo.trashed(retired.entry, source_stamp);
                    if let Some(warning) = retired.warning {
                        self.undo
                            .replaced(&original, stored.entry, old, current, None);
                        return Err(FsError::TrashCleanup(warning));
                    }
                }
                Err(FsError::InHolding(reason)) => {
                    return Err(FsError::InHolding(format!(
                        "Replaced {}. {reason}",
                        dest.display()
                    )));
                }
                Err(error) => {
                    self.undo
                        .replaced(&original, stored.entry, old, current, None);
                    return Ok(ItemOutcome::CopiedSourceRetained {
                        source: source.into(),
                        dest: dest.into(),
                        reason: error.to_string(),
                    });
                }
            }
        }
        self.undo
            .replaced(&original, stored.entry, old, current, back);
        Ok(ItemOutcome::Completed {
            dest: Some(original),
        })
    }

    fn rollback_replacement(
        &mut self,
        folder: &Path,
        stored: Box<TrashEntry>,
        old: Stamp,
        error: FsError,
    ) -> FsError {
        let mut restore = Undo::default();
        let original = stored.original().to_owned();
        restore.trashed(stored.clone(), old);
        if let Err(reason) = restore.execute(&CancelFlag::default()) {
            self.changed.insert(folder.to_owned());
            let prior = if restore.available() {
                self.undo.trashed(stored, old);
                "Prior version in Trash"
            } else {
                "Prior version restored"
            };
            return io::Error::other(format!(
                "Cannot publish {}. {error}. {prior}. {reason}",
                original.display()
            ))
            .into();
        }

        error
    }

    fn merge(
        &mut self,
        from: PromptFolder<'_>,
        to: PromptFolder<'_>,
        depth: u16,
        mode: u32,
    ) -> Result<ItemOutcome, FsError> {
        let (source, dest) = (from.path, to.path);
        let src = source.canonicalize()?;
        let dst = dest.canonicalize()?;
        if dst.starts_with(&src) || src.starts_with(&dst) {
            return Err(FsError::InvalidName(
                "cannot merge a folder into itself or a descendant",
            ));
        }
        let check_dirs = || -> io::Result<()> {
            from.verify()?;
            to.verify()
        };
        let mut partial = false;
        check_dirs()?;
        for child in fs::read_dir(fd_path(&from.directory))? {
            check_cancel(self.cancel)?;
            check_dirs()?;
            let path = source.join(child?.file_name());
            let outcome = self.run_at(
                &path,
                Some(dest),
                depth + 1,
                Some((&from.directory, &to.directory)),
            )?;
            if matches!(
                outcome,
                ItemOutcome::Completed { .. } | ItemOutcome::CopiedSourceRetained { .. }
            ) {
                *self.merged_children = true;
                self.changed.insert(dest.to_owned());
                if self.kind == TransferKind::Move {
                    self.changed.insert(source.to_owned());
                }
            }
            if !matches!(outcome, ItemOutcome::Completed { .. }) {
                partial = true;
            }
        }
        check_dirs()?;
        if self.kind == TransferKind::Move {
            if partial {
                return Ok(ItemOutcome::CopiedSourceRetained {
                    source: source.into(),
                    dest: dest.into(),
                    reason: "Some entries were skipped or retained".into(),
                });
            }
            let stamp = Stamp::from(&from.directory.metadata()?);
            guarded::take(source, stamp, |slot| {
                check_cancel(self.cancel)?;
                to.verify()?;
                fs::remove_dir(slot)?;
                Ok(())
            })?;
            self.undo.removed_dir(src, mode, stamp.id);
        } else if partial {
            return Ok(ItemOutcome::Skipped);
        }
        Ok(ItemOutcome::Completed {
            dest: Some(dest.into()),
        })
    }
}
