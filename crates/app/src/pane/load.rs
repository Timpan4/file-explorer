//! Two-pass listing, background projection, and the folder watcher.

use super::{Counts, Listing, LiveRefresh, LoadState, Pane, ReprojectThreshold};
use file_explorer_core::{Entry, Selection, View};
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::{AppContext as _, Context, ScrollStrategy, Task};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

// In a debug projection timing with mixed names and extensions, type sorting
// took 14 ms at 500 entries and 20 ms at 1,000. Leave room in the 60 Hz frame.
const REPROJECT_THRESHOLD: usize = 500;

struct Projection {
    view: View,
    rows: Vec<u32>,
    counts: Counts,
}

impl Projection {
    fn new(view: View, entries: &[Entry]) -> Self {
        let rows = view.project(entries);
        let folders = entries.iter().filter(|e| e.kind.is_navigable()).count();
        let visible_folders = rows
            .iter()
            .filter(|&&row| entries[row as usize].kind.is_navigable())
            .count();
        let counts = Counts {
            folders,
            files: entries.len() - folders,
            visible_folders,
            visible_files: rows.len() - visible_folders,
            selected: 0,
        };
        Self { view, rows, counts }
    }
}

impl Pane {
    fn cancel_reprojection(&mut self) {
        self.reproject_generation += 1;
        self.reproject_task = None;
    }

    // Reveal selects and scrolls immediately using the resulting rows.
    pub(super) fn reproject(&mut self) {
        self.cancel_reprojection();
        self.set_projection(Projection::new(self.view.clone(), &self.listing.entries));
    }

    pub(super) fn request_reprojection(&mut self, scroll: bool, cx: &mut Context<Self>) {
        self.cancel_reprojection();
        if self.is_showing_previous_folder() {
            return;
        }
        let threshold = cx
            .try_global::<ReprojectThreshold>()
            .map_or(REPROJECT_THRESHOLD, |threshold| threshold.0);
        if self.listing.entries.len() < threshold {
            self.set_projection(Projection::new(self.view.clone(), &self.listing.entries));
            if scroll {
                self.scroll_to_cursor();
            }
            return;
        }

        self.spawn_reprojection(scroll, cx);
    }

    fn spawn_reprojection(&mut self, scroll: bool, cx: &mut Context<Self>) {
        let entries = self.listing.entries.clone();
        let metadata_revision = self.metadata_revision;
        let worker = self.reproject_worker.clone();
        let view = self.view.clone();
        let listing_generation = self.generation;
        let reproject_generation = self.reproject_generation;
        self.reproject_task = Some(cx.spawn(async move |this, cx| {
            let projected = cx
                .background_spawn(async move {
                    // Dropping a task cancels queued work. Let a projection already
                    // computing finish before starting the next one for this pane.
                    let _working = worker.lock().await;
                    Projection::new(view, &entries)
                })
                .await;
            this.update(cx, |pane, cx| {
                pane.apply_reprojection(
                    listing_generation,
                    reproject_generation,
                    metadata_revision,
                    projected,
                    scroll,
                    cx,
                );
            })
            .ok();
        }));
    }

    fn apply_reprojection(
        &mut self,
        listing_generation: u64,
        reproject_generation: u64,
        metadata_revision: u64,
        projected: Projection,
        scroll: bool,
        cx: &mut Context<Self>,
    ) {
        if listing_generation != self.generation
            || reproject_generation != self.reproject_generation
            || projected.view != self.view
        {
            return;
        }
        self.reproject_task = None;
        // Metadata can land during a sort. Folder size batches, on the other
        // hand, deliberately wait until their pass finishes to change the order.
        if self.view.orders_by_metadata() && metadata_revision != self.metadata_revision {
            self.spawn_reprojection(scroll, cx);
            return;
        }
        self.set_projection(projected);
        if scroll {
            self.scroll_to_cursor();
        }
        self.changed(cx);
    }

    fn set_projection(&mut self, projected: Projection) {
        self.rows = projected.rows;
        self.counts = projected.counts;
        if self.selection != Selection::default() && self.rows.len() != self.listing.entries.len() {
            self.selection.retain_visible(&self.rows);
        }
    }

    /// Reads the current folder in two passes: names first so rows paint
    /// immediately, then sizes and dates.
    pub(super) fn load(&mut self, cx: &mut Context<Self>) {
        self.cancel_reprojection();
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.generation += 1;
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
        let previous = (self.listing.dir == dir)
            .then(|| (self.listing.entries.clone(), self.listing.archive.clone()));
        let view = self.view.clone();
        self.in_flight = true;
        self.refresh_pending = false;
        self.changed(cx);

        // Sorting a large folder takes tens of milliseconds, so rows are projected
        // here with the listing and with the metadata, never on the UI thread.
        self._load_task = Some(cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let listing = {
                let (dir, cancel) = (dir.clone(), cancel.clone());
                cx.background_spawn(async move {
                    let (mut entries, source) = fs::archive::list_location(&dir, &cancel)?;
                    // A path that switched between a folder and an archive holds
                    // different entries, and archive folders have no recursive sizes.
                    if let Some((previous, archive)) = previous
                        && archive.as_deref() == source.archive_path()
                    {
                        Entry::carry_metadata(&previous, &mut entries);
                        if archive.is_none() {
                            Entry::carry_dir_sizes(&previous, &mut entries);
                        }
                    }
                    let projected = Projection::new(view, &entries);
                    Ok::<_, FsError>((Arc::<[Entry]>::from(entries), projected, source))
                })
                .await
            };
            let (entries, mut projected, source) = match listing {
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
                    pane.apply_listing(
                        Listing {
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
            let enriched = cx
                .background_spawn(async move {
                    let mut entries = entries.to_vec();
                    source.populate_metadata(&mut entries, &cancel)?;
                    let projected = view
                        .orders_by_metadata()
                        .then(|| Projection::new(view, &entries));
                    Ok::<_, FsError>((entries.into(), projected))
                })
                .await;
            if let Ok((entries, projected)) = enriched {
                this.update(cx, |pane, cx| {
                    pane.apply_metadata(generation, entries, projected, cx)
                })
                .ok();
            }
        }));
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
        } else if !same_folder || self.watcher.is_none() {
            self.watch(&listing.dir, cx);
        }
        self.listing = listing;
        let selected_by_name = self
            .select_after_load
            .take()
            .is_some_and(|name| self.selection.select_name(&self.listing.entries, &name));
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
        if !same_folder {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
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

    fn apply_metadata(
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
        if self.refresh_pending {
            self.load(cx);
        } else {
            self.start_folder_sizes(cx);
            self.changed(cx);
        }
    }

    /// Replaces the watcher with one for `dir`. Change signals coalesce: the watcher
    /// thread sends one wake-up and stays quiet until this side re-arms it, so an
    /// event storm (an archive extracting) costs one refresh per completed load.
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
        let task = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let watcher = cx
                .background_spawn(async move { fs::watch_directory(&watched, on_change) })
                .await;
            let Ok(_watcher) = watcher else {
                // Unwatched; the next refresh of this folder tries again.
                this.update(cx, |pane, _| pane.watcher = None).ok();
                return;
            };
            while receiver.next().await.is_some() {
                armed.store(true, Ordering::Release);
                let alive = this.update(cx, |pane, cx| pane.on_disk_change(cx));
                if alive.is_err() {
                    break;
                }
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

    fn fail_load(&mut self, generation: u64, error: &FsError, cx: &mut Context<Self>) {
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
        self.listing = Listing {
            dir: self.dir().to_path_buf(),
            entries: Arc::default(),
            archive,
            resolved: true,
        };
        self.rows.clear();
        self.counts = Counts::default();
        self.selection.clear();
        self.watcher = None;
        self.load = LoadState::Failed(message);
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
    use file_explorer_core::SortField;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn stale_reprojections_cannot_publish_rows(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), b"").unwrap();
        let pane = cx.update(|cx| {
            cx.set_global(LiveRefresh(false));
            cx.new(|cx| Pane::new(dir.path().to_path_buf(), cx))
        });
        cx.run_until_parked();

        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                let revision = pane.revision();
                let counts = pane.counts();
                assert_eq!(pane.rows(), [0]);

                for (listing_generation, reproject_generation, view, stale) in [
                    (
                        pane.generation - 1,
                        pane.reproject_generation,
                        pane.view.clone(),
                        "listing generation",
                    ),
                    (
                        pane.generation,
                        pane.reproject_generation - 1,
                        pane.view.clone(),
                        "reprojection generation",
                    ),
                    (
                        pane.generation,
                        pane.reproject_generation,
                        View {
                            filter: "absent".into(),
                            ..pane.view.clone()
                        },
                        "view",
                    ),
                ] {
                    pane.apply_reprojection(
                        listing_generation,
                        reproject_generation,
                        pane.metadata_revision,
                        Projection {
                            view,
                            rows: Vec::new(),
                            counts: Counts::default(),
                        },
                        false,
                        cx,
                    );
                    assert_eq!(pane.rows(), [0], "stale {stale} replaced rows");
                    assert_eq!(pane.counts(), counts, "stale {stale} replaced counts");
                    assert_eq!(
                        pane.revision(),
                        revision,
                        "stale {stale} notified observers"
                    );
                }
            });
        });
    }

    #[gpui_kit::test]
    fn pending_size_sort_uses_the_new_metadata_snapshot(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), b"1").unwrap();
        std::fs::write(dir.path().join("b"), b"12").unwrap();
        let pane = cx.update(|cx| {
            cx.set_global(LiveRefresh(false));
            cx.set_global(ReprojectThreshold(1));
            cx.new(|cx| Pane::new(dir.path().to_path_buf(), cx))
        });
        cx.run_until_parked();

        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                pane.sort_by(SortField::Size, cx);
                let mut entries = pane.entries().to_vec();
                for entry in &mut entries {
                    let metadata = entry.metadata.as_mut().unwrap();
                    metadata.size = 3 - metadata.size;
                }
                pane.apply_metadata(pane.generation, entries.into(), None, cx);
            });
        });
        cx.run_until_parked();

        cx.update(|cx| {
            let pane = pane.read(cx);
            let names: Vec<_> = pane
                .rows()
                .iter()
                .map(|&row| pane.entries()[row as usize].name.as_str())
                .collect();
            assert_eq!(names, ["b", "a"]);
        });
    }
}
