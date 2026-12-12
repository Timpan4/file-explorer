//! Pane updates for folder creation and completed Trash jobs.

use super::Pane;
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::{Context, Task, Window};
use std::collections::HashSet;
use std::path::PathBuf;

impl Pane {
    /// Creates a folder in the current folder, selects it once listed, and starts
    /// renaming it.
    pub fn new_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<String, FsError>> {
        self.create_entry(fs::recovery::EntryEdit::create_folder, window, cx)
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
