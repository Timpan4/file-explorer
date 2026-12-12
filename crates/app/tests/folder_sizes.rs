use file_explorer::{Workspace, pane::LiveRefresh};
use gpui_kit::{
    Entity, Keystroke, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size,
};
use std::{fs, path::Path};

const TOGGLE: &str = "ctrl-shift-s";

fn open<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
    });
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::new(dir.to_path_buf(), window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();
    (workspace, cx)
}

fn make_folder(root: &Path, name: &str, contents: &[u8]) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("file"), contents).unwrap();
}

// VisualTestContext::simulate_keystrokes drains the whole scheduler. For races,
// dispatch a real key and let the test choose when the background executor runs.
fn key_without_parking(cx: &mut VisualTestContext, key: &'static str) {
    cx.update(|window, cx| {
        window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
    });
}

fn assert_cell(cx: &mut VisualTestContext, selector: &'static str) {
    assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
}

#[gpui_kit::test]
fn keyboard_toggle_fills_details_sizes_and_blanks_them_again(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    make_folder(root.path(), "a/nested", b"12345");
    make_folder(root.path(), "b", b"12");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.path().join("a"), root.path().join("link")).unwrap();
    let (_, cx) = open(cx, root.path());

    for cell in ["size-cell-a=", "size-cell-b="] {
        assert_cell(cx, cell);
    }
    cx.simulate_keystrokes(TOGGLE);
    cx.run_until_parked();
    assert_cell(cx, "size-cell-a=5 B");
    assert_cell(cx, "size-cell-b=2 B");
    #[cfg(unix)]
    assert_cell(cx, "size-cell-link=");

    cx.simulate_keystrokes(TOGGLE);
    cx.run_until_parked();
    for cell in ["size-cell-a=", "size-cell-b="] {
        assert_cell(cx, cell);
    }
}

#[gpui_kit::test]
fn folder_size_results_keep_the_pane_revision(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    make_folder(root.path(), "a", b"12345");
    make_folder(root.path(), "b", b"12");
    let (workspace, cx) = open(cx, root.path());
    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    key_without_parking(cx, TOGGLE);
    let revision = cx.update(|_, cx| pane.read(cx).revision());
    cx.run_until_parked();
    assert_cell(cx, "size-cell-a=5 B");
    assert_cell(cx, "size-cell-b=2 B");
    // The inspector keys its request on the revision, so a size result must not
    // restart a preview of the cursor entry.
    assert_eq!(cx.update(|_, cx| pane.read(cx).revision()), revision);
}

#[gpui_kit::test]
fn navigation_during_a_pass_uses_the_new_folders_sizes(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let current = root.path().join("current");
    make_folder(&current, "same", b"123456789");
    make_folder(root.path(), "same", b"12");
    let (_, cx) = open(cx, &current);

    key_without_parking(cx, TOGGLE);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_cell(cx, "size-cell-same=…");
    assert!(
        cx.executor().tick(),
        "the size pass submitted its background walk"
    );
    key_without_parking(cx, "alt-up");
    cx.run_until_parked();

    assert_cell(cx, "size-cell-same=2 B");
    assert!(cx.debug_bounds("size-cell-same=9 B").is_none());
}

#[gpui_kit::test]
fn completed_pass_orders_folders_by_size_ahead_of_files(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    make_folder(root.path(), "a-large", b"123456789");
    make_folder(root.path(), "z-small", b"12");
    fs::write(root.path().join("file"), b"1").unwrap();
    let (_, cx) = open(cx, root.path());

    let header = cx.debug_bounds("col-size").unwrap().center();
    cx.simulate_mouse_down(header, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(header, MouseButton::Left, Modifiers::none());
    let row_top = |cx: &mut VisualTestContext, row| cx.debug_bounds(row).unwrap().origin.y;
    assert!(row_top(cx, "file-row-a-large") < row_top(cx, "file-row-z-small"));

    cx.simulate_keystrokes(TOGGLE);
    cx.run_until_parked();
    assert!(row_top(cx, "file-row-z-small") < row_top(cx, "file-row-a-large"));
    assert!(row_top(cx, "file-row-a-large") < row_top(cx, "file-row-file"));
}

#[gpui_kit::test]
fn workspace_toggle_applies_to_new_and_inactive_tabs(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    make_folder(root.path(), "a", b"123");
    let (workspace, cx) = open(cx, root.path());

    cx.simulate_keystrokes(TOGGLE);
    cx.simulate_keystrokes("ctrl-t");
    assert_eq!(
        workspace.read_with(cx, |workspace, cx| workspace
            .active_panel()
            .read(cx)
            .tab_count()),
        2
    );
    assert_cell(cx, "size-cell-a=3 B");

    cx.simulate_keystrokes(TOGGLE);
    cx.simulate_keystrokes("ctrl-shift-tab");
    assert_cell(cx, "size-cell-a=");
}

#[gpui_kit::test]
fn same_folder_refresh_carries_visible_sizes_before_recomputing(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    make_folder(root.path(), "folder", b"12");
    let (workspace, cx) = open(cx, root.path());
    cx.simulate_keystrokes(TOGGLE);
    assert_cell(cx, "size-cell-folder=2 B");

    fs::write(root.path().join("folder/file"), b"12345").unwrap();
    fs::write(root.path().join("new-file"), b"").unwrap();
    key_without_parking(cx, "f5");
    // Sample the frame immediately after the new listing swaps in, while the
    // metadata and recursive size passes for it still have to complete.
    while !workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_pane(cx)
            .read(cx)
            .entries()
            .iter()
            .any(|entry| entry.name == "new-file")
    }) {
        assert!(cx.executor().tick(), "the refreshed listing did not arrive");
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_cell(cx, "file-row-new-file");
    assert_cell(cx, "size-cell-folder=2 B");
    assert!(cx.debug_bounds("size-cell-folder=…").is_none());

    cx.run_until_parked();
    assert_cell(cx, "size-cell-folder=5 B");
}

#[gpui_kit::test]
fn same_name_replacement_never_inherits_a_recursive_total(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    make_folder(root.path(), "folder", b"12");
    let (workspace, cx) = open(cx, root.path());
    cx.simulate_keystrokes(TOGGLE);
    assert_cell(cx, "size-cell-folder=2 B");
    fs::rename(root.path().join("folder"), root.path().join("old-folder")).unwrap();
    make_folder(root.path(), "folder", b"12345");
    key_without_parking(cx, "f5");
    while !workspace.read_with(cx, |ws, cx| {
        ws.active_pane(cx)
            .read(cx)
            .entries()
            .iter()
            .any(|e| e.name == "old-folder")
    }) {
        assert!(cx.executor().tick(), "the new listing did not arrive");
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_cell(cx, "size-cell-folder=…");
    assert!(cx.debug_bounds("size-cell-folder=2 B").is_none());
    cx.run_until_parked();
    assert_cell(cx, "size-cell-folder=5 B");
}
