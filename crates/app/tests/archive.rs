#[path = "common/archive_fixture.rs"]
mod archive_fixture;

use archive_fixture::Format;
use file_explorer::inspector::Status;
use file_explorer::pane::{LiveRefresh, LoadState};
use file_explorer::{LaunchRecorder, Workspace};
use gpui_kit::{
    AppContext as _, Entity, ExternalPaths, FileDropEvent, Keystroke, TestAppContext,
    VisualTestContext, base::Root, px, size,
};
use std::path::{Path, PathBuf};

fn open<'a>(
    cx: &'a mut TestAppContext,
    directory: &Path,
) -> (Entity<Workspace>, &'a mut VisualTestContext, LaunchRecorder) {
    let recorder = cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
        LaunchRecorder::install(cx)
    });
    cx.executor().allow_parking();
    let directory = directory.to_path_buf();
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(directory, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1120.0), px(720.0)));
    cx.run_until_parked();
    (workspace.unwrap(), cx, recorder)
}

fn keys(cx: &mut VisualTestContext, keystrokes: &str) {
    cx.simulate_keystrokes(keystrokes);
    cx.run_until_parked();
}

fn paths(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (PathBuf, Vec<PathBuf>) {
    workspace.read_with(cx, |workspace, cx| {
        let pane = workspace.active_pane(cx);
        let pane = pane.read(cx);
        (pane.dir().to_path_buf(), pane.selected_paths())
    })
}

fn browse_and_leave(format: Format, cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    format.write(dir.path());
    let archive = dir.path().join(format.name());
    let (workspace, cx, _) = open(cx, dir.path());

    keys(cx, "down");
    assert_eq!(
        paths(&workspace, cx).1.as_slice(),
        std::slice::from_ref(&archive)
    );
    keys(cx, "enter");
    assert_eq!(paths(&workspace, cx), (archive.clone(), vec![]));
    assert!(cx.debug_bounds("file-row-docs").is_some());
    assert!(cx.debug_bounds("file-row-license.txt").is_some());

    keys(cx, "down enter");
    let inner = archive.join("docs");
    assert_eq!(paths(&workspace, cx), (inner.clone(), vec![]));
    assert!(cx.debug_bounds("file-row-readme.txt").is_some());
    keys(cx, "alt-left");
    assert_eq!(paths(&workspace, cx).0, archive);
    keys(cx, "alt-right");
    assert_eq!(paths(&workspace, cx).0, inner);
    keys(cx, "backspace");
    assert_eq!(paths(&workspace, cx), (archive.clone(), vec![inner]));
    keys(cx, "backspace");
    assert_eq!(
        paths(&workspace, cx),
        (dir.path().to_path_buf(), vec![archive])
    );
}

#[gpui_kit::test]
fn browses_zip_and_goes_up_to_the_real_folder(cx: &mut TestAppContext) {
    browse_and_leave(Format::Zip, cx);
}

#[gpui_kit::test]
fn browses_tar_gzip_and_goes_up_to_the_real_folder(cx: &mut TestAppContext) {
    browse_and_leave(Format::Gzip, cx);
}

#[gpui_kit::test]
fn browses_tar_zstd_and_goes_up_to_the_real_folder(cx: &mut TestAppContext) {
    browse_and_leave(Format::Zstd, cx);
}

#[gpui_kit::test]
fn refuses_member_actions_before_dispatch(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let bytes = Format::Zip.write(dir.path());
    let archive = dir.path().join(Format::Zip.name());
    let clipboard_file = dir.path().join("a-clipboard.txt");
    std::fs::write(&clipboard_file, "Clipboard source").unwrap();
    let (workspace, cx, recorder) = open(cx, dir.path());
    keys(cx, "down");
    assert_eq!(
        paths(&workspace, cx).1.as_slice(),
        std::slice::from_ref(&clipboard_file)
    );
    keys(cx, "ctrl-c end enter");
    keys(cx, "end");

    let member = archive.join("license.txt");
    assert_eq!(
        paths(&workspace, cx),
        (archive.clone(), vec![member.clone()])
    );
    for (key, action, path) in [
        ("ctrl-v", "Paste", &archive),
        ("f2", "Rename", &member),
        ("delete", "Move to trash", &member),
        ("ctrl-shift-n", "New folder", &archive),
        ("ctrl-alt-n", "New file", &archive),
        ("ctrl-x", "Cut", &member),
        ("ctrl-c", "Copy", &member),
        ("ctrl-d", "Duplicate", &member),
        ("ctrl-shift-f", "Search", &archive),
    ] {
        keys(cx, key);
        workspace.read_with(cx, |workspace, cx| {
            let expected = format!(
                "{action} is not available inside an archive: {}",
                path.display()
            );
            assert_eq!(
                workspace.active_panel().read(cx).action_error(),
                Some(expected.as_str())
            );
            assert!(!workspace.file_operations().read(cx).is_busy());
            assert!(!workspace.overlay_open());
        });
    }
    keys(cx, "ctrl-a f2");
    workspace.read_with(cx, |workspace, cx| {
        let expected = format!(
            "Batch rename is not available inside an archive: {}",
            archive.display()
        );
        assert_eq!(
            workspace.active_panel().read(cx).action_error(),
            Some(expected.as_str())
        );
        assert!(!workspace.overlay_open());
    });
    keys(cx, "escape end");
    keys(cx, "enter");
    assert!(
        recorder.take().is_empty(),
        "Enter launched an archive member"
    );
    workspace.read_with(cx, |workspace, cx| {
        let expected = format!(
            "Opening files inside an archive is not supported yet: {}",
            member.display()
        );
        assert_eq!(
            workspace.active_panel().read(cx).action_error(),
            Some(expected.as_str())
        );
    });
    assert!(cx.debug_bounds("file-row-license.txt").is_some());
    assert_eq!(std::fs::read(&archive).unwrap(), bytes);
    assert_eq!(
        std::fs::read_to_string(&clipboard_file).unwrap(),
        "Clipboard source"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[gpui_kit::test]
fn archive_menu_opens_an_archive_and_hides_member_write_actions(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    Format::Zip.write(dir.path());
    let archive = dir.path().join(Format::Zip.name());
    let (workspace, cx, _) = open(cx, dir.path());
    keys(cx, "end shift-f10");
    keys(cx, "enter");
    assert_eq!(paths(&workspace, cx).0, archive);

    keys(cx, "home shift-f10");
    assert!(cx.debug_bounds("context-menu-item-open").is_some());
    assert!(cx.debug_bounds("context-menu-item-properties").is_some());
    for selector in [
        "context-menu-item-paste",
        "context-menu-item-cut",
        "context-menu-item-rename",
        "context-menu-item-trash",
        "context-menu-item-new-file",
        "context-menu-item-new-folder",
    ] {
        assert!(cx.debug_bounds(selector).is_none());
    }
    keys(cx, "escape");
    assert!(cx.debug_bounds("context-menu").is_none());
}

#[gpui_kit::test]
fn external_drop_into_an_archive_folder_is_refused(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let bytes = Format::Zip.write(dir.path());
    let archive = dir.path().join(Format::Zip.name());
    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, "outside").unwrap();
    let (workspace, cx, _) = open(cx, &archive);
    assert_eq!(paths(&workspace, cx).0, archive);

    let position = cx.debug_bounds("file-row-docs").unwrap().center();
    assert!(
        cx.debug_bounds("file-list-body")
            .unwrap()
            .contains(&position)
    );
    let dropped = ExternalPaths([outside.clone()].into_iter().collect());
    cx.simulate_event(FileDropEvent::Entered {
        position,
        paths: dropped,
    });
    cx.simulate_event(FileDropEvent::Pending { position });
    cx.simulate_event(FileDropEvent::Submit { position });
    cx.run_until_parked();

    workspace.read_with(cx, |workspace, cx| {
        let expected = format!(
            "Drop is not available inside an archive: {}",
            archive.join("docs").display()
        );
        assert_eq!(
            workspace.active_panel().read(cx).action_error(),
            Some(expected.as_str())
        );
        assert!(!workspace.file_operations().read(cx).is_busy());
    });
    assert_eq!(std::fs::read(&archive).unwrap(), bytes);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside");
}

#[gpui_kit::test]
fn address_opens_inner_folder_and_inspector_shows_properties(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    Format::Zip.write(dir.path());
    let inner = dir.path().join(Format::Zip.name()).join("docs");
    let (workspace, cx, _) = open(cx, dir.path());
    keys(cx, "ctrl-l ctrl-a");
    cx.simulate_input(&inner.to_string_lossy());
    keys(cx, "enter");
    keys(cx, "down ctrl-i");

    let member = inner.join("readme.txt");
    assert_eq!(paths(&workspace, cx), (inner, vec![member.clone()]));
    assert!(cx.debug_bounds("breadcrumb-current").is_some());
    assert!(cx.debug_bounds("inspector-properties").is_some());
    workspace.read_with(cx, |workspace, cx| {
        let inspector = workspace.inspector().unwrap().read(cx);
        assert_eq!(inspector.status(), Status::Ready(&member));
        assert!(inspector.preview_text().is_none());
    });
}

#[gpui_kit::test]
fn corrupt_zip_shows_a_listing_error_and_can_be_left(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let broken = dir.path().join("broken.zip");
    std::fs::write(&broken, b"not a zip").unwrap();
    let (workspace, cx, _) = open(cx, dir.path());
    keys(cx, "down enter");
    workspace.read_with(cx, |workspace, cx| {
        let pane = workspace.active_pane(cx);
        let pane = pane.read(cx);
        let LoadState::Failed(message) = pane.load_state() else {
            panic!("listing should fail");
        };
        assert!(message.starts_with(&format!("Could not open archive {}:", broken.display())));
        assert!(pane.entries().is_empty());
    });
    assert!(cx.debug_bounds("file-row-broken.zip").is_none());
    keys(cx, "backspace");
    assert_eq!(
        paths(&workspace, cx),
        (dir.path().to_path_buf(), vec![broken])
    );
    assert!(cx.debug_bounds("file-row-broken.zip").is_some());
}

#[gpui_kit::test]
fn address_refuses_archive_names_without_an_archive_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let real_folder = dir.path().join("backups.zip");
    std::fs::create_dir(&real_folder).unwrap();
    let (workspace, cx, _) = open(cx, dir.path());
    for typed in [dir.path().join("missing.zip"), real_folder.join("missing")] {
        keys(cx, "ctrl-l ctrl-a");
        cx.simulate_input(&typed.to_string_lossy());
        keys(cx, "enter");
        assert_eq!(paths(&workspace, cx).0, dir.path());
        assert!(cx.debug_bounds("file-row-backups.zip").is_some());
        workspace.read_with(cx, |workspace, cx| {
            let error = workspace.active_panel().read(cx).action_error().unwrap();
            assert!(error.starts_with("Cannot open "), "{error}");
            assert!(error.contains(&typed.display().to_string()), "{error}");
        });
        keys(cx, "escape");
    }
}

#[gpui_kit::test]
async fn paste_works_during_refresh_of_an_empty_zip_named_folder(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("photos.zip");
    std::fs::create_dir(&destination).unwrap();
    std::fs::write(dir.path().join("photo.txt"), b"photo").unwrap();
    let (workspace, cx, _) = open(cx, dir.path());
    keys(cx, "end ctrl-c home enter");
    assert_eq!(paths(&workspace, cx).0, destination);
    workspace.read_with(cx, |workspace, cx| {
        let pane = workspace.active_pane(cx);
        assert!(pane.read(cx).entries().is_empty());
        assert!(matches!(
            pane.read(cx).load_state(),
            LoadState::Ready { .. }
        ));
    });

    cx.update(|window, cx| {
        window.dispatch_keystroke(Keystroke::parse("f5").unwrap(), cx);
        let pane = workspace.read(cx).active_pane(cx);
        assert!(matches!(
            pane.read(cx).load_state(),
            LoadState::Loading { .. }
        ));
        window.dispatch_keystroke(Keystroke::parse("ctrl-v").unwrap(), cx);
    });
    let queue = workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.active_panel().read(cx).action_error(), None);
        workspace.file_operations().clone()
    });
    // The paste reaches the queue through the ordered dispatch, so idle alone
    // can be observed before the job starts.
    let pasted = destination.join("photo.txt");
    cx.condition(&queue, |queue, _| !queue.is_busy() && pasted.exists())
        .await;
    cx.run_until_parked();

    assert!(cx.debug_bounds("file-row-photo.txt").is_some());
    assert_eq!(
        std::fs::read(destination.join("photo.txt")).unwrap(),
        b"photo"
    );
}

#[gpui_kit::test]
fn folder_sizes_leave_archive_folders_blank_instead_of_pending(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    Format::Zip.write(dir.path());
    let (workspace, cx, _) = open(cx, dir.path());
    keys(cx, "down enter ctrl-shift-s");
    assert_eq!(paths(&workspace, cx).0, dir.path().join(Format::Zip.name()));
    workspace.read_with(cx, |workspace, _| assert!(workspace.show_folder_sizes()));
    assert!(cx.debug_bounds("size-cell-docs=").is_some());
    assert!(cx.debug_bounds("size-cell-docs=…").is_none());
}

#[gpui_kit::test]
fn a_folder_replaced_by_an_archive_drops_its_folder_sizes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(Format::Zip.name());
    std::fs::create_dir_all(path.join("docs")).unwrap();
    std::fs::write(path.join("docs/big.bin"), vec![0; 4096]).unwrap();
    let (workspace, cx, _) = open(cx, dir.path());
    keys(cx, "down enter ctrl-shift-s");
    assert_eq!(paths(&workspace, cx).0, path);
    let docs_size = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        workspace.read_with(cx, |workspace, cx| {
            let pane = workspace.active_pane(cx);
            let pane = pane.read(cx);
            assert!(!pane.entries().is_empty());
            pane.entries()
                .iter()
                .find(|entry| entry.name == "docs")
                .and_then(|entry| entry.dir_size)
        })
    };
    assert!(docs_size(&workspace, cx).is_some_and(|size| size.bytes == 4096));

    std::fs::remove_dir_all(&path).unwrap();
    Format::Zip.write(dir.path());
    keys(cx, "f5");
    workspace.read_with(cx, |workspace, cx| {
        let pane = workspace.active_pane(cx);
        assert!(
            pane.read(cx)
                .entries()
                .iter()
                .any(|entry| entry.name == "license.txt")
        );
    });
    assert_eq!(docs_size(&workspace, cx), None);
}
