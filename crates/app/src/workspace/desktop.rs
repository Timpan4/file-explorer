use super::*;
use file_explorer_fs::launch::Targets;

impl Workspace {
    pub(super) fn archive_work(&self, extract: bool, cx: &mut Context<Self>) {
        use crate::file_ops::Work;
        let pane = self.active_pane(cx);
        let state = pane.read(cx);
        let mut paths = state.selected_paths();
        let error = if state.is_inside_archive() {
            Some("Navigate out of the archive before exporting it")
        } else if extract && paths.len() != 1 {
            Some("Select one archive to extract")
        } else if paths.is_empty() {
            Some("Select files or folders to compress")
        } else {
            None
        };
        if let Some(message) = error {
            self.active_panel()
                .update(cx, |panel, cx| panel.show_action_error(message.into(), cx));
        } else {
            let job = if extract {
                Work::Extract(paths.pop().expect("checked single selection"))
            } else {
                Work::Compress(paths)
            };
            self.file_ops.update(cx, |queue, cx| queue.work(job, cx));
        }
    }

    /// Reuse an existing tab for each folder and leave unrelated tabs alone.
    pub fn show_targets(&mut self, targets: Targets, window: &mut Window, cx: &mut Context<Self>) {
        self.startup_warnings.extend(targets.errors);
        let reveal_properties = targets.properties && !targets.folders.is_empty();
        for (dir, names) in targets.folders {
            if !self
                .active_panel()
                .read(cx)
                .panes()
                .any(|p| p.read(cx).matches_live_folder(&dir))
                && let Some(index) = self.panels.iter().position(|slot| {
                    slot.panel
                        .read(cx)
                        .panes()
                        .any(|pane| pane.read(cx).matches_live_folder(&dir))
                })
            {
                self.active = index;
            }
            self.recent.visit(&dir);
            self.active_panel()
                .update(cx, |panel, cx| panel.show_folder(dir, names, window, cx));
        }
        if reveal_properties && self.inspector.is_none() {
            self.open_inspector(cx);
        }
        self.focus_active(window, cx);
        window.activate_window();
    }
}
