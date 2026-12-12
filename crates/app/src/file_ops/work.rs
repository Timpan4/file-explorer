//! One-off mutations share the transfer queue's busy and close guards.
use super::*;
use file_explorer_fs::{FsError, batch_rename::Undo as BatchUndo, recovery::TrashEntry};

fn archive_error(action: &'static str, path: &Path, error: FsError) -> FsError {
    match error {
        FsError::Cancelled | FsError::PublishedElsewhere(_) => error,
        _ => FsError::Archive {
            action,
            path: path.to_owned(),
            reason: error.into(),
        },
    }
}

pub(crate) enum Work {
    Permissions(file_explorer_fs::properties::Permissions, u32),
    Undo(Undo),
    Compress(Vec<PathBuf>),
    Extract(PathBuf),
    Restore(TrashEntry),
    Empty(Vec<TrashEntry>),
}

impl Work {
    fn title(&self) -> &'static str {
        match self {
            Self::Permissions(..) => "Changing permissions",
            Self::Extract(_) => "Extracting archive",
            Self::Compress(_) => "Creating ZIP archive",
            Self::Undo(_) => "Undoing file operation",
            Self::Restore(_) => "Restoring from Trash",
            Self::Empty(_) => "Emptying Trash",
        }
    }

    fn execute(
        &mut self,
        cancel: &CancelFlag,
        affected: &mut HashSet<PathBuf>,
        log: &mut Option<Undo>,
        trash_changed: &mut HashSet<PathBuf>,
    ) -> Result<(), FsError> {
        match self {
            Self::Permissions(entry, mode) => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FsError::Cancelled);
                }
                let changed = entry.apply(*mode)?;
                *log = Some(Undo::permission_change(changed, entry.mode()));
                affected.extend(entry.path.parent().map(Path::to_owned));
                Ok(())
            }
            Self::Extract(path) => {
                let out = file_explorer_fs::archive::extract_tracked(path, cancel)
                    .map_err(|error| archive_error("extract archive", path, error))?;
                affected.extend(out.path().parent().map(Path::to_owned));
                *log = Some(Undo::archive_output(out)?);
                Ok(())
            }
            Self::Compress(paths) => {
                let out = file_explorer_fs::archive::compress_tracked(paths, cancel).map_err(
                    |error| {
                        archive_error(
                            "create ZIP from",
                            paths.first().map_or(Path::new(""), PathBuf::as_path),
                            error,
                        )
                    },
                )?;
                affected.extend(out.path().parent().map(Path::to_owned));
                *log = Some(Undo::archive_output(out)?);
                Ok(())
            }
            Self::Undo(undo) => {
                affected.extend(undo.affected());
                undo.execute(cancel)
            }
            Self::Restore(entry) => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FsError::Cancelled);
                }
                affected.extend(entry.original().parent().map(Path::to_owned));
                entry.restore().map_err(|error| {
                    if matches!(error, FsError::TrashCleanup(_)) {
                        return error;
                    }
                    FsError::Trash(format!(
                        "Cannot restore {}. {error}",
                        entry.original().display()
                    ))
                })
            }
            Self::Empty(entries) => {
                file_explorer_fs::recovery::purge_entries_tracked(entries, cancel, |id| {
                    if !trash_changed.contains(id) {
                        trash_changed.insert(id.to_owned());
                    }
                })
            }
        }
    }
}

pub(super) struct Running {
    title: &'static str,
    cancellable: bool,
    cancel: Arc<CancelFlag>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl FileOpsQueue {
    pub(super) fn replace_undo(&mut self, record: Option<UndoRecord>) {
        self.undo = record;
        self.undo_revision += 1;
        self.undo_dismissed = false;
    }

    pub(crate) fn record_edit(
        &mut self,
        edit: Option<file_explorer_fs::recovery::EntryEdit>,
        cx: &mut Context<Self>,
    ) {
        self.replace_undo(edit.map(Undo::inline).map(UndoRecord::Files));
        cx.notify();
    }

    pub(crate) fn undo_transfer(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_busy() {
            return true;
        }
        if !matches!(self.undo, Some(UndoRecord::Files(_))) {
            return false;
        }
        let Some(UndoRecord::Files(undo)) = self.undo.take() else {
            return false;
        };
        self.work(Work::Undo(undo), cx);
        true
    }

    pub(crate) fn begin_batch(
        &mut self,
        cancel: Arc<CancelFlag>,
        undo: bool,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        if self.is_busy() {
            return None;
        }
        self.auxiliary = Some(Running {
            title: if undo {
                "Undoing batch rename"
            } else {
                "Renaming entries"
            },
            cancellable: true,
            cancel,
        });
        cx.notify();
        Some(self.undo_revision)
    }

    pub(crate) fn take_batch(
        &mut self,
        cancel: Arc<CancelFlag>,
        cx: &mut Context<Self>,
    ) -> Option<(u64, BatchUndo)> {
        if !matches!(self.undo, Some(UndoRecord::Batch(_))) {
            return None;
        }
        let revision = self.begin_batch(cancel, true, cx)?;
        let Some(UndoRecord::Batch(undo)) = self.undo.take() else {
            unreachable!("checked batch record")
        };
        Some((revision, undo))
    }

    pub(crate) fn finish_batch(
        &mut self,
        revision: u64,
        undo: Option<BatchUndo>,
        cx: &mut Context<Self>,
    ) {
        self.auxiliary = None;
        if self.undo_revision == revision
            && let Some(undo) = undo
        {
            self.replace_undo(Some(UndoRecord::Batch(undo)));
        }
        self.start_next(cx);
        cx.notify();
    }

    pub(crate) fn work(&mut self, work: Work, cx: &mut Context<Self>) {
        if self.is_busy() {
            self.issues
                .push("Wait for the current file operation to finish.".into());
            self.summary.failed += 1;
            cx.notify();
            return;
        }
        let cancel = Arc::new(CancelFlag::default());
        let title = work.title();
        let failure = match &work {
            Work::Permissions(entry, _) => format!("{title} failed for {}", entry.path.display()),
            _ => format!("{title} failed"),
        };
        let revision = self.undo_revision;
        self.auxiliary = Some(Running {
            title,
            cancellable: !matches!(work, Work::Restore(_)),
            cancel: cancel.clone(),
        });
        let (done, result) = futures::channel::oneshot::channel();
        // Keep ownership until thread creation succeeds. A failed launch
        // must leave the previous Undo available for another attempt.
        let (start, receive) = blocking::channel::<Work>();
        let drives = Drives::snapshot(cx);
        let launch = std::thread::Builder::new()
            .name("file-transfer".into())
            .spawn(move || {
                let Ok(mut work) = receive.recv() else {
                    return;
                };
                let mut affected = HashSet::new();
                let mut log = None;
                let mut trash_changed = HashSet::new();
                let checked = match &work {
                    Work::Compress(paths) => drives.check_all(paths.iter().map(PathBuf::as_path)),
                    Work::Extract(path) => drives.check(path),
                    Work::Permissions(entry, _) => drives.check(&entry.path),
                    Work::Restore(entry) => drives.check(entry.original()),
                    Work::Undo(undo) => {
                        drives.check_all(undo.affected().iter().map(PathBuf::as_path))
                    }
                    Work::Empty(_) => Ok(()),
                };
                let status = checked.map_err(FsError::from).and_then(|()| {
                    work.execute(&cancel, &mut affected, &mut log, &mut trash_changed)
                });
                if let Err(FsError::PublishedElsewhere(path)) = &status {
                    affected.extend(path.parent().map(Path::to_owned));
                }
                let _ = done.send((work, affected, status, log, trash_changed));
            });
        let failed = match launch {
            Err(error) => Some((work, error)),
            Ok(_) => start
                .send(work)
                .err()
                .map(|error| (error.0, std::io::Error::other("operation worker stopped"))),
        };
        if let Some((work, error)) = failed {
            self.auxiliary = None;
            if let Work::Undo(undo) = work {
                self.replace_undo(Some(UndoRecord::Files(undo)));
            }
            self.summary.failed += 1;
            self.issues.push(format!("Cannot start {title}. {error}"));
            self.show_details = true;
            cx.notify();
            return;
        }
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = result.await.map_err(std::io::Error::other);
            this.update(cx, |queue, cx| {
                queue.auxiliary = None;
                queue.task = None;
                let status = match result {
                    Ok((work, directories, status, log, trash_changed)) => {
                        if let Some(message)=log.as_ref().and_then(Undo::warning){queue.issues.push(message.to_owned());queue.show_details=true;}
                        if let Work::Undo(undo) = work {
                            if undo.available()
                                && queue.undo.is_none()
                                && queue.undo_revision == revision
                            {
                                queue.replace_undo(Some(UndoRecord::Files(undo)));
                            }
                        } else if matches!(work, Work::Empty(_)) {
                            if !trash_changed.is_empty() && queue.undo_revision == revision
                                && matches!(&queue.undo, Some(UndoRecord::Files(undo)) if undo.depends_on_trash(&trash_changed)) {
                                queue.replace_undo(None);
                            }
                        } else if queue.undo_revision == revision
                            && (status.is_ok()
                                || matches!(
                                    status,
                                    Err(FsError::TrashCleanup(_) | FsError::PublishedElsewhere(_))
                                ))
                        {
                            queue.replace_undo(log.filter(Undo::available).map(UndoRecord::Files));
                        }
                        cx.emit(Finished {
                            directories,
                            trashed: HashSet::new(),
                        });
                        status
                    }
                    Err(error) => Err(error.into()),
                };
                match status {
                    Ok(()) => queue.summary.completed += 1,
                    Err(FsError::Cancelled) => queue.summary.cancelled += 1,
                    Err(error @ FsError::PublishedElsewhere(_)) => {
                        queue.summary.completed += 1;
                        queue.issues.push(error.to_string());
                        queue.show_details = true;
                    }
                    Err(FsError::TrashCleanup(message)) => {
                        queue.summary.completed += 1;
                        queue.issues.push(message);
                        queue.show_details = true;
                    }
                    Err(error) => {
                        queue.summary.failed += 1;
                        queue.issues.push(format!("{failure}. {error}"));
                        queue.show_details = true;
                    }
                }
                queue.start_next(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub(super) fn work_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let job = self.auxiliary.as_ref().expect("active work has a strip");
        div()
            .flex()
            .flex_1()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .child(if self.close_requested && job.cancellable {
                        "Wait for the operation or cancel before closing"
                    } else {
                        job.title
                    }),
            )
            .when(job.cancellable, |row| {
                row.child(
                    Button::new("cancel-work")
                        .small()
                        .ghost()
                        .label("Cancel")
                        .track_focus(&self.focus)
                        .on_click(cx.listener(|queue, _, _, cx| {
                            if let Some(job) = &queue.auxiliary {
                                job.cancel.store(true, Ordering::Relaxed);
                            }
                            cx.notify();
                        })),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui_kit::test]
    fn a_completed_newer_edit_suppresses_a_late_batch_retry(cx: &mut gpui_kit::TestAppContext) {
        use file_explorer_core::batch_rename::{Plan, Row, Status};
        use file_explorer_fs::{archive::list_location, batch_rename::Snapshot};
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("a"), b"a").unwrap();
        let cancel = CancelFlag::default();
        let (mut entries, source) = list_location(root.path(), &cancel).unwrap();
        source.populate_with_report(&mut entries, &cancel).unwrap();
        let identities = entries
            .into_iter()
            .map(|entry| (entry.raw_name, entry.identity.unwrap()))
            .collect();
        let plan = Plan::from_preview(&[Row {
            old: "a".into(),
            new: Some("b".into()),
            status: Status::Renamed,
        }])
        .unwrap();
        let undo = Snapshot::capture(root.path(), &identities)
            .unwrap()
            .apply(&plan, &cancel)
            .unwrap();
        let (_, edit) = file_explorer_fs::recovery::EntryEdit::create_file(root.path()).unwrap();
        cx.update(|cx| {
            let clipboard = cx.new(|_| FileClipboard::default());
            let queue = cx.new(|cx| FileOpsQueue::new(clipboard, cx));
            queue.update(cx, |q, cx| {
                let revision = q.begin_batch(Arc::default(), false, cx).unwrap();
                assert!(q.is_busy());
                assert!(q.begin_batch(Arc::default(), false, cx).is_none());
                q.finish_batch(revision, Some(undo), cx);
                let (revision, batch) = q.take_batch(Arc::default(), cx).unwrap();
                assert!(q.is_busy());
                q.record_edit(edit, cx);
                assert!(matches!(q.undo.take(), Some(UndoRecord::Files(_))));
                q.finish_batch(revision, Some(batch), cx);
                assert!(!q.is_busy());
                assert!(q.undo.is_none());
            });
        });
    }

    #[test]
    fn adding_archive_context_preserves_cancellation() {
        for action in ["extract archive", "create ZIP from"] {
            let error = archive_error(
                action,
                Path::new("source"),
                std::io::Error::other("disk").into(),
            );
            assert_eq!(
                error.to_string(),
                format!("Could not {action} source: disk")
            );
        }
        assert!(matches!(
            archive_error(
                "extract archive",
                Path::new("input.zip"),
                FsError::Cancelled
            ),
            FsError::Cancelled
        ));
    }
}
