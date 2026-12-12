//! Showing one entry found elsewhere (a search hit) in its folder, selected.

use super::Pane;
use gpui_kit::Context;
use std::path::PathBuf;

impl Pane {
    /// An external reveal can refer to several freshly downloaded items. Re-list
    /// once so we select from the same generation, even in an existing tab.
    pub(crate) fn reveal_names(&mut self, names: Vec<std::ffi::OsString>, cx: &mut Context<Self>) {
        self.leave_rename(cx);
        self.view.filter.clear();
        self.view.show_hidden |= names
            .iter()
            .any(|name| name.as_encoded_bytes().starts_with(b"."));
        self.select_after_load = None;
        self.pending_reveal = None;
        self.reveal_after_load = Some((names, self.selection_revision));
        self.load(cx);
        self.changed(cx);
    }

    /// Opens the folder holding `target` and selects `target` by its exact raw name.
    ///
    /// The filter is cleared and hidden files are shown when `target` itself is a dot
    /// name, so the row cannot be projected away. Only the name matters: the list
    /// filters the opened folder's rows, not the folders above it. In another folder the
    /// selection lands with the listing. In this folder it follows projection.
    pub fn reveal_path(&mut self, target: PathBuf, cx: &mut Context<Self>) {
        let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
            return;
        };
        let name = name.to_os_string();
        let hidden = name.as_encoded_bytes().starts_with(b".");
        if self.dir() != parent {
            self.navigate(parent.to_path_buf(), cx);
            // The folder's stored preferences may have hidden the target.
            self.view.show_hidden |= hidden;
            self.pending_reveal = Some((name, self.selection_revision));
            return;
        }

        self.leave_rename(cx);
        self.reveal_after_load = None;
        let already_visible = self.view.filter.is_empty()
            && (!hidden || self.view.show_hidden)
            && !self.is_showing_previous_folder()
            && !self.projection_pending()
            && !self.provisional;
        self.view.filter.clear();
        self.view.show_hidden |= hidden;
        // A visible row needs no projection. Preserve immediate selection
        // during refresh so it takes precedence over a pending batch remap.
        if already_visible
            && self
                .update_selection(|pane| pane.selection.select_name(&pane.listing.entries, &name))
        {
            self.pending_reveal = None;
            self.scroll_to_cursor();
            self.changed(cx);
            return;
        }
        self.pending_reveal = Some((name, self.selection_revision));
        if self.is_showing_previous_folder() || !self.listing.resolved || self.provisional {
            self.load(cx);
        } else {
            self.request_reprojection(true, cx);
            self.changed(cx);
        }
    }
}
