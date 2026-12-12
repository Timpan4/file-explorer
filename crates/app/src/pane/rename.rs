//! Inline rename: the editor lifecycle and the filesystem rename it starts.

use super::{Pane, PaneEvent};
use file_explorer_core::{Entry, Selection, batch_rename::Plan};
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, Entity, Focusable as _, ScrollStrategy,
    Subscription, Window,
};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::sync::Arc;

/// An inline rename in progress. Keyed by raw entry name, not row, so a refresh that
/// reorders rows keeps the editor on the same entry.
pub(super) struct Rename {
    /// Folder the entry lives in. Commits use it, not the pane's current folder,
    /// because a blur can arrive after the pane navigated away.
    dir: PathBuf,
    /// The entry's name on disk; the rename targets exactly this.
    pub(super) raw_name: OsString,
    /// The entry's display name: the editor's starting text.
    name: String,
    input: Entity<InputState>,
    window: AnyWindowHandle,
    /// The filesystem rename is running. Enter is followed by the blur its own
    /// focus change causes; that blur must not start a second rename.
    pub(super) committing: bool,
    _subscription: Subscription,
}

/// One filesystem rename started from the editor `input`.
struct RenameRequest {
    dir: PathBuf,
    old_name: OsString,
    new_name: String,
    input: Entity<InputState>,
}

/// The selection before filesystem notifications can refresh any intermediate names.
pub(crate) struct BatchSelection {
    entries: Arc<[Entry]>,
    selection: Selection,
    names: HashMap<OsString, OsString>,
}

impl BatchSelection {
    pub(super) fn remap(&self, entries: &[Entry]) -> Selection {
        self.selection.remap_names(&self.entries, entries, |name| {
            self.names.get(name).map_or(name, OsString::as_os_str)
        })
    }
}

impl Pane {
    pub(crate) fn batch_selection(&self, plan: &Plan) -> BatchSelection {
        BatchSelection {
            entries: self.listing.entries.clone(),
            selection: self.selection.clone(),
            names: plan
                .renames()
                .iter()
                .map(|name| (name.old.clone(), name.new.clone()))
                .collect(),
        }
    }

    pub(crate) fn refresh_batch_selection(
        &mut self,
        selection: BatchSelection,
        cx: &mut Context<Self>,
    ) {
        self.batch_selection = Some(selection);
        self.refresh(cx);
    }

    /// The editor for the entry whose raw name is `name`, when it is being renamed.
    pub fn rename_input(&self, name: impl AsRef<OsStr>) -> Option<&Entity<InputState>> {
        self.rename
            .as_ref()
            .filter(|rename| rename.raw_name == name.as_ref())
            .map(|rename| &rename.input)
    }

    /// Display name of the entry being renamed.
    pub fn renaming(&self) -> Option<&str> {
        self.rename.as_ref().map(|rename| rename.name.as_str())
    }

    /// Starts renaming the cursor row, or refocuses its editor when it is already
    /// being renamed.
    pub fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.selection.cursor_position(&self.rows) else {
            return;
        };
        self.start_rename_at(position, window, cx);
    }

    pub(crate) fn start_rename_at(
        &mut self,
        position: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw_name = self.listing.entries[self.rows[position] as usize]
            .raw_name
            .clone();
        self.begin_rename(raw_name, window, cx);
    }

    pub(super) fn begin_rename(
        &mut self,
        raw_name: OsString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(message) =
            self.archive_action_error("Rename", &self.listing.dir.join(&raw_name))
        {
            cx.emit(PaneEvent::Failed(message));
            return;
        }
        if self.is_showing_previous_folder() {
            return;
        }
        let Some(entry) = self.listing.entries.iter().find(|e| e.raw_name == raw_name) else {
            return;
        };
        let name = entry.name.clone();
        let selection = entry.rename_selection();
        if let Some(rename) = &self.rename {
            if rename.raw_name == raw_name {
                let input = rename.input.clone();
                input.update(cx, |input, cx| input.focus(window, cx));
                return;
            }
            self.submit_rename(cx);
            self.rename = None;
        }
        if let Some(position) = self
            .rows
            .iter()
            .position(|&entry| self.listing.entries[entry as usize].raw_name == raw_name)
        {
            self.scroll
                .scroll_to_item(position, ScrollStrategy::Nearest);
        }

        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |input, cx| {
            input.set_value(name.clone(), window, cx);
            input.focus(window, cx);
            input.set_selected_range(selection, cx);
        });
        let subscription =
            cx.subscribe_in(&input, window, |pane, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => pane.commit_rename(window, cx),
                _ => {}
            });
        self.rename = Some(Rename {
            dir: self.listing.dir.clone(),
            raw_name,
            name,
            input,
            window: window.window_handle(),
            committing: false,
            _subscription: subscription,
        });
        self.changed(cx);
    }

    /// Applies the typed name (Enter, or focus leaving the editor). Empty or
    /// unchanged names close the editor without touching the filesystem.
    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.submit_rename(cx) {
            self.close_rename(window, cx);
        }
    }

    /// Closes the editor without renaming (Escape). Once the filesystem rename has
    /// started it can no longer be cancelled, so the editor stays until it ends.
    pub fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.rename.as_ref().is_some_and(|rename| rename.committing) {
            return;
        }
        self.close_rename(window, cx);
    }

    /// Closes the editor. The list takes focus back if the editor had it.
    fn close_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        if rename.input.read(cx).focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
        self.changed(cx);
    }

    /// Starts the filesystem rename for the typed name. Returns false when there is
    /// nothing to apply.
    fn submit_rename(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(rename) = &mut self.rename else {
            return false;
        };
        if rename.committing {
            return true;
        }
        let typed = rename.input.read(cx).value();
        // Compare untrimmed first: an existing name with edge whitespace is unchanged
        // when left as is, though the filesystem layer would trim it.
        let new_name = typed.trim().to_string();
        if typed.as_ref() == rename.name || new_name.is_empty() || new_name == rename.name {
            return false;
        }
        rename.committing = true;
        let request = RenameRequest {
            dir: rename.dir.clone(),
            old_name: rename.raw_name.clone(),
            new_name,
            input: rename.input.clone(),
        };
        let window = rename.window;
        let queue = crate::Workspace::shared_queue(cx);
        cx.spawn(async move |this, cx| {
            let result = {
                let (dir, old_name, new_name) = (
                    request.dir.clone(),
                    request.old_name.clone(),
                    request.new_name.clone(),
                );
                cx.background_spawn(async move {
                    let target = fs::rename(&dir, &old_name, &new_name)?;
                    let edit = fs::recovery::EntryEdit::record(&target, Some(dir.join(&old_name)));
                    Ok((target, edit))
                })
                .await
            };
            let result = result.map(|(target, edit)| {
                if let Some(queue) = queue {
                    queue.update(cx, |queue, cx| queue.record_edit(edit, cx));
                }
                target
            });
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |pane, cx| {
                        pane.finish_rename(request, result, window, cx)
                    })
                })
                .ok();
        })
        .detach();
        true
    }

    fn finish_rename(
        &mut self,
        request: RenameRequest,
        result: Result<PathBuf, FsError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The editor may have been replaced or closed while the rename ran.
        let current = self
            .rename
            .as_ref()
            .is_some_and(|rename| rename.input == request.input);
        match result {
            Ok(target) => {
                if current {
                    self.close_rename(window, cx);
                }
                if self.dir() == request.dir {
                    // Follow the entry to its new name unless the user moved on, for
                    // example by clicking another row, which is what committed it.
                    let cursor_on_entry = self
                        .selection
                        .cursor()
                        .and_then(|entry| self.listing.entries.get(entry as usize))
                        .is_some_and(|entry| entry.raw_name == request.old_name);
                    if cursor_on_entry {
                        self.select_after_load = target.file_name().map(OsStr::to_os_string);
                    }
                    self.refresh(cx);
                }
            }
            Err(error) => {
                cx.emit(PaneEvent::Failed(format!(
                    "Cannot rename {} to \"{}\": {error}",
                    request.dir.join(&request.old_name).display(),
                    request.new_name
                )));
                if let Some(rename) = self.rename.as_mut().filter(|_| current) {
                    rename.committing = false;
                    // Keep the typed text so it can be fixed. Take focus back only when
                    // it is still in this pane, not after a click into another control.
                    if self.focus.contains_focused(window, cx) {
                        let input = rename.input.clone();
                        input.update(cx, |input, cx| input.focus(window, cx));
                    }
                }
                self.changed(cx);
            }
        }
    }

    /// Applies a pending rename and closes the editor without a window, when the
    /// pane leaves the folder.
    pub(super) fn leave_rename(&mut self, cx: &mut Context<Self>) {
        self.submit_rename(cx);
        self.abandon_rename(cx);
    }

    /// Drops the editor. Its input may hold focus and no longer renders, so the
    /// list takes focus back on the next turn, when the window can be borrowed.
    pub(super) fn abandon_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        let input_focus = rename.input.read(cx).focus_handle(cx).clone();
        let list_focus = self.focus.clone();
        let window = rename.window;
        cx.spawn(async move |_, cx| {
            window
                .update(cx, |_, window, cx| {
                    if input_focus.is_focused(window) {
                        window.focus(&list_focus, cx);
                    }
                })
                .ok();
        })
        .detach();
        self.changed(cx);
    }
}
