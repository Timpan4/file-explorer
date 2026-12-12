use file_explorer::{DesktopLaunch, LaunchRecorder, Workspace, pane::LiveRefresh};
use gpui_kit::{
    Bounds, Entity, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use std::path::{Path, PathBuf};

fn open<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
    apps: &[(&str, &str)],
) -> (Entity<Workspace>, &'a mut VisualTestContext, LaunchRecorder) {
    let recorder = cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
        LaunchRecorder::install_with_apps(cx, apps)
    });
    let dir = dir.to_path_buf();
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::new(dir, window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();
    (workspace, cx, recorder)
}

fn keys(cx: &mut VisualTestContext, keystrokes: &str) {
    cx.simulate_keystrokes(keystrokes);
    cx.run_until_parked();
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not rendered"))
}

fn highlight(cx: &mut VisualTestContext, selector: &'static str) {
    let selected = bounds(cx, "context-menu-highlight").center();
    assert!(
        bounds(cx, selector).contains(&selected),
        "{selector} is not highlighted"
    );
}

fn right_click(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
}

fn files() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha.txt");
    let beta = dir.path().join("beta.txt");
    std::fs::write(&alpha, "alpha").unwrap();
    std::fs::write(&beta, "beta").unwrap();
    (dir, alpha, beta)
}

#[gpui_kit::test]
fn shift_f10_searches_and_copies_then_escape_restores_list_focus(cx: &mut TestAppContext) {
    let (dir, alpha, beta) = files();
    let (workspace, cx, _) = open(cx, dir.path(), &[]);
    keys(cx, "down ctrl-x shift-f10");
    assert!(cx.debug_bounds("context-menu-search").is_some());
    cx.update(|window, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        assert!(!pane.read(cx).focus.is_focused(window));
        assert!(workspace.read(cx).is_cut(&alpha, cx));
    });

    keys(cx, "c o p");
    highlight(cx, "context-menu-item-copy");
    assert!(cx.debug_bounds("context-menu-item-copy-path").is_some());
    for hidden in [
        "context-menu-item-open",
        "context-menu-item-cut",
        "context-menu-separator",
    ] {
        assert!(cx.debug_bounds(hidden).is_none());
    }
    keys(cx, "up");
    highlight(cx, "context-menu-item-copy-path");
    keys(cx, "down enter");
    assert!(cx.debug_bounds("context-menu").is_none());
    workspace.read_with(cx, |workspace, cx| assert!(!workspace.is_cut(&alpha, cx)));

    keys(cx, "shift-f10 c o p escape");
    highlight(cx, "context-menu-item-open");
    assert!(cx.debug_bounds("context-menu-separator").is_some());
    keys(cx, "escape");
    assert!(cx.debug_bounds("context-menu").is_none());
    cx.update(|window, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        assert!(pane.read(cx).focus.is_focused(window));
    });
    keys(cx, "down");
    workspace.read_with(cx, |workspace, cx| {
        let pane = workspace.active_pane(cx);
        assert_eq!(pane.read(cx).selected_paths(), [beta]);
    });
}

#[gpui_kit::test]
fn a_pin_survives_reopening_with_the_menu_key_and_can_be_removed(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (workspace, cx, _) = open(cx, dir.path(), &[]);
    keys(cx, "down shift-f10 r e n alt-p escape escape menu");
    highlight(cx, "context-menu-item-rename");
    let header = bounds(cx, "context-menu-pinned");
    let rename = bounds(cx, "context-menu-item-rename");
    let open = bounds(cx, "context-menu-item-open");
    assert_eq!(header.bottom(), rename.top());
    assert!(open.top() > rename.bottom());
    assert!(cx.debug_bounds("context-menu-separator").is_some());
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.pinned_actions(cx).ids(), ["rename"])
    });

    keys(cx, "alt-p");
    assert!(cx.debug_bounds("context-menu-pinned").is_none());
    assert!(
        bounds(cx, "context-menu-item-open").top() < bounds(cx, "context-menu-item-rename").top()
    );
    workspace.read_with(cx, |workspace, cx| {
        assert!(workspace.pinned_actions(cx).ids().is_empty())
    });
    keys(cx, "escape menu");
    highlight(cx, "context-menu-item-open");
}

#[gpui_kit::test]
fn a_query_without_matches_has_one_status_row_and_enter_does_nothing(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (_, cx, recorder) = open(cx, dir.path(), &[]);
    keys(cx, "down menu z z z");
    let empty = bounds(cx, "context-menu-empty");
    assert!(empty.size.height > px(0.0));
    assert!(cx.debug_bounds("context-menu-highlight").is_none());
    keys(cx, "down up enter");
    assert_eq!(empty, bounds(cx, "context-menu-empty"));
    assert!(recorder.take().is_empty());
}

#[gpui_kit::test]
fn right_click_anchors_at_the_pointer_and_clicking_a_result_runs_it(cx: &mut TestAppContext) {
    let (dir, alpha, _) = files();
    let (_, cx, _) = open(cx, dir.path(), &[]);
    let row = bounds(cx, "file-row-alpha.txt");
    let click = point(row.left() + px(40.0), row.center().y);
    right_click(cx, click);
    assert_eq!(bounds(cx, "context-menu").origin, click);

    keys(cx, "c o p");
    let path = bounds(cx, "context-menu-item-copy-path").center();
    cx.simulate_mouse_move(path, None, Modifiers::none());
    cx.run_until_parked();
    highlight(cx, "context-menu-item-copy-path");
    cx.simulate_click(path, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("context-menu").is_none());
    let text = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(text, Some(alpha.display().to_string()));
}

#[gpui_kit::test]
fn open_with_apps_are_reachable_in_the_submenu_and_search(cx: &mut TestAppContext) {
    let (dir, alpha, _) = files();
    let apps = [
        ("editor.desktop", "Text Editor"),
        ("viewer.desktop", "Text Viewer"),
    ];
    let (_, cx, recorder) = open(cx, dir.path(), &apps);
    keys(cx, "down shift-f10");
    assert!(cx.debug_bounds("context-menu-item-open-with").is_some());
    assert!(
        cx.debug_bounds("context-menu-item-open-with:editor.desktop")
            .is_none()
    );

    keys(cx, "down right");
    assert!(cx.debug_bounds("context-menu-submenu").is_some());
    assert!(
        cx.debug_bounds("context-menu-item-open-with:editor.desktop")
            .is_some()
    );
    keys(cx, "left");
    assert!(cx.debug_bounds("context-menu-submenu").is_none());
    highlight(cx, "context-menu-item-open-with");

    keys(cx, "v i e w");
    highlight(cx, "context-menu-item-open-with:viewer.desktop");
    assert!(
        cx.debug_bounds("context-menu-item-open-with:editor.desktop")
            .is_none()
    );
    keys(cx, "enter");
    let recorded = recorder.take();
    assert!(
        matches!(recorded.as_slice(), [DesktopLaunch::With { app, path }]
        if app.name() == "Text Viewer" && path == &alpha)
    );
}

#[gpui_kit::test]
fn enter_does_not_launch_a_submenu_before_it_has_an_anchor(cx: &mut TestAppContext) {
    use gpui_kit::Keystroke;
    let (dir, _, _) = files();
    let (_, cx, recorder) = open(cx, dir.path(), &[("editor.desktop", "Text Editor")]);
    cx.simulate_resize(size(px(960.), px(230.)));
    keys(cx, "down shift-f10");
    let trigger = bounds(cx, "context-menu-item-open-with");
    cx.simulate_event(ScrollEvent {
        position: trigger.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-400.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(
        bounds(cx, "context-menu-item-open-with").bottom()
            <= bounds(cx, "context-menu-search").bottom()
    );
    cx.update(|window, cx| {
        for key in ["down", "right", "enter"] {
            window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
        }
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    let before_anchor = recorder.take();
    assert!(before_anchor.is_empty(), "{before_anchor:?}");
    assert!(cx.debug_bounds("context-menu-submenu").is_some());
    keys(cx, "enter");
    assert!(matches!(
        recorder.take().as_slice(),
        [DesktopLaunch::With { .. }]
    ));
}

#[gpui_kit::test]
fn late_open_with_apps_keep_the_search_highlight(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (_, cx, _) = open(cx, dir.path(), &[("editor.desktop", "Text Editor")]);

    // simulate_keystrokes drains the executor only after the whole sequence.
    keys(cx, "down shift-f10 c o p down");
    highlight(cx, "context-menu-item-copy-path");
    keys(cx, "escape");
    assert!(cx.debug_bounds("context-menu-item-open-with").is_some());
}

#[gpui_kit::test]
fn scrolling_open_with_out_of_view_closes_its_submenu(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (_, cx, recorder) = open(cx, dir.path(), &[("editor.desktop", "Text Editor")]);
    cx.simulate_resize(size(px(960.0), px(230.0)));
    keys(cx, "down shift-f10");
    keys(cx, "down right");
    assert!(cx.debug_bounds("context-menu-submenu").is_some());

    let trigger = bounds(cx, "context-menu-item-open-with");
    let search = bounds(cx, "context-menu-search");
    cx.simulate_event(ScrollEvent {
        position: trigger.center(),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-400.0))),
        ..Default::default()
    });
    cx.run_until_parked();

    assert!(bounds(cx, "context-menu-item-open-with").bottom() <= search.bottom());
    assert!(cx.debug_bounds("context-menu-submenu").is_none());
    keys(cx, "enter");
    assert!(cx.debug_bounds("context-menu").is_some());
    assert!(cx.debug_bounds("context-menu-submenu").is_none());
    assert!(recorder.take().is_empty());
}

#[gpui_kit::test]
fn hovering_open_with_shows_apps_but_alt_p_pins_the_trigger(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (workspace, cx, _) = open(cx, dir.path(), &[("editor.desktop", "Text Editor")]);
    keys(cx, "down shift-f10");
    let trigger = bounds(cx, "context-menu-item-open-with").center();
    cx.simulate_mouse_move(trigger, None, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("context-menu-submenu").is_some());
    highlight(cx, "context-menu-item-open-with");

    keys(cx, "alt-p");
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.pinned_actions(cx).ids(), ["open-with"])
    });

    // Right moves the highlight into the open flyout.
    keys(cx, "right");
    highlight(cx, "context-menu-item-open-with:editor.desktop");

    // Pointing at an app and back at the trigger keeps the flyout open, and
    // Alt+P again acts on the trigger under the pointer, not the app.
    let app = bounds(cx, "context-menu-item-open-with:editor.desktop").center();
    cx.simulate_mouse_move(app, None, Modifiers::none());
    cx.run_until_parked();
    highlight(cx, "context-menu-item-open-with:editor.desktop");
    let trigger = bounds(cx, "context-menu-item-open-with").center();
    cx.simulate_mouse_move(trigger, None, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("context-menu-submenu").is_some());
    highlight(cx, "context-menu-item-open-with");
    keys(cx, "alt-p");
    workspace.read_with(cx, |workspace, cx| {
        assert!(workspace.pinned_actions(cx).ids().is_empty())
    });
}

#[gpui_kit::test]
fn a_flyout_hidden_by_a_resize_stays_closed_when_the_trigger_returns(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (_, cx, recorder) = open(cx, dir.path(), &[("editor.desktop", "Text Editor")]);
    keys(cx, "down shift-f10");
    keys(cx, "down right");
    assert!(cx.debug_bounds("context-menu-submenu").is_some());

    // Tests have no frame loop, so deliver the frames the menu asked for. A
    // resize draws once; the menu must request the frame that sees the new layout.
    let resize = |cx: &mut VisualTestContext, height| {
        cx.simulate_resize(size(px(960.0), px(height)));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    };
    resize(cx, 40.0);
    assert!(cx.debug_bounds("context-menu-submenu").is_none());
    resize(cx, 640.0);
    assert!(cx.debug_bounds("context-menu-item-open-with").is_some());
    assert!(cx.debug_bounds("context-menu-submenu").is_none());
    assert!(recorder.take().is_empty());
}

#[gpui_kit::test]
fn right_arrow_moves_the_search_caret_without_a_submenu(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (_, cx, _) = open(cx, dir.path(), &[]);

    keys(cx, "down shift-f10 space left right backspace escape");
    assert!(cx.debug_bounds("context-menu").is_none());
}

#[gpui_kit::test]
fn the_star_and_clear_button_work_with_the_pointer(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (workspace, cx, recorder) = open(cx, dir.path(), &[]);
    keys(cx, "down menu r e n");
    let star = bounds(cx, "context-menu-star").center();
    cx.simulate_click(star, Modifiers::none());
    cx.run_until_parked();
    highlight(cx, "context-menu-item-rename");
    assert!(cx.debug_bounds("context-menu-item-open").is_none());
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.pinned_actions(cx).ids(), ["rename"])
    });

    let query = bounds(cx, "context-menu-search");
    // The clear button and the star share the trailing column.
    cx.simulate_click(point(star.x, query.center().y), Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("context-menu-pinned").is_some());
    assert!(cx.debug_bounds("context-menu-item-open").is_some());
    assert!(recorder.take().is_empty());
}

#[gpui_kit::test]
fn pins_are_shared_between_panels(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (_, cx, _) = open(cx, dir.path(), &[]);
    keys(cx, "down menu r e n alt-p escape escape ctrl-\\");
    keys(cx, "down menu");
    highlight(cx, "context-menu-item-rename");
    assert!(cx.debug_bounds("context-menu-pinned").is_some());
}

#[gpui_kit::test]
fn batch_rename_is_offered_only_for_several_rows_and_opens_the_dialog(cx: &mut TestAppContext) {
    let (dir, _alpha, _beta) = files();
    let (_workspace, cx, _) = open(cx, dir.path(), &[]);

    keys(cx, "down shift-f10 b a t c h");
    assert!(cx.debug_bounds("context-menu-item-batch-rename").is_none());
    keys(cx, "escape escape shift-down shift-f10 b a t c h");
    highlight(cx, "context-menu-item-batch-rename");
    keys(cx, "enter");
    assert!(cx.debug_bounds("context-menu").is_none());
    assert!(cx.debug_bounds("batch-rename-panel").is_some());
}

#[gpui_kit::test]
fn batch_rename_ignores_a_stale_menu_selection(cx: &mut TestAppContext) {
    let (dir, _alpha, beta) = files();
    let gamma = dir.path().join("gamma.txt");
    std::fs::write(&gamma, "gamma").unwrap();
    let (workspace, cx, _) = open(cx, dir.path(), &[]);
    keys(cx, "down shift-down shift-f10 b a t c h");
    highlight(cx, "context-menu-item-batch-rename");

    // Keep beta, the menu's target row, while changing the other selected row.
    cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.update(cx, |pane, cx| {
            pane.move_cursor_to(1, false, cx);
            pane.move_cursor_to(2, true, cx);
            assert_eq!(pane.selected_paths(), [beta, gamma]);
        });
    });
    keys(cx, "enter");
    assert!(cx.debug_bounds("context-menu").is_none());
    assert!(cx.debug_bounds("batch-rename-panel").is_none());
}

#[gpui_kit::test]
fn the_menu_search_owns_shortcuts_until_it_closes(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (workspace, cx, _) = open(cx, dir.path(), &[]);
    keys(cx, "down shift-f10");
    assert!(cx.debug_bounds("context-menu-search").is_some());
    std::fs::write(dir.path().join("fresh"), "").unwrap();
    keys(cx, "f5 ctrl-shift-p");
    assert!(cx.debug_bounds("context-menu-search").is_some());
    workspace.read_with(cx, |ws, cx| {
        assert!(!ws.overlay_open());
        assert_eq!(ws.active_pane(cx).read(cx).entries().len(), 2);
    });
    keys(cx, "escape");
    keys(cx, "f5");
    workspace.read_with(cx, |ws, cx| {
        assert_eq!(ws.active_pane(cx).read(cx).entries().len(), 3)
    });
}

#[gpui_kit::test]
fn right_after_scrolling_to_the_trigger_opens_it_in_the_same_key_sequence(cx: &mut TestAppContext) {
    let (dir, _, _) = files();
    let (_, cx, _) = open(cx, dir.path(), &[("editor.desktop", "Text Editor")]);
    cx.simulate_resize(size(px(960.), px(230.)));
    keys(cx, "down shift-f10");
    let trigger = bounds(cx, "context-menu-item-open-with");
    let search = bounds(cx, "context-menu-search");
    cx.simulate_event(ScrollEvent {
        position: trigger.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-400.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(bounds(cx, "context-menu-item-open-with").bottom() <= search.bottom());
    keys(cx, "down right");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("context-menu-submenu").is_some());
    highlight(cx, "context-menu-item-open-with:editor.desktop");
}
