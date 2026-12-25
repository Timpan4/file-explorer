use file_explorer::{Workspace, pane::LiveRefresh};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, NavigationDirection, TestAppContext,
    VisualTestContext, base::Root, point, px, size,
};
use std::fs;
use std::path::Path;
fn open<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
    });
    cx.executor().allow_parking();
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(dir.to_path_buf(), window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1000.), px(680.)));
    cx.run_until_parked();
    (workspace.unwrap(), cx)
}

fn selection(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| ws.read(cx).active_pane(cx).read(cx).selection().len())
}

#[gpui_kit::test]
fn blank_space_clears_and_drags_in_both_views(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    for file in ["a", "b", "c"] {
        fs::write(temp.path().join(file), "abc").unwrap();
    }
    let (ws, cx) = open(cx, temp.path());
    for grid in [false, true] {
        if grid {
            cx.simulate_keystrokes("ctrl-2");
            cx.run_until_parked();
        }
        let body = cx.debug_bounds("file-list-body").unwrap();
        let empty = point(body.center().x, body.bottom() - px(14.));
        cx.simulate_keystrokes("ctrl-a");
        assert_eq!(selection(&ws, cx), 3);
        cx.simulate_click(empty, Modifiers::none());
        assert_eq!(selection(&ws, cx), 0);
        let b = cx
            .debug_bounds(if grid { "grid-tile-b" } else { "file-row-b" })
            .unwrap();
        let c = cx
            .debug_bounds(if grid { "grid-tile-c" } else { "file-row-c" })
            .unwrap();
        let start = point(c.center().x, empty.y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(b.center(), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| ws.read(cx).active_pane(cx).read(cx).selected_paths()),
            [temp.path().join("b"), temp.path().join("c")],
            "grid={grid}"
        );
        assert!(cx.debug_bounds("selection-rectangle").is_some());
        cx.simulate_mouse_move(c.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(c.center(), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| ws.read(cx).active_pane(cx).read(cx).selected_paths()),
            [temp.path().join("c")]
        );
        assert!(cx.debug_bounds("selection-rectangle").is_none());
    }
}

#[gpui_kit::test]
fn splits_resize_and_saved_layout_restores_locks(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (ws, cx) = open(cx, temp.path());
    cx.simulate_keystrokes("ctrl-alt-right ctrl-alt-down ctrl-shift-l");
    cx.run_until_parked();
    let rect = |cx: &mut VisualTestContext, selector| cx.debug_bounds(selector).unwrap();
    let first = rect(cx, "window-panel-0");
    let second = rect(cx, "window-panel-1");
    let third = rect(cx, "window-panel-2");
    assert!(first.right() <= second.left() + px(1.));
    assert!(second.bottom() <= third.top() + px(1.));
    assert_eq!(second.left(), third.left());
    let divider = rect(cx, "panel-divider-2").center();
    let end = point(divider.x, divider.y - px(65.));
    cx.simulate_mouse_down(divider, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(divider.x, divider.y - px(10.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(rect(cx, "window-panel-2").size.height > third.size.height);
    let layout = cx.update(|_, cx| ws.read(cx).panel_layout().clone());
    cx.simulate_keystrokes("ctrl-alt-l enter");
    cx.simulate_input("Work");
    cx.simulate_keystrokes("enter ctrl-\\");
    cx.run_until_parked();
    cx.update(|_, cx| assert_eq!(ws.read(cx).panel_count(), 1));
    cx.simulate_keystrokes("ctrl-alt-l down enter");
    cx.run_until_parked();
    cx.update(|_, cx| {
        let state = ws.read(cx);
        assert_eq!(state.panel_count(), 3);
        assert_eq!(state.panel_layout(), &layout);
        assert!(state.active_pane(cx).read(cx).is_locked());
    });
}

#[gpui_kit::test]
fn side_buttons_navigate_and_restore_view_preferences(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let child = temp.path().join("child");
    fs::create_dir(&child).unwrap();
    let (ws, cx) = open(cx, temp.path());
    cx.simulate_keystrokes("ctrl-2 down enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-1 ctrl-h");
    cx.run_until_parked();
    for (direction, path, grid) in [
        (NavigationDirection::Back, temp.path(), true),
        (NavigationDirection::Forward, &child, false),
    ] {
        let here = cx.debug_bounds("file-list-body").unwrap().center();
        let button = MouseButton::Navigate(direction);
        cx.simulate_mouse_down(here, button, Modifiers::none());
        cx.simulate_mouse_up(here, button, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let state = ws.read(cx);
            let pane = state.active_pane(cx);
            assert_eq!(pane.read(cx).dir(), path);
            assert_eq!(pane.read(cx).show_hidden(), !grid);
            assert_eq!(
                matches!(
                    state.active_panel().read(cx).view_mode(),
                    file_explorer_core::ViewMode::Grid(_)
                ),
                grid
            );
        });
    }
}

#[gpui_kit::test]
fn a_new_key_replaces_the_default_without_breaking_input(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (ws, cx) = open(cx, temp.path());
    cx.simulate_keystrokes("ctrl-, enter");
    cx.simulate_input("no-such-command");
    cx.simulate_keystrokes("enter ctrl-a");
    cx.simulate_input("New tab");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("ctrl-j");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let count = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| ws.read(cx).active_panel().read(cx).tab_count())
    };
    cx.simulate_keystrokes("ctrl-t");
    assert_eq!(count(cx), 1);
    cx.simulate_keystrokes("ctrl-j");
    assert_eq!(count(cx), 2);
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input("hello");
    cx.run_until_parked();
    cx.update(|_, cx| assert_eq!(ws.read(cx).active_pane(cx).read(cx).filter(), "hello"));
}

#[gpui_kit::test]
fn dragging_a_tab_across_panels_moves_its_pane(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (ws, cx) = open(cx, temp.path());
    cx.simulate_keystrokes("ctrl-t ctrl-shift-l");
    cx.run_until_parked();
    let before = cx.update(|_, cx| ws.read(cx).active_pane(cx));
    let origin = cx.update(|_, cx| ws.read(cx).active_panel().clone());
    cx.simulate_keystrokes("ctrl-alt-right");
    cx.run_until_parked();
    let second = cx.debug_bounds("window-panel-1").unwrap();
    let from = cx.debug_bounds("tab-1").unwrap().center();
    let to = point(second.left() + px(55.), from.y);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(from.x + px(20.), from.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.update(|_, cx| {
        let state = ws.read(cx);
        assert_eq!(state.active_panel().read(cx).tab_count(), 2);
        assert_eq!(origin.read(cx).tab_count(), 1);
        assert_ne!(origin.read(cx).active_pane(), &before);
        assert_eq!(state.active_pane(cx), before);
        assert!(before.read(cx).is_locked());
    });
    cx.simulate_keystrokes("ctrl-shift-pagedown");
    cx.run_until_parked();
    cx.update(|_, cx| assert_eq!(ws.read(cx).active_panel().read(cx).active_tab_index(), 1));
}

#[gpui_kit::test]
fn custom_focus_list_shortcut_works_from_an_input(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (ws, cx) = open(cx, dir.path());
    cx.simulate_keystrokes("ctrl-, enter");
    cx.simulate_input("Focus file list");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("ctrl-j");
    cx.simulate_keystrokes("enter ctrl-f");
    cx.run_until_parked();
    let focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            ws.read(cx)
                .active_pane(cx)
                .read(cx)
                .focus
                .is_focused(window)
        })
    };
    assert!(!focused(cx));
    cx.simulate_keystrokes("ctrl-j");
    cx.run_until_parked();
    assert!(focused(cx));
}

#[gpui_kit::test]
fn changing_views_cancels_the_old_selection_rectangle(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        fs::write(dir.path().join(name), b"").unwrap();
    }
    let (ws, cx) = open(cx, dir.path());
    let body = cx.debug_bounds("file-list-body").unwrap();
    let start = point(body.center().x, body.bottom() - px(14.));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(start.x - px(15.), start.y - px(10.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("selection-rectangle").is_some());
    cx.simulate_keystrokes("ctrl-2");
    cx.run_until_parked();
    assert!(cx.debug_bounds("selection-rectangle").is_none());
    let tile = cx.debug_bounds("grid-tile-a").unwrap().center();
    cx.simulate_mouse_move(tile, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("selection-rectangle").is_none());
    cx.simulate_mouse_up(tile, MouseButton::Left, Modifiers::none());
    assert_eq!(selection(&ws, cx), 0);
}
