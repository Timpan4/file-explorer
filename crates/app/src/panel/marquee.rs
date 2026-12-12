//! Selection starts in a list gutter, below the last row, or between tiles.
//! Entry drags keep their normal GPUI route.
use super::Panel;
use crate::file_grid::HitRange;
use crate::{file_list::ROW_HEIGHT, glass::Glass, pane::Pane};
use file_explorer_core::{Selection, ViewMode};
use gpui_kit::{prelude::FluentBuilder as _, *};

pub(super) struct Marquee {
    pane: EntityId,
    scope: (u64, u64),
    layout: Option<crate::file_grid::GridLayout>,
    base: Selection,
    hits: Option<HitRange>,
    toggle: bool,
    start: Point<Pixels>,
    end: Point<Pixels>,
}

fn rectangle(start: Point<Pixels>, end: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(start.x.min(end.x), start.y.min(end.y)),
        size((end.x - start.x).abs(), (end.y - start.y).abs()),
    )
}

impl Panel {
    fn scrolling_area(&self, cx: &App) -> ScrollHandle {
        match self.view_mode {
            ViewMode::Details => self
                .active_pane()
                .read(cx)
                .scroll
                .0
                .borrow()
                .base_handle
                .clone(),
            ViewMode::Grid(_) => self.grid.scroll.0.borrow().base_handle.clone(),
        }
    }

    fn intersect(&self, area: Bounds<Pixels>, width: Pixels, len: usize) -> Option<HitRange> {
        match self.view_mode {
            ViewMode::Grid(_) => self.grid.layout().and_then(|l| l.intersect(area, len)),
            ViewMode::Details => {
                if area.right() < px(4.) || area.left() > width - px(4.) || area.bottom() < px(0.) {
                    return None;
                }
                let first = (f32::from(area.top()) / ROW_HEIGHT).floor() as usize;
                let last = (f32::from(area.bottom()) / ROW_HEIGHT).floor() as usize;
                (first < len).then(|| HitRange {
                    first,
                    last: last.min(len - 1),
                    columns: 1,
                    left: 0,
                    right: 0,
                })
            }
        }
    }

    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.marquee = None;
        let pane = self.active_pane().clone();
        let state = pane.read(cx);
        if !state.has_complete_listing() {
            return;
        }
        let scroll = self.scrolling_area(cx);
        let start = event.position - scroll.bounds().origin - scroll.offset();
        let hits = self.intersect(
            Bounds::new(start, Size::default()),
            scroll.bounds().size.width,
            state.rows().len(),
        );
        if hits.is_some() {
            return;
        }
        let base = if event.modifiers.control || event.modifiers.shift {
            state.selection().clone()
        } else {
            Selection::default()
        };
        self.marquee = Some(Marquee {
            pane: pane.entity_id(),
            scope: state.selection_scope(),
            layout: self.grid.layout(),
            base: base.clone(),
            hits,
            toggle: event.modifiers.control,
            start,
            end: start,
        });
        self.focus_list(window, cx);
        pane.update(cx, |pane, cx| pane.set_rectangle(base, cx));
        cx.notify();
    }

    fn motion(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.marquee.is_none() {
            return;
        }
        let pane = self.active_pane().clone();
        let scroll = self.scrolling_area(cx);
        let drag = self.marquee.as_mut().expect("checked above");
        let state = pane.read(cx);
        if event.pressed_button != Some(MouseButton::Left)
            || drag.pane != pane.entity_id()
            || drag.scope != state.selection_scope()
            || drag.layout != self.grid.layout()
        {
            self.release(cx);
            return;
        }
        drag.end = event.position - scroll.bounds().origin - scroll.offset();
        let rect = rectangle(drag.start, drag.end);
        let hits = self.intersect(rect, scroll.bounds().size.width, state.rows().len());
        if let Some(drag) = &mut self.marquee
            && hits != drag.hits
        {
            drag.hits = hits;
            let positions = hits
                .into_iter()
                .flat_map(|range| range.positions(state.rows().len()));
            let next = drag
                .base
                .rectangle(positions.map(|pos| state.rows()[pos]), drag.toggle);
            pane.update(cx, |pane, cx| pane.set_rectangle(next, cx));
        }
        cx.notify();
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.marquee.take().is_some() {
            cx.notify();
        }
    }

    fn selection_rect(&self, cx: &App) -> Option<Bounds<Pixels>> {
        let drag = self.marquee.as_ref()?;
        if drag.pane != self.active_pane().entity_id()
            || drag.start == drag.end
            || drag.layout != self.grid.layout()
            || drag.scope != self.active_pane().read(cx).selection_scope()
        {
            return None;
        }
        let offset = self.scrolling_area(cx).offset() + point(px(1.), px(1.));
        Some(rectangle(drag.start + offset, drag.end + offset))
    }
}

pub(super) fn bind(
    body: Stateful<Div>,
    pane: &Entity<Pane>,
    panel: &WeakEntity<Panel>,
    cx: &App,
) -> Stateful<Div> {
    let Some(owner) = panel.upgrade() else {
        return body;
    };
    if owner.read(cx).active_pane() != pane {
        return body;
    }
    let rect = owner.read(cx).selection_rect(cx);
    let press = panel.clone();
    let motion = panel.clone();
    let up = panel.clone();
    let out = panel.clone();
    let accent = Glass::of(cx).accent;
    body.overflow_hidden()
        .on_mouse_down(MouseButton::Left, move |event, w, cx| {
            press.update(cx, |p, cx| p.press(event, w, cx)).ok();
        })
        .on_mouse_move(move |event, _, cx| {
            if motion
                .upgrade()
                .is_some_and(|p| p.read(cx).marquee.is_some())
            {
                motion.update(cx, |p, cx| p.motion(event, cx)).ok();
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            up.update(cx, Panel::release).ok();
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            out.update(cx, Panel::release).ok();
        })
        .when_some(rect, |body, r| {
            body.child(
                div()
                    .absolute()
                    .debug_selector(|| "selection-rectangle".into())
                    .top(r.top())
                    .left(r.left())
                    .w(r.size.width.max(px(1.)))
                    .h(r.size.height.max(px(1.)))
                    .bg(accent.opacity(0.13))
                    .border_1()
                    .border_color(accent),
            )
        })
}
