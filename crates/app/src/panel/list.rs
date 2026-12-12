//! The active tab's file list: keyboard actions on the list and the header, body,
//! and context-menu wiring around `file_list` and `file_grid`.

use super::{Panel, context_menu};
use crate::actions::*;
use crate::file_grid::{self, GridLayout};
use crate::file_list::{self, Columns, ROW_HEIGHT};
use crate::file_ops::{ClipboardMode, FileCommand};
use crate::pane::Pane;
use file_explorer_core::{GridDirection, TransferKind, ViewMode, grid_move};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{
    App, Context, Entity, EntityId, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, ScrollStrategy, Styled as _, UniformListScrollHandle, Window,
    container_query, div, prelude::FluentBuilder as _,
};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

/// The grid's own scroll position and last layout. `Pane` scrolls its handle by entry
/// position, which is a list item only in the details view; grid items are rows of
/// tiles.
#[derive(Clone, Default)]
pub(super) struct GridState {
    pub(super) scroll: UniformListScrollHandle,
    /// Layout of the last laid-out frame, so keyboard moves and the keyboard menu
    /// match what is shown.
    layout: Rc<Cell<Option<GridLayout>>>,
    /// What the grid last scrolled to show.
    followed: Rc<RefCell<Option<Followed>>>,
    restore: Rc<Cell<bool>>,
}

struct Followed {
    target: FollowTarget,
    /// The pane's revision when `target` was taken. While it holds, the target
    /// cannot have changed, so a render need not find the cursor again.
    revision: u64,
}

#[derive(PartialEq, Eq)]
struct FollowTarget {
    pane: EntityId,
    dir: PathBuf,
    cursor: Option<usize>,
    ready: bool,
    cols: usize,
}

impl GridState {
    pub(super) fn columns(&self) -> usize {
        self.layout.get().map_or(1, |layout| layout.cols.max(1))
    }

    pub(super) fn layout(&self) -> Option<GridLayout> {
        self.layout.get()
    }

    /// Scrolls to the cursor or the top on the next frame.
    pub(super) fn reset(&self, restore: bool) {
        self.restore.set(restore);
        self.followed.replace(None);
    }

    /// Keeps the cursor row in view when the cursor, column count, tab, or folder
    /// changes. Scrolling by wheel leaves those alone, so it is not undone.
    fn follow(&self, pane: &Entity<Pane>, layout: GridLayout, cx: &App) {
        self.layout.set(Some(layout));
        let state = pane.read(cx);
        let revision = state.revision();
        let mut followed = self.followed.borrow_mut();
        // Thumbnail updates re-render the grid without changing the pane.
        if followed.as_ref().is_some_and(|last| {
            last.revision == revision
                && last.target.pane == pane.entity_id()
                && last.target.cols == layout.cols
        }) {
            return;
        }
        let now = FollowTarget {
            pane: pane.entity_id(),
            dir: state.dir().to_path_buf(),
            ready: state.has_complete_listing(),
            cursor: state.selection().cursor_position(state.rows()),
            cols: layout.cols,
        };
        let last = followed.take().map(|last| last.target);
        if last.as_ref() != Some(&now) {
            let elsewhere = last.as_ref().is_none_or(|last| {
                last.pane != now.pane
                    || last.dir != now.dir
                    || last.cols != now.cols
                    || (!last.ready && now.ready)
            });
            let restore = now.ready && self.restore.replace(false);
            match now.cursor {
                _ if restore && state.filter().is_empty() => {
                    state.restore_viewport(&self.scroll, layout.cols)
                }
                _ if elsewhere
                    && now.ready
                    && state.filter().is_empty()
                    && last.as_ref().is_some_and(|prev| {
                        prev.pane != now.pane
                            || (prev.cols != now.cols
                                && prev.dir == now.dir
                                && prev.cursor == now.cursor)
                    }) =>
                {
                    state.restore_viewport(&self.scroll, layout.cols)
                }
                Some(position) => self
                    .scroll
                    .scroll_to_item(position / layout.cols, ScrollStrategy::Nearest),
                None if elsewhere && now.ready => state.restore_viewport(&self.scroll, layout.cols),
                None if elsewhere => self.scroll.scroll_to_item(0, ScrollStrategy::Top),
                None => {}
            }
        }
        *followed = Some(Followed {
            target: now,
            revision,
        });
    }
}

impl Panel {
    fn page(&self, cx: &mut Context<Self>) -> isize {
        self.active_pane().read(cx).page_rows(ROW_HEIGHT) as isize
    }

    /// Whole tile rows the grid viewport shows, at least one.
    fn grid_page(&self) -> usize {
        let viewport = self.grid.scroll.0.borrow().base_handle.bounds().size.height;
        let row = GridLayout::fit(gpui_kit::px(0.0), self.density).row_height();
        ((f32::from(viewport) / row).floor() as usize).max(1)
    }

    /// Moves the cursor: by `delta` rows in the details list, or toward `direction`
    /// in the grid.
    fn step(
        &mut self,
        delta: isize,
        direction: GridDirection,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        match self.view_mode {
            ViewMode::Details => self.with_pane(cx, |p, cx| p.move_cursor(delta, extend, cx)),
            ViewMode::Grid(_) => self.grid_step(direction, extend, cx),
        }
    }

    /// Moves the cursor to the first or last row in either view.
    fn jump(&mut self, last: bool, extend: bool, cx: &mut Context<Self>) {
        match self.view_mode {
            ViewMode::Details => {
                let position = if last { usize::MAX } else { 0 };
                self.with_pane(cx, |p, cx| p.move_cursor_to(position, extend, cx))
            }
            ViewMode::Grid(_) => {
                let direction = if last {
                    GridDirection::End
                } else {
                    GridDirection::Home
                };
                self.grid_step(direction, extend, cx)
            }
        }
    }

    /// Left and Right move only between grid tiles; the details list passes them on.
    fn step_sideways(&mut self, direction: GridDirection, extend: bool, cx: &mut Context<Self>) {
        if matches!(self.view_mode, ViewMode::Grid(_)) {
            self.grid_step(direction, extend, cx);
        } else {
            cx.propagate();
        }
    }

    fn grid_step(&mut self, direction: GridDirection, extend: bool, cx: &mut Context<Self>) {
        let pane = self.active_pane().read(cx);
        let current = pane.selection().cursor_position(pane.rows());
        let target = grid_move(current, pane.rows().len(), self.grid.columns(), direction);
        if let Some(target) = target {
            self.with_pane(cx, |p, cx| p.move_cursor_to(target, extend, cx));
        }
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
        let view_mode = self.view_mode;
        let header_resize = self.header_resize.clone();
        let grid = self.grid.clone();
        let thumbnails = self.thumbnails.clone();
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
                this.step(-1, GridDirection::Up, false, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                this.step(1, GridDirection::Down, false, cx)
            }))
            .on_action(cx.listener(|this, _: &ExtendPrevious, _, cx| {
                this.step(-1, GridDirection::Up, true, cx)
            }))
            .on_action(cx.listener(|this, _: &ExtendNext, _, cx| {
                this.step(1, GridDirection::Down, true, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                this.step_sideways(GridDirection::Left, false, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                this.step_sideways(GridDirection::Right, false, cx)
            }))
            .on_action(cx.listener(|this, _: &ExtendLeft, _, cx| {
                this.step_sideways(GridDirection::Left, true, cx)
            }))
            .on_action(cx.listener(|this, _: &ExtendRight, _, cx| {
                this.step_sideways(GridDirection::Right, true, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPageUp, _, cx| {
                let page = this.page(cx);
                let rows = this.grid_page();
                this.step(-page, GridDirection::PageUp { rows }, false, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                let page = this.page(cx);
                let rows = this.grid_page();
                this.step(page, GridDirection::PageDown { rows }, false, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.jump(false, false, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| this.jump(true, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendFirst, _, cx| this.jump(false, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendLast, _, cx| this.jump(true, true, cx)))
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
                let interactions = file_list::Interactions {
                    open_context_menu: open_row_menu,
                    panel: panel.clone(),
                    clipboard: clipboard.clone(),
                };
                let body = div()
                    .id("file-list-body")
                    .debug_selector(|| "file-list-body".into())
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        cx.stop_propagation();
                        folder_panel
                            .update(cx, |this, cx| {
                                this.open_context_menu(pane_id, None, event.position, window, cx)
                            })
                            .ok();
                    });
                let body = super::marquee::bind(body, &pane, &panel, cx);
                let list = div().flex().flex_col().size_full();
                match view_mode {
                    ViewMode::Details => {
                        let columns = Columns::fit(size.width, *header_resize.widths.read(cx));
                        let resize = header_resize.at_width(size.width);
                        list.child(file_list::header(&pane, columns, &resize, cx))
                            .child(
                                body.child(file_list::body(&pane, columns, interactions, cx))
                                    .vertical_scrollbar(&scroll),
                            )
                    }
                    ViewMode::Grid(density) => {
                        let layout = GridLayout::fit(size.width, density);
                        grid.follow(&pane, layout, cx);
                        list.child(
                            body.child(file_grid::body(
                                &pane,
                                layout,
                                &thumbnails,
                                &grid.scroll,
                                interactions,
                                cx,
                            ))
                            .vertical_scrollbar(&grid.scroll),
                        )
                    }
                }
            }))
    }
}
