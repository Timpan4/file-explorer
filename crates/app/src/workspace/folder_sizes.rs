use super::Workspace;
use crate::actions::ToggleFolderSizes;
use crate::pane::Pane;
use gpui_kit::{Context, Entity, Window};

impl Workspace {
    pub fn show_folder_sizes(&self) -> bool {
        self.show_folder_sizes
    }

    pub fn set_show_folder_sizes(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_folder_sizes == show {
            return;
        }
        self.show_folder_sizes = show;
        for slot in &self.panels {
            let panes: Vec<_> = slot.panel.read(cx).panes().cloned().collect();
            for pane in panes {
                self.sync_folder_sizes(&pane, cx);
            }
        }
        self.remember_session(cx);
        cx.notify();
    }

    pub(super) fn sync_folder_sizes(&self, pane: &Entity<Pane>, cx: &mut Context<Self>) {
        if pane.read(cx).show_folder_sizes() != self.show_folder_sizes {
            pane.update(cx, |pane, cx| {
                pane.set_show_folder_sizes(self.show_folder_sizes, cx)
            });
        }
    }

    pub(super) fn toggle_folder_sizes(
        &mut self,
        _: &ToggleFolderSizes,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_show_folder_sizes(!self.show_folder_sizes, cx);
    }
}
