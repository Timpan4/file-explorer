use file_explorer::{Workspace, pane::LiveRefresh};
use gpui_kit::{
    AppContext as _, Entity, ExternalPaths, FileDropEvent, Modifiers, MouseButton, Pixels, Point,
    TestAppContext, VisualTestContext, base::Root, point, px, size,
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

fn row(cx: &mut VisualTestContext, selector: &'static str) -> Point<Pixels> {
    cx.debug_bounds(selector).expect(selector).center()
}

fn drag(cx: &mut VisualTestContext, source: Point<Pixels>, target: Point<Pixels>, shift: bool) {
    let button = MouseButton::Left;
    let modifiers = Modifiers {
        shift,
        ..Modifiers::none()
    };
    cx.simulate_mouse_down(source, button, Modifiers::none());
    let start = point(source.x + px(20.), source.y);
    cx.simulate_mouse_move(start, button, Modifiers::none());
    cx.simulate_mouse_move(target, button, modifiers);
    cx.simulate_mouse_up(target, button, modifiers);
}

async fn wait_for_transfer(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-ops-outcome").is_some());
}

#[gpui_kit::test]
async fn drag_copies_a_selection_to_the_other_panel_and_shift_moves_into_a_folder_row(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let destination = temp.path().join("destination");
    let subfolder = destination.join("subfolder");
    fs::create_dir(&source).unwrap();
    fs::create_dir_all(&subfolder).unwrap();
    for name in ["alpha.txt", "beta.txt"] {
        fs::write(source.join(name), name).unwrap();
    }

    let (workspace, cx) = open(cx, &source);
    cx.simulate_keystrokes("ctrl-a ctrl-\\");
    cx.update(|window, cx| {
        let panel = workspace.read(cx).active_panel().clone();
        panel.update(cx, |panel, cx| {
            panel.navigate(destination.clone(), window, cx);
        });
    });
    cx.run_until_parked();

    let selected = row(cx, "file-row-alpha.txt");
    let list_space = row(cx, "file-list-body");
    drag(cx, selected, list_space, false);
    wait_for_transfer(&workspace, cx).await;
    for name in ["alpha.txt", "beta.txt"] {
        assert_eq!(fs::read_to_string(source.join(name)).unwrap(), name);
        assert_eq!(fs::read_to_string(destination.join(name)).unwrap(), name);
    }

    let target = row(cx, "file-row-subfolder");
    drag(cx, selected, target, true);
    wait_for_transfer(&workspace, cx).await;
    for name in ["alpha.txt", "beta.txt"] {
        assert!(!source.join(name).exists());
        assert_eq!(fs::read_to_string(subfolder.join(name)).unwrap(), name);
    }
}

#[gpui_kit::test]
fn drop_between_two_panels_of_the_same_folder_leaves_the_queue_idle(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("stays.txt");
    fs::write(&file, "original").unwrap();
    let (workspace, cx) = open(cx, temp.path());
    cx.simulate_keystrokes("ctrl-\\ ctrl-f z");
    cx.run_until_parked();

    let source = row(cx, "file-row-stays.txt");
    let target = row(cx, "file-list-body");
    assert!(source.x < target.x);
    drag(cx, source, target, false);
    cx.run_until_parked();

    assert!(!workspace.read_with(cx, |workspace, cx| {
        workspace.file_operations().read(cx).is_busy()
    }));
    assert!(cx.debug_bounds("file-ops-outcome").is_none());
    assert_eq!(fs::read_to_string(&file).unwrap(), "original");
}

#[gpui_kit::test]
async fn external_paths_are_imported_as_copies(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("destination");
    let subfolder = destination.join("subfolder");
    fs::create_dir_all(&subfolder).unwrap();
    let imported = temp.path().join("import.txt");
    fs::write(&imported, "outside").unwrap();
    let existing = subfolder.join("already-here.txt");
    fs::write(&existing, "inside").unwrap();

    let (workspace, cx) = open(cx, &destination);
    // A native drop must also land after keyboard navigation in this window.
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    cx.update(|window, _| assert!(window.last_input_was_keyboard()));
    let position = row(cx, "file-row-subfolder");
    let paths = ExternalPaths([imported.clone(), existing.clone()].into_iter().collect());
    cx.simulate_event(FileDropEvent::Entered { position, paths });
    cx.simulate_event(FileDropEvent::Pending { position });
    cx.simulate_event(FileDropEvent::Submit { position });
    wait_for_transfer(&workspace, cx).await;

    assert_eq!(fs::read_to_string(&imported).unwrap(), "outside");
    assert_eq!(
        fs::read_to_string(subfolder.join("import.txt")).unwrap(),
        "outside"
    );
    assert_eq!(fs::read_to_string(existing).unwrap(), "inside");
    assert!(!destination.join("import.txt").exists());
}

#[gpui_kit::test]
fn cut_rows_dim_until_the_clipboard_changes(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let selected = temp.path().join("alpha.txt");
    for file in [selected.clone(), temp.path().join("beta.txt")] {
        fs::write(file, "file").unwrap();
    }
    let (workspace, cx) = open(cx, temp.path());
    let source = row(cx, "file-row-alpha.txt");
    cx.simulate_click(source, Modifiers::none());
    assert!(cx.debug_bounds("cut-file-row-alpha.txt").is_none());

    cx.simulate_keystrokes("ctrl-x");
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, cx| workspace.is_cut(&selected, cx)));
    assert!(cx.debug_bounds("cut-file-row-alpha.txt").is_some());
    assert!(cx.debug_bounds("cut-file-row-beta.txt").is_none());

    cx.simulate_keystrokes("ctrl-c");
    cx.run_until_parked();
    assert!(!workspace.read_with(cx, |workspace, cx| workspace.is_cut(&selected, cx)));
    assert!(cx.debug_bounds("cut-file-row-alpha.txt").is_none());
}

#[gpui_kit::test]
fn typing_in_the_folder_filter_shows_subsequence_matches(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    for name in ["file-explorer", "explorer-file"] {
        fs::write(temp.path().join(name), name).unwrap();
    }
    let (_, cx) = open(cx, temp.path());
    cx.simulate_keystrokes("ctrl-f f e x p");
    cx.run_until_parked();

    assert!(cx.debug_bounds("file-row-file-explorer").is_some());
    assert!(cx.debug_bounds("file-row-explorer-file").is_none());
}
