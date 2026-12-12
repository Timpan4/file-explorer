use super::{Adapter, NativeClipboard, Ownership, Source, read_files};
use crate::file_ops::clipboard::CutGeneration;
use crate::file_ops::{FileOpsQueue, Job, Pending};
use crate::pane::{Pane, PaneEvent};
use file_explorer_core::clipboard_formats::{ClipboardFiles, ClipboardMode, encode};
use file_explorer_core::{ItemReport, TransferKind, TransferRequest};
use futures::StreamExt as _;
use gpui_kit::{AppContext as _, Context, Task, WeakEntity};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct WaitingPaste {
    pane: WeakEntity<Pane>,
    id: u64,
    generation: u64,
    destination: PathBuf,
}

pub(in crate::file_ops) struct NativePaste {
    adapter: Arc<dyn Adapter>,
    ownership: Arc<Ownership>,
    publishing: Option<Source>,
    waiting: Vec<WaitingPaste>,
    offered: Option<Source>,
    next_paste: u64,
    _loss_listener: Option<Task<()>>,
}

impl NativePaste {
    pub(in crate::file_ops) fn attach(cx: &mut Context<FileOpsQueue>) -> Option<Self> {
        let global = cx.try_global::<NativeClipboard>()?;
        let adapter = global.adapter.clone();
        let ownership = global.ownership.clone();
        let losses = global.losses.borrow_mut().take();
        let loss_listener = losses.map(|mut losses| {
            cx.spawn(async move |queue, cx| {
                while let Some(generation) = losses.next().await {
                    if queue
                        .update(cx, |queue, cx| queue.lose_selection(generation, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
        });
        Some(Self {
            adapter,
            ownership,
            publishing: None,
            waiting: Vec::new(),
            offered: None,
            next_paste: 0,
            _loss_listener: loss_listener,
        })
    }

    fn source(&self, generation: u64) -> Option<&Source> {
        self.offered
            .as_ref()
            .or(self.publishing.as_ref())
            .filter(|source| source.generation == generation)
    }
}

impl FileOpsQueue {
    pub(crate) fn capture(
        &mut self,
        mode: ClipboardMode,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let previous = self.clipboard.read(cx).generation();
        self.cancel_waiters(previous, cx);
        let paths = Arc::new(paths);
        let generation = self.clipboard.update(cx, |clipboard, cx| {
            let generation = clipboard.capture(mode, paths.clone());
            cx.notify();
            generation
        });
        if let Some(native) = &mut self.native {
            native.offered = None;
            native.publishing = None;
            if native.adapter.available() {
                let payloads = Arc::new(encode(mode, &paths));
                let source = Source::new(generation, payloads.clone());
                let confirmed = native.adapter.offer(source.clone(), payloads);
                native.publishing = Some(source);
                cx.spawn(async move |queue, cx| {
                    let published = confirmed.await.is_ok();
                    let _ = queue.update(cx, |queue, cx| {
                        queue.confirm_offer(generation, published, cx)
                    });
                })
                .detach();
            }
        }
    }

    fn confirm_offer(&mut self, generation: u64, published: bool, cx: &mut Context<Self>) {
        if !published {
            // A stopped adapter may drop the sender without a loss event.
            if let Some(native) = &self.native {
                native.adapter.rejected(generation);
            }
            self.lose_selection(generation, cx);
            return;
        }
        self.discard_lost_selection(cx);
        let Some(native) = &mut self.native else {
            return;
        };
        if !native
            .publishing
            .as_ref()
            .is_some_and(|s| s.generation == generation)
            || native.ownership.is_lost(generation)
        {
            self.cancel_waiters(generation, cx);
            return;
        }
        native.offered = native.publishing.take();
        // One completion owns all waiters. Independent tasks may wake in
        // reverse order and let a later destination claim a Cut first.
        let waiting = native
            .waiting
            .extract_if(.., |w| w.generation == generation)
            .collect::<Vec<_>>();
        for request in waiting {
            // Never re-enter the native-read path from a speculative paste.
            let job = if self.clipboard.read(cx).generation() == generation
                && self
                    .native
                    .as_ref()
                    .is_some_and(|n| !n.ownership.is_lost(generation))
            {
                self.local_paste(request.destination, cx)
            } else {
                None
            };
            self.fill_paste(request.id, job, cx);
        }
    }

    fn cancel_waiters(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some(native) = &mut self.native else {
            return;
        };
        let ids = native
            .waiting
            .extract_if(.., |w| w.generation == generation)
            .map(|w| w.id)
            .collect::<std::collections::HashSet<_>>();
        if !ids.is_empty() {
            self.pending
                .retain(|entry| !matches!(entry, Pending::Paste(id,_) if ids.contains(id)));
            self.start_next(cx);
            cx.notify();
        }
    }

    pub(in crate::file_ops) fn cut_guard(
        &self,
        cut: CutGeneration,
        cx: &Context<Self>,
    ) -> impl FnOnce() -> bool + Send + use<> {
        let local = self.clipboard.read(cx).guard(cut);
        let ownership = self.native.as_ref().map(|n| n.ownership.clone());
        move || local() && ownership.is_none_or(|o| !o.is_lost(cut.get()))
    }

    pub(in crate::file_ops) fn cut_still_owned(
        &self,
        cut: CutGeneration,
        cx: &Context<Self>,
    ) -> bool {
        self.clipboard.read(cx).claimed(cut)
            && !self
                .native
                .as_ref()
                .is_some_and(|n| n.ownership.is_lost(cut.get()))
    }

    fn local_paste(&mut self, destination: PathBuf, cx: &mut Context<Self>) -> Option<Job> {
        let (kind, sources, cut) = self
            .clipboard
            .update(cx, |clipboard, _| clipboard.begin_paste())?;
        if let Some(cut) = cut
            && let Some(source) = self
                .native
                .as_ref()
                .and_then(|native| native.source(cut.get()))
        {
            source.set_payloads(None);
        }
        Some(Job {
            request: TransferRequest {
                id: 0,
                kind,
                sources,
                destination: Some(destination),
            },
            cut,
        })
    }

    pub(crate) fn paste(
        &mut self,
        destination: PathBuf,
        pane: WeakEntity<Pane>,
        cx: &mut Context<Self>,
    ) {
        self.discard_lost_selection(cx);
        let id = self.native.as_mut().map_or(0, |native| {
            let id = native.next_paste;
            native.next_paste += 1;
            id
        });
        self.pending
            .push_back(Pending::Paste(id, crate::devices::Drives::snapshot(cx)));
        if let Some(native) = &mut self.native
            && let Some(source) = &native.publishing
        {
            native.waiting.push(WaitingPaste {
                pane,
                id,
                generation: source.generation,
                destination,
            });
            cx.notify();
            return;
        }
        self.dispatch_paste(id, destination, pane, cx);
    }

    fn dispatch_paste(
        &mut self,
        id: u64,
        destination: PathBuf,
        pane: WeakEntity<Pane>,
        cx: &mut Context<Self>,
    ) {
        if self.clipboard.read(cx).has_contents() {
            let job = self.local_paste(destination, cx);
            self.fill_paste(id, job, cx);
            return;
        }

        let Some(native) = self.native.as_ref().filter(|n| n.adapter.available()) else {
            self.fill_paste(id, None, cx);
            return;
        };
        let adapter = native.adapter.clone();
        // The transfer runner validates every source, including single-item
        // archive selections, and reports them through the same accounting.
        let read = cx.background_spawn(async move { read_files(adapter.as_ref()).await });
        cx.spawn(async move |queue, cx| {
            let result = read.await;
            queue
                .update(cx, |queue, cx| {
                    let job = queue.paste_foreign(&destination, &pane, result, cx);
                    queue.fill_paste(id, job, cx);
                })
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn fill_paste(&mut self, id: u64, job: Option<Job>, cx: &mut Context<Self>) {
        let Some(index) = self
            .pending
            .iter()
            .position(|pending| matches!(pending, Pending::Paste(slot,_) if *slot == id))
        else {
            return;
        };
        match job {
            Some(job) => {
                let Pending::Paste(_, drives) = &self.pending[index] else {
                    return;
                };
                self.pending[index] = Pending::Job(job, drives.clone());
            }
            None => {
                self.pending.remove(index);
            }
        }
        self.start_next(cx);
        cx.notify();
    }

    pub(in crate::file_ops) fn finish_cut(
        &mut self,
        cut: CutGeneration,
        reports: &[ItemReport],
        cx: &mut Context<Self>,
    ) {
        self.discard_lost_selection(cx);
        let update = self.clipboard.update(cx, |clipboard, cx| {
            let update = clipboard.finish_cut(cut, reports);
            if update.is_some() {
                cx.notify();
            }
            update
        });
        if let Some(update) = update
            && let Some(source) = self
                .native
                .as_ref()
                .and_then(|native| native.source(update.generation))
        {
            source.set_payloads(
                update
                    .remaining
                    .map(|paths| Arc::new(encode(ClipboardMode::Cut, &paths))),
            );
        }
    }

    fn discard_lost_selection(&mut self, cx: &mut Context<Self>) {
        let generation = self.clipboard.read(cx).generation();
        if self
            .native
            .as_ref()
            .is_some_and(|native| native.ownership.is_lost(generation))
        {
            self.lose_selection(generation, cx);
        }
    }

    fn lose_selection(&mut self, generation: u64, cx: &mut Context<Self>) {
        let waiting = self
            .native
            .as_ref()
            .into_iter()
            .flat_map(|native| native.waiting.iter())
            .filter(|w| w.generation == generation)
            .map(|w| (w.pane.clone(), w.destination.clone()))
            .collect::<Vec<_>>();
        for (pane, destination) in waiting {
            self.report_paste_issue(
                &pane,
                &destination,
                format!(
                    "Paste into {} failed. The clipboard selection was lost before it was ready.",
                    destination.display()
                ),
                true,
                cx,
            );
        }
        self.cancel_waiters(generation, cx);
        if let Some(native) = &mut self.native
            && native.source(generation).is_some()
        {
            native.offered = None;
            native.publishing = None;
        }
        self.clipboard.update(cx, |clipboard, cx| {
            if clipboard.lose_selection(generation) {
                cx.notify();
            }
        });
    }

    fn paste_foreign(
        &mut self,
        destination: &Path,
        pane: &WeakEntity<Pane>,
        result: io::Result<Option<ClipboardFiles>>,
        cx: &mut Context<Self>,
    ) -> Option<Job> {
        let message = match result {
            Ok(Some(files)) if !files.paths.is_empty() => {
                if files.skipped > 0 {
                    self.report_paste_issue(
                        pane,
                        destination,
                        format!(
                            "Paste into {} skipped {} non-local or invalid clipboard entries.",
                            destination.display(),
                            files.skipped
                        ),
                        false,
                        cx,
                    );
                }
                let kind = match files.mode {
                    ClipboardMode::Copy => TransferKind::Copy,
                    ClipboardMode::Cut => TransferKind::Move,
                };
                return Some(Job {
                    request: TransferRequest {
                        id: 0,
                        kind,
                        sources: files.paths,
                        destination: Some(destination.to_path_buf()),
                    },
                    cut: None,
                });
            }
            Ok(files) => {
                let skipped = files.map_or(0, |files| files.skipped);
                let reason = if skipped > 0 {
                    format!("the clipboard held no local files ({skipped} entries skipped)")
                } else {
                    "the clipboard held no local files".into()
                };
                format!("Paste into {} failed: {reason}.", destination.display())
            }
            Err(error) => format!("Paste into {} failed: {error}.", destination.display()),
        };
        self.report_paste_issue(pane, destination, message, true, cx);
        None
    }

    /// Shows a paste problem in its pane while that pane still shows the paste's
    /// folder. Otherwise the file-operations summary keeps it.
    fn report_paste_issue(
        &mut self,
        pane: &WeakEntity<Pane>,
        destination: &Path,
        message: String,
        failed: bool,
        cx: &mut Context<Self>,
    ) {
        let shown = pane
            .update(cx, |pane, cx| {
                let showing = pane.dir() == destination;
                if showing {
                    cx.emit(PaneEvent::Failed(message.clone()));
                }
                showing
            })
            .unwrap_or(false);
        if !shown {
            if failed {
                self.summary.failed += 1;
            }
            self.issues.push(message);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_ops::FileClipboard;
    #[gpui_kit::test]
    async fn revoked_after_dequeue_never_starts_a_move(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("keep");
        let target = dir.path().join("to");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(&source, "original").unwrap();
        let (native, recorder) = NativeClipboard::recording();
        cx.update(|cx| cx.set_global(native));
        cx.executor().allow_parking();
        let clipboard = cx.new(|_| FileClipboard::default());
        let queue = cx.new(|cx| FileOpsQueue::new(clipboard, cx));
        queue.update(cx, |queue, cx| {
            queue.capture(ClipboardMode::Cut, vec![source.clone()], cx)
        });
        cx.run_until_parked();
        queue.update(cx, |queue, cx| {
            let job = queue.local_paste(target.clone(), cx).unwrap();
            queue.push(job, cx);
            assert_eq!(queue.transfers_started(), 1);
            // The test executor cannot run the spawned task inside this update.
            recorder.lose_selection(recorder.active_generation().unwrap());
        });
        cx.condition(&queue, |queue, _| !queue.is_busy()).await;
        assert_eq!(std::fs::read(source).unwrap(), b"original");
        assert!(!target.join("keep").exists());
    }
}
