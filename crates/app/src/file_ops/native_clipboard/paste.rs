use super::{Adapter, NativeClipboard, Ownership, Source, read_files};
use crate::file_ops::clipboard::CutGeneration;
use crate::file_ops::{FileOpsQueue, Job};
use crate::pane::{Pane, PaneEvent};
use file_explorer_core::clipboard_formats::{ClipboardFiles, ClipboardMode, encode};
use file_explorer_core::{ItemReport, TransferKind, TransferRequest};
use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{AppContext as _, Context, Task, WeakEntity};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

pub(in crate::file_ops) struct NativePaste {
    adapter: Arc<dyn Adapter>,
    ownership: Arc<Ownership>,
    offered: Option<Source>,
    pastes: mpsc::UnboundedSender<Paste>,
    pending_pastes: usize,
    _paste_listener: Task<()>,
    _loss_listener: Option<Task<()>>,
}

enum Paste {
    Local(Job),
    Foreign {
        destination: PathBuf,
        pane: WeakEntity<Pane>,
        task: Task<io::Result<Option<ClipboardFiles>>>,
    },
}

impl NativePaste {
    pub(in crate::file_ops) fn attach(cx: &mut Context<FileOpsQueue>) -> Option<Self> {
        let global = cx.try_global::<NativeClipboard>()?;
        let adapter = global.adapter.clone();
        let ownership = global.ownership.clone();
        let losses = global.losses.borrow_mut().take();
        let (pastes, mut pending) = mpsc::unbounded();
        let paste_listener = cx.spawn(async move |queue, cx| {
            while let Some(paste) = pending.next().await {
                let dispatched = match paste {
                    Paste::Local(job) => queue.update(cx, |queue, cx| {
                        queue.push(job, cx);
                        queue.finish_paste_dispatch(cx);
                    }),
                    Paste::Foreign {
                        destination,
                        pane,
                        task,
                    } => {
                        let result = task.await;
                        queue.update(cx, |queue, cx| {
                            queue.paste_foreign(destination, pane, result, cx);
                            queue.finish_paste_dispatch(cx);
                        })
                    }
                };
                if dispatched.is_err() {
                    break;
                }
            }
        });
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
            offered: None,
            pastes,
            pending_pastes: 0,
            _paste_listener: paste_listener,
            _loss_listener: loss_listener,
        })
    }

    pub(in crate::file_ops) fn has_pending_pastes(&self) -> bool {
        self.pending_pastes > 0
    }

    fn queue_paste(&mut self, paste: Paste, cx: &mut Context<FileOpsQueue>) {
        if self.pastes.unbounded_send(paste).is_ok() {
            self.pending_pastes += 1;
            cx.notify();
        }
    }

    fn source(&self, generation: u64) -> Option<&Source> {
        self.offered
            .as_ref()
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
        let paths = Arc::new(paths);
        let generation = self.clipboard.update(cx, |clipboard, cx| {
            let generation = clipboard.capture(mode, paths.clone());
            cx.notify();
            generation
        });
        if let Some(native) = &mut self.native {
            native.offered = None;
            if native.adapter.available() {
                let payloads = Arc::new(encode(mode, &paths));
                let source = Source::new(generation, payloads.clone());
                if native.adapter.offer(source.clone(), payloads) {
                    native.offered = Some(source);
                }
            }
        }
    }

    pub(crate) fn paste(
        &mut self,
        destination: PathBuf,
        pane: WeakEntity<Pane>,
        cx: &mut Context<Self>,
    ) {
        self.discard_lost_selection(cx);
        if self.clipboard.read(cx).has_contents() {
            if let Some((kind, sources, cut)) = self
                .clipboard
                .update(cx, |clipboard, _| clipboard.begin_paste())
            {
                let job = Job {
                    request: TransferRequest {
                        id: 0,
                        kind,
                        sources,
                        destination: Some(destination),
                    },
                    cut,
                };
                if let Some(native) = &mut self.native {
                    if let Some(cut) = cut
                        && let Some(source) = native.source(cut.get())
                    {
                        source.set_payloads(None);
                    }
                    native.queue_paste(Paste::Local(job), cx);
                } else {
                    self.push(job, cx);
                }
            }
            return;
        }

        let Some(native) = &mut self.native else {
            return;
        };
        if !native.adapter.available() {
            return;
        }
        let adapter = native.adapter.clone();
        // The background read starts independently of the listener's ordered wait.
        let task = cx.background_spawn(async move { read_files(adapter.as_ref()).await });
        native.queue_paste(
            Paste::Foreign {
                destination,
                pane,
                task,
            },
            cx,
        );
    }

    fn finish_paste_dispatch(&mut self, cx: &mut Context<Self>) {
        // Keep the paste busy until its transfer or read failure has been handed off.
        if let Some(native) = &mut self.native {
            native.pending_pastes -= 1;
        }
        self.clear_close_request_if_idle();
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
        if let Some(native) = &mut self.native
            && native.source(generation).is_some()
        {
            native.offered = None;
        }
        self.clipboard.update(cx, |clipboard, cx| {
            if clipboard.lose_selection(generation) {
                cx.notify();
            }
        });
    }

    fn paste_foreign(
        &mut self,
        destination: PathBuf,
        pane: WeakEntity<Pane>,
        result: io::Result<Option<ClipboardFiles>>,
        cx: &mut Context<Self>,
    ) {
        let message = match result {
            Ok(Some(files)) if !files.paths.is_empty() => {
                if files.skipped > 0 {
                    self.report_paste_issue(
                        &pane,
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
                self.enqueue(
                    TransferRequest {
                        id: 0,
                        kind,
                        sources: files.paths,
                        destination: Some(destination),
                    },
                    cx,
                );
                return;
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
        self.report_paste_issue(&pane, message, true, cx);
    }

    fn report_paste_issue(
        &mut self,
        pane: &WeakEntity<Pane>,
        message: String,
        failed: bool,
        cx: &mut Context<Self>,
    ) {
        if pane
            .update(cx, |_, cx| cx.emit(PaneEvent::Failed(message.clone())))
            .is_err()
        {
            if failed {
                self.summary.failed += 1;
            }
            self.issues.push(message);
            cx.notify();
        }
    }
}
