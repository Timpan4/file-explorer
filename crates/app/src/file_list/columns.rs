use super::{BORDER_WIDTH, ROW_CHROME_WIDTH};
use crate::glass::Glass;
use file_explorer_core::state::{ColumnWidths, DetailColumn};
use gpui_kit::{
    App, AppContext as _, Context, Div, DragMoveEvent, Empty, Entity, EntityId,
    InteractiveElement as _, MouseButton, ParentElement as _, Pixels, Render, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use std::cell::Cell;
use std::rc::Rc;

/// Narrowest the name column may get before secondary columns are dropped.
const NAME_MIN_WIDTH: f32 = 200.0;
const HANDLE_WIDTH: f32 = 8.0;

/// The widths of the secondary columns that fit next to Name.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Columns {
    pub(super) modified: Option<f32>,
    pub(super) kind: Option<f32>,
    pub(super) size: Option<f32>,
}

impl Columns {
    /// Drops Type, then Size, then Modified until the name keeps `NAME_MIN_WIDTH`.
    pub(crate) fn fit(width: Pixels, widths: ColumnWidths) -> Self {
        let [modified, kind, size] = [
            DetailColumn::Modified,
            DetailColumn::Type,
            DetailColumn::Size,
        ]
        .map(|column| f32::from(widths.width(column)));
        let mut columns = Self {
            modified: Some(modified),
            kind: Some(kind),
            size: Some(size),
        };
        let mut name_width = f32::from(width) - ROW_CHROME_WIDTH - modified - kind - size;
        for column in [&mut columns.kind, &mut columns.size, &mut columns.modified] {
            if name_width >= NAME_MIN_WIDTH {
                break;
            }
            name_width += column.take().unwrap_or_default();
        }
        columns
    }

    fn max_drag_width(self, width: Pixels, column: DetailColumn) -> Option<i64> {
        let dragged = match column {
            DetailColumn::Modified => self.modified,
            DetailColumn::Type => self.kind,
            DetailColumn::Size => self.size,
        }?;
        let occupied = self.modified.unwrap_or_default()
            + self.kind.unwrap_or_default()
            + self.size.unwrap_or_default();
        let available = f32::from(width) - ROW_CHROME_WIDTH - NAME_MIN_WIDTH - occupied;
        Some((dragged + available).floor() as i64)
    }
}

/// Each panel tracks its own pointer gesture against the shared workspace widths.
#[derive(Clone)]
pub(crate) struct HeaderResize {
    pub(crate) widths: Entity<ColumnWidths>,
    press: Rc<Cell<Option<Press>>>,
    panel: EntityId,
    list_width: Pixels,
}

impl HeaderResize {
    pub(crate) fn new(widths: Entity<ColumnWidths>, panel: EntityId) -> Self {
        Self {
            widths,
            press: Rc::default(),
            panel,
            list_width: px(0.0),
        }
    }

    pub(crate) fn at_width(&self, list_width: Pixels) -> Self {
        Self {
            list_width,
            ..self.clone()
        }
    }

    pub(super) fn listen(&self, header: Div) -> Div {
        let resize = self.clone();
        header.on_drag_move(move |event: &DragMoveEvent<ResizeDrag>, _, cx| {
            let drag = event.drag(cx);
            if drag.panel == resize.panel {
                let column = drag.column;
                resize.drag_to(column, event.event.position.x, cx);
            }
        })
    }

    pub(super) fn handle(&self, column: DetailColumn, cx: &App) -> Stateful<Div> {
        let id = match column {
            DetailColumn::Modified => "resize-col-modified",
            DetailColumn::Type => "resize-col-type",
            DetailColumn::Size => "resize-col-size",
        };
        let hairline = Glass::of(cx).hairline;
        let press = self.clone();
        let drag = self.clone();
        div()
            .id(id)
            .debug_selector(move || id.into())
            .absolute()
            .left(px(-HANDLE_WIDTH / 2.0))
            .top_0()
            .bottom_0()
            .w(px(HANDLE_WIDTH))
            .occlude()
            .group("column-resize")
            .cursor_col_resize()
            .child(
                div()
                    .absolute()
                    .left(px(HANDLE_WIDTH / 2.0))
                    .top_1()
                    .bottom_1()
                    .w(px(BORDER_WIDTH))
                    .group_hover("column-resize", |style| style.bg(hairline)),
            )
            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                if event.click_count == 2 {
                    press.press.set(None);
                    press.set_width(column, column.default_width().into(), cx);
                } else {
                    let widths = *press.widths.read(cx);
                    // Fixed at mouse-down, so a column reappearing mid-drag cannot
                    // make the starting width unreachable.
                    let limit = Columns::fit(press.list_width, widths)
                        .max_drag_width(press.list_width, column);
                    press.press.set(limit.map(|limit| Press {
                        x: event.position.x,
                        panel_width: press.list_width,
                        width: widths.width(column),
                        limit,
                    }));
                }
            })
            .on_drag(
                ResizeDrag {
                    panel: self.panel,
                    column,
                },
                move |_, _, window, cx| {
                    drag.drag_to(column, window.mouse_position().x, cx);
                    cx.new(|_| DragPreview)
                },
            )
    }

    fn drag_to(&self, column: DetailColumn, x: Pixels, cx: &mut App) {
        let Some(press) = self.press.get() else {
            return;
        };
        // Name absorbs the change, so the fixed column's right edge stays put.
        let width = f32::from(press.width) + f32::from(press.x - x);
        // Preserve the starting set of visible columns while accounting for a panel resize.
        let shrink = f32::from(press.panel_width - self.list_width)
            .max(0.)
            .ceil() as i64;
        let limit = press.limit - shrink;
        if limit < i64::from(column.min_width()) {
            self.press.set(None);
            return;
        }
        self.set_width(column, (width.round() as i64).min(limit), cx);
    }

    fn set_width(&self, column: DetailColumn, width: i64, cx: &mut App) {
        let widths = self.widths.read(cx).with_width(column, width);
        update_widths(&self.widths, widths, cx);
    }
}

pub(crate) fn update_widths(current: &Entity<ColumnWidths>, widths: ColumnWidths, cx: &mut App) {
    if *current.read(cx) != widths {
        current.update(cx, |current, cx| {
            *current = widths;
            cx.notify();
        });
    }
}

#[derive(Clone, Copy)]
struct Press {
    panel_width: Pixels,
    x: Pixels,
    width: u16,
    limit: i64,
}

struct ResizeDrag {
    panel: EntityId,
    column: DetailColumn,
}

struct DragPreview;

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui_kit::IntoElement {
        Empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fit(width: f32, widths: ColumnWidths) -> (bool, bool, bool) {
        let columns = Columns::fit(px(width), widths);
        (
            columns.modified.is_some(),
            columns.kind.is_some(),
            columns.size.is_some(),
        )
    }

    #[gpui_kit::test]
    fn shrinking_below_the_drag_limit_keeps_the_shared_width(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            let widths = cx.new(|_| ColumnWidths::default());
            let gesture = HeaderResize::new(widths.clone(), widths.entity_id()).at_width(px(400.));
            gesture.press.set(Some(Press {
                x: px(100.),
                width: 140,
                limit: 140,
                panel_width: px(520.),
            }));
            gesture.drag_to(DetailColumn::Modified, px(120.), cx);
            assert_eq!(*widths.read(cx), ColumnWidths::default());
            assert!(gesture.press.get().is_none());
        });
    }

    #[test]
    fn columns_drop_type_then_size_then_modified() {
        let widths = ColumnWidths::default();
        let all = ROW_CHROME_WIDTH + NAME_MIN_WIDTH + 140.0 + 120.0 + 90.0;
        assert_eq!(fit(1600.0, widths), (true, true, true));
        assert_eq!(fit(960.0, widths), (true, true, true));
        assert_eq!(fit(all, widths), (true, true, true));
        assert_eq!(fit(all - 1.0, widths), (true, false, true));
        assert_eq!(fit(all - 121.0, widths), (true, false, false));
        assert_eq!(fit(all - 211.0, widths), (false, false, false));
    }

    #[test]
    fn wider_custom_columns_drop_at_their_new_thresholds() {
        let widths = ColumnWidths::new(470, 100, 56);
        let all = ROW_CHROME_WIDTH + NAME_MIN_WIDTH + 470.0 + 100.0 + 56.0;
        assert_eq!(fit(all, widths), (true, true, true));
        assert_eq!(fit(all - 1.0, widths), (true, false, true));
        assert_eq!(fit(all - 101.0, widths), (true, false, false));
        assert_eq!(fit(all - 157.0, widths), (false, false, false));
    }
}
