//! Resolve existing names before handing publication to the no-replace engine.
//! If a new conflict appears at publish time only Skip or Keep Both is safe.
use super::{check_cancel, publish::rename_noreplace, transfer_item, trash};
use crate::{
    CancelFlag, FsError,
    recovery::{Bin, Stamp, Undo, guarded},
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
    fn open(path: &'a Path, nested: bool) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags, open};
        let path = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        };
        let entry = path.symlink_metadata()?;
        if nested && !entry.is_dir() {
            return Err(io::Error::other("a merge folder is no longer a directory"));
        }
        #[cfg(target_os = "linux")]
        let flags = OFlags::PATH;
        #[cfg(not(target_os = "linux"))]
        let flags = OFlags::RDONLY;
        let directory = fs::File::from(open(
            path,
            flags | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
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
        check_cancel(self.cancel)?;
        if depth > 128 {
            return Err(FsError::InvalidName("too many nested folders to merge"));
        }
        let source_meta = source.symlink_metadata()?;
        let source_stamp = Stamp::from(&source_meta);
        if self.kind == TransferKind::Trash {
            let result = trash::trash_item(source)?;
            self.undo.trashed(source.to_owned(), source_stamp);
            return Ok(result);
        }
        let mut keep_both = false;
        if self.kind != TransferKind::Duplicate
            && let Some(folder) = folder
        {
            let name = source
                .file_name()
                .ok_or(FsError::InvalidName("missing source name"))?;
            let dest = folder.join(name);
            if let Ok(existing) = dest.symlink_metadata() {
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
                let source_dir =
                    PromptFolder::open(source.parent().unwrap_or(Path::new(".")), depth != 0)?;
                let dest_dir = PromptFolder::open(folder, depth != 0)?;
                #[cfg(target_os = "linux")]
                let _selected = pin(source, source_stamp)?;
                #[cfg(target_os = "linux")]
                let _existing = pin(&dest, stamp)?;
                let prompt = folder.canonicalize()?.join(name);
                dest_dir.verify()?;
                let choice = (self.conflict)(source, &prompt, extra);
                check_cancel(self.cancel)?;
                if choice == ConflictChoice::Skip {
                    return Ok(ItemOutcome::Skipped);
                }
                source_dir.verify()?;
                dest_dir.verify()?;
                source_stamp
                    .check(source)
                    .map_err(|_| io::Error::other("source changed while waiting"))?;
                match choice {
                    ConflictChoice::KeepBoth => keep_both = true,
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
                        stamp.check(&dest)?;
                        return self.merge(
                            source,
                            &dest,
                            depth,
                            source_stamp,
                            stamp,
                            source_meta.mode(),
                        );
                    }
                    _ => return Err(FsError::InvalidName("incompatible conflict choice")),
                }
            }
        }
        let outcome = transfer_item(
            self.kind,
            source,
            folder,
            self.cancel,
            &mut self.copied,
            &mut |dest| {
                if keep_both {
                    ConflictChoice::KeepBoth
                } else {
                    (self.conflict)(source, dest, None)
                }
            },
        )?;
        match &outcome {
            ItemOutcome::Completed { dest: Some(dest) } => self.record(source, dest, source_stamp),
            ItemOutcome::CopiedSourceRetained { dest, .. } => {
                self.undo.transferred(dest, None, self.cancel)
            }
            _ => {}
        }
        Ok(outcome)
    }

    fn record(&mut self, source: &Path, dest: &Path, stamp: Stamp) {
        let moving = self.kind == TransferKind::Move;
        let cross = moving && Stamp::read(dest).is_ok_and(|new| new.id != stamp.id);
        if cross {
            self.undo.trashed(source.to_owned(), stamp);
        }
        self.undo.transferred(
            dest,
            (moving && !cross).then(|| source.to_owned()),
            self.cancel,
        );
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
        let staged = if direct {
            None
        } else {
            let temp = tempfile::Builder::new()
                .prefix(".file-explorer-replace-")
                .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
                .tempdir_in(&folder)?;
            let result = transfer_item(
                TransferKind::Copy,
                &selected,
                Some(temp.path()),
                self.cancel,
                &mut self.copied,
                &mut |_| ConflictChoice::Skip,
            )?;
            let ItemOutcome::Completed { dest: Some(_) } = result else {
                return Err(io::Error::other("cannot stage replacement").into());
            };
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
        guarded::take(&target, old, |slot| {
            guard.verify()?;
            from.verify()?;
            source_stamp.check(&selected)?;
            bin.store(slot)
        })?;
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
            let mut restore = Undo::default();
            restore.trashed(original.clone(), old);
            if let Err(reason) = restore.execute(&CancelFlag::default()) {
                self.changed.insert(guard.path.to_owned());
                let prior = if restore.available() {
                    self.undo.trashed(original.clone(), old);
                    "Prior version in Trash"
                } else {
                    "Prior version restored"
                };
                return Err(io::Error::other(format!(
                    "Cannot publish {}. {error}. {prior}. {reason}",
                    dest.display()
                ))
                .into());
            }
            return Err(error);
        }
        if self.kind == TransferKind::Move && !direct {
            let retire = || -> Result<(), FsError> {
                fs::File::open(&folder)?.sync_all()?;
                guard.verify()?;
                from.verify()?;
                source_stamp.check(&selected)?;
                trash::retire_checked(&selected, source, source_stamp, self.cancel)
            };
            if let Err(error) = retire() {
                self.undo.replaced(&original, old, &published, None);
                return Ok(ItemOutcome::CopiedSourceRetained {
                    source: source.into(),
                    dest: dest.into(),
                    reason: error.to_string(),
                });
            }
            self.undo.trashed(source.to_owned(), source_stamp);
        }
        self.undo.replaced(
            &original,
            old,
            &published,
            direct.then(|| source.to_owned()),
        );
        Ok(ItemOutcome::Completed {
            dest: Some(original),
        })
    }

    fn merge(
        &mut self,
        source: &Path,
        dest: &Path,
        depth: u16,
        from: Stamp,
        to: Stamp,
        mode: u32,
    ) -> Result<ItemOutcome, FsError> {
        let src = source.canonicalize()?;
        let dst = dest.canonicalize()?;
        if dst.starts_with(&src) || src.starts_with(&dst) {
            return Err(FsError::InvalidName(
                "cannot merge a folder into itself or a descendant",
            ));
        }
        let check_dirs = || -> io::Result<()> {
            if Stamp::read(source)?.id != from.id || Stamp::read(dest)?.id != to.id {
                return Err(io::Error::other("a folder changed during the merge"));
            }
            Ok(())
        };
        let mut partial = false;
        check_dirs()?;
        for child in fs::read_dir(source)? {
            check_cancel(self.cancel)?;
            check_dirs()?;
            let path = child?.path();
            let outcome = self.run(&path, Some(dest), depth + 1)?;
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
            fs::remove_dir(source)?;
            self.undo.removed_dir(source.into(), mode);
        } else if partial {
            return Ok(ItemOutcome::Skipped);
        }
        Ok(ItemOutcome::Completed {
            dest: Some(dest.into()),
        })
    }
}
