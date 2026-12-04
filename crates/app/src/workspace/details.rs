use super::Workspace;
use crate::actions::ResetColumnWidths;
use crate::file_list::update_widths;
use file_explorer_core::state::ColumnWidths;
use gpui_kit::{App, Context, Window};

impl Workspace {
    pub fn column_widths(&self, cx: &App) -> ColumnWidths {
        *self.column_widths.read(cx)
    }

    pub fn set_column_widths(&mut self, widths: ColumnWidths, cx: &mut Context<Self>) {
        update_widths(&self.column_widths, widths, cx);
    }

    pub(super) fn reset_column_widths(
        &mut self,
        _: &ResetColumnWidths,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_column_widths(ColumnWidths::default(), cx);
    }
}
