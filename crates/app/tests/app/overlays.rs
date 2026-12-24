//! Command palette and GoTo bar, driven through real keystrokes in a headless window.

use file_explorer::Workspace;
use gpui_kit::base::Root;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use std::fs;
use std::path::{Path, PathBuf};

fn open<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(file_explorer::pane::LiveRefresh(false));
    });
    let mut workspace = None;
    let dir = dir.to_path_buf();
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(dir, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    // Focus events carry empty paths for an inactive window.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (workspace.expect("window built the workspace"), cx)
}

fn folder_with(names: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    for name in names {
        fs::create_dir(dir.path().join(name)).expect("create folder");
    }
    dir
}

fn list_focused(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.read(cx).focus.is_focused(window)
    })
}

fn active_dir(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    cx.update(|_, cx| {
        workspace
            .read(cx)
            .active_pane(cx)
            .read(cx)
            .dir()
            .to_path_buf()
    })
}

#[gpui_kit::test]
fn palette_runs_a_file_list_command_on_the_list(cx: &mut TestAppContext) {
    let dir = folder_with(&["alpha", "beta", "gamma"]);
    let (workspace, cx) = open(cx, dir.path());

    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();
    assert!(cx.update(|_, cx| workspace.read(cx).overlay_open()));

    cx.simulate_input("select all");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let selected = cx.update(|_, cx| {
        workspace
            .read(cx)
            .active_pane(cx)
            .read(cx)
            .selection()
            .len()
    });
    assert_eq!(selected, 3);
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert!(list_focused(&workspace, cx));
}

#[gpui_kit::test]
fn escape_closes_the_palette_with_a_query_typed(cx: &mut TestAppContext) {
    let dir = folder_with(&["alpha"]);
    let (workspace, cx) = open(cx, dir.path());

    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();
    cx.simulate_input("tab");
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert!(list_focused(&workspace, cx));
}

#[gpui_kit::test]
fn goto_completes_with_tab_and_navigates_with_enter(cx: &mut TestAppContext) {
    let dir = folder_with(&["projects", "pictures", ".private"]);
    fs::create_dir(dir.path().join("projects/rust")).expect("create folder");
    let root = dir.path().canonicalize().expect("canonical temp dir");
    let (workspace, cx) = open(cx, &root);

    cx.simulate_keystrokes("ctrl-p");
    cx.run_until_parked();
    cx.simulate_input(&format!("{}/proj", root.display()));
    cx.run_until_parked();
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    cx.simulate_input("ru");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(active_dir(&workspace, cx), root.join("projects/rust"));
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert!(list_focused(&workspace, cx));
}

#[gpui_kit::test]
fn goto_lists_recent_folders_most_recent_first(cx: &mut TestAppContext) {
    let dir = folder_with(&["one", "two"]);
    let root = dir.path().canonicalize().expect("canonical temp dir");
    let (workspace, cx) = open(cx, &root);
    for name in ["one", "two"] {
        let path = root.join(name);
        cx.update(|_, cx| {
            let pane = workspace.read(cx).active_pane(cx);
            pane.update(cx, |pane, cx| pane.navigate(path, cx));
        });
        cx.run_until_parked();
    }

    // Recent: two (current, left out), one, root. Down then Enter picks the second.
    cx.simulate_keystrokes("ctrl-g");
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();

    assert_eq!(active_dir(&workspace, cx), root);
}

#[gpui_kit::test]
fn moving_focus_out_closes_the_overlay_without_refocusing_the_list(cx: &mut TestAppContext) {
    let dir = folder_with(&["alpha"]);
    let (workspace, cx) = open(cx, dir.path());

    cx.simulate_keystrokes("ctrl-p");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-l");
    cx.run_until_parked();

    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert!(!list_focused(&workspace, cx));
}

#[gpui_kit::test]
fn switching_windows_keeps_the_overlay_and_its_focus(cx: &mut TestAppContext) {
    let dir = folder_with(&["alpha"]);
    let (workspace, cx) = open(cx, dir.path());

    for open_key in ["ctrl-shift-p", "ctrl-p"] {
        cx.simulate_keystrokes(open_key);
        cx.run_until_parked();
        cx.deactivate_window();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();

        assert!(cx.update(|_, cx| workspace.read(cx).overlay_open()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
        assert!(list_focused(&workspace, cx));
    }
}

#[gpui_kit::test]
fn tab_keys_stay_inside_the_overlay(cx: &mut TestAppContext) {
    let dir = folder_with(&["alpha"]);
    let (workspace, cx) = open(cx, dir.path());

    for open_key in ["ctrl-shift-p", "ctrl-p"] {
        cx.simulate_keystrokes(open_key);
        cx.run_until_parked();
        cx.simulate_keystrokes("tab shift-tab");
        cx.run_until_parked();

        assert!(cx.update(|_, cx| workspace.read(cx).overlay_open()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(list_focused(&workspace, cx));
    }
}
