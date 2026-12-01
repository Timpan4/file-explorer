//! Pane updates for folder creation and completed Trash jobs.

use super::Pane;
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::{AppContext as _, Context, Task, Window};
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::PathBuf;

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

    pub(crate) fn refresh_after_transfer(
        &mut self,
        trashed: &HashSet<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if !trashed.is_empty()
            && let Some(cursor) = self.selection.cursor_position(&self.rows)
            && trashed.contains(&self.entry_path(self.rows[cursor]))
        {
            self.select_after_load = self.rows[cursor..]
                .iter()
                .find(|&&entry| {
                    !self.selection.is_selected(entry) && !trashed.contains(&self.entry_path(entry))
                })
                .map(|&entry| self.listing.entries[entry as usize].raw_name.clone());
        }
        self.refresh(cx);
    }
}
