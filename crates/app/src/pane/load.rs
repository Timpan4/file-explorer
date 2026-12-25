//! Two-pass listing and live refresh. Only the complete listing commits reveals.
use super::{Counts, Listing, LiveRefresh, LoadState, Pane, projection::Projection};
use file_explorer_core::{Entry, Selection};
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::{AppContext as _, Context, ScrollStrategy, Task};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Watcher refreshes are at least this far apart. The first change is not delayed.
const MIN_REFRESH_PAUSE: Duration = Duration::from_millis(250);
const MAX_REFRESH_PAUSE: Duration = Duration::from_secs(5);
/// Folders that are slow to read wait longer, so refreshes use at most a fifth of the time.
const REFRESH_PAUSE_FACTOR: u32 = 4;

impl Pane {
    /// Reads the current folder in two passes: names first so rows paint
    /// immediately, then sizes and dates.
    pub(super) fn load(&mut self, cx: &mut Context<Self>) {
        self.cancel_reprojection();
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.generation += 1;
        self.member_task = None;
        // The size pass keeps its handle until the walker exits, so repeated
        // refreshes coalesce into one restart on the newest listing.
        self.cancel_folder_sizes();
        self.load = LoadState::Loading {
            since: Instant::now(),
        };
        if self.is_inside_archive() {
            self.watcher = None;
        }

        let generation = self.generation;
        let cancel = self.cancel.clone();
        let dir = self.dir().to_path_buf();
        let previous = (self.listing.resolved && self.listing.dir == dir && !self.provisional)
            .then(|| (self.listing.entries.clone(), self.listing.archive.clone()));
        let view = self.view.clone();
        self.in_flight = true;
        self.load_started = Instant::now();
        self.refresh_pending = false;
        if self.offline {
            self.disconnect(cx);
            return;
        }
        let restoring = self.restoring;
        let mounted = self.mount.is_some();
        let drives = crate::devices::Drives::snapshot(cx);
        let isolate = self.isolate_reads(cx);
        self.changed(cx);

        // Sorting a large folder takes tens of milliseconds, so rows are projected
        // here with the listing and with the metadata, never on the UI thread.
        self._load_task = Some(cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let (send, receive) = futures::channel::oneshot::channel();
            let listing = {
                let (dir, cancel) = (dir.clone(), cancel.clone());
                let drives = drives.clone();
                cx.background_spawn(super::read_location(isolate, move || {
                    drives.check(&dir)?;
                    let dir = if restoring {
                        fs::archive::restored_folder(&dir, mounted, &cancel)?
                    } else {
                        dir
                    };
                    let preview = |batch: &[Entry]| {
                        if previous.is_none() && !cancel.load(Ordering::Relaxed) {
                            let projected = Projection::new(view.clone(), batch);
                            let _ =
                                send.send((dir.clone(), Arc::<[Entry]>::from(batch), projected));
                        }
                    };
                    let (mut entries, source) =
                        fs::archive::list_location_with_preview(&dir, &cancel, preview)?;
                    // A path that switched between a folder and an archive holds
                    // different entries, and archive folders have no recursive sizes.
                    if let Some((previous, archive)) = previous
                        && archive.as_deref() == source.archive_path()
                    {
                        Entry::carry_metadata(&previous, &mut entries);
                        if archive.is_none() && view.show_folder_sizes {
                            fs::carry_verified_sizes(&dir, &previous, &mut entries, &cancel)?;
                        }
                    }
                    drives.check(&dir)?;
                    let projected = Projection::new(view, &entries);
                    Ok::<_, FsError>((dir, Arc::<[Entry]>::from(entries), projected, source))
                }))
            };
            if let Ok((path, entries, projected)) = receive.await {
                let _ = this.update(cx, |pane, cx| {
                    if pane.generation == generation {
                        pane.restored_path(&path, cx);
                    }
                    pane.apply_preview(generation, entries, projected, cx)
                });
            }
            let (dir, entries, mut projected, source) = match listing.await {
                Ok(result) => result,
                Err(FsError::Cancelled) => return,
                Err(error) => {
                    this.update(cx, |pane, cx| pane.fail_load(generation, &error, cx))
                        .ok();
                    return;
                }
            };
            // Until the latest view has rows, keep the old entries and rows together.
            loop {
                let applied = this.update(cx, |pane, cx| {
                    if generation != pane.generation {
                        return ControlFlow::Break(false);
                    }
                    if projected.view != pane.view {
                        return ControlFlow::Continue(pane.view.clone());
                    }
                    pane.restored_path(&dir, cx);
                    pane.apply_listing(
                        Listing {
                            directory_id: None,
                            dir: dir.clone(),
                            entries: entries.clone(),
                            archive: source.archive_path().map(Path::to_path_buf),
                            resolved: true,
                        },
                        projected,
                        started,
                        cx,
                    );
                    ControlFlow::Break(true)
                });
                match applied {
                    Ok(ControlFlow::Break(true)) => break,
                    Ok(ControlFlow::Continue(view)) => {
                        let entries = entries.clone();
                        projected = cx
                            .background_spawn(async move { Projection::new(view, &entries) })
                            .await;
                    }
                    _ => return,
                }
            }
            let pending_rename = this
                .update(cx, |pane, _| pane.rename_after_load.take())
                .ok()
                .flatten();
            if let Some((name, window)) = pending_rename {
                window
                    .update(cx, |_, window, cx| {
                        this.update(cx, |pane, cx| pane.begin_rename(name, window, cx))
                    })
                    .ok();
            }
            let Ok(view) = this.update(cx, |pane, _| pane.view.clone()) else {
                return;
            };
            let metadata_path = dir.clone();
            let enriched = cx
                .background_spawn(super::read_location(isolate, move || {
                    drives.check(&metadata_path)?;
                    let mut entries = entries.to_vec();
                    let warning = source.populate_with_report(&mut entries, &cancel)?;
                    let projected = view
                        .orders_by_metadata()
                        .then(|| Projection::new(view, &entries));
                    Ok::<_, FsError>((entries.into(), projected, warning, source.directory_id()))
                }))
                .await;
            let _ = this.update(cx, |pane, cx| {
                if generation != pane.generation {
                    return;
                }
                match enriched {
                    Ok((entries, projected, warning, directory_id)) => {
                        pane.listing.directory_id = directory_id;
                        pane.details_warning = warning;
                        pane.apply_metadata(generation, entries, projected, cx)
                    }
                    Err(FsError::Cancelled) => {}
                    Err(error) => {
                        pane.details_warning = Some(format!(
                            "Cannot read details for {}. {error}",
                            dir.display()
                        ));
                        pane.finish_load(cx);
                    }
                }
            });
        }));
    }

    fn apply_preview(
        &mut self,
        generation: u64,
        entries: Arc<[Entry]>,
        projected: Projection,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation || self.view != projected.view || !self.in_flight {
            return;
        }
        self.cancel_reprojection();
        self.stale = false;
        self.provisional = true;
        let switched = self.listing.dir != self.dir();
        self.details_warning = None;
        self.size_warning = None;
        self.git_status.clear();
        self.selection.clear();
        self.listing = Listing {
            directory_id: None,
            dir: self.dir().to_owned(),
            entries,
            archive: None,
            resolved: true,
        };
        self.set_projection(projected);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        if switched {
            cx.emit(super::PaneEvent::FolderShown);
        }
        self.changed(cx);
    }

    fn apply_listing(
        &mut self,
        listing: Listing,
        projected: Projection,
        started: Instant,
        cx: &mut Context<Self>,
    ) {
        self.cancel_reprojection();
        let same_folder = self.listing.dir == listing.dir;
        let first = !same_folder
            || !self.listing.resolved
            || self.provisional
            || (self.stale && self.rows.is_empty());
        self.stale = false;
        self.provisional = false;
        self.details_warning = None;
        self.size_warning = None;
        if let Some((name, revision)) = self.pending_reveal.take()
            && revision == self.selection_revision
        {
            self.select_after_load = Some(name);
        }
        let batch_selection = self
            .batch_selection
            .take()
            .filter(|_| self.batch_selection_revision == self.selection_revision);
        self.selection = if same_folder {
            batch_selection.as_ref().map_or_else(
                || {
                    self.selection
                        .remap(&self.listing.entries, &listing.entries)
                },
                |batch| batch.remap(&listing.entries),
            )
        } else {
            Selection::default()
        };
        if listing.archive.is_some() {
            self.watcher = None;
        } else if self
            .watcher
            .as_ref()
            .is_none_or(|watch| watch.dir != listing.dir)
        {
            self.watch(&listing.dir, cx);
        }
        self.listing = listing;
        if !same_folder {
            cx.emit(super::PaneEvent::FolderShown);
        }
        self.load_git(cx);
        let single = self.select_after_load.take();
        let selected_by_name = if let Some((names, revision)) = self.reveal_after_load.take() {
            revision == self.selection_revision
                && self.selection.select_names(&self.listing.entries, &names)
        } else {
            single.is_some_and(|name| self.selection.select_name(&self.listing.entries, &name))
        };
        if let Some(rename) = &self.rename
            && !rename.committing
            && !self
                .listing
                .entries
                .iter()
                .any(|e| e.raw_name == rename.raw_name)
        {
            // The entry vanished underneath the editor.
            self.abandon_rename(cx);
        }
        self.set_projection(projected);
        if first || self.view.filter.is_empty() {
            self.first_visible = self.first_visible.min(self.rows.len().saturating_sub(1));
        }
        if first {
            self.restore_viewport(&self.scroll, 1);
        }
        // A background refresh must not yank the view back to the cursor.
        if !same_folder || selected_by_name || batch_selection.is_some() {
            self.scroll_to_cursor();
        }
        self.load = LoadState::Ready {
            took: started.elapsed(),
        };
        self.changed(cx);
    }

    pub(crate) fn sync_git(&mut self, cx: &mut Context<Self>) {
        if self.has_complete_listing()
            && self.git_enabled != crate::preferences::current(cx).is_some_and(|p| p.git)
        {
            self.load_git(cx);
            cx.notify();
        }
    }

    fn load_git(&mut self, cx: &mut Context<Self>) {
        self._git = None;
        self.git_status.clear();
        self.git_enabled = crate::preferences::current(cx).is_some_and(|p| p.git);
        if self.listing.archive.is_some() || !self.git_enabled {
            return;
        }
        let dir = self.listing.dir.clone();
        let generation = self.generation;
        let cancel = self.cancel.clone();
        let slots = cx.default_global::<super::mount::GitSlots>().clone();
        let work = cx.background_spawn(super::mount::read_git(
            slots,
            self.isolate_reads(cx),
            move || file_explorer_fs::git::changes(&dir, &cancel),
        ));
        self._git = Some(cx.spawn(async move |this, cx| {
            let Ok(changes) = work.await else { return };
            this.update(cx, |this, cx| {
                if this.generation == generation && this.git_enabled && !changes.is_empty() {
                    this.git_status = changes;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    pub(super) fn apply_metadata(
        &mut self,
        generation: u64,
        entries: Arc<[Entry]>,
        projected: Option<Projection>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        // Same entries in the same order, now with metadata, so selection indices hold.
        self.listing.entries = entries;
        self.metadata_revision += 1;
        if self.view.orders_by_metadata() && self.reproject_task.is_none() {
            match projected {
                Some(projected) if projected.view == self.view => self.set_projection(projected),
                // The view changed while metadata loaded.
                _ => self.request_reprojection(false, cx),
            }
        }
        self.finish_load(cx);
    }

    fn finish_load(&mut self, cx: &mut Context<Self>) {
        self.in_flight = false;
        self.load_cost = self.load_started.elapsed();
        if self.refresh_pending {
            self.load(cx);
        } else {
            self.start_folder_sizes(cx);
            self.changed(cx);
        }
    }

    /// Replaces the watcher with one for `dir`. Change signals coalesce: the watcher
    /// thread sends one wake-up and stays quiet until this side re-arms it, so an
    /// event storm (an archive extracting) costs one refresh per completed load. A pause
    /// after each refresh keeps a file that grows for minutes (a download) from
    /// reloading the folder back to back.
    ///
    /// Registering the watch blocks for longer in larger folders, so it runs on the
    /// background executor; the watcher then lives in this task.
    fn watch(&mut self, dir: &Path, cx: &mut Context<Self>) {
        self.watcher = None;
        if cx.try_global::<LiveRefresh>().is_some_and(|live| !live.0) {
            return;
        }
        let (sender, mut receiver) = futures::channel::mpsc::unbounded::<()>();
        let armed = Arc::new(AtomicBool::new(true));
        let on_change = {
            let armed = armed.clone();
            move || {
                if armed.swap(false, Ordering::AcqRel) {
                    sender.unbounded_send(()).ok();
                }
            }
        };
        let watched = dir.to_path_buf();
        let isolate = self.isolate_reads(cx);
        let task = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let watcher = cx
                .background_spawn(super::read_location(isolate, move || {
                    fs::watch_directory(&watched, on_change)
                }))
                .await;
            let Ok(_watcher) = watcher else {
                // Unwatched; the next refresh of this folder tries again.
                this.update(cx, |pane, _| pane.watcher = None).ok();
                return;
            };
            while receiver.next().await.is_some() {
                armed.store(true, Ordering::Release);
                let pause = this.update(cx, |pane, cx| {
                    pane.on_disk_change(cx);
                    (pane.load_cost * REFRESH_PAUSE_FACTOR)
                        .clamp(MIN_REFRESH_PAUSE, MAX_REFRESH_PAUSE)
                });
                let Ok(pause) = pause else { break };
                // A change during the pause stays queued, so the last one is never lost.
                cx.background_executor().timer(pause).await;
            }
        });
        self.watcher = Some(Watch {
            dir: dir.to_path_buf(),
            _task: task,
        });
    }

    fn on_disk_change(&mut self, cx: &mut Context<Self>) {
        let watching_current = self
            .watcher
            .as_ref()
            .is_some_and(|watch| watch.dir == self.dir());
        if !watching_current {
            return;
        }
        if self.in_flight {
            self.refresh_pending = true;
        } else {
            self.load(cx);
        }
    }

    pub(super) fn fail_load(&mut self, generation: u64, error: &FsError, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        self.cancel_reprojection();
        self.cancel_folder_sizes();
        let (message, archive) = match error {
            FsError::Archive { path, .. } => (error.to_string(), Some(path.clone())),
            _ => (
                format!("Cannot open {}: {error}", self.dir().display()),
                None,
            ),
        };
        let keep = self.listing.resolved && !self.provisional && self.listing.dir == self.dir();
        if !keep {
            self.listing = Listing {
                directory_id: None,
                dir: self.dir().to_owned(),
                entries: Arc::default(),
                archive,
                resolved: false,
            };
            self.rows.clear();
            self.counts = Counts::default();
            self.selection.clear();
            self.git_status.clear();
        }
        self.stale = true;
        self.provisional = false;
        self.details_warning = None;
        self.size_warning = None;
        self.watcher = None;
        self.load = LoadState::Failed(format!("{message}. Retry with F5"));
        self.refresh_pending = false;
        self.finish_load(cx);
    }
}

pub(super) struct Watch {
    dir: PathBuf,
    /// Owns the `DirWatcher` once registered; dropping it stops watching.
    _task: Task<()>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn constant_changes_refresh_at_a_bounded_rate_and_the_last_one_shows(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let pane = cx.update(|cx| {
            cx.set_global(LiveRefresh(true));
            cx.new(|cx| Pane::new(root.path().into(), cx))
        });
        // The watcher reports from its own thread, so changes arrive in real time.
        let settle = |cx: &mut gpui_kit::TestAppContext| {
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(5));
                cx.run_until_parked();
            }
            cx.update(|cx| pane.read(cx).entries().len())
        };
        settle(cx);
        std::fs::write(root.path().join("first"), b"").unwrap();
        assert_eq!(settle(cx), 1, "a single change is not delayed");
        std::fs::write(root.path().join("second"), b"").unwrap();
        assert_eq!(settle(cx), 1, "the next refresh waits for the pause");
        cx.executor().advance_clock(MAX_REFRESH_PAUSE);
        assert_eq!(settle(cx), 2, "the change made during the pause shows");
    }

    #[gpui_kit::test]
    fn iteration_failure_discards_the_incomplete_preview(cx: &mut gpui_kit::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("complete"), b"").unwrap();
        let pane = cx.update(|cx| {
            cx.set_global(LiveRefresh(false));
            cx.new(|cx| Pane::new_deferred(root.path().into(), cx))
        });
        pane.update(cx, |pane, cx| {
            pane.in_flight = true;
            let entries: Arc<[Entry]> =
                vec![Entry::new("partial", file_explorer_core::EntryKind::File); 256].into();
            let projected = Projection::new(pane.view.clone(), &entries);
            pane.apply_preview(0, entries, projected, cx);
            assert!(pane.is_provisional());
            assert_eq!(pane.rows().len(), 256);
            pane.select_all(cx);
            assert!(pane.selection().is_empty());
            pane.click_row(0, false, false, cx);
            assert!(pane.selected_paths().is_empty());
            assert!(pane.active_target_path().is_none());
            assert!(pane.archive_action_error("Trash", pane.dir()).is_some());
            pane.fail_load(0, &std::io::Error::other("enumeration failed").into(), cx);
            assert!(!pane.listing.resolved);
            assert!(pane.rows().is_empty());
            assert!(pane.warning().unwrap().contains("enumeration failed"));
            pane.refresh(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(pane.read(cx).has_complete_listing());
            assert_eq!(pane.read(cx).entries()[0].raw_name, "complete");
        });
    }
}
