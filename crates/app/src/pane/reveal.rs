//! Showing one entry found elsewhere (a search hit) in its folder, selected.

use super::Pane;
use gpui_kit::Context;
use std::path::{Component, Path, PathBuf};

/// Whether any part of `path` is a dot name, which the list hides by default.
fn has_hidden_component(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(name) => name.to_string_lossy().starts_with('.'),
        _ => false,
    })
}

impl Pane {
    /// Opens the folder holding `target` and selects `target` by its exact raw name.
    ///
    /// The filter is cleared and hidden files are shown when `target` or one of its
    /// folders is hidden, so the row cannot be projected away. In another folder the
    /// selection lands with the listing; in the current folder it applies now.
    pub fn reveal_path(&mut self, target: PathBuf, cx: &mut Context<Self>) {
        let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
            return;
        };
        let name = name.to_os_string();
        if has_hidden_component(&target) {
            // Set before navigating: the load projects with the view as it is now.
            self.view.show_hidden = true;
        }

        if self.dir() != parent {
            self.navigate(parent.to_path_buf(), cx);
            // Navigation clears any pending selection, so this goes after it.
            self.select_after_load = Some(name);
            return;
        }

        self.leave_rename(cx);
        self.view.filter.clear();
        self.reproject();
        let listed = !self.is_showing_previous_folder()
            && self.selection.select_name(&self.listing.entries, &name);
        if listed {
            self.scroll_to_cursor();
            self.changed(cx);
        } else {
            // The listing predates the entry or is still loading; select on arrival.
            self.select_after_load = Some(name);
            self.load(cx);
        }
    }
}
