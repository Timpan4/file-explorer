use super::*;

#[derive(Debug)]
pub(super) struct Replacement {
    pub(super) destination: PathBuf,
    pub(super) previous: Stamp,
    current: Stamp,
    pub(super) back: Option<PathBuf>,
}

impl Undo {
    pub(crate) fn replaced(
        &mut self,
        destination: &Path,
        previous: Stamp,
        published: &fs::File,
        back: Option<PathBuf>,
    ) {
        let Ok(current) = published.metadata().map(|m| Stamp::from(&m)) else {
            self.invalidate();
            return;
        };
        if current.check(destination).is_err() {
            self.invalidate();
            return;
        }
        self.steps.push(Step::Replace(Box::new(Replacement {
            destination: destination.to_owned(),
            previous,
            current,
            back,
        })));
    }
}

impl Replacement {
    // The replacement stays in a guarded slot until the old file is back at
    // the destination. A failed restore returns it to its original name.
    pub(super) fn undo(
        &mut self,
        prior: &TrashEntry,
        cancel: &CancelFlag,
    ) -> Result<Option<String>, FsError> {
        let (parent, target) = guarded::target(&self.destination, false)?;
        self.current.check(&target)?;
        let back = self
            .back
            .as_deref()
            .map(|path| guarded::target(path, false))
            .transpose()?;
        if let Some((_, path)) = &back
            && path.symlink_metadata().is_ok()
        {
            return Err(FsError::AlreadyExists(
                self.back.as_deref().unwrap_or(path).display().to_string(),
            ));
        }
        let bin = if back.is_none() {
            Some(Bin::for_entry(&self.destination, self.current)?)
        } else {
            None
        };
        let mut claimed = false;
        let result = guarded::take(&target, self.current, |held| {
            claimed = true;
            if cancel.load(Ordering::Relaxed) {
                return Err(FsError::Cancelled);
            }
            prior.restore_to(&parent, &target)?;
            // Publication is the commit point. Finish retiring the held copy
            // even if cancellation arrives. Never erase it on a late failure.
            let retirement = match (&back, &bin) {
                (Some((_, path)), _) => rename_noreplace(held, path).map_err(FsError::from),
                (_, Some(bin)) => bin.store(held),
                _ => unreachable!(),
            };
            Ok(retirement.err().map(|error| {
                let retained = held.canonicalize().unwrap_or_else(|_| held.to_owned());
                format!(
                    "Restored {}. The replacement remains at {}. {error}",
                    self.destination.display(),
                    retained.display()
                )
            }))
        });
        // A successful rollback changed ctime. Keep the same Undo retryable
        // only if all other evidence still matches the claimed file.
        if result.is_err()
            && claimed
            && let Ok(stamp) = Stamp::read(&target)
            && stamp.same_after_move(self.current)
        {
            self.current = stamp;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_restore_puts_the_replacement_back_and_retains_the_step_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let file = dir.path().join("prior");
        let info = dir.path().join("prior.trashinfo");
        let back = dir.path().join("source");
        fs::write(&target, "new").unwrap();
        fs::write(&file, "old").unwrap();
        fs::write(&info, "old record").unwrap();
        let mut prior = TrashEntry {
            original: target.clone(),
            deleted: 0,
            stamp: Stamp::read(&file).unwrap(),
            info_stamp: Stamp::read(&info).unwrap(),
            file,
            info,
            tree: None,
            purge_blocked: None,
            original_parent: None,
        };
        let mut step = Replacement {
            destination: target.clone(),
            previous: prior.stamp,
            current: Stamp::read(&target).unwrap(),
            back: Some(back.clone()),
        };
        prior.verify().unwrap();
        let cancel = CancelFlag::new(true);
        assert!(matches!(
            step.undo(&prior, &cancel),
            Err(FsError::Cancelled)
        ));
        assert_eq!(fs::read(&target).unwrap(), b"new");
        cancel.store(false, Ordering::Relaxed);
        fs::write(&prior.info, "record changed after preflight").unwrap();
        assert!(step.undo(&prior, &cancel).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert!(!back.exists());
        prior.info_stamp = Stamp::read(&prior.info).unwrap();
        assert!(step.undo(&prior, &cancel).unwrap().is_none());
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(fs::read(&back).unwrap(), b"new");
    }
}
