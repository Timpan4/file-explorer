//! File operations started from the pane: new folder and trash.

use super::{Pane, PaneEvent};
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::{AppContext as _, Context, Task, Window};

impl Pane {
    /// Creates a folder in the current folder, selects it once listed, and starts
    /// renaming it.
    pub fn new_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<String, FsError>> {
        self.create_entry(fs::create_folder, window, cx)
    }

    pub fn trash_selected(&mut self, cx: &mut Context<Self>) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        // Keep the cursor near where the deleted rows were.
        let next = self
            .selection
            .cursor_position(&self.rows)
            .and_then(|position| {
                self.rows[position..]
                    .iter()
                    .find(|entry| !self.selection.is_selected(**entry))
            })
            .map(|&entry| self.listing.entries[entry as usize].raw_name.clone());
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { fs::trash(&paths) }).await;
            this.update(cx, |pane, cx| {
                if let Err(error) = result {
                    cx.emit(PaneEvent::Failed(error.to_string()));
                }
                pane.select_after_load = next;
                pane.refresh(cx);
            })
            .ok();
        })
        .detach();
    }
}
