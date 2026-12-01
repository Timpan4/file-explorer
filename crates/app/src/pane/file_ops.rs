//! File operations started from the pane: new folder and trash.

use super::{Pane, PaneEvent};
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::{AppContext as _, Context, Task, Window};
use std::ffi::OsString;

impl Pane {
    /// Creates a folder in the current folder, selects it once listed, and starts
    /// renaming it.
    pub fn new_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<String, FsError>> {
        let dir = self.dir().to_path_buf();
        let window = window.window_handle();
        cx.spawn(async move |this, cx| {
            let name = {
                let dir = dir.clone();
                cx.background_spawn(async move { fs::create_folder(&dir) })
                    .await?
            };
            this.update(cx, |pane, cx| {
                if pane.dir() == dir {
                    let raw_name = OsString::from(&name);
                    pane.select_after_load = Some(raw_name.clone());
                    pane.rename_after_load = Some((raw_name, window));
                    pane.refresh(cx);
                }
            })
            .ok();
            Ok(name)
        })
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
