mod clipboard;
mod work;
use file_explorer_fs::recovery::Undo;
pub(crate) use work::Work;
pub(crate) mod native_clipboard;

use crate::devices::Drives;
use clipboard::CutGeneration;
pub(crate) use clipboard::{ClipboardMode, FileClipboard};
use native_clipboard::NativePaste;

use crate::glass::{Glass, GlassStyled as _};
use crate::motion::{self, Enter, Speed};
use crate::{
    actions::{self, FocusList},
    format,
    panel::BAR_HEIGHT,
};
use file_explorer_core::{
    ConflictChoice, ConflictResolution, ItemOutcome, ItemReport, TransferKind, TransferProgress,
    TransferRequest, TransferSummary,
};
use file_explorer_fs::{CancelFlag, transfer::execute_recoverable};
use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::base::Disableable as _;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task,
    Window, div, prelude::FluentBuilder as _, px,
};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, atomic::Ordering, mpsc as blocking};
use std::task::Poll;

pub(crate) enum FileCommand {
    Compress(Vec<PathBuf>),
    Extract(PathBuf),
    Capture(ClipboardMode, Vec<PathBuf>),
    Paste(PathBuf),
    Transfer(TransferKind, Vec<PathBuf>),
}

pub(crate) struct Finished {
    pub(crate) directories: HashSet<PathBuf>,
    pub(crate) trashed: HashSet<PathBuf>,
}

struct Job {
    request: TransferRequest,
    cut: Option<CutGeneration>,
}

/// A queued transfer, or the place held for a foreign paste whose clipboard read
/// has not finished. Holding the place keeps every transfer in request order.
enum Pending {
    Job(Job, Drives),
    Paste(u64, Drives),
}

struct ActiveJob {
    cancel: Arc<CancelFlag>,
    reply: Option<blocking::Sender<ConflictResolution>>,
    progress: TransferProgress,
    conflict: Option<PathBuf>,
    extra: Option<ConflictChoice>,
    apply_to_remaining: bool,
}

impl ActiveJob {
    fn cancel(&mut self) {
        // Dropping the sender also wakes a worker whose prompt hasn't reached the UI.
        self.cancel.store(true, Ordering::Relaxed);
        self.reply.take();
        self.conflict.take();
    }
}

impl Drop for ActiveJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

enum WorkerEvent {
    Progress,
    Conflict(PathBuf, Option<ConflictChoice>),
}

enum UndoRecord {
    Files(Undo),
    Batch(file_explorer_fs::batch_rename::Undo),
}

pub struct FileOpsQueue {
    transfers_started: u64,
    clipboard: Entity<FileClipboard>,
    native: Option<NativePaste>,
    pending: VecDeque<Pending>,
    active: Option<ActiveJob>,
    auxiliary: Option<work::Running>,
    undo: Option<UndoRecord>,
    undo_revision: u64,
    undo_dismissed: bool,
    task: Option<Task<()>>,
    summary: TransferSummary,
    issues: Vec<String>,
    show_details: bool,
    close_requested: bool,
    focus: FocusHandle,
}

impl EventEmitter<Finished> for FileOpsQueue {}

impl FileOpsQueue {
    pub(crate) fn new(clipboard: Entity<FileClipboard>, cx: &mut Context<Self>) -> Self {
        Self {
            native: NativePaste::attach(cx),
            transfers_started: 0,
            clipboard,
            pending: VecDeque::new(),
            active: None,
            auxiliary: None,
            undo: None,
            undo_revision: 0,
            undo_dismissed: false,
            task: None,
            summary: TransferSummary::default(),
            issues: Vec::new(),
            show_details: false,
            close_requested: false,
            focus: cx.focus_handle(),
        }
    }

    pub fn enqueue(&mut self, request: TransferRequest, cx: &mut Context<Self>) {
        self.push(Job { request, cut: None }, cx);
    }

    /// Monotonic dispatch count, including jobs that have already finished.
    pub fn transfers_started(&self) -> u64 {
        self.transfers_started
    }

    /// Diagnostics currently shown in the operation details.
    pub fn issues(&self) -> &[String] {
        &self.issues
    }

    pub fn is_busy(&self) -> bool {
        self.active.is_some() || self.auxiliary.is_some() || !self.pending.is_empty()
    }

    pub fn conflict(&self) -> Option<&Path> {
        self.active.as_ref()?.conflict.as_deref()
    }

    fn push(&mut self, job: Job, cx: &mut Context<Self>) {
        if !job.request.sources.is_empty() {
            self.pending
                .push_back(Pending::Job(job, Drives::snapshot(cx)));
            self.start_next(cx);
            cx.notify();
        }
    }

    fn start_next(&mut self, cx: &mut Context<Self>) {
        if self.active.is_some() || self.auxiliary.is_some() {
            return;
        }
        // A Cut can lose ownership behind another job, including a conflict prompt.
        while let Some(Pending::Job(Job { cut: Some(cut), .. }, _)) = self.pending.front()
            && !self.cut_still_owned(*cut, cx)
        {
            self.pending.pop_front();
        }
        // A paste still reading the clipboard blocks everything requested after it.
        if !matches!(self.pending.front(), Some(Pending::Job(..))) {
            self.clear_close_request_if_idle();
            return;
        }
        let Some(Pending::Job(Job { request, cut }, drives)) = self.pending.pop_front() else {
            return;
        };
        self.transfers_started += 1;
        let revision = self.undo_revision;
        let request = Arc::new(request);

        let cancel = Arc::new(CancelFlag::default());
        let (reply, decisions) = blocking::channel();
        self.active = Some(ActiveJob {
            cancel: cancel.clone(),
            reply: Some(reply),
            progress: TransferProgress {
                job_id: request.id,
                kind: request.kind,
                current_item: None,
                completed_items: 0,
                total_items: request.sources.len(),
                bytes_copied: 0,
            },
            conflict: None,
            extra: None,
            apply_to_remaining: false,
        });

        let (events, mut updates) = mpsc::unbounded();
        let progress = Arc::new(Mutex::new(None::<TransferProgress>));
        let worker_progress = progress.clone();
        let worker_request = request.clone();
        let guard = cut.map(|cut| self.cut_guard(cut, cx));
        let worker = cx.background_spawn(async move {
            let execute = move || {
                if !cancel.load(Ordering::Relaxed)
                    && let Err(error) = drives.check_all(
                        worker_request
                            .sources
                            .iter()
                            .chain(worker_request.destination.iter())
                            .map(PathBuf::as_path),
                    )
                {
                    let reports = worker_request
                        .sources
                        .iter()
                        .map(|source| ItemReport {
                            source: source.clone(),
                            changed_directories: Vec::new(),
                            outcome: ItemOutcome::Failed {
                                message: format!("Cannot transfer {}. {error}", source.display()),
                            },
                        })
                        .collect();
                    return (reports, Undo::default());
                }
                // Publication can be revoked while the background executor
                // hands a dequeued Cut to this transfer thread.
                if guard.is_some_and(|owned| !owned()) {
                    cancel.store(true, Ordering::Relaxed);
                }
                execute_recoverable(
                    &worker_request,
                    &cancel,
                    |update| {
                        let mut latest = worker_progress
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        if let Some(latest) = latest.as_mut() {
                            latest.clone_from(update);
                        } else {
                            *latest = Some(update.clone());
                            events.unbounded_send(WorkerEvent::Progress).ok();
                        }
                    },
                    |_, target, extra| {
                        if events
                            .unbounded_send(WorkerEvent::Conflict(target.to_path_buf(), extra))
                            .is_ok()
                        {
                            decisions
                                .recv()
                                .unwrap_or_else(|_| ConflictChoice::Skip.into())
                        } else {
                            cancel.store(true, Ordering::Relaxed);
                            ConflictChoice::Skip.into()
                        }
                    },
                )
            };

            // A transfer blocks for as long as it copies or waits on a conflict answer,
            // so it gets a thread of its own instead of a shared background worker.
            // GPUI's deterministic test executor also needs this: it polls background
            // and UI tasks on one thread.
            let (done, result) = futures::channel::oneshot::channel();
            std::thread::Builder::new()
                .name("file-transfer".into())
                .spawn(move || {
                    done.send(execute()).ok();
                })?;
            result.await.map_err(std::io::Error::other)
        });

        self.task = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = updates.next().await {
                let updated = this.update(cx, |queue, cx| {
                    let Some(active) = &mut queue.active else {
                        return;
                    };
                    match event {
                        WorkerEvent::Progress => {
                            if let Some(progress) = progress
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .take()
                            {
                                active.progress = progress;
                            }
                        }
                        WorkerEvent::Conflict(target, extra) if active.reply.is_some() => {
                            active.extra = extra;
                            active.conflict = Some(target);
                            active.apply_to_remaining = false;
                        }
                        WorkerEvent::Conflict(..) => return,
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
                // A fast producer can refill the mailbox before the next await.
                // Give GPUI a turn for input and painting even when that happens.
                yield_to_ui().await;
            }
            let (reports, undo) = worker.await.unwrap_or_else(|error| {
                (
                    request
                        .sources
                        .iter()
                        .map(|source| ItemReport {
                            changed_directories: Vec::new(),
                            source: source.clone(),
                            outcome: ItemOutcome::Failed {
                                message: format!(
                                    "Could not {} {}: {error}",
                                    label(request.kind).to_lowercase(),
                                    source.display()
                                ),
                            },
                        })
                        .collect(),
                    Undo::default(),
                )
            });
            this.update(cx, |queue, cx| {
                if let Some(message) = undo.warning() {
                    queue.issues.push(message.to_owned());
                    queue.show_details = true;
                }
                if (undo.available() || undo.incomplete()) && queue.undo_revision == revision {
                    queue.replace_undo(undo.available().then_some(UndoRecord::Files(undo)));
                }
                queue.finish(&request, cut, reports, cx);
            })
            .ok();
        }));
    }

    fn finish(
        &mut self,
        request: &TransferRequest,
        cut: Option<CutGeneration>,
        reports: Vec<ItemReport>,
        cx: &mut Context<Self>,
    ) {
        self.active.take();
        self.task.take();
        if let Some(cut) = cut {
            self.finish_cut(cut, &reports, cx);
        }

        let mut affected: HashSet<_> = request
            .sources
            .iter()
            .filter_map(|path| path.parent().map(Path::to_path_buf))
            .collect();
        affected.extend(request.destination.iter().cloned());
        let mut trashed = HashSet::new();
        let result = TransferSummary::from_reports(&reports);
        self.summary.completed += result.completed;
        self.summary.partial_merges += result.partial_merges;
        self.summary.skipped += result.skipped;
        self.summary.cancelled += result.cancelled;
        self.summary.copied_source_retained += result.copied_source_retained;
        self.summary.failed += result.failed;
        for report in reports {
            affected.extend(report.changed_directories);
            match report.outcome {
                ItemOutcome::Completed { dest: Some(dest) } => {
                    affected.extend(dest.parent().map(Path::to_path_buf))
                }
                ItemOutcome::Completed { dest: None } if request.kind == TransferKind::Trash => {
                    trashed.insert(report.source);
                }
                ItemOutcome::CopiedSourceRetained {
                    source,
                    dest,
                    reason,
                } => {
                    affected.extend(dest.parent().map(Path::to_path_buf));
                    self.issues.push(format!(
                        "Copied, source retained: {} → {} ({reason})",
                        source.display(),
                        dest.display()
                    ));
                }
                ItemOutcome::PartialMerge { message } | ItemOutcome::Failed { message } => {
                    self.issues.push(message)
                }
                _ => {}
            }
        }
        cx.emit(Finished {
            directories: affected,
            trashed,
        });
        self.start_next(cx);
        cx.notify();
    }

    fn resolve(&mut self, choice: ConflictChoice, cx: &mut Context<Self>) {
        if let Some(job) = &mut self.active
            && (matches!(choice, ConflictChoice::Skip | ConflictChoice::KeepBoth)
                || job.extra == Some(choice))
            && job.conflict.take().is_some()
            && let Some(reply) = &job.reply
        {
            reply
                .send(ConflictResolution {
                    choice,
                    apply_to_remaining: job.apply_to_remaining,
                })
                .ok();
            cx.notify();
        }
    }

    fn answer_conflict(
        &mut self,
        choice: ConflictChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resolve(choice, cx);
        if self.conflict().is_none() {
            window.dispatch_action(Box::new(FocusList), cx);
        }
    }

    pub(crate) fn can_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_busy() {
            self.close_requested = true;
            cx.notify();
            return false;
        }
        true
    }

    fn clear_close_request_if_idle(&mut self) {
        if !self.is_busy() {
            self.close_requested = false;
        }
    }

    fn has_strip(&self) -> bool {
        self.active.is_some()
            || self.auxiliary.is_some()
            || self.summary != TransferSummary::default()
            || (self.undo.is_some() && !self.undo_dismissed)
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_strip() {
            window.focus(&self.focus, cx);
        }
    }

    fn active_strip(&self, job: &ActiveJob, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let cancelling = job.reply.is_none();
        let current = job
            .progress
            .current_item
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy());
        let caption = if self.close_requested {
            "File operations are running. Wait or cancel before closing.".to_owned()
        } else if let Some(target) = self.conflict() {
            format!("Already exists: {}", target.display())
        } else if let Some(name) = current {
            name.into_owned()
        } else {
            String::new()
        };

        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .text_color(theme.foreground)
                    .child(label(job.progress.kind)),
            )
            .child(div().flex_1().min_w_0().truncate().child(caption))
            .child(div().flex_none().child(format!(
                "{}/{} · {} copied",
                job.progress.completed_items,
                job.progress.total_items,
                format::size(job.progress.bytes_copied)
            )))
            .when(!self.pending.is_empty(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .child(format!("{} queued", self.pending.len())),
                )
            })
            .when(job.conflict.is_some(), |row| {
                row.key_context(actions::CONFLICT)
                    .on_action(cx.listener(|queue, _: &actions::KeepBoth, window, cx| {
                        queue.answer_conflict(ConflictChoice::KeepBoth, window, cx);
                    }))
                    .on_action(cx.listener(|queue, _: &actions::SkipConflict, window, cx| {
                        queue.answer_conflict(ConflictChoice::Skip, window, cx);
                    }))
                    .on_action(cx.listener(|queue, _: &actions::ReplaceFile, window, cx| {
                        queue.answer_conflict(ConflictChoice::Replace, window, cx);
                    }))
                    .on_action(cx.listener(|queue, _: &actions::MergeFolders, window, cx| {
                        queue.answer_conflict(ConflictChoice::Merge, window, cx);
                    }))
                    .on_action(cx.listener(|queue, _: &actions::ApplyRemaining, _, cx| {
                        if let Some(job) = &mut queue.active {
                            job.apply_to_remaining = !job.apply_to_remaining;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .flex_none()
                            .debug_selector(|| "file-ops-apply".into())
                            .child(
                                Checkbox::new("apply-to-remaining")
                                    .small()
                                    .label("Apply to remaining")
                                    .checked(job.apply_to_remaining)
                                    .on_click(cx.listener(|queue, checked: &bool, _, cx| {
                                        if let Some(job) = &mut queue.active {
                                            job.apply_to_remaining = *checked;
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .when_some(job.extra, |row, choice| {
                        let label = if choice == ConflictChoice::Merge {
                            "Merge"
                        } else {
                            "Replace"
                        };
                        row.child(self.conflict_button("file-ops-resolve", label, choice, cx))
                    })
                    .child(self.conflict_button("file-ops-skip", "Skip", ConflictChoice::Skip, cx))
                    .child(self.conflict_button(
                        "file-ops-keep",
                        "Keep Both",
                        ConflictChoice::KeepBoth,
                        cx,
                    ))
            })
            .child(
                div()
                    .flex_none()
                    .debug_selector(|| "file-ops-cancel".into())
                    .child(
                        Button::new("cancel-job")
                            .small()
                            .ghost()
                            .track_focus(&self.focus)
                            .label(if cancelling {
                                "Cancelling…"
                            } else {
                                "Cancel job"
                            })
                            .disabled(cancelling)
                            .on_click(cx.listener(|queue, _, _, cx| {
                                if let Some(job) = &mut queue.active {
                                    job.cancel();
                                    cx.notify();
                                }
                            })),
                    ),
            )
    }

    fn conflict_button(
        &self,
        id: &'static str,
        text: &'static str,
        choice: ConflictChoice,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div().flex_none().debug_selector(move || id.into()).child(
            Button::new(id)
                .small()
                .outline()
                .label(text)
                .on_click(cx.listener(move |queue, _, _, cx| queue.resolve(choice, cx))),
        )
    }

    fn outcome_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let summary = self.summary;
        let text = [
            (summary.completed, "completed"),
            (summary.partial_merges, "partially merged"),
            (summary.skipped, "skipped"),
            (summary.cancelled, "cancelled"),
            (summary.copied_source_retained, "copied, source retained"),
            (summary.failed, "failed"),
        ]
        .into_iter()
        .filter(|(count, _)| *count != 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect::<Vec<_>>()
        .join(" · ");
        let text = if text.is_empty() && self.undo.is_some() {
            "Last file operation".to_owned()
        } else {
            text
        };
        let danger = cx.theme().danger;
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .debug_selector(|| "file-ops-outcome".into())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(!self.issues.is_empty(), |text| text.text_color(danger))
                    .child(text),
            )
            .when(self.undo.is_some(), |row| {
                row.child(
                    div().debug_selector(|| "file-ops-undo".into()).child(
                        Button::new("file-ops-undo")
                            .small()
                            .ghost()
                            .label("Undo")
                            .on_click(cx.listener(|_, _, window, cx| {
                                window.dispatch_action(Box::new(actions::UndoLast), cx);
                            })),
                    ),
                )
            })
            .when(!self.issues.is_empty(), |row| {
                row.child(
                    div().debug_selector(|| "file-ops-details".into()).child(
                        Button::new("file-ops-details")
                            .small()
                            .ghost()
                            .label(if self.show_details {
                                "Hide details"
                            } else {
                                "Details"
                            })
                            .on_click(cx.listener(|queue, _, _, cx| {
                                queue.show_details = !queue.show_details;
                                cx.notify();
                            })),
                    ),
                )
            })
            .child(
                div().debug_selector(|| "file-ops-dismiss".into()).child(
                    Button::new("dismiss-file-ops")
                        .small()
                        .ghost()
                        .label("Dismiss")
                        .track_focus(&self.focus)
                        .on_click(cx.listener(|queue, _, window, cx| {
                            window.dispatch_action(Box::new(FocusList), cx);
                            queue.summary = TransferSummary::default();
                            queue.issues.clear();
                            queue.undo_dismissed = true;
                            queue.show_details = false;
                            cx.notify();
                        })),
                ),
            )
    }
}

impl Render for FileOpsQueue {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let glass = Glass::of(cx);
        if !self.has_strip() && !self.close_requested {
            return div().into_any_element();
        }
        let bar = div()
            .key_context(actions::FILE_OPS)
            .debug_selector(|| "file-ops-bar".into())
            .flex_none()
            .flex()
            .flex_col()
            .relative()
            .text_xs()
            .text_color(theme.muted_foreground)
            .when(self.show_details && self.active.is_none(), |root| {
                root.child(
                    div()
                        .id("file-ops-issues")
                        .debug_selector(|| "file-ops-issues".into())
                        .absolute()
                        .bottom(px(BAR_HEIGHT))
                        .w_full()
                        .max_h(window.viewport_size().height / 2.)
                        .overflow_y_scroll()
                        .border_1()
                        .border_color(glass.hairline)
                        .glass_floating(cx)
                        .text_color(theme.danger)
                        .p_2()
                        .children(
                            self.issues
                                .iter()
                                .cloned()
                                .map(|issue| div().py_1().child(issue)),
                        ),
                )
            })
            .child(
                div()
                    .tab_group()
                    .h(px(BAR_HEIGHT))
                    .px_2()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(glass.hairline)
                    .bg(glass.content)
                    .map(|bar| match &self.active {
                        Some(job) => bar.child(self.active_strip(job, cx)),
                        None if self.auxiliary.is_some() => bar.child(self.work_strip(cx)),
                        // A close vetoed by a paste that is still reading the
                        // clipboard has no job to describe yet.
                        None if self.close_requested => bar.child(
                            div()
                                .debug_selector(|| "file-ops-close-waiting".into())
                                .child(
                                    "A paste is waiting for the clipboard. Wait before closing.",
                                ),
                        ),
                        None => bar.child(self.outcome_strip(cx)),
                    }),
            );
        // The idle branch renders no animated element, so the bar rises in again
        // each time the queue leaves idle.
        motion::enter(bar, "file-ops-enter", Enter::Rise, Speed::Fast, cx)
    }
}

async fn yield_to_ui() {
    let mut yielded = false;
    futures::future::poll_fn(|cx| {
        if std::mem::replace(&mut yielded, true) {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}

fn label(kind: TransferKind) -> &'static str {
    match kind {
        TransferKind::Copy => "Copy",
        TransferKind::Move => "Move",
        TransferKind::Duplicate => "Duplicate",
        TransferKind::Trash => "Trash",
    }
}
