//! UI integration tests: drive the real workspace with key events and check what the
//! user would see in the active pane.

use file_explorer::Workspace;
use file_explorer::pane::LiveRefresh;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions,
    px, size,
};
use std::path::Path;

fn open(cx: &mut TestAppContext, dir: &Path) -> (AnyWindowHandle, Entity<Workspace>) {
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
    });
    let dir = dir.to_path_buf();
    let opened = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(960.), px(640.)),
                ))),
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| Workspace::new(dir, window, cx)),
        )
        .expect("open test window")
    });
    cx.run_until_parked();
    opened
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, key: &str) {
    cx.update_window(window, |_, window, cx| window.press(key, cx))
        .unwrap();
    cx.run_until_parked();
}

/// Names of the visible rows and the cursor row, in display order.
fn view(cx: &mut TestAppContext, workspace: &Entity<Workspace>) -> (Vec<String>, Option<String>) {
    cx.update(|cx| {
        let pane = workspace.read(cx).active_pane(cx);
        let pane = pane.read(cx);
        let name = |entry: u32| pane.entries()[entry as usize].name.clone();
        let rows = pane.rows().iter().map(|&entry| name(entry)).collect();
        (rows, pane.selection().cursor().map(name))
    })
}

fn current_dir(cx: &mut TestAppContext, workspace: &Entity<Workspace>) -> std::path::PathBuf {
    cx.update(|cx| {
        workspace
            .read(cx)
            .active_pane(cx)
            .read(cx)
            .dir()
            .to_path_buf()
    })
}

#[gpui_kit::test]
fn keyboard_navigates_without_a_focused_row(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("alpha")).unwrap();
    std::fs::create_dir(dir.path().join("beta")).unwrap();
    std::fs::write(dir.path().join("gamma.txt"), b"g").unwrap();
    std::fs::write(dir.path().join("alpha/inner.txt"), b"i").unwrap();

    let (window, workspace) = open(cx, dir.path());
    let (rows, cursor) = view(cx, &workspace);
    assert_eq!(rows, ["alpha", "beta", "gamma.txt"]);
    assert_eq!(cursor, None, "loading must not select a row");

    press(cx, window, "down");
    assert_eq!(view(cx, &workspace).1.as_deref(), Some("alpha"));

    press(cx, window, "enter");
    assert_eq!(current_dir(cx, &workspace), dir.path().join("alpha"));
    assert_eq!(view(cx, &workspace).0, ["inner.txt"]);

    // Going up selects the folder we came from.
    press(cx, window, "backspace");
    assert_eq!(current_dir(cx, &workspace), dir.path());
    assert_eq!(view(cx, &workspace).1.as_deref(), Some("alpha"));

    press(cx, window, "end");
    assert_eq!(view(cx, &workspace).1.as_deref(), Some("gamma.txt"));
}

#[gpui_kit::test]
fn typing_in_the_list_filters_and_escape_clears(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for name in ["apple.txt", "banana.txt", "grape.txt"] {
        std::fs::write(dir.path().join(name), b"").unwrap();
    }
    let (window, workspace) = open(cx, dir.path());

    press(cx, window, "g");
    assert_eq!(view(cx, &workspace).0, ["grape.txt"]);
    press(cx, window, "r");
    assert_eq!(view(cx, &workspace).0, ["grape.txt"]);

    press(cx, window, "escape");
    assert_eq!(view(cx, &workspace).0.len(), 3);
}
