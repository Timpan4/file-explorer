//! The bottom bar: the filter input, the last error, folder and file counts, and the
//! load status. Also owns type-to-filter from the list.

use super::toolbar::TOOL_GAP;
use super::{DENSITY_STEP_PX, Panel, shaped_width};
use crate::actions::*;
use crate::glass::{Glass, GlassStyled as _};
use crate::pane::LoadState;
use file_explorer_core::ViewMode;
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, Size};
use gpui_kit::{
    Action, Context, Div, Entity, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Pixels, Rems, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Window, container_query, div, prelude::FluentBuilder as _, px,
};

/// Shorter than the bars above the list: it holds one 24px field and small labels.
const BOTTOM_HEIGHT: Pixels = px(30.0);
const FILTER_WIDTH: Pixels = px(240.0);
/// `gap_3` between bottom bar items.
const BOTTOM_GAP: Pixels = px(12.0);
/// `Icon::xsmall` (`size_3`) and the `w_2` spacer in the counts.
const COUNT_ICON: Pixels = px(12.0);
const COUNT_SPACER: Pixels = px(8.0);
/// GPUI Kit's small `Input`: `text_sm`, a `size_3p5` prefix icon, and a 4px gap.
const INPUT_FONT: Rems = Rems(0.875);
const INPUT_ICON: Pixels = px(14.0);
const INPUT_GAP: Pixels = px(4.0);
/// Square buttons of the view switcher; they fit the bar with room to spare.
const VIEW_BUTTON: Pixels = px(22.0);

impl Panel {
    pub(super) fn sync_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        let filter = self.active_pane().read(cx).filter().to_string();
        self.filter
            .update(cx, |input, cx| input.set_value(filter, window, cx));
    }

    pub fn set_filter(&self, filter: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.with_pane(cx, |pane, cx| pane.set_filter(filter, cx));
        self.sync_filter(window, cx);
    }

    pub(super) fn on_filter_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let filter = input.read(cx).value().to_string();
                self.with_pane(cx, |pane, cx| pane.set_filter(&filter, cx));
            }
            InputEvent::PressEnter { .. } => {
                self.with_pane(cx, |pane, cx| pane.move_cursor_to(0, false, cx));
                self.focus_list(window, cx);
            }
            _ => {}
        }
    }

    /// Typing a printable character in the list starts filtering, as in File Pilot:
    /// the character goes to the filter and focus follows it.
    pub(super) fn type_to_filter(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only the list itself; an editor inside it (inline rename) keeps its keys.
        if !self.active_pane().read(cx).focus.is_focused(window) {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let Some(typed) = keystroke.key_char.as_deref() else {
            return;
        };
        if typed.trim().is_empty() || typed.chars().any(char::is_control) {
            return;
        }
        let filter = format!("{}{typed}", self.filter.read(cx).value());
        self.set_filter(&filter, window, cx);
        self.filter.update(cx, |input, cx| input.focus(window, cx));
        cx.stop_propagation();
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_filter("", window, cx);
        self.focus_list(window, cx);
    }

    pub(super) fn render_bottom_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let toggles = self.render_view_toggles(cx);
        let zoom = self.render_zoom(cx);
        let theme = cx.theme();
        let pane = self.active_pane().read(cx);
        let counts = pane.counts();
        let mut status = Vec::new();
        if counts.selected > 0 {
            status.push(format!("{} selected", counts.selected));
        }
        if pane.show_hidden() {
            status.push("hidden shown".into());
        }
        match pane.load_state() {
            LoadState::Loading { .. } => status.push("loading".into()),
            LoadState::Ready { took } => status.push(format!("{} ms", took.as_millis())),
            LoadState::Failed(_) => {}
        }

        let status: SharedString = status.join("  ·  ").into();
        let folders: SharedString = format!("{}/{}", counts.visible_folders, counts.folders).into();
        let files: SharedString = format!("{}/{}", counts.visible_files, counts.files).into();
        let filter = div()
            .debug_selector(|| "filter-input".into())
            .flex_basis(FILTER_WIDTH)
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.clear_filter(window, cx)))
            .child(
                Input::new(&self.filter)
                    .small()
                    .rounded_full()
                    .prefix(Icon::new(IconName::Search).small()),
            );
        let error = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(theme.danger)
            .when_some(self.error.clone(), |el, error| el.child(error));

        div()
            .flex_none()
            .h(BOTTOM_HEIGHT)
            .px_1p5()
            .border_t_1()
            .border_color(Glass::of(cx).hairline)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(container_query(move |size, window, _| {
                // The filter and the view toggles always stay. As the bar narrows the
                // status goes first, then the counts, then the grid zoom.
                let font_size = window.text_style().font_size.to_pixels(window.rem_size());
                let input_font = INPUT_FONT.to_pixels(window.rem_size());
                let filter_floor = shaped_width(window, "Filter".into(), input_font)
                    + INPUT_ICON
                    + INPUT_GAP
                    + (Size::Small.input_px() + px(1.0)) * 2.0;
                let counts_width = shaped_width(window, folders.clone(), font_size)
                    + shaped_width(window, files.clone(), font_size)
                    + COUNT_ICON * 2.0
                    + COUNT_SPACER
                    + TOOL_GAP * 4.0;
                let status_width = shaped_width(window, status.clone(), font_size);
                // Filter, error slot, and toggles always take their room. Each later
                // item shows only when it and every item before it fit.
                let mut used = filter_floor + BOTTOM_GAP * 2.0 + VIEW_BUTTON * 2.0 + TOOL_GAP;
                let mut room = true;
                let mut fit = |width: Pixels| {
                    room = room && size.width >= used + width;
                    if room {
                        used += width;
                    }
                    room
                };
                // Minus, scale, plus, and the gap before the toggles; inside the view
                // group, so no bar gap.
                let zoom = zoom.and_then(|(zoom, density)| {
                    let width = VIEW_BUTTON * 2.0
                        + shaped_width(window, density, font_size)
                        + TOOL_GAP * 3.0;
                    fit(width).then_some(zoom)
                });
                let show_counts = fit(BOTTOM_GAP + counts_width);
                let show_status = !status.is_empty() && fit(BOTTOM_GAP + status_width);
                let view = div()
                    .debug_selector(|| "bottom-view".into())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(TOOL_GAP)
                    .when_some(zoom, |el, zoom| el.child(zoom))
                    .child(toggles);
                div()
                    .flex()
                    .items_center()
                    .size_full()
                    .gap(BOTTOM_GAP)
                    .child(filter.min_w(filter_floor))
                    .child(error)
                    .when(show_counts, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "bottom-counts".into())
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(TOOL_GAP)
                                .child(Icon::new(IconName::Folder).xsmall())
                                .child(folders)
                                .child(div().w(COUNT_SPACER))
                                .child(Icon::new(IconName::File).xsmall())
                                .child(files),
                        )
                    })
                    .when(show_status, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "bottom-status".into())
                                .flex_none()
                                .child(status),
                        )
                    })
                    .child(view)
            }))
    }

    /// The tile scale and its zoom buttons, with the scale label, in the grid only.
    fn render_zoom(&self, cx: &mut Context<Self>) -> Option<(Div, SharedString)> {
        let ViewMode::Grid(density) = self.view_mode else {
            return None;
        };
        let density = SharedString::from(format!("{}%", density.percentage()));
        let zoom = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(TOOL_GAP)
            .child(view_button(
                "zoom-out",
                AssetIcon::Minus,
                "Smaller tiles",
                &ZoomOut,
                false,
                cx,
                |this, cx| this.zoom(Some(-DENSITY_STEP_PX), cx),
            ))
            .child(
                div()
                    .debug_selector(|| "grid-density".into())
                    .flex_none()
                    .child(density.clone()),
            )
            .child(view_button(
                "zoom-in",
                AssetIcon::Plus,
                "Larger tiles",
                &ZoomIn,
                false,
                cx,
                |this, cx| this.zoom(Some(DENSITY_STEP_PX), cx),
            ));
        Some((zoom, density))
    }

    /// The Details and Grid toggles, which stay at every bar width.
    fn render_view_toggles(&self, cx: &mut Context<Self>) -> Div {
        let grid = matches!(self.view_mode, ViewMode::Grid(_));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(TOOL_GAP)
            .child(view_button(
                "view-details",
                AssetIcon::List,
                "Details view",
                &ViewDetails,
                !grid,
                cx,
                |this, cx| this.set_view_mode(ViewMode::Details, cx),
            ))
            .child(view_button(
                "view-grid",
                AssetIcon::LayoutGrid,
                "Grid view",
                &ViewGrid,
                grid,
                cx,
                |this, cx| this.set_view_mode(ViewMode::Grid(this.density), cx),
            ))
    }
}

fn view_button(
    id: &'static str,
    icon: AssetIcon,
    label: &'static str,
    action: &'static dyn Action,
    active: bool,
    cx: &mut Context<Panel>,
    on_click: impl Fn(&mut Panel, &mut Context<Panel>) + 'static,
) -> Stateful<Div> {
    let theme = cx.theme();
    let hover = Glass::of(cx).hover;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(VIEW_BUTTON)
        .rounded(px(4.0))
        .cursor_pointer()
        .text_color(if active {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .when(active, |el| el.glass_raised(cx))
        .when(!active, |el| {
            el.hover(|style| style.bg(hover).text_color(theme.foreground))
        })
        .child(Icon::new(icon).xsmall())
        .tooltip(move |window, cx| {
            Tooltip::new(label)
                .action(action, Some(PANEL))
                .build(window, cx)
        })
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, VisualTestContext, px, size};

    /// Narrowing the bar drops the status, then the counts, then the grid zoom.
    /// The filter and both view toggles stay in Details and Grid at every width.
    #[gpui_kit::test]
    fn narrow_bar_keeps_the_view_toggles_and_drops_status_counts_then_zoom(
        cx: &mut TestAppContext,
    ) {
        use crate::workspace::SIDEBAR_WIDTH;

        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        std::fs::write(root.path().join("notes.txt"), "data").expect("write file");
        let (_, cx) = cx.add_window_view(|window, cx| {
            crate::Workspace::new(root.path().to_path_buf(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        let shown = |cx: &mut VisualTestContext, selector| cx.debug_bounds(selector).is_some();

        for (keys, grid) in [("ctrl-1", false), ("ctrl-2", true)] {
            cx.simulate_keystrokes(keys);
            let mut seen = Vec::new();
            for panel in (200..=900).step_by(10) {
                cx.simulate_resize(size(px(SIDEBAR_WIDTH + panel as f32), px(480.0)));
                cx.run_until_parked();
                let body = cx.debug_bounds("file-list-body").expect("list body");
                for selector in ["filter-input", "view-details", "view-grid"] {
                    let item = cx
                        .debug_bounds(selector)
                        .unwrap_or_else(|| panic!("{selector} hidden at {panel}px"));
                    assert!(item.right() <= body.right(), "{selector} overflows");
                }
                let zoom = shown(cx, "grid-density");
                let counts = shown(cx, "bottom-counts");
                let status = shown(cx, "bottom-status");
                assert!(!zoom || grid, "zoom in Details at {panel}px");
                assert!(!counts || zoom || !grid, "counts without zoom at {panel}px");
                assert!(!status || counts, "status without counts at {panel}px");
                let step = (zoom, counts, status);
                if seen.last() != Some(&step) {
                    seen.push(step);
                }
            }
            let expected = if grid {
                vec![
                    (false, false, false),
                    (true, false, false),
                    (true, true, false),
                    (true, true, true),
                ]
            } else {
                vec![
                    (false, false, false),
                    (false, true, false),
                    (false, true, true),
                ]
            };
            assert_eq!(seen, expected, "grid: {grid}");
        }
    }
}
