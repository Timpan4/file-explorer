//! Remember a tab's first visible entry, independent of grid column count.
use super::{Pane, PaneEvent};
use gpui_kit::{
    AnyElement, App, Bounds, Entity, IntoElement, Pixels, Point, UniformListDecoration,
    UniformListScrollHandle, WeakEntity, Window, div,
};
use std::ops::Range;

struct Viewport {
    pane: WeakEntity<Pane>,
    scroll: UniformListScrollHandle,
    columns: usize,
}

impl Pane {
    pub(crate) fn first_visible(&self) -> usize {
        self.first_visible
    }

    pub(crate) fn restore_viewport(&self, scroll: &UniformListScrollHandle, columns: usize) {
        let first = if self.filter().is_empty() {
            self.first_visible
        } else {
            0
        };
        self.viewport_restore.set(Some((first, columns)));
        scroll.scroll_to_item_strict(first / columns, gpui_kit::ScrollStrategy::Top);
    }

    pub(crate) fn viewport(
        pane: &Entity<Self>,
        scroll: &UniformListScrollHandle,
        columns: usize,
    ) -> impl UniformListDecoration + use<> {
        Viewport {
            pane: pane.downgrade(),
            scroll: scroll.clone(),
            columns,
        }
    }
}

// UniformList calls its row renderer for measurement as well as display.
// Its decoration runs only in prepaint, after applying deferred scrolls.
impl UniformListDecoration for Viewport {
    fn compute(
        &self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        offset: Point<Pixels>,
        height: Pixels,
        _: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        if !range.is_empty()
            && height > gpui_kit::px(0.)
            && let Some(pane) = self.pane.upgrade()
        {
            let state = pane.read(cx);
            let row = (-f32::from(offset.y) / f32::from(height)).floor() as usize;
            let first = row
                .saturating_mul(self.columns)
                .min(state.rows.len().saturating_sub(1));
            // Preserve a restored entry within the top row, or if the end
            // of the list prevented it from reaching the top.
            let clamped = state.viewport_restore.get() == Some((state.first_visible, self.columns))
                && state.first_visible > first
                && -offset.y >= self.scroll.0.borrow().base_handle.max_offset().y;
            if !clamped {
                state.viewport_restore.set(None);
            }
            let keep = clamped
                || (first..first.saturating_add(self.columns)).contains(&state.first_visible);
            if !keep
                && state.has_complete_listing()
                && matches!(state.load_state(), super::LoadState::Ready { .. })
                && state.filter().is_empty()
                && !state.projection_pending()
            {
                let scope = state.selection_scope();
                let pane = self.pane.clone();
                window.defer(cx, move |_, cx| {
                    let _ = pane.update(cx, |pane, cx| {
                        if pane.selection_scope() == scope && pane.first_visible != first {
                            pane.first_visible = first;
                            cx.emit(PaneEvent::Scrolled);
                        }
                    });
                });
            }
        }
        div().into_any_element()
    }
}
