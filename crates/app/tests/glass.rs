//! The glass surface tokens, and the sidebar that sits on the window sheet.

use file_explorer::Workspace;
use file_explorer::glass::{self, Backdrop, Glass};
use file_explorer::pane::LiveRefresh;
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use std::time::Duration;

const MODES: [ThemeMode; 2] = [ThemeMode::Light, ThemeMode::Dark];

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
    });
}

fn tokens(cx: &mut TestAppContext, mode: ThemeMode, backdrop: Backdrop) -> Glass {
    cx.update(|cx| {
        Theme::change(mode, None, cx);
        glass::set_backdrop(backdrop, cx);
        Glass::of(cx)
    })
}

#[gpui_kit::test]
fn the_backdrop_is_opaque_until_the_window_declares_otherwise(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        assert_eq!(glass::backdrop(cx), Backdrop::Opaque);
        glass::set_backdrop(Backdrop::Translucent, cx);
        assert_eq!(glass::backdrop(cx), Backdrop::Translucent);
        glass::set_backdrop(Backdrop::Opaque, cx);
        assert_eq!(glass::backdrop(cx), Backdrop::Opaque);
    });
}

#[gpui_kit::test]
fn the_sheet_and_the_content_well_let_the_backdrop_through(cx: &mut TestAppContext) {
    init(cx);
    for mode in MODES {
        let opaque = tokens(cx, mode, Backdrop::Opaque);
        for fill in [opaque.sheet, opaque.content, opaque.raised, opaque.floating] {
            assert_eq!(fill.a, 1.0, "{mode:?}: every fill is solid by default");
        }

        let translucent = tokens(cx, mode, Backdrop::Translucent);
        assert!(
            translucent.sheet.a < translucent.content.a,
            "{mode:?}: the sheet is the clearest glass"
        );
        assert!(
            translucent.content.a < 1.0,
            "{mode:?}: the content well is frosted too"
        );
        for fill in [translucent.raised, translucent.floating] {
            assert_eq!(fill.a, 1.0, "{mode:?}: pills and overlays stay solid");
        }
        assert_eq!(
            Glass {
                sheet: translucent.sheet.alpha(1.0),
                content: translucent.content.alpha(1.0),
                ..translucent
            },
            opaque,
            "{mode:?}: the two glass fills give up only alpha, and no other token \
             depends on the backdrop"
        );
    }
}

#[gpui_kit::test]
fn each_layer_separates_from_the_one_below_in_both_themes(cx: &mut TestAppContext) {
    init(cx);
    for mode in MODES {
        let glass = tokens(cx, mode, Backdrop::Opaque);
        assert!(
            glass.content.l > glass.sheet.l,
            "{mode:?}: the content well lifts off the sheet"
        );
        assert!(
            glass.raised.l > glass.content.l,
            "{mode:?}: raised pills are lit"
        );
        if mode.is_dark() {
            assert!(
                glass.floating.l > glass.raised.l,
                "overlays are the lightest layer"
            );
        } else {
            assert!(
                glass.floating.l < glass.content.l,
                "overlays tint against the list"
            );
        }
        for surface in [glass.sheet, glass.content] {
            assert_ne!(glass.hairline, surface, "{mode:?}: dividers show");
        }
    }
}

#[gpui_kit::test]
fn selection_is_a_tint_of_the_accent(cx: &mut TestAppContext) {
    init(cx);
    for mode in MODES {
        let glass = tokens(cx, mode, Backdrop::Opaque);
        assert_eq!(glass.accent.a, 1.0, "{mode:?}: the cursor ring is solid");
        for tint in [glass.selected, glass.selected_edge] {
            assert_eq!(tint.alpha(1.0), glass.accent, "{mode:?}: one accent hue");
            assert!(
                tint.a < 0.5,
                "{mode:?}: row text keeps the contrast of the layer under the tint"
            );
        }
    }
}

fn open(cx: &mut TestAppContext) -> (tempfile::TempDir, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    let (_, cx) = cx.add_window_view(|window, cx| Workspace::new(path, window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();
    (dir, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector).expect(selector)
}

fn toggle_sidebar(cx: &mut VisualTestContext) {
    let toggle = bounds(cx, "sidebar-toggle");
    cx.simulate_click(toggle.center(), Modifiers::none());
    cx.run_until_parked();
}

/// Lets `elapsed` pass and delivers the frame a running transition asked for.
fn next_frame_after(cx: &mut VisualTestContext, elapsed: Duration) {
    cx.executor().advance_clock(elapsed);
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_sidebar_filter_divider_meets_the_toolbar_divider(cx: &mut TestAppContext) {
    init(cx);
    let (_dir, cx) = open(cx);
    let filter = bounds(cx, "sidebar-filter");
    let toolbar = bounds(cx, "toolbar");
    assert_eq!(filter.top(), toolbar.top());
    assert_eq!(filter.bottom(), toolbar.bottom());
}

#[gpui_kit::test]
fn collapsing_the_sidebar_hands_its_width_to_the_panel_at_once(cx: &mut TestAppContext) {
    init(cx);
    let (_dir, cx) = open(cx);
    let open_sidebar = bounds(cx, "sidebar");
    let open_filter = bounds(cx, "filter-input");
    assert_eq!(bounds(cx, "sidebar-items").left(), open_sidebar.left());

    toggle_sidebar(cx);
    let collapsed = bounds(cx, "sidebar");
    assert!(cx.debug_bounds("sidebar-items").is_none());
    assert!(cx.debug_bounds("sidebar-filter").is_none());
    assert!(cx.debug_bounds("sidebar-toggle").is_some());
    assert!(collapsed.size.width < open_sidebar.size.width);
    assert_eq!(
        open_filter.left() - bounds(cx, "filter-input").left(),
        open_sidebar.size.width - collapsed.size.width,
        "the panel takes exactly the width the sidebar gave up"
    );

    toggle_sidebar(cx);
    assert_eq!(bounds(cx, "sidebar"), open_sidebar);
    assert_eq!(bounds(cx, "filter-input"), open_filter);
    assert_eq!(bounds(cx, "sidebar-items").left(), open_sidebar.left());
}

#[gpui_kit::test]
fn a_reopened_sidebar_slides_its_items_in_without_moving_the_panel(cx: &mut TestAppContext) {
    init(cx);
    cx.update(file_explorer::motion::enable);
    let (_dir, cx) = open(cx);
    let settle = cx.update(|_, cx| cx.theme().motion.duration_fast);
    let open_sidebar = bounds(cx, "sidebar");
    let open_filter = bounds(cx, "filter-input");
    assert_eq!(
        bounds(cx, "sidebar-items").left(),
        open_sidebar.left(),
        "nothing animates when the window opens"
    );

    toggle_sidebar(cx);
    assert!(
        cx.debug_bounds("sidebar-items").is_none(),
        "collapse is instant"
    );
    next_frame_after(cx, settle);

    toggle_sidebar(cx);
    assert_eq!(bounds(cx, "sidebar"), open_sidebar, "the width snaps back");
    assert_eq!(bounds(cx, "filter-input"), open_filter);
    assert!(
        bounds(cx, "sidebar-items").left() < open_sidebar.left(),
        "the items start left of their place"
    );

    next_frame_after(cx, settle);
    assert_eq!(bounds(cx, "sidebar-items").left(), open_sidebar.left());
    assert_eq!(bounds(cx, "filter-input"), open_filter);
}

#[gpui_kit::test]
fn the_sidebar_filter_narrows_every_section_and_enter_opens_the_first_match(
    cx: &mut TestAppContext,
) {
    init(cx);
    let dir = tempfile::tempdir().expect("temp dir");
    let child = dir.path().join("child");
    std::fs::create_dir(&child).expect("create child");
    let start = dir.path().to_path_buf();
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::new(start, window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();
    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    pane.update(cx, |pane, cx| pane.navigate(child.clone(), cx));
    cx.run_until_parked();
    let shown =
        |cx: &mut VisualTestContext, selector: &'static str| cx.debug_bounds(selector).is_some();
    let focus_filter = |cx: &mut VisualTestContext| {
        let filter = bounds(cx, "sidebar-filter");
        cx.simulate_click(filter.center(), Modifiers::none());
        cx.run_until_parked();
    };
    const SECTIONS: [&str; 3] = ["bookmarks-toggle", "devices-toggle", "recents-toggle"];
    for section in SECTIONS {
        assert!(shown(cx, section), "{section} shows with no filter");
    }

    // Only the start folder, a recent, carries the temp dir's name.
    let name = dir
        .path()
        .file_name()
        .expect("temp dir name")
        .to_string_lossy()
        .to_uppercase();
    focus_filter(cx);
    cx.simulate_input(&name);
    cx.run_until_parked();
    assert!(shown(cx, "recents-toggle"), "case does not matter");
    assert!(!shown(cx, "bookmarks-toggle"));
    assert!(!shown(cx, "devices-toggle"));
    assert!(!shown(cx, "sidebar-no-matches"));

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        pane.read_with(cx, |pane, _| pane.dir().to_path_buf()),
        dir.path()
    );

    focus_filter(cx);
    cx.simulate_input("|||");
    cx.run_until_parked();
    assert!(shown(cx, "sidebar-no-matches"));
    assert!(!shown(cx, "recents-toggle"));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "sidebar-no-matches"));
    for section in SECTIONS {
        assert!(
            shown(cx, section),
            "{section} returns once the filter clears"
        );
    }
}
