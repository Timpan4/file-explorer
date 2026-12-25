use super::{LoadState, Pane};
use file_explorer_core::{DirSize, Entry, EntryKind, SortField};
use file_explorer_fs::{CancelFlag, FsError, dir_size};
use futures::{
    FutureExt as _, StreamExt as _,
    channel::mpsc,
    future::{self, FusedFuture as _},
};
use gpui_kit::{AppContext as _, Context, Task};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Bounds the disk load and how many threads a stalled drive can hold.
const MAX_WALK_THREADS: usize = 8;
const BATCH_INTERVAL: Duration = Duration::from_millis(100);
type FolderSize = (usize, DirSize);

pub(super) struct SizePass {
    cancel: Arc<CancelFlag>,
    _task: Task<()>,
}

impl Drop for SizePass {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Pane {
    pub(crate) fn show_folder_sizes(&self) -> bool {
        self.view.show_folder_sizes
    }

    pub(crate) fn set_show_folder_sizes(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_folder_sizes() == show {
            return;
        }
        self.view.show_folder_sizes = show;
        self.size_warning = None;
        if show {
            self.start_folder_sizes(cx);
        } else {
            self.cancel_folder_sizes();
        }
        if self.sort().field == SortField::Size {
            self.request_reprojection(false, cx);
        }
        self.changed(cx);
    }

    pub(super) fn cancel_folder_sizes(&self) {
        if let Some(pass) = &self.size_pass {
            pass.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn start_folder_sizes(&mut self, cx: &mut Context<Self>) {
        if !self.show_folder_sizes()
            || self.is_inside_archive()
            || self.in_flight
            || self.size_pass.is_some()
            || self.counts.folders == 0
            || !matches!(self.load, LoadState::Ready { .. })
        {
            return;
        }
        let generation = self.generation;
        let dir = self.listing.dir.clone();
        let entries = self.listing.entries.clone();
        let cancel = Arc::new(CancelFlag::default());
        let worker_cancel = cancel.clone();
        let (sender, mut receiver) = mpsc::unbounded();
        let isolate = self.isolate_reads(cx);
        let task = cx.spawn(async move |this, cx| {
            let mut worker = cx
                .background_spawn(async move {
                    super::read_location(isolate, move || {
                        walk_folders(&dir, &entries, &worker_cancel, sender, dir_size);
                        Ok(())
                    })
                    .await
                })
                .fuse();
            let mut failure = None;
            while let Some(first) = receiver.next().await {
                let mut batch = vec![first];
                while let Ok(more) = receiver.try_recv() {
                    batch.push(more);
                }
                if this
                    .update(cx, |pane, cx| {
                        pane.apply_folder_sizes(generation, batch, cx)
                    })
                    .is_err()
                {
                    return;
                }
                // Publish the first result immediately, then give nearby completions
                // time to accumulate. When the walk ends, flush without the delay.
                if !worker.is_terminated() {
                    let timer = cx.background_executor().timer(BATCH_INTERVAL);
                    if let future::Either::Left((result, _)) =
                        future::select(&mut worker, timer).await
                    {
                        failure = result.err();
                    }
                }
            }
            if !worker.is_terminated() {
                failure = worker.await.err();
            }
            this.update(cx, |pane, cx| {
                pane.finish_folder_sizes(generation, failure, cx)
            })
            .ok();
        });
        self.size_pass = Some(SizePass {
            cancel,
            _task: task,
        });
    }

    fn apply_folder_sizes(
        &mut self,
        generation: u64,
        batch: Vec<FolderSize>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation
            || self
                .size_pass
                .as_ref()
                .is_none_or(|pass| pass.cancel.load(Ordering::Relaxed))
        {
            return;
        }
        let entries = Arc::make_mut(&mut self.listing.entries);
        for (index, size) in batch {
            entries[index].dir_size = Some(size);
        }
        // Only the size cells change. Keeping the revision stops the inspector
        // and cursor follower from treating each batch as a new listing.
        cx.notify();
    }

    fn finish_folder_sizes(
        &mut self,
        generation: u64,
        failure: Option<FsError>,
        cx: &mut Context<Self>,
    ) {
        let Some(pass) = self.size_pass.take() else {
            return;
        };
        // A refresh cancels the walk but keeps this handle, so watcher events do
        // not stack walks. Once it exits, restart on the latest finished load.
        if generation != self.generation || pass.cancel.load(Ordering::Relaxed) {
            self.start_folder_sizes(cx);
            return;
        }
        let failed = failure.is_some();
        if let Some(error) = failure {
            for entry in Arc::make_mut(&mut self.listing.entries) {
                if entry.kind == EntryKind::Directory {
                    entry
                        .dir_size
                        .get_or_insert(DirSize {
                            bytes: 0,
                            partial: true,
                        })
                        .partial = true;
                }
            }
            self.size_warning = Some(format!(
                "Cannot calculate folder sizes for {}. {error}",
                self.dir().display()
            ));
        }
        let sorted = self.sort().field == SortField::Size;
        if sorted {
            self.request_reprojection(false, cx);
        }
        if failed || sorted {
            self.changed(cx);
        }
    }
}

/// Walks the subfolders on several threads and sends each size as it is known.
fn walk_folders(
    dir: &Path,
    entries: &[Entry],
    cancel: &CancelFlag,
    sender: mpsc::UnboundedSender<FolderSize>,
    walk: impl Fn(&Path, &CancelFlag) -> Result<DirSize, FsError> + Sync,
) {
    let folders: Vec<usize> = (0..entries.len())
        .filter(|&index| entries[index].kind == EntryKind::Directory)
        .collect();
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(MAX_WALK_THREADS)
        .min(folders.len());
    let next = AtomicUsize::new(0);
    let (finished, sizes) = std::sync::mpsc::channel();
    let work = |finished: std::sync::mpsc::Sender<FolderSize>| {
        while let Some(&index) = folders.get(next.fetch_add(1, Ordering::Relaxed)) {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let size = match walk(&dir.join(&entries[index].raw_name), cancel) {
                Ok(size) => size,
                Err(FsError::Cancelled) => return,
                Err(_) => DirSize {
                    bytes: 0,
                    partial: true,
                },
            };
            if finished.send((index, size)).is_err() {
                return;
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let finished = finished.clone();
            scope.spawn(|| work(finished));
        }
        drop(finished);
        // Only this thread wakes the pane, because GPUI tasks expect one of its workers.
        for size in sizes {
            if sender.unbounded_send(size).is_err() {
                cancel.store(true, Ordering::Relaxed);
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::LiveRefresh;
    use gpui_kit::TestAppContext;
    use std::sync::Mutex;

    #[test]
    fn publishes_a_finished_size_while_another_walk_runs() {
        let (sender, mut receiver) = mpsc::unbounded();
        let short = DirSize {
            bytes: 42,
            partial: false,
        };
        let entries = [
            Entry::new("first", EntryKind::Directory),
            Entry::new("second", EntryKind::Directory),
        ];
        let cancel = CancelFlag::default();
        let received = Mutex::new(&mut receiver);
        walk_folders(Path::new(""), &entries, &cancel, sender, |path, _| {
            if path == Path::new("second") {
                let first = futures::executor::block_on(received.lock().unwrap().next());
                assert_eq!(first, Some((0, short)));
            }
            Ok(short)
        });
        assert_eq!(receiver.try_recv().ok(), Some((1, short)));
    }

    #[gpui_kit::test]
    fn leaving_a_folder_detaches_a_stalled_walk(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let other = root.path().join("local");
        std::fs::create_dir_all(other.join("folder")).unwrap();
        std::fs::write(other.join("folder/file"), b"local").unwrap();
        let pane = cx.update(|cx| {
            cx.set_global(LiveRefresh(false));
            cx.new(|cx| Pane::new(root.path().to_path_buf(), cx))
        });
        cx.run_until_parked();
        pane.update(cx, |pane, cx| {
            pane.view.show_folder_sizes = true;
            let cancel = Arc::new(CancelFlag::default());
            pane.size_pass = Some(SizePass {
                cancel: cancel.clone(),
                _task: cx.spawn(async |_, _| futures::future::pending().await),
            });
            pane.navigate(other, cx);
            assert!(cancel.load(Ordering::Relaxed));
            assert!(pane.size_pass.is_none());
        });
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(pane.read(cx).entries()[0].dir_size.unwrap().bytes, 5));
    }

    #[gpui_kit::test]
    fn size_sort_reprojects_after_a_failed_walk(cx: &mut TestAppContext) {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("folder")).unwrap();
        let pane = cx.update(|cx| {
            cx.set_global(LiveRefresh(false));
            cx.new(|cx| Pane::new(home.path().to_owned(), cx))
        });
        cx.run_until_parked();
        pane.update(cx, |pane, cx| {
            pane.view.show_folder_sizes = true;
            pane.view.sort.field = SortField::Size;
            let before = pane.reproject_generation;
            pane.size_pass = Some(SizePass {
                cancel: Arc::default(),
                _task: cx.spawn(async |_, _| futures::future::pending().await),
            });
            pane.finish_folder_sizes(
                pane.generation,
                Some(FsError::InvalidName("read failed")),
                cx,
            );
            assert!(pane.entries()[0].dir_size.unwrap().partial);
            assert!(pane.reproject_generation > before);
        });
    }

    #[gpui_kit::test]
    fn refreshes_coalesce_behind_a_running_walk(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("file"), b"12").unwrap();
        let pane = cx.update(|cx| {
            cx.set_global(LiveRefresh(false));
            cx.new(|cx| Pane::new(root.path().to_path_buf(), cx))
        });
        cx.run_until_parked();

        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                pane.set_show_folder_sizes(true, cx);
                let generation = pane.generation;
                let worker = pane.size_pass.as_ref().unwrap().cancel.clone();
                for _ in 0..2 {
                    pane.refresh(cx);
                    assert!(Arc::ptr_eq(
                        &worker,
                        &pane.size_pass.as_ref().unwrap().cancel
                    ));
                }
                pane.apply_folder_sizes(
                    generation,
                    vec![(
                        0,
                        DirSize {
                            bytes: 42,
                            partial: false,
                        },
                    )],
                    cx,
                );
                assert_eq!(pane.listing.entries[0].dir_size, None);
            })
        });
        cx.run_until_parked();

        cx.update(|cx| {
            let pane = pane.read(cx);
            assert!(pane.size_pass.is_none());
            assert_eq!(
                pane.listing.entries[0].dir_size,
                Some(DirSize {
                    bytes: 2,
                    partial: false
                })
            );
        });
    }
}
