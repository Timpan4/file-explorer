//! Toolbar history menu and tab strip commands: multi-step history jumps, tab lock,
//! middle-click close, duplicate, and close other tabs.

use file_explorer::actions::CloseOtherTabs;
use file_explorer::{Workspace, pane::LiveRefresh, pane::Pane};
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};
use std::path::{Path, PathBuf};

fn open<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
    });
    let dir = dir.to_path_buf();
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::new(dir, window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();
    (workspace, cx)
}

fn keys(cx: &mut VisualTestContext, keystrokes: &str) {
    cx.simulate_keystrokes(keystrokes);
    cx.run_until_parked();
}

fn press(cx: &mut VisualTestContext, selector: &'static str, button: MouseButton) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not rendered"))
        .center();
    cx.simulate_mouse_down(at, button, Modifiers::none());
    cx.simulate_mouse_up(at, button, Modifiers::none());
    cx.run_until_parked();
}

fn active_pane(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<Pane> {
    cx.update(|_, cx| workspace.read(cx).active_pane(cx))
}

/// `(tab count, active tab index)` of the active panel.
fn tabs(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (usize, usize) {
    cx.update(|_, cx| {
        let panel = workspace.read(cx).active_panel().read(cx);
        (panel.tab_count(), panel.active_tab_index())
    })
}

/// Current folder, back entries (oldest first), and forward entries (furthest first).
fn history(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> (PathBuf, Vec<PathBuf>, Vec<PathBuf>) {
    cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        let history = pane.read(cx).history();
        (
            history.current().to_path_buf(),
            history.back_entries().to_vec(),
            history.forward_entries().to_vec(),
        )
    })
}

fn assert_list_focused(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let pane = active_pane(workspace, cx);
    cx.update(|window, cx| {
        assert!(
            pane.read(cx).focus.is_focused(window),
            "the active list keeps the keys"
        )
    });
}

#[gpui_kit::test]
fn history_menu_jumps_several_folders_and_keeps_the_rest(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [a, b, c] = ["a", "b", "c"].map(|name| root.path().join(name));
    for dir in [&a, &b, &c] {
        std::fs::create_dir(dir).unwrap();
    }
    let (workspace, cx) = open(cx, root.path());

    // With no history, the button is disabled: no menu opens and takes focus.
    press(cx, "history-menu", MouseButton::Left);
    assert_list_focused(&workspace, cx);

    for dir in [&a, &b, &c] {
        cx.update(|window, cx| {
            let panel = workspace.read(cx).active_panel().clone();
            panel.update(cx, |panel, cx| panel.navigate(dir.clone(), window, cx));
        });
        cx.run_until_parked();
    }

    // Rows: c (current), b, a, root. Three hops back from c is the root, which
    // counting from the oldest entry would have put at b.
    press(cx, "history-menu", MouseButton::Left);
    keys(cx, "down down down down enter");
    let (current, back, forward) = history(&workspace, cx);
    assert_eq!(current, root.path());
    assert!(back.is_empty());
    assert_eq!(forward, [c.clone(), b.clone(), a.clone()]);
    assert_list_focused(&workspace, cx);

    // Rows: c, b, a (forward, furthest first), root (current). One hop forward.
    press(cx, "history-menu", MouseButton::Left);
    keys(cx, "down down down enter");
    let (current, back, forward) = history(&workspace, cx);
    assert_eq!(current, a);
    assert_eq!(back, [root.path().to_path_buf()]);
    assert_eq!(forward, [c.clone(), b.clone()]);
    assert_list_focused(&workspace, cx);

    // Plain Back and Forward still walk the same history one folder at a time.
    keys(cx, "alt-right");
    assert_eq!(history(&workspace, cx).0, b);
}

#[gpui_kit::test]
fn locked_tab_ignores_close_until_unlocked(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (workspace, cx) = open(cx, root.path());

    // A sole locked tab must not close the panel or the window.
    keys(cx, "ctrl-shift-l ctrl-w");
    assert_eq!(tabs(&workspace, cx), (1, 0));
    keys(cx, "ctrl-shift-l");

    keys(cx, "ctrl-t ctrl-shift-l");
    let locked = active_pane(&workspace, cx);
    assert!(cx.update(|_, cx| locked.read(cx).is_locked()));
    assert!(cx.debug_bounds("tab-lock-1").is_some());
    assert!(cx.debug_bounds("tab-close-1").is_none());
    assert!(cx.debug_bounds("tab-close-0").is_some());

    keys(cx, "ctrl-w");
    press(cx, "tab-1", MouseButton::Middle);
    assert_eq!(tabs(&workspace, cx), (2, 1));
    assert_eq!(active_pane(&workspace, cx), locked);

    keys(cx, "ctrl-shift-l");
    assert!(cx.update(|_, cx| !locked.read(cx).is_locked()));
    assert!(cx.debug_bounds("tab-close-1").is_some());
    keys(cx, "ctrl-w");
    assert_eq!(tabs(&workspace, cx), (1, 0));
}

#[gpui_kit::test]
fn middle_click_closes_a_background_tab_and_keeps_focus(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (workspace, cx) = open(cx, root.path());
    keys(cx, "ctrl-t ctrl-t");
    let active = active_pane(&workspace, cx);

    press(cx, "tab-0", MouseButton::Middle);
    assert_eq!(tabs(&workspace, cx), (2, 1));
    assert_eq!(active_pane(&workspace, cx), active);
    assert_list_focused(&workspace, cx);
}

#[gpui_kit::test]
fn duplicate_tab_opens_the_same_folder_beside_the_active_tab(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let inner = root.path().join("inner");
    std::fs::create_dir(&inner).unwrap();
    let (workspace, cx) = open(cx, root.path());
    cx.update(|window, cx| {
        let panel = workspace.read(cx).active_panel().clone();
        panel.update(cx, |panel, cx| panel.navigate(inner.clone(), window, cx));
    });
    cx.run_until_parked();
    let original = active_pane(&workspace, cx);
    keys(cx, "ctrl-t ctrl-shift-tab ctrl-shift-d");

    assert_eq!(tabs(&workspace, cx), (3, 1));
    let duplicate = active_pane(&workspace, cx);
    assert_ne!(duplicate, original);
    assert_eq!(
        cx.update(|_, cx| duplicate.read(cx).dir().to_path_buf()),
        inner
    );
    assert_list_focused(&workspace, cx);
}

#[gpui_kit::test]
fn close_other_tabs_keeps_locked_tabs_open(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (workspace, cx) = open(cx, root.path());
    keys(cx, "ctrl-t ctrl-t ctrl-t");
    let kept = active_pane(&workspace, cx);
    keys(cx, "ctrl-shift-tab ctrl-shift-tab ctrl-shift-l");
    let locked = active_pane(&workspace, cx);
    assert_eq!(tabs(&workspace, cx), (4, 1));

    // Close other tabs is the menu's last item.
    press(cx, "tab-3", MouseButton::Right);
    keys(cx, "up enter");

    assert_eq!(tabs(&workspace, cx), (2, 0));
    assert_eq!(active_pane(&workspace, cx), locked);
    assert!(cx.debug_bounds("tab-lock-0").is_some());
    assert!(cx.debug_bounds("tab-close-1").is_some());
    keys(cx, "ctrl-tab");
    assert_eq!(active_pane(&workspace, cx), kept);

    // The palette command acts on the active tab and still spares locked tabs.
    keys(cx, "ctrl-t ctrl-t");
    let newest = active_pane(&workspace, cx);
    cx.dispatch_action(CloseOtherTabs);
    cx.run_until_parked();
    assert_eq!(tabs(&workspace, cx), (2, 1));
    assert_eq!(active_pane(&workspace, cx), newest);
    assert!(cx.debug_bounds("tab-lock-0").is_some());
}
