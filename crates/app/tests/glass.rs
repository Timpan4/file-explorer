//! The glass surface tokens, and the sidebar that sits on the window sheet.

use file_explorer::Workspace;
use file_explorer::glass::{self, Backdrop, Glass};
use file_explorer::pane::LiveRefresh;
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::{
    Bounds, Decorations, Modifiers, MouseButton, Pixels, TestAppContext, Tiling, VisualTestContext,
    px, size,
};
use std::time::Duration;

const MODES: [ThemeMode; 2] = [ThemeMode::Light, ThemeMode::Dark];
/// The panel's `BAR_HEIGHT`: the tab strips, and so the title bar row.
const BAR_HEIGHT: f32 = 32.0;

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

/// Has the test window report client-side decorations, as the compositor does
/// once it grants the live window's request.
fn decorate_client_side(cx: &mut VisualTestContext) {
    let window = cx.update(|window, _| window.window_handle());
    cx.cx.simulate_window_decorations_change(
        window,
        Decorations::Client {
            tiling: Tiling::default(),
        },
    );
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

#[gpui_kit::test]
fn window_controls_end_the_top_row_of_a_client_decorated_window(cx: &mut TestAppContext) {
    init(cx);
    let (_dir, cx) = open(cx);
    assert!(
        cx.debug_bounds("window-controls").is_none(),
        "a server-decorated window leaves the controls to its frame"
    );

    decorate_client_side(cx);
    let controls = bounds(cx, "window-controls");
    assert_eq!(controls.top(), px(0.0));
    assert_eq!(controls.right(), px(960.0));
    assert_eq!(controls.size.height, px(BAR_HEIGHT));
    for control in ["window-minimize", "window-maximize", "window-close"] {
        assert!(
            controls.contains(&bounds(cx, control).center()),
            "{control}"
        );
    }
    let tab = bounds(cx, "tab-0");
    assert_eq!(tab.bottom(), px(BAR_HEIGHT), "the tabs share the row");
    assert!(tab.right() < controls.left());

    // The inspector becomes the rightmost column; the controls stay at the
    // window's corner, on a row of their own above it.
    cx.simulate_keystrokes("down ctrl-i");
    cx.run_until_parked();
    let docked = bounds(cx, "window-controls");
    assert_eq!(docked, controls);
    assert!(bounds(cx, "inspector-close").top() >= docked.bottom());
    assert_eq!(bounds(cx, "tab-0").bottom(), px(BAR_HEIGHT));

    let close = bounds(cx, "window-close").center();
    cx.simulate_click(close, Modifiers::none());
    assert!(
        cx.cx.update(|cx| cx.windows().is_empty()),
        "close removes the window"
    );
}

#[gpui_kit::test]
fn overflowing_tabs_scroll_under_neither_the_window_edge_nor_its_controls(cx: &mut TestAppContext) {
    init(cx);
    let dir = tempfile::tempdir().expect("temp dir");
    let long = dir
        .path()
        .join("a-folder-name-far-longer-than-any-tab-is-allowed-to-grow");
    std::fs::create_dir(&long).expect("create folder");
    let start = dir.path().to_path_buf();
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::new(start, window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(960.0), px(640.0)));
    decorate_client_side(cx);
    let panel = cx.update(|_, cx| workspace.read(cx).active_panel().clone());
    for _ in 0..8 {
        panel.update_in(cx, |panel, window, cx| {
            panel.open_tab(long.clone(), window, cx)
        });
    }
    cx.run_until_parked();

    let controls = bounds(cx, "window-controls");
    assert_eq!(controls.right(), px(960.0));
    let close = bounds(cx, "window-close");
    assert!(close.left() >= controls.left() && close.right() <= px(960.0));
    let tab = bounds(cx, "tab-1");
    assert!(
        tab.size.width <= px(200.0),
        "a long name truncates inside the tab's width cap"
    );

    // The active tab scrolls into view, whether opened last or cycled to.
    let strip_left = bounds(cx, "sidebar").right();
    let shown = |cx: &mut VisualTestContext, selector: &'static str| {
        let tab = bounds(cx, selector);
        tab.left() >= strip_left && tab.right() <= controls.left()
    };
    assert!(!shown(cx, "tab-0"), "the strip overflows");
    assert!(shown(cx, "tab-8"));
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    assert!(shown(cx, "tab-0"));
    assert!(!shown(cx, "tab-8"));
}

#[gpui_kit::test]
fn the_window_corner_radius_survives_a_light_dark_switch(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        file_explorer::workspace::titlebar::round_window_corners(cx);
        for mode in MODES {
            Theme::change(mode, None, cx);
            let theme = cx.theme();
            assert!(theme.window_radius > px(0.0), "{mode:?}");
            assert_eq!(theme.window_radius, theme.radius_lg, "{mode:?}");
        }
    });
}

/// Presses at `at` and moves a pixel with the button held.
fn press_and_drift(cx: &mut VisualTestContext, at: gpui_kit::Point<Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        at + gpui_kit::point(px(1.0), px(0.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
}

#[gpui_kit::test]
fn a_tab_pressed_with_a_slight_drift_does_not_move_the_window(cx: &mut TestAppContext) {
    init(cx);
    let (_dir, cx) = open(cx);
    decorate_client_side(cx);
    let tab = bounds(cx, "tab-0").center();
    press_and_drift(cx, tab);
}

/// The test window's `start_window_move` is `unimplemented!()`, so a drag that
/// reaches it shows up as this panic.
#[gpui_kit::test]
#[should_panic(expected = "not implemented")]
fn dragging_the_empty_strip_beside_the_tabs_moves_the_window(cx: &mut TestAppContext) {
    init(cx);
    let (_dir, cx) = open(cx);
    decorate_client_side(cx);
    let controls = bounds(cx, "window-controls");
    press_and_drift(cx, controls.origin - gpui_kit::point(px(24.0), px(-4.0)));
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
    let open_nav = bounds(cx, "nav-buttons");
    assert_eq!(bounds(cx, "sidebar-items").left(), open_sidebar.left());

    toggle_sidebar(cx);
    let collapsed = bounds(cx, "sidebar");
    assert!(cx.debug_bounds("sidebar-items").is_none());
    assert!(cx.debug_bounds("sidebar-filter").is_none());
    assert!(cx.debug_bounds("sidebar-toggle").is_some());
    assert!(collapsed.size.width < open_sidebar.size.width);
    assert_eq!(
        open_nav.left() - bounds(cx, "nav-buttons").left(),
        open_sidebar.size.width - collapsed.size.width,
        "the panel takes exactly the width the sidebar gave up"
    );

    toggle_sidebar(cx);
    assert_eq!(bounds(cx, "sidebar"), open_sidebar);
    assert_eq!(bounds(cx, "nav-buttons"), open_nav);
    assert_eq!(bounds(cx, "sidebar-items").left(), open_sidebar.left());
}

#[gpui_kit::test]
fn a_reopened_sidebar_slides_its_items_in_without_moving_the_panel(cx: &mut TestAppContext) {
    init(cx);
    cx.update(file_explorer::motion::enable);
    let (_dir, cx) = open(cx);
    let settle = cx.update(|_, cx| cx.theme().motion.duration_fast);
    let open_sidebar = bounds(cx, "sidebar");
    let open_nav = bounds(cx, "nav-buttons");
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
    assert_eq!(bounds(cx, "nav-buttons"), open_nav);
    assert!(
        bounds(cx, "sidebar-items").left() < open_sidebar.left(),
        "the items start left of their place"
    );

    next_frame_after(cx, settle);
    assert_eq!(bounds(cx, "sidebar-items").left(), open_sidebar.left());
    assert_eq!(bounds(cx, "nav-buttons"), open_nav);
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
