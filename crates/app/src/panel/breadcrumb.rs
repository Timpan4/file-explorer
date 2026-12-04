//! The clickable breadcrumb: path segments, their shaped widths, and which ancestors
//! fold into the overflow menu when the toolbar is narrow.

use super::{Panel, shaped_width};
use crate::glass::{self, Glass};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    App, ClickEvent, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const CRUMB_CHEVRON: Pixels = px(12.0);
const CRUMB_PAD: Pixels = px(6.0);
/// `px_1` around the breadcrumb's hover area.
pub(super) const CRUMB_INSET: Pixels = px(4.0);
const CRUMB_MENU: Pixels = px(24.0);

/// Laid-out width of each breadcrumb label, including its padding. GPUI rounds a
/// text element's width up to a whole pixel, so the shaped width is rounded the
/// same way; the fractions would otherwise add up to a truncated current folder.
pub(super) fn crumb_widths(segments: &[(SharedString, PathBuf)], window: &Window) -> Vec<Pixels> {
    let font_size = window.text_style().font_size.to_pixels(window.rem_size());
    segments
        .iter()
        .map(|(label, _)| shaped_width(window, label.clone(), font_size).ceil() + CRUMB_PAD * 2.0)
        .collect()
}

/// Clickable path segments laid out in `width`. Clicking empty space switches to the
/// text address.
pub(super) fn render_breadcrumb(
    segments: Vec<(SharedString, PathBuf)>,
    widths: &[Pixels],
    width: Pixels,
    panel: WeakEntity<Panel>,
    edit: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let glass = Glass::of(cx);
    let pill_shadow = glass::raised_shadow(cx);
    let (start, menu) = breadcrumb_start(widths, width);
    let last = segments.len() - 1;
    let (hidden, visible) = segments.split_at(start);
    div()
        .id("breadcrumb")
        .debug_selector(|| "breadcrumb".into())
        .flex()
        .flex_1()
        .min_w_0()
        .h(px(24.0))
        .items_center()
        .px(CRUMB_INSET)
        .rounded(px(5.0))
        .hover(|style| style.bg(glass.hover))
        .when(menu, |el| {
            let hidden = hidden.to_vec();
            let panel = panel.clone();
            el.child(
                Button::new("breadcrumb-overflow")
                    .debug_selector(|| "breadcrumb-overflow".into())
                    .ghost()
                    .xsmall()
                    .flex_none()
                    .w(CRUMB_MENU)
                    .px_0()
                    .label("…")
                    .accessibility_label("Show parent folders")
                    .tooltip("Show parent folders")
                    .dropdown_menu(move |menu, _, _| {
                        hidden.iter().fold(menu, |menu, (label, path)| {
                            let panel = panel.clone();
                            let path = path.clone();
                            menu.item(PopupMenuItem::new(label.clone()).on_click(
                                move |_, window, cx| {
                                    panel
                                        .update(cx, |this, cx| {
                                            this.navigate(path.clone(), window, cx)
                                        })
                                        .ok();
                                },
                            ))
                        })
                    }),
            )
        })
        .children(visible.iter().enumerate().map(|(offset, (label, path))| {
            let index = start + offset;
            let current = index == last;
            let panel = panel.clone();
            let path = path.clone();
            let pill_shadow = pill_shadow.clone();
            div()
                .flex()
                .min_w_0()
                .items_center()
                .when(!current, |el| el.flex_none())
                .when(index > start || menu, |el| {
                    el.child(
                        div().flex_none().w(CRUMB_CHEVRON).child(
                            Icon::new(IconName::ChevronRight)
                                .xsmall()
                                .text_color(theme.muted_foreground.opacity(0.6)),
                        ),
                    )
                })
                .child(
                    div()
                        .id(Arc::<Path>::from(path.as_path()))
                        .when(current, |el| {
                            el.debug_selector(|| "breadcrumb-current".into())
                        })
                        .min_w_0()
                        .px(CRUMB_PAD)
                        .py_0p5()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .truncate()
                        .text_color(if current {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        // The breadcrumb behind it already shows the hover fill, so
                        // the segment under the pointer rises out of it as a pill.
                        .hover(move |style| {
                            style
                                .bg(glass.raised)
                                .shadow(pill_shadow)
                                .text_color(theme.foreground)
                        })
                        .child(label.clone())
                        .on_click(move |_, window, cx| {
                            panel
                                .update(cx, |this, cx| this.navigate(path.clone(), window, cx))
                                .ok();
                        }),
                )
        }))
        .child(
            div()
                .id("edit-location")
                .flex_1()
                .h_full()
                .cursor_text()
                .on_click(edit),
        )
}

/// `(label, path)` for each ancestor of `dir`, root first. The home folder collapses
/// to one "~" segment.
pub(super) fn breadcrumb_segments(dir: &Path) -> Vec<(SharedString, PathBuf)> {
    let home = file_explorer_fs::home_dir();
    let (mut segments, rest) = match dir.strip_prefix(&home) {
        Ok(rest) => (vec![("~".into(), home.clone())], rest.to_path_buf()),
        Err(_) => (
            vec![("/".into(), PathBuf::from("/"))],
            dir.strip_prefix("/").unwrap_or(dir).to_path_buf(),
        ),
    };
    let mut path = segments[0].1.clone();
    for component in rest.components() {
        path.push(component);
        segments.push((
            component
                .as_os_str()
                .to_string_lossy()
                .replace('\n', "\\n")
                .replace('\r', "\\r")
                .into(),
            path.clone(),
        ));
    }
    segments
}

/// Width the segments `breadcrumb_start` picks for `width` take untruncated, with
/// their chevrons and the overflow menu.
pub(super) fn breadcrumb_width(widths: &[Pixels], width: Pixels) -> Pixels {
    let (start, menu) = breadcrumb_start(widths, width);
    let shown = &widths[start..];
    let chevrons = shown.len() - 1 + usize::from(menu);
    shown.iter().copied().sum::<Pixels>()
        + CRUMB_CHEVRON * chevrons as f32
        + if menu { CRUMB_MENU } else { px(0.0) }
}

/// Whether the segments `breadcrumb_start` picks for `width` show without truncation.
pub(super) fn breadcrumb_fits(widths: &[Pixels], width: Pixels) -> bool {
    breadcrumb_width(widths, width) <= width
}

/// The first visible segment, and whether a menu lists the hidden ones. The current
/// folder always shows. The menu is left out when it would truncate the current
/// folder's label; Up and the typed address still reach the ancestors.
pub(super) fn breadcrumb_start(widths: &[Pixels], width: Pixels) -> (usize, bool) {
    let last = widths.len() - 1;
    if widths.iter().copied().sum::<Pixels>() + CRUMB_CHEVRON * last as f32 <= width {
        return (0, false);
    }
    if CRUMB_MENU + CRUMB_CHEVRON + widths[last] > width {
        return (last, false);
    }

    let mut total = CRUMB_MENU;
    let mut start = last;
    for (index, &label_width) in widths.iter().enumerate().rev() {
        total += CRUMB_CHEVRON + label_width;
        if total > width {
            break;
        }
        start = index;
    }
    (start, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breadcrumb_collapses_home_and_keeps_root() {
        let home = file_explorer_fs::home_dir();
        let labels = |dir: &Path| {
            breadcrumb_segments(dir)
                .into_iter()
                .map(|(label, _)| label.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&home.join("dev/app")), ["~", "dev", "app"]);
        assert_eq!(labels(Path::new("/usr/share")), ["/", "usr", "share"]);
        assert_eq!(labels(Path::new("/")), ["/"]);
        let last = breadcrumb_segments(&home.join("dev")).pop().unwrap();
        assert_eq!(last.1, home.join("dev"));
    }

    #[test]
    fn breadcrumb_elides_only_ancestors_that_do_not_fit() {
        let widths = [px(20.0), px(100.0), px(32.0), px(50.0)];
        assert_eq!(breadcrumb_start(&widths, px(238.0)), (0, false));
        assert_eq!(breadcrumb_start(&widths, px(130.0)), (2, true));
        assert_eq!(breadcrumb_start(&widths, px(129.0)), (3, true));
        assert_eq!(breadcrumb_start(&widths, px(86.0)), (3, true));
        // Too narrow for the menu and the whole current label: the label wins.
        assert_eq!(breadcrumb_start(&widths, px(85.0)), (3, false));
        assert_eq!(breadcrumb_start(&widths, px(50.0)), (3, false));
        assert!(breadcrumb_fits(&widths, px(238.0)));
        assert!(breadcrumb_fits(&widths, px(86.0)));
        assert!(breadcrumb_fits(&widths, px(50.0)));
        assert!(!breadcrumb_fits(&widths, px(49.0)));
        // Segments, chevrons, and the overflow menu, as laid out at each width.
        assert_eq!(breadcrumb_width(&widths, px(238.0)), px(238.0));
        assert_eq!(breadcrumb_width(&widths, px(130.0)), px(130.0));
        assert_eq!(breadcrumb_width(&widths, px(129.0)), px(86.0));
        assert_eq!(breadcrumb_width(&widths, px(50.0)), px(50.0));
    }

    /// Segment widths must match the laid-out labels at every panel width: the
    /// current folder keeps its whole label while an ancestor or the overflow menu
    /// shows beside it.
    #[gpui_kit::test]
    fn current_folder_is_whole_beside_an_ancestor(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::size;

        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        let current = root
            .path()
            .join("worktrees/file-explorer/quarterly reports/crates/app/src");
        std::fs::create_dir_all(&current).expect("create folder chain");
        let (_panel, cx) = cx.add_window_view(|window, cx| Panel::new(current, window, cx));
        cx.update(|window, _| window.activate_window());
        let bounds = |cx: &mut gpui_kit::VisualTestContext, selector| {
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is not rendered"))
        };
        cx.simulate_resize(size(px(2400.0), px(480.0)));
        cx.run_until_parked();
        let whole = bounds(cx, "breadcrumb-current").size.width;

        for width in (260..=900).rev() {
            cx.simulate_resize(size(px(width as f32), px(480.0)));
            cx.run_until_parked();
            let breadcrumb = bounds(cx, "breadcrumb");
            let label = bounds(cx, "breadcrumb-current");
            if label.left() > breadcrumb.left() + CRUMB_INSET {
                assert_eq!(label.size.width, whole, "truncated at {width}px");
            }
        }
    }

    #[gpui_kit::test]
    fn breadcrumb_overflow_opens_a_hidden_ancestor(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{Modifiers, size};

        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        let ancestor = root.path().join("long-parent-folder-to-elide");
        let current = ancestor.join("another-long-parent-folder").join("current");
        std::fs::create_dir_all(&current).expect("create folder chain");
        let (panel, cx) = cx.add_window_view(|window, cx| Panel::new(current, window, cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(330.0), px(480.0)));
        cx.run_until_parked();

        let ellipsis = cx
            .debug_bounds("breadcrumb-overflow")
            .expect("overflow button");
        cx.simulate_click(ellipsis.center(), Modifiers::none());
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();

        panel.read_with(cx, |panel, cx| {
            assert_eq!(panel.active_pane().read(cx).dir(), Path::new("/"));
        });
    }
}
