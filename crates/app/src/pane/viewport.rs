//! Remember a tab's first visible entry, independent of grid column count.
use super::{Pane, PaneEvent};
use gpui_kit::{App, Entity, UniformListScrollHandle, Window};
use std::ops::Range;

impl Pane {
    pub(crate) fn first_visible(&self) -> usize {
        self.first_visible
    }

    pub(crate) fn track_viewport(
        pane: &Entity<Self>,
        scroll: &UniformListScrollHandle,
        range: &Range<usize>,
        columns: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        let state = pane.read(cx);
        // GPUI measures the first row separately, before applying deferred scrolls.
        if range.is_empty()
            || (range.end == 1 && state.rows.len() > columns)
            || state.is_showing_previous_folder()
            || !matches!(state.load_state(), super::LoadState::Ready { .. })
            || !state.filter().is_empty()
            || state.projection_pending()
        {
            return;
        }
        let scroll = scroll.0.borrow();
        let Some(size) = scroll.last_item_size else {
            return;
        };
        // Account for padding. The prepaint range may include a sliver of the previous row.
        let height = f32::from(size.contents.height) / state.rows.len().div_ceil(columns) as f32;
        let row = (-f32::from(scroll.base_handle.offset().y) / height).floor() as usize;
        let first = row
            .saturating_mul(columns)
            .min(state.rows.len().saturating_sub(1));
        // Keep the original entry if it is in the first grid row, or if the
        // end of the list prevented it from reaching the top. A subsequent
        // window resize may lay the very same entries out in fewer columns.
        if state.first_visible >= first
            && (state.first_visible < first.saturating_add(columns)
                || -scroll.base_handle.offset().y >= scroll.base_handle.max_offset().y)
        {
            return;
        }
        let scope = state.selection_scope();
        let pane = pane.downgrade();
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
