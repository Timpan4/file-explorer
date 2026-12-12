//! One-off mutations share the transfer queue's busy and close guards.
use super::*;
use file_explorer_fs::{FsError, recovery::TrashEntry};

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
    ) -> Result<(), FsError> {
        match self {
            Self::Permissions(entry, mode) => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FsError::Cancelled);
                }
                let changed = entry.apply(*mode).map_err(|error| {
                    std::io::Error::other(format!("{}: {error}", entry.path.display()))
                })?;
                *log = Some(Undo::permission_change(changed, entry.mode()));
                affected.extend(entry.path.parent().map(Path::to_owned));
                Ok(())
            }
            Self::Extract(path) => {
                let out = file_explorer_fs::archive::extract(path, cancel).map_err(|error| {
                    FsError::Archive {
                        path: path.clone(),
                        reason: error.into(),
                    }
                })?;
                *log = Some(Undo::archive_output(&out, cancel));
                affected.extend(out.parent().map(Path::to_owned));
                Ok(())
            }
            Self::Compress(paths) => {
                let out = file_explorer_fs::archive::compress(paths, cancel).map_err(|error| {
                    FsError::Archive {
                        path: paths.first().cloned().unwrap_or_default(),
                        reason: error.into(),
                    }
                })?;
                *log = Some(Undo::archive_output(&out, cancel));
                affected.extend(out.parent().map(Path::to_owned));
                Ok(())
            }
            Self::Undo(undo) => {
                affected.extend(undo.affected());
                undo.execute(cancel)
            }
            Self::Restore(entry) => {
                affected.extend(entry.original().parent().map(Path::to_owned));
                entry.restore().map_err(|error| {
                    FsError::Trash(format!(
                        "Cannot restore {}. {error}",
                        entry.original().display()
                    ))
                })
            }
            Self::Empty(entries) => {
                for entry in entries {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(FsError::Cancelled);
                    }
                    entry.purge().map_err(|error| {
                        FsError::Trash(format!(
                            "Cannot remove {} from Trash. {error}",
                            entry.original().display()
                        ))
                    })?;
                }
                Ok(())
            }
        }
    }
}

pub(super) struct Running {
    title: &'static str,
    cancel: Arc<CancelFlag>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl FileOpsQueue {
    pub(crate) fn record_edit(
        &mut self,
        edit: Option<file_explorer_fs::recovery::EntryEdit>,
        cx: &mut Context<Self>,
    ) {
        self.undo = edit.map(Undo::inline);
        cx.notify();
    }

    pub(crate) fn undo_transfer(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_busy() {
            return true;
        }
        let Some(undo) = self.undo.take() else {
            return false;
        };
        self.work(Work::Undo(undo), cx);
        true
    }

    pub(crate) fn forget_undo(&mut self, cx: &mut Context<Self>) {
        self.undo = None;
        cx.notify();
    }

    pub(crate) fn work(&mut self, mut work: Work, cx: &mut Context<Self>) {
        if self.is_busy() {
            self.issues
                .push("Wait for the current file operation to finish.".into());
            self.summary.failed += 1;
            cx.notify();
            return;
        }
        let cancel = Arc::new(CancelFlag::default());
        let title = work.title();
        self.auxiliary = Some(Running {
            title,
            cancel: cancel.clone(),
        });
        let (done, result) = futures::channel::oneshot::channel();
        let launch = std::thread::Builder::new()
            .name("file-transfer".into())
            .spawn(move || {
                let mut affected = HashSet::new();
                let mut log = None;
                let status = work.execute(&cancel, &mut affected, &mut log);
                let _ = done.send((work, affected, status, log));
            });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = match launch {
                Ok(_) => result.await.map_err(std::io::Error::other),
                Err(error) => Err(error),
            };
            this.update(cx, |queue, cx| {
                queue.auxiliary = None;
                queue.task = None;
                let status = match result {
                    Ok((work, directories, status, log)) => {
                        if let Work::Undo(undo) = work {
                            if undo.available() {
                                queue.undo = Some(undo);
                            }
                        } else if status.is_ok() || matches!(work, Work::Empty(_)) {
                            queue.undo = log.filter(Undo::available);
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
                    Err(error) => {
                        queue.summary.failed += 1;
                        queue.issues.push(format!("{title} failed. {error}"));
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
            .child(div().flex_1().child(if self.close_requested {
                "Wait for the operation or cancel before closing"
            } else {
                job.title
            }))
            .child(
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
    }
}
