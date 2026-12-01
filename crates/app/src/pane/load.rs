//! Background loading: the two-pass listing, applying results, and the folder watcher.

use super::{Counts, Listing, LiveRefresh, LoadState, Pane};
use file_explorer_core::{Entry, Selection, View};
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::{AppContext as _, Context, ScrollStrategy, Task};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

impl Pane {
    /// Reads the current folder in two passes: names first so rows paint
    /// immediately, then sizes and dates.
    pub(super) fn load(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.generation += 1;
        self.load = LoadState::Loading {
            since: Instant::now(),
        };

        let generation = self.generation;
        let cancel = self.cancel.clone();
        let dir = self.dir().to_path_buf();
        let previous = (self.listing.dir == dir).then(|| self.listing.entries.clone());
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
                    let mut entries = fs::list_directory(&dir, &cancel)?;
                    if let Some(previous) = previous {
                        Entry::carry_metadata(&previous, &mut entries);
                    }
                    let rows = view.project(&entries);
                    Ok::<_, FsError>((entries, (view, rows)))
                })
                .await
            };
            let (entries, projected) = match listing {
                Ok((entries, projected)) => (Arc::new(entries), projected),
                Err(FsError::Cancelled) => return,
                Err(error) => {
                    this.update(cx, |pane, cx| pane.fail_load(generation, &error, cx))
                        .ok();
                    return;
                }
            };
            let applied = this.update(cx, |pane, cx| {
                pane.apply_listing(
                    generation,
                    dir.clone(),
                    entries.clone(),
                    projected,
                    started,
                    cx,
                )
            });
            if !matches!(applied, Ok(true)) {
                return;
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
                    let metadata = fs::read_metadata(&dir, &entries, &cancel)?;
                    let mut entries = Vec::clone(&entries);
                    for (entry, metadata) in entries.iter_mut().zip(metadata) {
                        entry.metadata = metadata;
                    }
                    let projected = view.orders_by_metadata().then(|| {
                        let rows = view.project(&entries);
                        (view, rows)
                    });
                    Ok::<_, FsError>((Arc::new(entries), projected))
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
        generation: u64,
        dir: PathBuf,
        entries: Arc<Vec<Entry>>,
        projected: (View, Vec<u32>),
        started: Instant,
        cx: &mut Context<Self>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let same_folder = self.listing.dir == dir;
        self.selection = if same_folder {
            self.selection.remap(&self.listing.entries, &entries)
        } else {
            Selection::default()
        };
        if !same_folder || self.watcher.is_none() {
            self.watch(&dir, cx);
        }
        self.listing = Listing { dir, entries };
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
        self.apply_rows(projected);
        if !same_folder {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        // A background refresh must not yank the view back to the cursor.
        if !same_folder || selected_by_name {
            self.scroll_to_cursor();
        }
        self.load = LoadState::Ready {
            took: started.elapsed(),
        };
        self.changed(cx);
        true
    }

    fn apply_metadata(
        &mut self,
        generation: u64,
        entries: Arc<Vec<Entry>>,
        projected: Option<(View, Vec<u32>)>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        // Same entries in the same order, now with metadata, so selection indices hold.
        self.listing.entries = entries;
        match projected {
            Some(projected) => self.apply_rows(projected),
            // The sort changed to size or date while metadata loaded.
            None if self.view.orders_by_metadata() => self.reproject(),
            None => {}
        }
        self.finish_load(cx);
    }

    fn finish_load(&mut self, cx: &mut Context<Self>) {
        self.in_flight = false;
        if self.refresh_pending {
            self.load(cx);
        } else {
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
        let message = format!("Cannot open {}: {error}", self.dir().display());
        self.listing = Listing {
            dir: self.dir().to_path_buf(),
            entries: Arc::default(),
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
