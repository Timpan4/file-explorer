use file_explorer::inspector::Status;
use file_explorer::{DesktopLaunch, DesktopLauncher, LaunchRecorder, Workspace, pane::LiveRefresh};
use gpui_kit::component::input::InputState;
use gpui_kit::{
    ClipboardItem, Entity, Focusable as _, Modifiers, MouseButton, Pixels, Point, TestAppContext,
    VisualTestContext, point, px, size,
};
use std::path::{Path, PathBuf};

/// Opens a workspace whose desktop launches are recorded, never started.
fn open<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
        LaunchRecorder::install(cx);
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

fn right_click(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
}

fn copied(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
}

fn launches(cx: &mut VisualTestContext) -> Vec<DesktopLaunch> {
    cx.update(|_, cx| match cx.global::<DesktopLauncher>() {
        DesktopLauncher::Recording(recorder) => recorder.take(),
        DesktopLauncher::System => panic!("tests must not install the system launcher"),
    })
}

fn selected(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    workspace.read_with(cx, |workspace, cx| {
        workspace.active_pane(cx).read(cx).selected_paths()
    })
}

#[test]
fn create_file_numbers_concurrent_creates_without_replacing_entries() {
    let dir = tempfile::tempdir().unwrap();
    let existing = dir.path().join("New file");
    let existing_dir = dir.path().join("New file (2)");
    assert_eq!(
        file_explorer_fs::create_file(dir.path()).unwrap(),
        "New file"
    );
    assert_eq!(std::fs::read(&existing).unwrap(), b"");
    std::fs::write(&existing, b"keep").unwrap();
    std::fs::create_dir(&existing_dir).unwrap();
    let start = std::sync::Barrier::new(2);
    let mut names = std::thread::scope(|scope| {
        let create = || {
            start.wait();
            file_explorer_fs::create_file(dir.path()).unwrap()
        };
        let first = scope.spawn(create);
        let second = scope.spawn(create);
        [first.join().unwrap(), second.join().unwrap()]
    });
    names.sort();
    assert_eq!(names, ["New file (3)", "New file (4)"]);
    for name in names {
        assert_eq!(std::fs::read(dir.path().join(name)).unwrap(), b"");
    }
    assert_eq!(std::fs::read(existing).unwrap(), b"keep");
    assert!(existing_dir.is_dir());
}

#[gpui_kit::test]
fn new_file_selects_the_numbered_file_and_focuses_inline_rename(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("New file"), b"keep").unwrap();
    let (workspace, cx) = open(cx, dir.path());
    keys(cx, "ctrl-f z");
    keys(cx, "ctrl-alt-n");

    let new_file = dir.path().join("New file (2)");
    assert_eq!(std::fs::read(&new_file).unwrap(), b"");
    assert_eq!(selected(&workspace, cx), [new_file]);
    cx.update(|window, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        let pane = pane.read(cx);
        assert!(pane.filter().is_empty());
        assert_eq!(pane.renaming(), Some("New file (2)"));
        let input: &Entity<InputState> = pane.rename_input("New file (2)").unwrap();
        assert!(input.focus_handle(cx).is_focused(window));
    });
}

#[gpui_kit::test]
fn row_and_empty_space_menus_keep_their_own_targets(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    let beta = dir.path().join("beta");
    let gamma = dir.path().join("gamma");
    for path in [&alpha, &beta, &gamma] {
        std::fs::create_dir(path).unwrap();
    }
    let (workspace, cx) = open(cx, dir.path());
    let alpha_row = cx.debug_bounds("file-row-alpha").unwrap().center();
    let gamma_bounds = cx.debug_bounds("file-row-gamma").unwrap();
    let gamma_row = gamma_bounds.center();
    let body = cx.debug_bounds("file-list-body").unwrap();
    let empty_space = point(
        gamma_row.x,
        gamma_bounds.bottom() + gamma_bounds.size.height,
    );
    assert!(body.contains(&empty_space));

    keys(cx, "down shift-down");
    right_click(cx, alpha_row);
    keys(cx, "down down down down down down enter");
    assert_eq!(selected(&workspace, cx), [alpha.clone(), beta.clone()]);
    assert_eq!(
        copied(cx).unwrap(),
        format!("{}\n{}", alpha.display(), beta.display())
    );

    right_click(cx, empty_space);
    cx.update(|window, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        assert!(
            !pane.read(cx).focus.is_focused(window),
            "empty-space menu did not take focus"
        );
    });
    keys(cx, "down down down down down enter");
    assert_eq!(copied(cx).unwrap(), dir.path().display().to_string());
    assert_eq!(selected(&workspace, cx), [alpha.clone(), beta.clone()]);

    right_click(cx, gamma_row);
    keys(cx, "down down down down down down enter");
    assert_eq!(copied(cx).unwrap(), gamma.display().to_string());
    assert_eq!(selected(&workspace, cx), [gamma]);

    keys(cx, "home shift-down");
    right_click(cx, alpha_row);
    keys(cx, "down enter");
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.active_pane(cx).read(cx).dir(), alpha);
    });
}

#[gpui_kit::test]
fn shift_f10_uses_the_cursor_or_the_folder_and_rejects_a_stale_row(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    let beta = dir.path().join("beta");
    std::fs::create_dir(&alpha).unwrap();
    std::fs::create_dir(&beta).unwrap();
    let (workspace, cx) = open(cx, dir.path());

    keys(cx, "shift-f10 down down down down down enter");
    assert_eq!(copied(cx).unwrap(), dir.path().display().to_string());
    keys(cx, "end shift-f10 down down down down down down enter");
    assert_eq!(copied(cx).unwrap(), beta.display().to_string());

    keys(cx, "home shift-f10");
    std::fs::remove_dir(&alpha).unwrap();
    cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.update(cx, |pane, cx| pane.refresh(cx));
    });
    cx.run_until_parked();
    keys(cx, "down enter");
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.active_pane(cx).read(cx).dir(), dir.path());
    });
}

#[gpui_kit::test]
fn closing_background_tabs_preserves_active_pane_and_filter_focus(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, cx) = open(cx, dir.path());
    keys(cx, "ctrl-t ctrl-t ctrl-shift-tab ctrl-f");
    let (active, focused) = cx.update(|window, cx| {
        (
            workspace.read(cx).active_pane(cx),
            window.focused(cx).unwrap(),
        )
    });
    cx.update(|window, cx| assert!(!active.read(cx).focus.is_focused(window)));

    for button in ["tab-close-2", "tab-close-0"] {
        let close = cx.debug_bounds(button).unwrap().center();
        cx.simulate_click(close, Modifiers::none());
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(workspace.read(cx).active_pane(cx), active);
            assert!(focused.is_focused(window));
        });
    }
    assert!(cx.debug_bounds("tab-close-1").is_none());
}

#[gpui_kit::test]
async fn menus_open_properties_and_copy_then_paste_into_a_folder(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let destination = dir.path().join("destination");
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(&destination).unwrap();
    let notes = source.join("notes.txt");
    std::fs::write(&notes, "data").unwrap();
    cx.executor().allow_parking();
    let (workspace, cx) = open(cx, &source);
    let row = cx.debug_bounds("file-row-notes.txt").unwrap().center();

    // Counted from the bottom: an "Open with" submenu may follow Open on a file row.
    right_click(cx, row);
    keys(cx, "up enter");
    let shown = cx.update(|_, cx| {
        let inspector = workspace.read(cx).inspector().cloned();
        inspector.map(|inspector| match inspector.read(cx).status() {
            Status::Ready(path) => Some(path.to_path_buf()),
            _ => None,
        })
    });
    assert_eq!(
        shown,
        Some(Some(notes.clone())),
        "Properties opens the inspector"
    );

    right_click(cx, row);
    keys(cx, "up up up up up up up up up enter");
    cx.update(|window, cx| {
        let panel = workspace.read(cx).active_panel().clone();
        panel.update(cx, |panel, cx| {
            panel.navigate(destination.clone(), window, cx)
        });
    });
    cx.run_until_parked();

    let body = cx.debug_bounds("file-list-body").unwrap().center();
    right_click(cx, body);
    keys(cx, "down down down enter");
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    cx.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(destination.join("notes.txt")).unwrap(),
        "data"
    );
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "data");
}

#[gpui_kit::test]
fn menu_launches_are_recorded_instead_of_started(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes.txt");
    std::fs::write(&notes, "data").unwrap();
    let (workspace, cx) = open(cx, dir.path());
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into())));

    let body = cx.debug_bounds("file-list-body").unwrap();
    let row = cx.debug_bounds("file-row-notes.txt").unwrap();
    right_click(cx, point(row.center().x, row.bottom() + row.size.height));
    keys(cx, "down down down down enter");
    assert!(body.contains(&point(row.center().x, row.bottom() + row.size.height)));
    assert_eq!(
        launches(cx),
        [DesktopLaunch::Terminal(dir.path().to_path_buf())],
        "Open in terminal is recorded"
    );
    assert_eq!(copied(cx).as_deref(), Some("unchanged"));

    right_click(cx, row.center());
    keys(cx, "down enter");
    assert_eq!(launches(cx), [DesktopLaunch::Default(notes)]);
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.active_pane(cx).read(cx).dir(), dir.path());
    });
}
