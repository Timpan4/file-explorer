//! One keyboard workflow across the integrated features: recursive search and reveal,
//! the inspector preview, the file clipboard, split panels, and the transfer queue.

use file_explorer::{Workspace, pane::LiveRefresh};
use gpui_kit::base::Root;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use std::fs;
use std::path::{Path, PathBuf};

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
    let dir = dir.to_path_buf();
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(dir, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    // Focus events carry empty paths for an inactive window.
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1200.), px(720.)));
    cx.run_until_parked();
    (workspace.expect("window built the workspace"), cx)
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

fn selected(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    cx.update(|_, cx| workspace.read(cx).active_pane(cx).read(cx).selected_paths())
}

#[gpui_kit::test]
async fn search_reveal_inspect_copy_and_paste_into_the_other_panel(cx: &mut TestAppContext) {
    // A temp root without the default `.tmp` prefix, so nothing in it is hidden.
    let temp = tempfile::Builder::new()
        .prefix("e2e")
        .tempdir()
        .expect("temp dir");
    let root = temp.path().canonicalize().expect("canonical temp dir");
    let project = root.join("project");
    let backup = root.join("backup");
    let notes = project.join("docs/guide/notes.txt");
    let contents = "release checklist\nsecond line\n";
    fs::create_dir_all(notes.parent().expect("notes has a folder")).expect("create folders");
    fs::create_dir(&backup).expect("create backup");
    fs::write(&notes, contents).expect("write notes");
    fs::write(project.join("readme.txt"), "top").expect("write readme");

    let (workspace, cx) = open(cx, &project);

    // Recursive search finds the nested file; Enter reveals it selected in its folder.
    cx.simulate_keystrokes("ctrl-shift-f");
    cx.run_until_parked();
    cx.simulate_input("notes");
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| workspace.read(cx).search_results(cx)),
        Some(vec![notes.clone()])
    );
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert_eq!(active_dir(&workspace, cx), notes.parent().unwrap());
    assert_eq!(selected(&workspace, cx), std::slice::from_ref(&notes));

    // The inspector previews the revealed file's text.
    cx.simulate_keystrokes("ctrl-i");
    cx.run_until_parked();
    let inspector = cx
        .update(|_, cx| workspace.read(cx).inspector().cloned())
        .expect("ctrl-i opens the inspector");
    cx.condition(&inspector, |inspector, _| {
        inspector.preview_text().is_some()
    })
    .await;
    let preview = cx.update(|_, cx| inspector.read(cx).preview_text().map(str::to_owned));
    assert_eq!(preview.as_deref(), Some(contents));

    // Copy, open a second panel on the backup folder, and paste there.
    let first_panel = cx.update(|_, cx| workspace.read(cx).active_panel().clone());
    cx.simulate_keystrokes("ctrl-c ctrl-\\");
    cx.run_until_parked();
    assert!(
        cx.update(|_, cx| workspace.read(cx).active_panel() != &first_panel),
        "ctrl-\\ opens and focuses a second panel"
    );
    cx.update(|window, cx| {
        let panel = workspace.read(cx).active_panel().clone();
        panel.update(cx, |panel, cx| panel.navigate(backup.clone(), window, cx));
    });
    cx.run_until_parked();
    assert_eq!(active_dir(&workspace, cx), backup);

    cx.simulate_keystrokes("ctrl-v");
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    cx.run_until_parked();

    let copy = backup.join("notes.txt");
    assert_eq!(fs::read_to_string(&copy).expect("pasted copy"), contents);
    assert_eq!(fs::read_to_string(&notes).expect("source kept"), contents);
    let listed = cx.update(|_, cx| {
        workspace
            .read(cx)
            .active_pane(cx)
            .read(cx)
            .entries()
            .iter()
            .any(|entry| entry.raw_name == "notes.txt")
    });
    assert!(listed, "the destination panel lists the pasted file");
}
