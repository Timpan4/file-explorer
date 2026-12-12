//! The status bar: folder and file counts, the selection and load status, and the
//! last error on the left; the view toggles and the grid zoom on the right.

use super::toolbar::TOOL_GAP;
use super::{DENSITY_STEP_PX, Panel, shaped_width};
use crate::actions::*;
use crate::glass::{Glass, GlassStyled as _};
use crate::pane::{Counts, LoadState};
use file_explorer_core::ViewMode;
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::label::Label;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::{
    Action, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, container_query, div,
    prelude::FluentBuilder as _, px,
};

/// A quiet strip below the list: one line of small labels and 22px buttons.
const BOTTOM_HEIGHT: Pixels = px(26.0);
/// `gap_3` between status bar items.
const BOTTOM_GAP: Pixels = px(12.0);
/// Square buttons of the view switcher; they fit the bar with room to spare.
const VIEW_BUTTON: Pixels = px(22.0);
const SEPARATOR: &str = "  ·  ";

/// "4 folders · 10 files", or "4/6 folders · 8/10 files" while the filter or the
/// hidden-file setting hides some.
fn counts_label(counts: &Counts) -> String {
    let part = |visible: usize, total: usize, noun: &str| {
        let plural = if total == 1 { "" } else { "s" };
        if visible == total {
            format!("{total} {noun}{plural}")
        } else {
            format!("{visible}/{total} {noun}{plural}")
        }
    };
    format!(
        "{}{SEPARATOR}{}",
        part(counts.visible_folders, counts.folders, "folder"),
        part(counts.visible_files, counts.files, "file"),
    )
}

impl Panel {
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

        let status: SharedString = status.join(SEPARATOR).into();
        let counts: SharedString = counts_label(&counts).into();
        let error = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(theme.danger)
            .when_some(
                self.error
                    .clone()
                    .or_else(|| pane.warning().map(str::to_owned)),
                |el, error| el.child(Label::new(error).text_color(theme.danger).truncate()),
            );

        div()
            .flex_none()
            .h(BOTTOM_HEIGHT)
            .px_2()
            .border_t_1()
            .border_color(Glass::of(cx).hairline)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(container_query(move |size, window, _| {
                // The view toggles always stay. As the bar narrows the status goes
                // first, then the counts, then the grid zoom.
                let font_size = window.text_style().font_size.to_pixels(window.rem_size());
                // The toggles and the gap before them always take their room; the
                // error slot between the two sides takes what is left.
                let mut used = VIEW_BUTTON * 2.0 + TOOL_GAP + BOTTOM_GAP;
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
                let show_counts = fit(shaped_width(window, counts.clone(), font_size) + BOTTOM_GAP);
                let show_status = !status.is_empty()
                    && fit(shaped_width(window, status.clone(), font_size) + BOTTOM_GAP);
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
                    .when(show_counts, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "bottom-counts".into())
                                .flex_none()
                                .child(counts),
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
                    .child(error)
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
    use super::counts_label;
    use crate::pane::Counts;
    use gpui_kit::{TestAppContext, VisualTestContext, px, size};

    #[test]
    fn counts_show_the_filtered_share_only_while_the_filter_hides_rows() {
        let counts = |visible_folders, folders, visible_files, files| {
            counts_label(&Counts {
                folders,
                files,
                visible_folders,
                visible_files,
                selected: 0,
            })
        };
        assert_eq!(counts(4, 4, 10, 10), "4 folders  ·  10 files");
        assert_eq!(counts(1, 1, 1, 1), "1 folder  ·  1 file");
        assert_eq!(counts(0, 0, 0, 0), "0 folders  ·  0 files");
        assert_eq!(counts(4, 6, 8, 10), "4/6 folders  ·  8/10 files");
    }

    /// Narrowing the bar drops the status, then the counts, then the grid zoom.
    /// Both view toggles stay at the right edge in Details and Grid at every width,
    /// and the counts sit left of the status.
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
            for panel in (100..=900).step_by(10) {
                cx.simulate_resize(size(px(SIDEBAR_WIDTH + panel as f32), px(480.0)));
                cx.run_until_parked();
                let body = cx.debug_bounds("file-list-body").expect("list body");
                for selector in ["view-details", "view-grid"] {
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
                if let (Some(counts), Some(status)) = (
                    cx.debug_bounds("bottom-counts"),
                    cx.debug_bounds("bottom-status"),
                ) {
                    assert!(counts.right() <= status.left(), "status overlaps counts");
                }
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
