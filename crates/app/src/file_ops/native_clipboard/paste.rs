use super::{Adapter, NativeClipboard, Ownership, read_files};
use crate::file_ops::{FileClipboard, FileOpsQueue, Job};
use crate::pane::{Pane, PaneEvent};
use file_explorer_core::clipboard_formats::{ClipboardFiles, ClipboardMode};
use file_explorer_core::{TransferKind, TransferRequest};
use futures::StreamExt as _;
use gpui_kit::{AppContext as _, Context, Entity, Task, WeakEntity};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

pub(in crate::file_ops) struct NativePaste {
    adapter: Arc<dyn Adapter>,
    ownership: Arc<Ownership>,
    offered: Option<u64>,
    request: u64,
    read: Option<Task<()>>,
    _loss_listener: Option<Task<()>>,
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
            request: 0,
            read: None,
            _loss_listener: loss_listener,
        })
    }

    fn invalidate_read(&mut self) {
        self.request += 1;
        self.read = None;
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
            native.invalidate_read();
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
        let mut owned = false;
        if let Some(native) = &mut self.native {
            native.invalidate_read();
            let generation = self.clipboard.read(cx).generation();
            if native.ownership.is_lost(generation) {
                self.clipboard.update(cx, |clipboard, cx| {
                    if clipboard.lose_selection(generation) {
                        cx.notify();
                    }
                });
            } else {
                owned = native.offered == Some(generation);
            }
        }

        if self.clipboard.read(cx).has_contents() || owned {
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
        let request = native.request;
        let adapter = native.adapter.clone();
        let read = cx.background_spawn(async move { read_files(adapter.as_ref()).await });
        native.read = Some(cx.spawn(async move |queue, cx| {
            let result = read.await;
            queue
                .update(cx, |queue, cx| {
                    let Some(native) = &mut queue.native else {
                        return;
                    };
                    if native.request == request {
                        native.read = None;
                        queue.paste_foreign(destination, pane, result, cx);
                    }
                })
                .ok();
        }));
    }

    fn paste_foreign(
        &mut self,
        destination: PathBuf,
        pane: WeakEntity<Pane>,
        result: io::Result<Option<ClipboardFiles>>,
        cx: &mut Context<Self>,
    ) {
        let report = |message: String, cx: &mut Context<Self>| {
            pane.update(cx, |pane, cx| {
                if pane.dir() == destination {
                    cx.emit(PaneEvent::Failed(message));
                }
            })
            .ok();
        };
        match result {
            Ok(Some(files)) if !files.paths.is_empty() => {
                if files.skipped > 0 {
                    report(
                        format!(
                            "Paste into {} skipped {} non-local or invalid clipboard entries.",
                            destination.display(),
                            files.skipped
                        ),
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
            }
            Ok(files) => {
                let skipped = files.map_or(0, |files| files.skipped);
                let reason = if skipped > 0 {
                    format!("the clipboard held no local files ({skipped} entries skipped)")
                } else {
                    "the clipboard held no local files".into()
                };
                report(
                    format!("Paste into {} failed: {reason}.", destination.display()),
                    cx,
                );
            }
            Err(error) if error.kind() == io::ErrorKind::NotConnected => {}
            Err(error) => {
                report(
                    format!("Paste into {} failed: {error}.", destination.display()),
                    cx,
                );
            }
        }
    }
}
