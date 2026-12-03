use super::{Adapter, NativeClipboard, Ownership, read_files};
use crate::file_ops::clipboard::CutGeneration;
use crate::file_ops::{FileClipboard, FileOpsQueue, Job};
use crate::pane::{Pane, PaneEvent};
use file_explorer_core::clipboard_formats::{ClipboardFiles, ClipboardMode};
use file_explorer_core::{ItemReport, TransferKind, TransferRequest};
use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{AppContext as _, Context, Entity, Task, WeakEntity};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

pub(in crate::file_ops) struct NativePaste {
    adapter: Arc<dyn Adapter>,
    ownership: Arc<Ownership>,
    offered: Option<u64>,
    reads: mpsc::UnboundedSender<PasteRead>,
    _read_listener: Task<()>,
    _loss_listener: Option<Task<()>>,
}

struct PasteRead {
    destination: PathBuf,
    pane: WeakEntity<Pane>,
    task: Task<io::Result<Option<ClipboardFiles>>>,
}

impl NativePaste {
    pub(in crate::file_ops) fn attach(
        clipboard: &Entity<FileClipboard>,
        cx: &mut Context<FileOpsQueue>,
    ) -> Option<Self> {
        let global = cx.try_global::<NativeClipboard>()?;
        let adapter = global.adapter.clone();
        let ownership = global.ownership.clone();
        let losses = global.losses.borrow_mut().take();
        let (reads, mut pending) = mpsc::unbounded::<PasteRead>();
        let read_listener = cx.spawn(async move |queue, cx| {
            while let Some(PasteRead {
                destination,
                pane,
                task,
            }) = pending.next().await
            {
                let result = task.await;
                if queue
                    .update(cx, |queue, cx| {
                        queue.paste_foreign(destination, pane, result, cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let clipboard = clipboard.downgrade();
        let loss_listener = losses.map(|mut losses| {
            cx.spawn(async move |_, cx| {
                while let Some(generation) = losses.next().await {
                    if clipboard
                        .update(cx, |clipboard, cx| {
                            if clipboard.lose_selection(generation) {
                                cx.notify();
                            }
                        })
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
            reads,
            _read_listener: read_listener,
            _loss_listener: loss_listener,
        })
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
            native.offered = native
                .adapter
                .offer(mode, paths, generation)
                .then_some(generation);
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
                self.push(
                    Job {
                        request: TransferRequest {
                            id: 0,
                            kind,
                            sources,
                            destination: Some(destination),
                        },
                        cut,
                    },
                    cx,
                );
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
        native
            .reads
            .unbounded_send(PasteRead {
                destination,
                pane,
                task,
            })
            .ok();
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
            && let Some(native) = &mut self.native
            && native.offered == Some(update.generation)
            && !native.adapter.update_cut(update)
        {
            native.offered = None;
            self.discard_lost_selection(cx);
        }
    }

    fn discard_lost_selection(&self, cx: &mut Context<Self>) {
        let generation = self.clipboard.read(cx).generation();
        if self
            .native
            .as_ref()
            .is_some_and(|native| native.ownership.is_lost(generation))
        {
            self.lose_selection(generation, cx);
        }
    }

    fn lose_selection(&self, generation: u64, cx: &mut Context<Self>) {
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
        let report = |message: String, cx: &mut Context<Self>| {
            pane.update(cx, |_, cx| cx.emit(PaneEvent::Failed(message)))
        };
        let message = match result {
            Ok(Some(files)) if !files.paths.is_empty() => {
                if files.skipped > 0 {
                    report(
                        format!(
                            "Paste into {} skipped {} non-local or invalid clipboard entries.",
                            destination.display(),
                            files.skipped
                        ),
                        cx,
                    )
                    .ok();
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
        if report(message.clone(), cx).is_err() {
            self.summary.failed += 1;
            self.issues.push(message);
            cx.notify();
        }
    }
}
