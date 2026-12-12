#![cfg(target_os = "linux")]

use file_explorer::{NativeClipboard, Workspace, pane::LiveRefresh};
use file_explorer_core::clipboard_formats::{GNOME_FILES, KDE_CUT_SELECTION, PLAIN_TEXT, URI_LIST};
use gpui_kit::base::Root;
use gpui_kit::{
    AppContext as _, Entity, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext,
    px, size,
};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Folders {
    _temp: tempfile::TempDir,
    source: PathBuf,
    destination: PathBuf,
}

impl Folders {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source = root.join("source");
        let destination = root.join("destination");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        Self {
            _temp: temp,
            source,
            destination,
        }
    }
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    open_with_clipboard(cx, dir, None)
}

fn open_with_clipboard<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
    native: Option<NativeClipboard>,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
        if let Some(native) = native {
            cx.set_global(native);
        }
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

fn navigate(workspace: &Entity<Workspace>, dir: &Path, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let panel = workspace.read(cx).active_panel().clone();
        panel.update(cx, |panel, cx| {
            panel.navigate(dir.to_path_buf(), window, cx)
        });
    });
    cx.run_until_parked();
}

async fn wait_for_conflict(
    workspace: &Entity<Workspace>,
    target: &Path,
    cx: &mut VisualTestContext,
) {
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |queue, _| queue.conflict() == Some(target))
        .await;
    cx.run_until_parked();
}

async fn wait_for_outcome(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-ops-outcome").is_some());
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn listed(workspace: &Entity<Workspace>, name: &OsStr, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.read(cx)
            .entries()
            .iter()
            .any(|entry| entry.raw_name == name)
    })
}

#[gpui_kit::test]
async fn copy_and_paste_across_split_panels_preserves_raw_paths(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let name = OsStr::from_bytes(b"file-\xff.txt");
    let source = folders.source.join(name);
    fs::write(&source, "original").unwrap();
    let (workspace, cx) = open(cx, &folders.source);

    cx.simulate_keystrokes("ctrl-a ctrl-c ctrl-\\");
    navigate(&workspace, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_outcome(&workspace, cx).await;

    assert_eq!(fs::read_to_string(source).unwrap(), "original");
    assert_eq!(
        fs::read_to_string(folders.destination.join(name)).unwrap(),
        "original"
    );
    assert!(listed(&workspace, name, cx));
    cx.simulate_keystrokes("tab");
    assert_eq!(
        cx.update(|_, cx| workspace
            .read(cx)
            .active_pane(cx)
            .read(cx)
            .dir()
            .to_path_buf()),
        folders.source
    );
}

#[gpui_kit::test]
async fn cut_and_paste_consumes_only_moved_paths_and_allows_retry(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let moved = folders.source.join("moved.txt");
    let failed = folders.source.join("missing.txt");
    let skipped = folders.source.join("skipped.txt");
    let existing = folders.destination.join("skipped.txt");
    fs::write(&moved, "moved").unwrap();
    fs::write(&failed, "missing").unwrap();
    fs::write(&skipped, "retry").unwrap();
    fs::write(&existing, "existing").unwrap();
    let (workspace, cx) = open(cx, &folders.source);

    cx.simulate_keystrokes("ctrl-a ctrl-x ctrl-\\");
    fs::remove_file(&failed).unwrap();
    navigate(&workspace, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_conflict(&workspace, &existing, cx).await;
    click(cx, "file-ops-skip");
    wait_for_outcome(&workspace, cx).await;

    assert!(!moved.exists());
    assert_eq!(
        fs::read_to_string(folders.destination.join("moved.txt")).unwrap(),
        "moved"
    );
    assert_eq!(fs::read_to_string(&existing).unwrap(), "existing");
    assert_eq!(fs::read_to_string(&skipped).unwrap(), "retry");
    cx.update(|_, cx| {
        assert!(!workspace.read(cx).is_cut(&moved, cx));
        assert!(workspace.read(cx).is_cut(&failed, cx));
        assert!(workspace.read(cx).is_cut(&skipped, cx));
    });
    click(cx, "file-ops-details");
    assert!(cx.debug_bounds("file-ops-issues").is_some());
    click(cx, "file-ops-dismiss");
    assert!(cx.debug_bounds("file-ops-outcome").is_none());
    cx.simulate_keystrokes("tab");
    assert!(!listed(&workspace, OsStr::new("moved.txt"), cx));
    cx.simulate_keystrokes("tab");

    fs::remove_file(&existing).unwrap();
    fs::write(&failed, "restored").unwrap();
    cx.simulate_keystrokes("ctrl-v");
    wait_for_outcome(&workspace, cx).await;
    assert_eq!(fs::read_to_string(existing).unwrap(), "retry");
    assert_eq!(
        fs::read_to_string(folders.destination.join("missing.txt")).unwrap(),
        "restored"
    );
    cx.update(|_, cx| {
        assert!(!workspace.read(cx).is_cut(&failed, cx));
        assert!(!workspace.read(cx).is_cut(&skipped, cx));
    });
}

#[gpui_kit::test]
async fn cut_source_stops_serving_until_the_move_reports_remaining_paths(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let moved = folders.source.join("a-moved.txt");
    let remaining = folders.source.join("b-conflict.txt");
    let conflict = folders.destination.join("b-conflict.txt");
    for path in [&moved, &remaining, &conflict] {
        fs::write(path, "file").unwrap();
    }
    let (native, recorder) = NativeClipboard::recording();
    let (workspace, cx) = open_with_clipboard(cx, &folders.source, Some(native));

    cx.simulate_keystrokes("ctrl-a ctrl-x");
    let original = recorder.offers()[0].generation;
    navigate(&workspace, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_conflict(&workspace, &conflict, cx).await;
    assert!(folders.destination.join("a-moved.txt").exists());
    assert_eq!(recorder.active_generation(), Some(original));
    assert!(recorder.active_payloads().is_none());
    click(cx, "file-ops-skip");
    wait_for_outcome(&workspace, cx).await;

    assert!(!moved.exists());
    assert!(folders.destination.join("a-moved.txt").exists());
    assert_eq!(recorder.active_generation(), Some(original));
    assert_eq!(recorder.offers().len(), 1);
    let payloads = recorder.active_payloads().unwrap();
    let path = remaining.to_str().unwrap();
    let uri = format!("file://{path}");
    let gnome = format!("cut\n{uri}");
    let expected = [
        (GNOME_FILES, gnome.as_bytes()),
        (URI_LIST, uri.as_bytes()),
        (KDE_CUT_SELECTION, b"1".as_slice()),
    ]
    .into_iter()
    .chain(PLAIN_TEXT.map(|mime| (mime, path.as_bytes())));
    assert_eq!(payloads.mime_types().count(), 3 + PLAIN_TEXT.len());
    for (mime, bytes) in expected {
        assert_eq!(payloads.bytes_for(mime), Some(bytes), "{mime}");
    }
    navigate(&workspace, &folders.source, cx);
    assert!(cx.debug_bounds("cut-file-row-b-conflict.txt").is_some());
    cx.update(|_, cx| {
        assert!(workspace.read(cx).is_cut(&remaining, cx));
        assert!(!workspace.read(cx).is_cut(&moved, cx));
    });
    recorder.lose_selection(original);
    cx.run_until_parked();
    assert!(cx.debug_bounds("cut-file-row-b-conflict.txt").is_none());
}

#[gpui_kit::test]
async fn fully_consumed_cut_source_serves_nothing(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let source = folders.source.join("file.txt");
    fs::write(&source, "file").unwrap();
    let (native, recorder) = NativeClipboard::recording();
    let (workspace, cx) = open_with_clipboard(cx, &folders.source, Some(native));

    cx.simulate_keystrokes("ctrl-a ctrl-x");
    let original = recorder.active_generation().unwrap();
    navigate(&workspace, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_outcome(&workspace, cx).await;

    assert_eq!(recorder.active_generation(), Some(original));
    assert!(recorder.active_payloads().is_none());
    assert_eq!(recorder.offers().len(), 1);
    assert!(!source.exists());
    assert!(listed(&workspace, OsStr::new("file.txt"), cx));
    assert!(!cx.update(|_, cx| workspace.read(cx).is_cut(&source, cx)));
}

#[gpui_kit::test]
async fn cut_completion_does_not_replace_a_foreign_selection(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let moved = folders.source.join("a-moved.txt");
    let remaining = folders.source.join("b-conflict.txt");
    let conflict = folders.destination.join("b-conflict.txt");
    let foreign = folders.source.with_file_name("foreign.txt");
    for path in [&moved, &remaining, &conflict, &foreign] {
        fs::write(path, "file").unwrap();
    }
    let (native, recorder) = NativeClipboard::recording();
    let (workspace, cx) = open_with_clipboard(cx, &folders.source, Some(native));

    cx.simulate_keystrokes("ctrl-a ctrl-x");
    navigate(&workspace, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_conflict(&workspace, &conflict, cx).await;
    recorder.set_foreign(
        None,
        Some(format!("file://{}", foreign.display()).into_bytes()),
        None,
    );
    cx.run_until_parked();
    assert!(!cx.update(|_, cx| workspace.read(cx).is_cut(&remaining, cx)));
    click(cx, "file-ops-skip");
    wait_for_outcome(&workspace, cx).await;

    assert!(!moved.exists());
    assert!(remaining.exists());
    assert_eq!(recorder.offers().len(), 1);
    assert_eq!(recorder.active_generation(), None);
    navigate(&workspace, &folders.source, cx);
    assert!(cx.debug_bounds("cut-file-row-b-conflict.txt").is_none());
    assert!(!cx.update(|_, cx| workspace.read(cx).is_cut(&remaining, cx)));
    cx.simulate_keystrokes("ctrl-v");
    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    cx.condition(&pane, |pane, _| {
        pane.entries()
            .iter()
            .any(|entry| entry.raw_name == OsStr::new("foreign.txt"))
    })
    .await;
    assert!(folders.source.join("foreign.txt").exists());
    assert!(foreign.exists());
}

#[gpui_kit::test]
async fn duplicate_creates_a_sibling_without_prompting(cx: &mut TestAppContext) {
    let folders = Folders::new();
    fs::write(folders.source.join("file.txt"), "file").unwrap();
    let (workspace, cx) = open(cx, &folders.source);

    cx.simulate_keystrokes("ctrl-a ctrl-d");
    wait_for_outcome(&workspace, cx).await;

    assert_eq!(
        fs::read_to_string(folders.source.join("file (2).txt")).unwrap(),
        "file"
    );
    assert!(listed(&workspace, OsStr::new("file (2).txt"), cx));
}

#[gpui_kit::test]
async fn keep_both_applies_to_the_job_after_tab_switch_and_navigation(cx: &mut TestAppContext) {
    let folders = Folders::new();
    for name in ["first.txt", "second.txt"] {
        fs::write(folders.source.join(name), name).unwrap();
        fs::write(folders.destination.join(name), "existing").unwrap();
    }
    let (workspace, cx) = open(cx, &folders.source);
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    navigate(&workspace, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_conflict(&workspace, &folders.destination.join("first.txt"), cx).await;

    cx.simulate_keystrokes("ctrl-t");
    navigate(&workspace, &folders.source, cx);
    click(cx, "file-ops-apply");
    click(cx, "file-ops-keep");
    wait_for_outcome(&workspace, cx).await;

    for (name, sibling) in [
        ("first.txt", "first (2).txt"),
        ("second.txt", "second (2).txt"),
    ] {
        assert_eq!(
            fs::read_to_string(folders.destination.join(name)).unwrap(),
            "existing"
        );
        assert_eq!(
            fs::read_to_string(folders.destination.join(sibling)).unwrap(),
            name
        );
        assert!(!listed(&workspace, OsStr::new(sibling), cx));
    }
    cx.update(|_, cx| {
        assert_eq!(
            workspace.read(cx).active_pane(cx).read(cx).dir(),
            folders.source
        )
    });
    cx.simulate_keystrokes("ctrl-tab");
    assert!(listed(&workspace, OsStr::new("second (2).txt"), cx));
}

#[gpui_kit::test]
async fn keyboard_conflicts_respect_focus_and_offered_actions(cx: &mut TestAppContext) {
    let folders = Folders::new();
    for name in ["one", "two"] {
        fs::write(folders.source.join(name), name).unwrap();
        fs::write(folders.destination.join(name), "old").unwrap();
    }
    let (ws, cx) = open(cx, &folders.source);
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    navigate(&ws, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    let target = folders.destination.join("one");
    wait_for_conflict(&ws, &target, cx).await;
    // Outside the bar, after Escape or for incompatible conflict types,
    // no key should release the waiting worker.
    cx.simulate_keystrokes("alt-k f6 alt-m escape alt-s");
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-ops-keep").is_some());
    cx.simulate_keystrokes("f6 alt-a alt-k");
    wait_for_outcome(&ws, cx).await;
    for name in ["one", "two"] {
        assert_eq!(
            fs::read_to_string(folders.destination.join(name)).unwrap(),
            "old"
        );
        assert_eq!(
            fs::read_to_string(folders.destination.join(format!("{name} (2)"))).unwrap(),
            name
        );
    }
    cx.simulate_keystrokes("ctrl-a");
    cx.update(|_, cx| assert_eq!(ws.read(cx).active_pane(cx).read(cx).selection().len(), 4));
}

#[gpui_kit::test]
async fn cancel_wakes_the_conflict_worker_and_starts_the_next_job(cx: &mut TestAppContext) {
    let folders = Folders::new();
    fs::write(folders.source.join("file.txt"), "file").unwrap();
    let existing = folders.destination.join("file.txt");
    fs::write(&existing, "existing").unwrap();
    let (workspace, cx) = open(cx, &folders.source);

    cx.simulate_keystrokes("ctrl-a ctrl-x");
    navigate(&workspace, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_conflict(&workspace, &existing, cx).await;
    cx.simulate_keystrokes("ctrl-w");
    assert!(cx.debug_bounds("file-ops-cancel").is_some());
    cx.simulate_keystrokes("ctrl-a ctrl-d f6");
    cx.simulate_keystrokes("enter");
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    wait_for_outcome(&workspace, cx).await;

    assert_eq!(fs::read_to_string(&existing).unwrap(), "existing");
    assert_eq!(
        fs::read_to_string(folders.destination.join("file (2).txt")).unwrap(),
        "existing"
    );
    assert!(cx.update(|_, cx| {
        workspace
            .read(cx)
            .is_cut(&folders.source.join("file.txt"), cx)
    }));
}

#[gpui_kit::test]
async fn delete_uses_the_queue_and_refreshes_the_cursor(cx: &mut TestAppContext) {
    const FIXTURE: &str = "FILE_EXPLORER_APP_TEST_TRASH";
    if let Some(root) = std::env::var_os(FIXTURE) {
        let source = PathBuf::from(root).join("source");
        let (workspace, cx) = open(cx, &source);
        cx.simulate_keystrokes("home delete");
        wait_for_outcome(&workspace, cx).await;
        assert!(!listed(&workspace, OsStr::new("first.txt"), cx));
        cx.update(|_, cx| {
            let pane = workspace.read(cx).active_pane(cx);
            assert_eq!(
                pane.read(cx).active_target_path(),
                Some(source.join("second.txt"))
            );
        });
        return;
    }

    // Isolate XDG Trash before the test process reads its location.
    let folders = Folders::new();
    let root = folders.source.parent().unwrap();
    fs::write(folders.source.join("first.txt"), "first").unwrap();
    fs::write(folders.source.join("second.txt"), "second").unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "delete_uses_the_queue_and_refreshes_the_cursor"])
        .env(FIXTURE, root)
        .env("XDG_DATA_HOME", root)
        .env("HOME", root)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        fs::read_to_string(root.join("Trash/files/first.txt")).unwrap(),
        "first"
    );
    assert_eq!(
        fs::read_to_string(folders.source.join("second.txt")).unwrap(),
        "second"
    );
}

#[gpui_kit::test]
async fn conflict_replace_then_keyboard_undo_and_trash_restore(cx: &mut TestAppContext) {
    const FIXTURE: &str = "EXPLORER_RESTORE_FIXTURE";
    if let Some(root) = std::env::var_os(FIXTURE) {
        let root = PathBuf::from(root);
        let source = root.join("source");
        let dest = root.join("destination");
        let file = dest.join("a");
        let (workspace, cx) = open(cx, &source);
        cx.simulate_keystrokes("home ctrl-c");
        navigate(&workspace, &dest, cx);
        cx.simulate_keystrokes("ctrl-v");
        wait_for_conflict(&workspace, &file, cx).await;
        click(cx, "file-ops-resolve");
        wait_for_outcome(&workspace, cx).await;
        assert_eq!(fs::read(&file).unwrap(), b"new");
        cx.simulate_keystrokes("ctrl-z");
        wait_for_outcome(&workspace, cx).await;
        assert_eq!(fs::read(&file).unwrap(), b"old");
        cx.simulate_keystrokes("home delete");
        wait_for_outcome(&workspace, cx).await;
        assert!(!file.exists());
        cx.simulate_keystrokes("ctrl-z");
        wait_for_outcome(&workspace, cx).await;
        assert_eq!(fs::read(&file).unwrap(), b"old");
        cx.simulate_keystrokes("ctrl-shift-delete");
        cx.run_until_parked();
        assert!(cx.debug_bounds("trash-browser").is_some());
        cx.simulate_keystrokes("ctrl-e enter escape");
        assert!(cx.debug_bounds("trash-browser").is_some());
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("trash-browser").is_none());
        assert_eq!(fs::read(source.join("a")).unwrap(), b"new");
        return;
    }
    let folders = Folders::new();
    let root = folders.source.parent().unwrap();
    fs::write(folders.source.join("a"), b"new").unwrap();
    fs::write(folders.destination.join("a"), b"old").unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "conflict_replace_then_keyboard_undo_and_trash_restore",
            "--nocapture",
        ])
        .env(FIXTURE, root)
        .env("XDG_DATA_HOME", root)
        .env("HOME", root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let remains = fs::read_dir(root.join("Trash/files"))
        .unwrap()
        .map(|e| fs::read(e.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(remains, [b"new"]);
}

#[ignore = "scripts/test-clipboard.sh provides a private wlroots seat and a separate peer"]
#[gpui_kit::test]
async fn wayland_clipboard_interoperability(cx: &mut TestAppContext) {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Stdio};
    struct Helper(Child);
    impl Drop for Helper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let dir = PathBuf::from(
        std::env::var_os("EXPLORER_TEST_SEAT").expect("run scripts/test-clipboard.sh"),
    );
    assert_eq!(
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        Some(dir.as_os_str())
    );
    assert_eq!(
        std::env::var("WAYLAND_DISPLAY").unwrap(),
        "wayland-explorer-test"
    );
    assert!(std::env::var_os("WAYLAND_SOCKET").is_none());
    let peer = std::env::var_os("EXPLORER_TEST_PEER").unwrap();
    let mut server = Helper(
        Command::new(dir.join("seat"))
            .current_dir(&dir)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut signals = BufReader::new(server.0.stdout.take().unwrap()).lines();
    assert_eq!(signals.next().unwrap().unwrap(), "ready");
    let native = cx.update(|cx| NativeClipboard::connect_display(cx).unwrap());
    let files = dir.join("files");
    let incoming = dir.join("peer");
    let (workspace, cx) = open_with_clipboard(cx, &files, Some(native));
    cx.simulate_keystrokes("ctrl-a");
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    fs::write(dir.join("delay"), "").unwrap();
    for (keys, check) in [("ctrl-c", "copy"), ("ctrl-x", "cut")] {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        assert_eq!(signals.next().unwrap().unwrap(), "delayed");
        assert_eq!(signals.next().unwrap().unwrap(), "selected");
        assert!(Command::new(&peer).arg(check).status().unwrap().success());
    }
    fs::remove_file(dir.join("delay")).unwrap();
    fs::write(dir.join("reject-second"), "").unwrap();
    cx.simulate_keystrokes("ctrl-c ctrl-x");
    cx.run_until_parked();
    assert_eq!(signals.next().unwrap().unwrap(), "selected");
    assert_eq!(signals.next().unwrap().unwrap(), "rejected");
    fs::remove_file(dir.join("reject-second")).unwrap();
    assert!(Command::new(&peer).arg("copy").status().unwrap().success());
    assert_eq!(signals.next().unwrap().unwrap(), "destroyed");
    assert!(Command::new(&peer).arg("copy").status().unwrap().success());
    let retained = dir.join("retained");
    fs::create_dir(&retained).unwrap();
    navigate(&workspace, &retained, cx);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_outcome(&workspace, cx).await;
    assert_eq!(fs::read(retained.join("out file")).unwrap(), b"sent");
    navigate(&workspace, &files, cx);
    for (format, name, content) in [
        ("gnome", "new file", "copied"),
        ("kde", "move file", "moved"),
    ] {
        let _owner = Helper(Command::new(&peer).arg(format).spawn().unwrap());
        assert_eq!(signals.next().unwrap().unwrap(), "selected");
        if format == "gnome" {
            fs::write(dir.join("reject"), "").unwrap();
            cx.simulate_keystrokes("home ctrl-x");
            assert_eq!(signals.next().unwrap().unwrap(), "rejected");
            // A paste queued against a rejected Cut cannot silently adopt
            // the foreign selection. Only a fresh paste can read that source.
            cx.simulate_keystrokes("ctrl-v");
            assert!(cx.update(|_, cx| queue.read(cx).is_busy()));
            fs::remove_file(dir.join("reject")).unwrap();
            assert_eq!(signals.next().unwrap().unwrap(), "destroyed");
            cx.condition(&queue, |queue, _| !queue.is_busy()).await;
            cx.run_until_parked();
            assert!(!files.join(name).exists());
            assert!(!cx.update(|_, cx| workspace.read(cx).is_cut(&files.join("out file"), cx)));
        }
        cx.simulate_keystrokes("ctrl-v");
        wait_for_outcome(&workspace, cx).await;
        assert_eq!(fs::read_to_string(files.join(name)).unwrap(), content);
        assert_eq!(incoming.join(name).exists(), format == "gnome");
        eprintln!("Peer → Explorer {format} passed");
    }
    assert_eq!(fs::read_to_string(files.join("out file")).unwrap(), "sent");
}

#[gpui_kit::test]
async fn keyboard_undo_applies_to_the_latest_inline_or_archive_operation(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    const TEST: &str = "FILE_EXPLORER_EDIT_UNDO";
    if let Some(root) = std::env::var_os(TEST) {
        let dir = PathBuf::from(root).join("source");
        let original = dir.join("a");
        let permissions = || fs::metadata(&original).unwrap().permissions().mode() & 0o777;
        let mode = permissions();
        let (ws, cx) = open(cx, &dir);
        cx.simulate_keystrokes("down ctrl-alt-x");
        cx.run_until_parked();
        wait_for_outcome(&ws, cx).await;
        assert_eq!(permissions(), mode ^ 0o100);
        cx.simulate_keystrokes("ctrl-z");
        wait_for_outcome(&ws, cx).await;
        assert_eq!(permissions(), mode);
        cx.simulate_keystrokes("home f2");
        cx.simulate_input("renamed");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(fs::read(dir.join("renamed")).unwrap(), b"source");
        cx.simulate_keystrokes("ctrl-z");
        wait_for_outcome(&ws, cx).await;
        assert_eq!(fs::read(&original).unwrap(), b"source");
        cx.simulate_keystrokes("home ctrl-alt-z");
        wait_for_outcome(&ws, cx).await;
        let zip = dir.join("a.zip");
        assert!(zip.is_file());
        cx.simulate_keystrokes("end ctrl-alt-e");
        wait_for_outcome(&ws, cx).await;
        assert_eq!(fs::read(dir.join("a (2)/a")).unwrap(), b"source");
        cx.simulate_keystrokes("ctrl-z");
        wait_for_outcome(&ws, cx).await;
        assert!(!dir.join("a (2)").exists());
        assert!(zip.is_file());
        assert_eq!(fs::read(&original).unwrap(), b"source");
        return;
    }
    let folders = Folders::new();
    let root = folders.source.parent().unwrap();
    fs::write(folders.source.join("a"), b"source").unwrap();
    let run = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "keyboard_undo_applies_to_the_latest_inline_or_archive_operation",
            "--nocapture",
        ])
        .env(TEST, root)
        .env("HOME", root)
        .env("XDG_DATA_HOME", root)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        fs::read(root.join("Trash/files/a (2)/a")).unwrap(),
        b"source"
    );
}

#[gpui_kit::test]
async fn first_rename_outcome_can_be_dismissed_from_the_keyboard(cx: &mut TestAppContext) {
    let folders = Folders::new();
    fs::write(folders.source.join("original"), b"one").unwrap();
    let (ws, cx) = open(cx, &folders.source);
    cx.simulate_keystrokes("down f2");
    cx.simulate_input("renamed");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(folders.source.join("renamed").exists());
    assert!(cx.debug_bounds("file-ops-dismiss").is_some());
    cx.simulate_keystrokes("f6 enter");
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-ops-dismiss").is_none());
    cx.simulate_keystrokes("ctrl-z");
    wait_for_outcome(&ws, cx).await;
    assert_eq!(fs::read(folders.source.join("original")).unwrap(), b"one");
}
