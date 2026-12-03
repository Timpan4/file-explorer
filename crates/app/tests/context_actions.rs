use file_explorer::inspector::Status;
use file_explorer::persistence::{AppLocations, StartupState};
use file_explorer::{DesktopLaunch, DesktopLauncher, LaunchRecorder, Workspace, pane::LiveRefresh};
use file_explorer_core::state::Bookmark;
use file_explorer_fs::state_store::{Locations, load_bookmarks};
use gpui_kit::component::input::InputState;
use gpui_kit::{
    ClipboardItem, Entity, EntityId, Focusable as _, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext, point, px, size,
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
fn a_row_selected_alone_becomes_the_properties_target_on_right_click(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    for path in [&alpha, &dir.path().join("beta")] {
        std::fs::create_dir(path).unwrap();
    }
    let (workspace, cx) = open(cx, dir.path());
    let alpha_row = cx.debug_bounds("file-row-alpha").unwrap().center();
    let beta_row = cx.debug_bounds("file-row-beta").unwrap().center();
    // Toggling beta on and off leaves alpha selected with the cursor on beta.
    cx.simulate_click(alpha_row, Modifiers::none());
    cx.simulate_click(beta_row, Modifiers::control());
    cx.simulate_click(beta_row, Modifiers::control());
    cx.run_until_parked();
    assert_eq!(selected(&workspace, cx), std::slice::from_ref(&alpha));

    right_click(cx, alpha_row);
    let target = workspace.read_with(cx, |workspace, cx| {
        workspace.active_pane(cx).read(cx).active_target_path()
    });
    assert_eq!(target, Some(alpha.clone()));
    assert_eq!(selected(&workspace, cx), [alpha]);
}

#[gpui_kit::test]
fn new_folder_clears_the_filter_so_its_rename_shows(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("alpha")).unwrap();
    let (workspace, cx) = open(cx, dir.path());
    keys(cx, "ctrl-f z");
    keys(cx, "ctrl-shift-n");

    let new_folder = dir.path().join("New folder");
    assert!(new_folder.is_dir());
    assert_eq!(selected(&workspace, cx), [new_folder]);
    cx.update(|window, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        let pane = pane.read(cx);
        assert!(pane.filter().is_empty());
        let panel = workspace.read(cx).active_panel().read(cx);
        assert_eq!(
            panel.filter_text(cx),
            "",
            "the toolbar shows the cleared filter"
        );
        assert_eq!(pane.renaming(), Some("New folder"));
        let input: &Entity<InputState> = pane.rename_input("New folder").unwrap();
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

    // A single folder row adds "Open in new tab" and "Open in other panel" after Open.
    right_click(cx, gamma_row);
    keys(cx, "down down down down down down down down enter");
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
    keys(
        cx,
        "end shift-f10 down down down down down down down down enter",
    );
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

fn active_dir(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    workspace.read_with(cx, |workspace, cx| {
        workspace.active_pane(cx).read(cx).dir().to_path_buf()
    })
}

fn active_panel(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> EntityId {
    workspace.read_with(cx, |workspace, _| workspace.active_panel().entity_id())
}

fn assert_list_focused(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        assert!(pane.read(cx).focus.is_focused(window), "list lost focus");
    });
}

fn row(cx: &mut VisualTestContext, selector: &'static str) -> Point<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not rendered"))
        .center()
}

#[gpui_kit::test]
fn folder_row_opens_in_a_new_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    std::fs::create_dir(&alpha).unwrap();
    let (workspace, cx) = open(cx, dir.path());
    let panel = active_panel(&workspace, cx);

    let alpha_row = row(cx, "file-row-alpha");
    right_click(cx, alpha_row);
    keys(cx, "down down enter");

    assert_eq!(active_panel(&workspace, cx), panel);
    workspace.read_with(cx, |workspace, cx| {
        let panel = workspace.active_panel().read(cx);
        assert_eq!((panel.tab_count(), panel.active_tab_index()), (2, 1));
    });
    assert_eq!(active_dir(&workspace, cx), alpha);
    assert_list_focused(&workspace, cx);
    keys(cx, "ctrl-shift-tab");
    assert_eq!(active_dir(&workspace, cx), dir.path());
}

#[gpui_kit::test]
fn folder_row_opens_in_the_other_panel_splitting_once(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let alpha = dir.path().join("alpha");
    let inner = alpha.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    let (workspace, cx) = open(cx, dir.path());
    let first = active_panel(&workspace, cx);

    let alpha_row = row(cx, "file-row-alpha");
    right_click(cx, alpha_row);
    keys(cx, "down down down enter");
    let second = active_panel(&workspace, cx);
    assert_ne!(
        second, first,
        "the window splits and the new panel takes focus"
    );
    assert_eq!(active_dir(&workspace, cx), alpha);
    assert_list_focused(&workspace, cx);

    // Already split: the first panel follows and nothing splits again.
    let inner_row = row(cx, "file-row-inner");
    right_click(cx, inner_row);
    keys(cx, "down down down enter");
    assert_eq!(active_panel(&workspace, cx), first);
    assert_eq!(active_dir(&workspace, cx), inner);
    assert_list_focused(&workspace, cx);
    keys(cx, "tab");
    assert_eq!(active_panel(&workspace, cx), second);
    assert_eq!(active_dir(&workspace, cx), alpha);
    keys(cx, "tab");
    assert_eq!(active_panel(&workspace, cx), first);
}

#[gpui_kit::test]
fn menus_pin_and_unpin_folder_bookmarks(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let locations = Locations::new(root.path().join("config"), root.path().join("state"));
    let home = root.path().join("home");
    let alpha = home.join("alpha");
    std::fs::create_dir_all(&alpha).unwrap();
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
        cx.set_global(AppLocations(locations.clone()));
        LaunchRecorder::install(cx);
    });
    let startup = cx.update(|cx| StartupState::load(home.clone(), None, cx));
    let startup = cx.foreground_executor().block_test(startup);
    let (_, cx) = cx.add_window_view(|window, cx| Workspace::with_startup(startup, window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();
    let bookmark = |path: &Path| Bookmark {
        path: path.to_path_buf(),
        label: path.file_name().unwrap().to_string_lossy().into_owned(),
    };
    let alpha_bounds = cx.debug_bounds("file-row-alpha").unwrap();
    let empty_space = point(
        alpha_bounds.center().x,
        alpha_bounds.bottom() + alpha_bounds.size.height,
    );

    // Toggle bookmark sits above Properties on a folder row and last on empty space.
    right_click(cx, alpha_bounds.center());
    keys(cx, "up up enter");
    assert_eq!(load_bookmarks(&locations).value, [bookmark(&alpha)]);
    assert!(cx.debug_bounds("bookmark-open-0").is_some());

    right_click(cx, empty_space);
    keys(cx, "up enter");
    assert_eq!(
        load_bookmarks(&locations).value,
        [bookmark(&alpha), bookmark(&home)]
    );

    right_click(cx, alpha_bounds.center());
    keys(cx, "up up enter");
    assert_eq!(load_bookmarks(&locations).value, [bookmark(&home)]);
    assert!(cx.debug_bounds("bookmark-open-1").is_none());
}

#[gpui_kit::test]
fn shift_f10_in_the_grid_opens_beside_the_cursor_tile(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..80).map(|index| format!("f{index:02}")).collect();
    for name in &names {
        std::fs::create_dir(dir.path().join(name)).unwrap();
    }
    let (workspace, cx) = open(cx, dir.path());
    // Wide enough that the gaps of the columns before a tile add up to more than
    // one tile at the smallest size.
    cx.simulate_resize(size(px(2400.0), px(1400.0)));
    keys(cx, "ctrl-2");
    let window_right = cx.update(|window, _| window.viewport_size().width);

    // Second-row tiles, at the default and the smallest tile size.
    for zoom in ["ctrl-0", "ctrl-- ctrl-- ctrl--"] {
        keys(cx, zoom);
        let cols = workspace.read_with(cx, |workspace, cx| {
            workspace.active_panel().read(cx).grid_columns()
        });
        assert!(cols > 4 && 2 * cols <= names.len());
        for col in [1, cols - 4, cols - 1] {
            let target = &names[cols + col];
            keys(cx, "home down");
            for _ in 0..col {
                keys(cx, "right");
            }
            assert_eq!(selected(&workspace, cx), [dir.path().join(target)]);

            keys(cx, "shift-f10");
            let selector: &'static str = Box::leak(format!("grid-tile-{target}").into_boxed_str());
            let tile = cx.debug_bounds(selector).unwrap();
            let menu = cx.debug_bounds("context-menu").unwrap();
            let context = format!("{zoom} column {col}: menu {menu:?}, tile {tile:?}");
            assert!(
                tile.top() < menu.top() && menu.top() <= tile.bottom(),
                "{context}"
            );
            // A menu that would cross the window's 8px snap margin slides left but
            // still covers the tile.
            let beside = tile.left() < menu.left() && menu.left() < tile.right();
            let snapped = menu.right() >= window_right - px(8.0)
                && menu.left() < tile.right()
                && tile.left() < menu.right();
            assert!(beside || snapped, "{context}");
            assert!(
                beside || col == cols - 1,
                "{context}: room to the right, no snap"
            );

            keys(cx, "down down down down down down down down enter");
            assert_eq!(
                copied(cx).unwrap(),
                dir.path().join(target).display().to_string()
            );
            assert!(cx.debug_bounds("context-menu").is_none());
        }
    }
}

#[gpui_kit::test]
fn row_shortcuts_ignore_the_rows_of_the_folder_just_left(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old");
    let inner = old.join("inner");
    let new = dir.path().join("new");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::create_dir(&new).unwrap();
    let (workspace, cx) = open(cx, &old);
    keys(cx, "down");
    assert_eq!(selected(&workspace, cx), std::slice::from_ref(&inner));

    // The new folder's listing lands only once the keys below have run.
    cx.update(|window, cx| {
        let panel = workspace.read(cx).active_panel().clone();
        panel.update(cx, |panel, cx| panel.navigate(new.clone(), window, cx));
    });
    cx.simulate_keystrokes("ctrl-x enter");
    cx.run_until_parked();

    assert_eq!(
        active_dir(&workspace, cx),
        new,
        "Enter did not open the old row"
    );
    assert!(!workspace.read_with(cx, |workspace, cx| workspace.is_cut(&inner, cx)));
}

/// The second press of a double click, as the platform reports it.
fn second_press(cx: &mut VisualTestContext, at: Point<Pixels>) {
    let (button, modifiers) = (MouseButton::Left, Modifiers::none());
    cx.simulate_event(MouseDownEvent {
        button,
        position: at,
        modifiers,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        button,
        position: at,
        modifiers,
        click_count: 2,
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_double_click_opens_only_the_entry_both_presses_hit(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for name in ["alpha", "gamma"] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
    }
    let (workspace, cx) = open(cx, dir.path());
    let gamma = cx.debug_bounds("file-row-gamma").unwrap().center();
    cx.simulate_click(gamma, Modifiers::none());
    cx.run_until_parked();

    // A refresh between the presses moves another entry under the pointer.
    std::fs::create_dir(dir.path().join("beta")).unwrap();
    cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.update(cx, |pane, cx| pane.refresh(cx));
    });
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("file-row-beta").unwrap().center(), gamma);
    second_press(cx, gamma);
    assert_eq!(active_dir(&workspace, cx), dir.path());
    assert_eq!(
        selected(&workspace, cx),
        [dir.path().join("beta")],
        "a second press on another entry selects it"
    );

    let alpha = cx.debug_bounds("file-row-alpha").unwrap().center();
    cx.simulate_click(alpha, Modifiers::none());
    second_press(cx, alpha);
    assert_eq!(active_dir(&workspace, cx), dir.path().join("alpha"));
}

#[gpui_kit::test]
fn a_second_press_on_a_row_drawn_for_another_entry_does_nothing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for name in ["alpha", "gamma"] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
    }
    let (workspace, cx) = open(cx, dir.path());
    let gamma = dir.path().join("gamma");
    let at = row(cx, "file-row-gamma");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();

    // A handler still drawn for gamma at alpha's position.
    cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.update(cx, |pane, cx| {
            pane.open_double_clicked(0, &gamma, true, false, cx)
        });
    });
    cx.run_until_parked();

    assert_eq!(active_dir(&workspace, cx), dir.path());
    assert_eq!(selected(&workspace, cx), [gamma]);
}
