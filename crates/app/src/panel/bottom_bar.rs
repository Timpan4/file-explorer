//! The bottom bar: the filter input, the last error, folder and file counts, and the
//! load status. Also owns type-to-filter from the list.

use super::toolbar::TOOL_GAP;
use super::{BAR_HEIGHT, DENSITY_STEP_PX, Panel, shaped_width};
use crate::actions::*;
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
        let (view, view_buttons, density) = self.render_view_switcher(cx);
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
            .h(px(BAR_HEIGHT))
            .px_2()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(container_query(move |size, window, _| {
                // The filter keeps room for its placeholder. The counts, then the
                // status, give way first.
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
                let view_width = VIEW_BUTTON * view_buttons as f32
                    + TOOL_GAP * view_buttons.saturating_sub(1) as f32
                    + density.as_ref().map_or(px(0.0), |density| {
                        shaped_width(window, density.clone(), font_size) + TOOL_GAP
                    });
                // The error slot sits after the filter, so every item past it adds a gap.
                // The view switcher goes first, then the counts and the status.
                let show_view = size.width >= filter_floor + BOTTOM_GAP * 2.0 + view_width;
                let view_used = if show_view {
                    view_width + BOTTOM_GAP
                } else {
                    px(0.0)
                };
                let show_counts =
                    size.width >= filter_floor + BOTTOM_GAP * 2.0 + view_used + counts_width;
                let show_status = show_counts
                    && !status.is_empty()
                    && size.width
                        >= filter_floor
                            + BOTTOM_GAP * 3.0
                            + view_used
                            + counts_width
                            + status_width;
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
                    .when(show_view, |el| el.child(view))
            }))
    }

    /// Details and grid toggles, plus the tile scale and its zoom buttons in the
    /// grid. Returns the element, its button count, and the scale label.
    fn render_view_switcher(&self, cx: &mut Context<Self>) -> (Div, usize, Option<SharedString>) {
        let grid = matches!(self.view_mode, ViewMode::Grid(_));
        let density = match self.view_mode {
            ViewMode::Grid(density) => {
                Some(SharedString::from(format!("{}%", density.percentage())))
            }
            ViewMode::Details => None,
        };
        let mut buttons = 2;
        let mut view = div()
            .debug_selector(|| "bottom-view".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(TOOL_GAP);
        if let Some(density) = density.clone() {
            buttons += 2;
            view = view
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
                        .child(density),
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
        }
        view = view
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
            ));
        (view, buttons, density)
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
        .when(active, |el| el.bg(theme.secondary))
        .hover(|style| style.bg(theme.secondary_hover))
        .child(Icon::new(icon).xsmall())
        .tooltip(move |window, cx| {
            Tooltip::new(label)
                .action(action, Some(PANEL))
                .build(window, cx)
        })
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
}
