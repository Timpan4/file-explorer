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
    let open_task = cx.update(|cx| {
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
    });
    let opened = cx
        .foreground_executor()
        .block_test(open_task)
        .expect("open test window");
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

/// Loads project rows in the background with the view they started with. A filter
/// typed while one runs must win over those rows.
#[gpui_kit::test]
fn filter_typed_during_a_load_applies_to_its_rows(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for name in ["apple", "banana", "cherry"] {
        std::fs::write(dir.path().join(name), b"").unwrap();
    }
    let (_window, workspace) = open(cx, dir.path());

    cx.update(|cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.update(cx, |pane, cx| {
            pane.refresh(cx);
            pane.set_filter("an", cx);
        });
    });
    cx.run_until_parked();

    assert_eq!(view(cx, &workspace).0, ["banana"]);
}

/// Size order needs the metadata pass; its rows must land once sizes are known.
#[gpui_kit::test]
fn size_sort_orders_a_newly_opened_folder(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let inner = dir.path().join("inner");
    std::fs::create_dir(&inner).unwrap();
    for (name, size) in [("big", 30), ("small", 10), ("medium", 20)] {
        std::fs::write(inner.join(name), vec![0; size]).unwrap();
    }
    let (_window, workspace) = open(cx, dir.path());

    cx.update(|cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.update(cx, |pane, cx| {
            pane.sort_by(file_explorer_core::SortField::Size, cx);
            pane.navigate(inner.clone(), cx);
        });
    });
    cx.run_until_parked();

    assert_eq!(view(cx, &workspace).0, ["small", "medium", "big"]);
}

#[cfg(unix)]
#[gpui_kit::test]
fn the_address_bar_reopens_a_folder_whose_name_is_not_utf8(cx: &mut TestAppContext) {
    use std::os::unix::ffi::OsStringExt as _;
    let root = tempfile::tempdir().unwrap();
    let dir = root
        .path()
        .join(std::ffi::OsString::from_vec(b"bad\xff".to_vec()));
    std::fs::create_dir(&dir).unwrap();
    // What the address bar's text reads back as.
    std::fs::create_dir(root.path().join("bad\u{FFFD}")).unwrap();

    let (window, workspace) = open(cx, &dir);
    press(cx, window, "ctrl-l");
    press(cx, window, "enter");
    assert_eq!(current_dir(cx, &workspace), dir);
    cx.update_window(window, |_, window, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        assert!(pane.read(cx).focus.is_focused(window), "the address closed");
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_reopened_address_bar_ignores_the_check_of_an_abandoned_edit(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let (window, workspace) = open(cx, root.path());
    let typed = target.display().to_string();
    // Each step lands without running tasks, so the folder check started by Enter is
    // still pending when the address bar reopens with the same text.
    let act = |cx: &mut TestAppContext, keys: &[&str], text: Option<&str>| {
        cx.update_window(window, |_, window, cx| {
            for key in keys {
                window.press(key, cx);
            }
            if let Some(text) = text {
                window.input(text, cx);
            }
        })
        .unwrap();
    };
    act(cx, &["ctrl-l"], None);
    act(cx, &["ctrl-a"], Some(&typed));
    act(cx, &["enter"], None);
    act(cx, &["escape"], None);
    act(cx, &["ctrl-l"], None);
    act(cx, &["ctrl-a"], Some(&typed));
    cx.run_until_parked();

    assert_eq!(current_dir(cx, &workspace), root.path());
    act(cx, &["enter"], None);
    cx.run_until_parked();
    assert_eq!(current_dir(cx, &workspace), target);
}
