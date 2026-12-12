//! Workspace routing and worker lifecycle for batch rename and its in-memory undo.

mod dialog;

use self::dialog::Dialog;
use super::{Workspace, overlays::Overlay};
use crate::actions::{OpenBatchRename, Rename, UndoBatchRename};
use crate::pane::{BatchSelection, Pane, PaneEvent};
use file_explorer_core::batch_rename::{Plan, Rule};
use file_explorer_fs::{CancelFlag, batch_rename::Snapshot};
use gpui_kit::base::Root;
use gpui_kit::component::{WindowExt as _, notification::NotificationType};
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::Ordering::Relaxed};

#[derive(Default)]
pub(super) struct BatchRename {
    pending: Option<Arc<CancelFlag>>,
    #[cfg(test)]
    completion_gate: Option<futures::channel::oneshot::Receiver<()>>,
}

impl Drop for BatchRename {
    fn drop(&mut self) {
        if let Some(cancel) = &self.pending {
            cancel.store(true, Relaxed);
        }
    }
}

enum Event {
    Apply { snapshot: Arc<Snapshot>, plan: Plan },
    Cancel,
}

struct Refresh {
    dir: PathBuf,
    directory_id: Option<(u64, u64)>,
    panes: Vec<(WeakEntity<Pane>, BatchSelection, u64)>,
}

impl Refresh {
    fn finish(mut self, applied: bool, cx: &mut App) -> PathBuf {
        for pane in Workspace::live_panes_in(&self.dir, self.directory_id, None, cx) {
            let previous = self
                .panes
                .iter()
                .position(|(view, _, _)| view.entity_id() == pane.entity_id())
                .map(|index| self.panes.swap_remove(index));
            pane.update(cx, |pane, cx| {
                if applied
                    && pane.has_complete_listing()
                    && let Some((_, selection, revision)) = previous
                {
                    pane.refresh_batch_selection_at_revision(selection, revision, cx);
                } else {
                    pane.refresh(cx);
                }
            });
        }
        self.dir
    }
}

impl Workspace {
    fn batch_dialog(&self) -> Option<Entity<Dialog>> {
        self.overlay
            .as_ref()?
            .view
            .clone()
            .downcast::<Dialog>()
            .ok()
    }

    pub(super) fn batch_dialog_open(&self) -> bool {
        self.batch_dialog().is_some()
    }

    pub(super) fn batch_rename_on_f2(
        &mut self,
        _: &Rename,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        if pane.read(cx).selection().len() >= 2 {
            cx.stop_propagation();
            self.open_batch_rename(Rule::default(), window, cx);
        }
    }

    pub(super) fn batch_rename_command(
        &mut self,
        _: &OpenBatchRename,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_batch_rename(Rule::default(), window, cx);
    }

    /// Opens the batch rename dialog with an initial rule and the active pane's selection.
    pub fn open_batch_rename(&mut self, rule: Rule, window: &mut Window, cx: &mut Context<Self>) {
        if self.batch_rename.pending.is_some() || self.batch_dialog_open() {
            return;
        }
        let pane = self.active_pane(cx);
        let blocked = {
            let active = pane.read(cx);
            active.archive_action_error("Batch rename", active.dir())
        };
        if let Some(message) = blocked {
            self.active_panel()
                .update(cx, |panel, cx| panel.show_action_error(message, cx));
            return;
        }
        let active = pane.read(cx);
        if !active.has_complete_listing() {
            return;
        }
        let sources: Vec<_> = active
            .selection()
            .selected_in(active.rows())
            .into_iter()
            .map(|index| active.entries()[index as usize].clone())
            .collect();
        if sources.len() < 2 {
            return;
        }
        if let Some(missing) = sources.iter().find(|entry| entry.identity.is_none()) {
            let message = if active.is_loading() {
                "Batch rename: file details are still loading. Try again in a moment.".into()
            } else {
                format!(
                    "Batch rename: {} changed or couldn't be read. Refresh (F5) and try again.",
                    missing.raw_name.display()
                )
            };
            self.active_panel()
                .update(cx, |panel, cx| panel.show_action_error(message, cx));
            return;
        }
        let expected = sources
            .iter()
            .filter_map(|entry| Some((entry.raw_name.clone(), entry.identity?)))
            .collect();
        let dir = active.dir().to_owned();
        let view =
            cx.new(|cx| Dialog::new(dir.clone(), sources, expected, rule, &pane, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            move |workspace, dialog, event, window, cx| {
                if workspace.batch_dialog().as_ref() != Some(dialog) {
                    return;
                }
                match event {
                    Event::Apply { snapshot, plan } => workspace.apply_batch(
                        &dir,
                        dialog,
                        snapshot.clone(),
                        plan.clone(),
                        window,
                        cx,
                    ),
                    Event::Cancel => {
                        if let Some(cancel) = &workspace.batch_rename.pending {
                            cancel.store(true, Relaxed);
                        }
                        workspace.close_batch_dialog(window, cx);
                    }
                }
            },
        );
        self.index_lookup = None;
        self.overlay = Some(Overlay::new(view.into(), vec![subscription]));
        cx.notify();
    }

    fn close_batch_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        self.focus_list(window, cx);
        cx.notify();
    }

    fn batch_refresh(
        &self,
        dir: &Path,
        directory_id: Option<(u64, u64)>,
        plan: &Plan,
        cx: &Context<Self>,
    ) -> Refresh {
        let panes = Self::live_panes_in(dir, directory_id, Some((self, cx.entity_id())), cx)
            .into_iter()
            .filter_map(|pane| {
                let active = pane.read(cx);
                active.has_complete_listing().then(|| {
                    (
                        pane.downgrade(),
                        active.batch_selection(plan),
                        active.selection_revision(),
                    )
                })
            })
            .collect();
        Refresh {
            directory_id,
            dir: dir.to_owned(),
            panes,
        }
    }

    fn apply_batch(
        &mut self,
        dir: &Path,
        dialog: &Entity<Dialog>,
        snapshot: Arc<Snapshot>,
        plan: Plan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.batch_rename.pending.is_some() {
            return;
        }
        let cancel = Arc::new(CancelFlag::default());
        let queue = self.file_ops.clone();
        let Some(revision) =
            queue.update(cx, |queue, cx| queue.begin_batch(cancel.clone(), false, cx))
        else {
            dialog.update(cx, |dialog, cx| {
                dialog.failed(
                    "Wait for the current file operation to finish.".into(),
                    true,
                    None,
                    cx,
                )
            });
            return;
        };
        #[cfg(test)]
        let gate = self.batch_rename.completion_gate.take();
        self.batch_rename.pending = Some(cancel.clone());
        dialog.update(cx, |dialog, cx| dialog.set_running(window, cx));
        let refresh = self.batch_refresh(dir, Some(snapshot.directory_id()), &plan, cx);
        let count = plan.changed_count();
        let dialog = dialog.downgrade();
        cx.spawn_in(window, async move |this, cx| {
            let (result, listing) = cx
                .background_spawn({
                    let cancel = cancel.clone();
                    async move {
                        let result = snapshot.apply(&plan, &cancel);
                        let listing = if result.as_ref().is_err_and(|error| !error.cancelled) {
                            snapshot.observe().ok()
                        } else {
                            None
                        };
                        (result, listing)
                    }
                })
                .await;
            #[cfg(test)]
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            let (result, undo) = match result {
                Ok(undo) => (Ok(()), Some(undo)),
                Err(error) => (Err(error), None),
            };
            queue.update(cx, |queue, cx| queue.finish_batch(revision, undo, cx));
            let dir = AsyncApp::update(cx, |cx| refresh.finish(result.is_ok(), cx));
            this.update_in(cx, |workspace, window, cx| {
                if !workspace.complete_batch(&cancel) {
                    return;
                }
                let current = workspace.batch_dialog().is_some_and(|view| view == dialog);
                match result {
                    Ok(()) => {
                        if current {
                            workspace.close_batch_dialog(window, cx);
                        }
                        notice(format!("Renamed {count} entries"), window, cx);
                    }
                    Err(error) => {
                        let reason = format!("Batch rename in {} failed. {error}", dir.display());
                        let cancelled = error.cancelled && error.rollback.is_empty();
                        let keep_error = error.left_changes();
                        if cancelled {
                            notice("Batch rename cancelled".into(), window, cx);
                        } else if current {
                            dialog
                                .update(cx, |dialog, cx| {
                                    dialog.failed(reason, keep_error, listing, cx)
                                })
                                .ok();
                        } else {
                            workspace.report_batch_error(reason, cx);
                        }
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn undo_batch_rename(
        &mut self,
        _: &UndoBatchRename,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.batch_rename.pending.is_some() || self.batch_dialog_open() {
            return;
        }
        let cancel = Arc::new(CancelFlag::default());
        let Some((revision, undo)) = self
            .file_ops
            .update(cx, |queue, cx| queue.take_batch(cancel.clone(), cx))
        else {
            return;
        };
        self.batch_rename.pending = Some(cancel.clone());
        let count = undo.plan().changed_count();
        let refresh = self.batch_refresh(undo.dir(), Some(undo.directory_id()), undo.plan(), cx);
        let queue = self.file_ops.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (result, undo) = cx
                .background_spawn({
                    let cancel = cancel.clone();
                    async move { (undo.execute(&cancel), undo) }
                })
                .await;
            queue.update(cx, |queue, cx| {
                queue.finish_batch(
                    revision,
                    result
                        .as_ref()
                        .is_err_and(|error| !error.left_changes())
                        .then_some(undo),
                    cx,
                )
            });
            let dir = AsyncApp::update(cx, |cx| refresh.finish(result.is_ok(), cx));
            this.update_in(cx, |workspace, window, cx| {
                if !workspace.complete_batch(&cancel) {
                    return;
                }
                match result {
                    Ok(()) => {
                        notice(format!("Restored {count} names"), window, cx);
                    }
                    Err(error) => {
                        let reason =
                            format!("Undo batch rename in {} failed. {error}", dir.display());
                        workspace.report_batch_error(reason, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn complete_batch(&mut self, cancel: &Arc<CancelFlag>) -> bool {
        if self
            .batch_rename
            .pending
            .as_ref()
            .is_some_and(|pending| Arc::ptr_eq(pending, cancel))
        {
            self.batch_rename.pending = None;
            true
        } else {
            false
        }
    }

    fn report_batch_error(&self, reason: String, cx: &mut Context<Self>) {
        self.active_pane(cx)
            .update(cx, |_, cx| cx.emit(PaneEvent::Failed(reason)));
    }
}

fn notice(message: String, window: &mut Window, cx: &mut App) {
    if window.root::<Root>().flatten().is_some() {
        window.push_notification((NotificationType::Info, message), cx);
    }
}
