//! The active tab's file list: keyboard actions on the list and the header, body,
//! and context-menu wiring around `file_list`.

use super::{Panel, context_menu};
use crate::actions::*;
use crate::file_list::{self, Columns, ROW_HEIGHT};
use crate::file_ops::{ClipboardMode, FileCommand};
use file_explorer_core::TransferKind;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Styled as _,
    Window, container_query, div, prelude::FluentBuilder as _,
};

impl Panel {
    fn page(&self, cx: &mut Context<Self>) -> isize {
        self.active_pane().read(cx).page_rows(ROW_HEIGHT) as isize
    }

    pub(super) fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.active_pane().clone();
        let state = pane.read(cx);
        let focus = state.focus.clone();
        let scroll = state.scroll.clone();
        let dimmed = state.is_showing_previous_folder();
        let pane_id = pane.entity_id();
        let panel = cx.weak_entity();
        let clipboard = self.clipboard.clone();
        div()
            .id("file-list")
            .key_context(FILE_LIST)
            .track_focus(&focus)
            .on_key_down(cx.listener(Self::type_to_filter))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when(dimmed, |el| el.opacity(0.5))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor(-1, false, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor(1, false, cx))
            }))
            .on_action(cx.listener(|this, _: &ExtendPrevious, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor(-1, true, cx))
            }))
            .on_action(cx.listener(|this, _: &ExtendNext, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor(1, true, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectPageUp, _, cx| {
                let page = this.page(cx);
                this.with_pane(cx, |p, cx| p.move_cursor(-page, false, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                let page = this.page(cx);
                this.with_pane(cx, |p, cx| p.move_cursor(page, false, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor_to(0, false, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor_to(usize::MAX, false, cx))
            }))
            .on_action(cx.listener(|this, _: &ExtendFirst, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor_to(0, true, cx))
            }))
            .on_action(cx.listener(|this, _: &ExtendLast, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor_to(usize::MAX, true, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.with_pane(cx, |p, cx| p.select_all(cx))
            }))
            .on_action(cx.listener(|this, _: &ClearSelection, _, cx| {
                this.with_pane(cx, |p, cx| p.clear_selection(cx))
            }))
            .on_action(cx.listener(|this, _: &OpenSelected, _, cx| {
                this.with_pane(cx, |p, cx| p.open_cursor(cx))
            }))
            .on_action(cx.listener(|this, _: &Rename, window, cx| {
                this.with_pane(cx, |p, cx| p.start_rename(window, cx))
            }))
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| {
                context_menu::copy_paths(&this.active_pane().read(cx).selected_paths(), cx);
            }))
            .on_action(cx.listener(|this, _: &TrashSelected, _, cx| {
                this.file_operation(cx, |pane| {
                    FileCommand::Transfer(TransferKind::Trash, pane.selected_paths())
                });
            }))
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| {
                this.file_operation(cx, |pane| {
                    FileCommand::Capture(ClipboardMode::Copy, pane.selected_paths())
                });
            }))
            .on_action(cx.listener(|this, _: &CutSelection, _, cx| {
                this.file_operation(cx, |pane| {
                    FileCommand::Capture(ClipboardMode::Cut, pane.selected_paths())
                });
            }))
            .on_action(cx.listener(|this, _: &PasteSelection, _, cx| {
                this.file_operation(cx, |pane| FileCommand::Paste(pane.dir().to_path_buf()));
            }))
            .on_action(cx.listener(|this, _: &DuplicateSelection, _, cx| {
                this.file_operation(cx, |pane| {
                    FileCommand::Transfer(TransferKind::Duplicate, pane.selected_paths())
                });
            }))
            .on_action(cx.listener(Self::open_keyboard_context_menu))
            .child(container_query(move |size, _window, cx| {
                let columns = Columns::fit(size.width);
                let row_panel = panel.clone();
                let folder_panel = panel.clone();
                let open_row_menu =
                    move |position,
                          event: &gpui_kit::MouseDownEvent,
                          window: &mut Window,
                          cx: &mut gpui_kit::App| {
                        row_panel
                            .update(cx, |this, cx| {
                                this.open_context_menu(
                                    pane_id,
                                    Some(position),
                                    event.position,
                                    window,
                                    cx,
                                )
                            })
                            .ok();
                    };
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(file_list::header(&pane, columns, cx))
                    .child(
                        div()
                            .id("file-list-body")
                            .debug_selector(|| "file-list-body".into())
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                                cx.stop_propagation();
                                folder_panel
                                    .update(cx, |this, cx| {
                                        this.open_context_menu(
                                            pane_id,
                                            None,
                                            event.position,
                                            window,
                                            cx,
                                        )
                                    })
                                    .ok();
                            })
                            .child(file_list::body(
                                &pane,
                                columns,
                                file_list::Interactions {
                                    open_context_menu: open_row_menu,
                                    panel: panel.clone(),
                                    clipboard: clipboard.clone(),
                                },
                                cx,
                            ))
                            .vertical_scrollbar(&scroll),
                    )
            }))
    }
}
