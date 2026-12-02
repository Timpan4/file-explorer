use super::{LoadState, Pane};
use file_explorer_core::{DirSize, Entry, EntryKind, SortField};
use file_explorer_fs::{CancelFlag, FsError, dir_size};
use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{AppContext as _, Context, Task};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const BATCH_INTERVAL: Duration = Duration::from_millis(100);
type Batch = Vec<(usize, DirSize)>;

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
        let task = cx.spawn(async move |this, cx| {
            let worker = cx.background_spawn(async move {
                walk_folders(&dir, &entries, &worker_cancel, sender);
            });
            while let Some(mut batch) = receiver.next().await {
                while let Ok(more) = receiver.try_recv() {
                    batch.extend(more);
                }
                if this
                    .update(cx, |pane, cx| {
                        pane.apply_folder_sizes(generation, batch, cx)
                    })
                    .is_err()
                {
                    return;
                }
            }
            worker.await;
            this.update(cx, |pane, cx| pane.finish_folder_sizes(generation, cx))
                .ok();
        });
        self.size_pass = Some(SizePass {
            cancel,
            _task: task,
        });
    }

    fn apply_folder_sizes(&mut self, generation: u64, batch: Batch, cx: &mut Context<Self>) {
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
        self.changed(cx);
    }

    fn finish_folder_sizes(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some(pass) = self.size_pass.take() else {
            return;
        };
        // A refresh cancels the walk but keeps this handle, so watcher events do
        // not stack walks. Once it exits, restart on the latest finished load.
        if generation != self.generation || pass.cancel.load(Ordering::Relaxed) {
            self.start_folder_sizes(cx);
        } else if self.sort().field == SortField::Size {
            self.request_reprojection(false, cx);
            self.changed(cx);
        }
    }
}

fn walk_folders(
    dir: &Path,
    entries: &[Entry],
    cancel: &CancelFlag,
    sender: mpsc::UnboundedSender<Batch>,
) {
    let mut batch = Vec::new();
    let mut last_sent = Instant::now();
    for (index, entry) in entries.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if entry.kind != EntryKind::Directory {
            continue;
        }
        let size = match dir_size(&dir.join(&entry.raw_name), cancel) {
            Ok(size) => size,
            Err(FsError::Cancelled) => return,
            Err(_) => DirSize {
                bytes: 0,
                partial: true,
            },
        };
        batch.push((index, size));
        if last_sent.elapsed() >= BATCH_INTERVAL {
            if sender.unbounded_send(std::mem::take(&mut batch)).is_err() {
                return;
            }
            last_sent = Instant::now();
        }
    }
    if !batch.is_empty() {
        sender.unbounded_send(batch).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::LiveRefresh;
    use gpui_kit::TestAppContext;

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
