#![cfg(target_os = "linux")]

use file_explorer::pane::{LiveRefresh, PaneEvent};
use file_explorer::{ClipboardRecorder, NativeClipboard, Workspace};
use file_explorer_core::clipboard_formats::KDE_CUT_SELECTION;
use file_explorer_core::{TransferKind, TransferRequest};
use gpui_kit::base::Root;
use gpui_kit::{
    AppContext as _, Decorations, Entity, Modifiers, TestAppContext, Tiling, VisualTestContext, px,
    size,
};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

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

    fn write(&self, name: &str) -> PathBuf {
        let path = self.source.join(name);
        fs::write(&path, name).unwrap();
        path
    }
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    directory: &Path,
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
        let view = cx.new(|cx| Workspace::new(directory.to_path_buf(), window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1000.), px(680.)));
    cx.run_until_parked();
    (workspace.unwrap(), cx)
}

fn open_recorded<'a>(
    cx: &'a mut TestAppContext,
    directory: &Path,
) -> (
    Entity<Workspace>,
    ClipboardRecorder,
    &'a mut VisualTestContext,
) {
    let (adapter, recorder) = NativeClipboard::recording();
    let (workspace, cx) = open(cx, directory, Some(adapter));
    (workspace, recorder, cx)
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

async fn wait_for_row(workspace: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) {
    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    cx.condition(&pane, |pane, _| {
        pane.rows()
            .iter()
            .any(|&row| pane.entries()[row as usize].raw_name == OsStr::new(name))
    })
    .await;
    cx.run_until_parked();
}

fn errors(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<String>>> {
    let errors = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        let errors = errors.clone();
        cx.subscribe(&pane, move |_, event, _| {
            if let PaneEvent::Failed(message) = event {
                errors.borrow_mut().push(message.clone());
            }
        })
        .detach();
    });
    errors
}

#[gpui_kit::test]
async fn copy_and_cut_offer_all_payloads_for_two_selected_rows(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let a = folders.write("a space.txt");
    let b = folders.write("b#%.txt");
    let (_, recorder, cx) = open_recorded(cx, &folders.source);

    cx.simulate_keystrokes("ctrl-a ctrl-c ctrl-x");
    cx.run_until_parked();

    let offers = recorder.offers();
    let directory = folders.source.display();
    let uris = [
        format!("file://{directory}/a%20space.txt"),
        format!("file://{directory}/b%23%25.txt"),
    ];
    let uri_list = uris.join("\r\n").into_bytes();
    let plain = format!("{}\n{}", a.display(), b.display()).into_bytes();
    assert_eq!(offers.len(), 2);
    for (offer, mode) in offers.iter().zip(["copy", "cut"]) {
        assert_eq!(
            offer.payloads.gnome,
            format!("{mode}\n{}", uris.join("\n")).into_bytes()
        );
        assert_eq!(offer.payloads.uri_list, uri_list);
        assert_eq!(offer.payloads.plain, plain);
    }
    assert!(offers[1].generation > offers[0].generation);
    assert!(
        !offers[0]
            .payloads
            .mime_types()
            .any(|mime| mime == KDE_CUT_SELECTION)
    );
    assert_eq!(
        offers[1].payloads.bytes_for(KDE_CUT_SELECTION),
        Some(b"1".as_slice())
    );
}

#[gpui_kit::test]
async fn ownership_loss_prevents_stale_copy_and_clears_cut_dimming(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let source = folders.write("source.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.source);

    cx.simulate_keystrokes("ctrl-a ctrl-c");
    let copy = recorder.offers()[0].generation;
    navigate(&workspace, &folders.destination, cx);
    let paste_errors = errors(&workspace, cx);
    recorder.lose_selection(copy);
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    assert!(paste_errors.borrow()[0].contains("the clipboard held no local files"));
    assert!(!folders.destination.join("source.txt").exists());
    assert!(source.exists());
    assert!(cx.debug_bounds("file-ops-outcome").is_none());

    navigate(&workspace, &folders.source, cx);
    cx.simulate_keystrokes("ctrl-a ctrl-x");
    cx.run_until_parked();
    assert!(cx.debug_bounds("cut-file-row-source.txt").is_some());
    recorder.lose_selection(copy);
    cx.run_until_parked();
    assert!(cx.debug_bounds("cut-file-row-source.txt").is_some());
    recorder.lose_selection(recorder.offers()[1].generation);
    cx.run_until_parked();
    assert!(cx.debug_bounds("cut-file-row-source.txt").is_none());
    assert!(!cx.update(|_, cx| workspace.read(cx).is_cut(&source, cx)));
}

#[gpui_kit::test]
async fn foreign_gnome_cut_moves_and_uri_list_copies(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let moving = folders.write("move.txt");
    let copying = folders.write("copy.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    let copy_uri = format!("file://{}", copying.display());
    recorder.set_foreign(
        Some(format!("cut\nfile://{}", moving.display()).into_bytes()),
        Some(copy_uri.as_bytes().to_vec()),
        None,
    );

    cx.simulate_keystrokes("ctrl-v");
    wait_for_row(&workspace, "move.txt", cx).await;
    assert_eq!(
        fs::read_to_string(folders.destination.join("move.txt")).unwrap(),
        "move.txt"
    );
    assert!(!moving.exists());
    assert!(!folders.destination.join("copy.txt").exists());

    recorder.set_foreign(None, Some(copy_uri.into_bytes()), None);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_row(&workspace, "copy.txt", cx).await;
    assert_eq!(
        fs::read_to_string(folders.destination.join("copy.txt")).unwrap(),
        "copy.txt"
    );
    assert!(copying.exists());
}

#[gpui_kit::test]
async fn delayed_foreign_pastes_keep_both_destinations(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let second = folders.destination.with_file_name("second-destination");
    fs::create_dir(&second).unwrap();
    let copying = folders.write("copy.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    recorder.set_foreign(
        None,
        Some(format!("file://{}", copying.display()).into_bytes()),
        None,
    );
    let resume = recorder.pause_reads();

    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    navigate(&workspace, &second, cx);
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    assert!(!folders.destination.join("copy.txt").exists());
    assert!(!second.join("copy.txt").exists());
    resume.send(()).unwrap();

    wait_for_row(&workspace, "copy.txt", cx).await;
    navigate(&workspace, &folders.destination, cx);
    wait_for_row(&workspace, "copy.txt", cx).await;
    for destination in [&folders.destination, &second] {
        assert_eq!(
            fs::read_to_string(destination.join("copy.txt")).unwrap(),
            "copy.txt"
        );
    }
}

#[gpui_kit::test]
async fn foreign_cut_pastes_dispatch_in_request_order(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let second = folders.destination.with_file_name("second-destination");
    fs::create_dir(&second).unwrap();
    let moving = folders.write("move.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    recorder.set_foreign(
        Some(format!("cut\nfile://{}", moving.display()).into_bytes()),
        None,
        None,
    );

    let resume_first = recorder.pause_reads();
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    navigate(&workspace, &second, cx);
    let resume_second = recorder.pause_reads();
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();

    resume_second.send(()).unwrap();
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert!(workspace.read(cx).file_operations().read(cx).is_busy());
    });
    assert!(cx.debug_bounds("file-ops-outcome").is_none());
    assert!(moving.exists());

    resume_first.send(()).unwrap();
    cx.run_until_parked();
    navigate(&workspace, &folders.destination, cx);
    wait_for_row(&workspace, "move.txt", cx).await;
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-ops-details").is_some());
    assert_eq!(
        fs::read_to_string(folders.destination.join("move.txt")).unwrap(),
        "move.txt"
    );
    assert!(!moving.exists());
    assert!(!second.join("move.txt").exists());
}

#[gpui_kit::test]
async fn local_paste_waits_for_an_earlier_foreign_read(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let foreign_dir = folders.source.with_file_name("foreign");
    fs::create_dir(&foreign_dir).unwrap();
    let foreign = foreign_dir.join("file.txt");
    fs::write(&foreign, "foreign").unwrap();
    let local = folders.write("file.txt");
    let target = folders.destination.join("file.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    recorder.set_foreign(
        None,
        Some(format!("file://{}", foreign.display()).into_bytes()),
        None,
    );
    let resume = recorder.pause_reads();

    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    navigate(&workspace, &folders.source, cx);
    wait_for_row(&workspace, "file.txt", cx).await;
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    navigate(&workspace, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();

    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    assert!(cx.update(|_, cx| queue.read(cx).is_busy()));
    assert!(!target.exists());

    resume.send(()).unwrap();
    cx.condition(&queue, |queue, _| queue.conflict() == Some(&target))
        .await;
    cx.run_until_parked();
    assert_eq!(fs::read_to_string(&target).unwrap(), "foreign");
    let keep = cx.debug_bounds("file-ops-keep").unwrap();
    cx.simulate_click(keep.center(), Modifiers::none());
    wait_for_row(&workspace, "file (2).txt", cx).await;
    assert_eq!(
        fs::read_to_string(folders.destination.join("file (2).txt")).unwrap(),
        "file.txt"
    );
    assert!(local.exists());
}

#[gpui_kit::test]
async fn window_close_waits_for_a_local_paste_behind_a_foreign_read(cx: &mut TestAppContext) {
    let folders = Folders::new();
    folders.write("local.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    let handle = cx.update(|window, _| window.window_handle());
    cx.cx.simulate_window_decorations_change(
        handle,
        Decorations::Client {
            tiling: Tiling::default(),
        },
    );
    cx.update(|window, _| window.refresh());
    recorder.set_foreign(
        None,
        Some(b"https://example.test/remote.txt".to_vec()),
        None,
    );
    let resume = recorder.pause_reads();

    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    navigate(&workspace, &folders.source, cx);
    wait_for_row(&workspace, "local.txt", cx).await;
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    navigate(&workspace, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    let target = folders.destination.join("local.txt");
    assert!(!target.exists());

    let close = cx.debug_bounds("window-close").expect("close control");
    cx.simulate_click(close.center(), Modifiers::none());
    assert_eq!(
        cx.cx.update(|cx| cx.windows().len()),
        1,
        "the window must stay open while an accepted paste waits for dispatch"
    );
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    assert!(cx.update(|_, cx| queue.read(cx).is_busy()));
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-ops-close-waiting").is_some());

    resume.send(()).unwrap();
    wait_for_row(&workspace, "local.txt", cx).await;
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    assert_eq!(fs::read_to_string(&target).unwrap(), "local.txt");

    let close = cx.debug_bounds("window-close").expect("close control");
    cx.simulate_click(close.center(), Modifiers::none());
    assert!(cx.cx.update(|cx| cx.windows().is_empty()));
}

#[gpui_kit::test]
async fn partial_foreign_paste_reports_skips_after_its_tab_closes(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let copying = folders.write("local.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    let initiating = cx.update(|_, cx| workspace.read(cx).active_pane(cx).downgrade());
    recorder.set_foreign(
        None,
        Some(
            format!(
                "file://{}\r\nhttps://example.test/remote.txt",
                copying.display()
            )
            .into_bytes(),
        ),
        None,
    );
    let resume = recorder.pause_reads();

    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(initiating.upgrade().is_none());
    resume.send(()).unwrap();

    wait_for_row(&workspace, "local.txt", cx).await;
    assert_eq!(
        fs::read_to_string(folders.destination.join("local.txt")).unwrap(),
        "local.txt"
    );
    let details = cx
        .debug_bounds("file-ops-details")
        .expect("skipped entry warning");
    cx.simulate_click(details.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-ops-issues").is_some());
}

#[gpui_kit::test]
async fn foreign_kde_marker_moves_only_when_its_payload_is_one(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let moving = folders.write("kde-move.txt");
    let copying = folders.write("kde-copy.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    for (source, name, marker) in [
        (&moving, "kde-move.txt", b"1".as_slice()),
        (&copying, "kde-copy.txt", b"1\n"),
    ] {
        recorder.set_foreign(
            None,
            Some(format!("file://{}", source.display()).into_bytes()),
            Some(marker.to_vec()),
        );
        cx.simulate_keystrokes("ctrl-v");
        wait_for_row(&workspace, name, cx).await;
        assert_eq!(
            fs::read_to_string(folders.destination.join(name)).unwrap(),
            name
        );
    }
    assert!(!moving.exists());
    assert!(copying.exists());
}

#[gpui_kit::test]
async fn malformed_gnome_falls_back_to_uri_list_and_reports_skips(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let copying = folders.write("local.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    let errors = errors(&workspace, cx);
    recorder.set_foreign(
        Some(b"unrecognised".to_vec()),
        Some(
            format!(
                "file://{}\r\nhttps://example.test/remote.txt",
                copying.display()
            )
            .into_bytes(),
        ),
        None,
    );
    cx.simulate_keystrokes("ctrl-v");
    wait_for_row(&workspace, "local.txt", cx).await;
    assert!(copying.exists());
    assert_eq!(
        errors.borrow().as_slice(),
        [format!(
            "Paste into {} skipped 1 non-local or invalid clipboard entries.",
            folders.destination.display()
        )]
    );
}

#[gpui_kit::test]
async fn foreign_remote_only_paste_reports_no_local_files(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    let errors = errors(&workspace, cx);
    recorder.set_foreign(
        None,
        Some(b"https://example.test/a\r\nhttps://example.test/b".to_vec()),
        None,
    );

    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();

    assert_eq!(
        errors.borrow().as_slice(),
        [format!(
            "Paste into {} failed: the clipboard held no local files (2 entries skipped).",
            folders.destination.display()
        )]
    );
    assert_eq!(fs::read_dir(&folders.destination).unwrap().count(), 0);
    assert!(!cx.update(|_, cx| workspace.read(cx).file_operations().read(cx).is_busy()));
    assert!(cx.debug_bounds("file-ops-outcome").is_none());
}

#[gpui_kit::test]
async fn a_transfer_requested_during_a_foreign_read_runs_after_the_paste(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let source = folders.write("file.txt");
    let elsewhere = folders.source.with_file_name("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    recorder.set_foreign(
        None,
        Some(format!("file://{}", source.display()).into_bytes()),
        None,
    );
    let resume = recorder.pause_reads();

    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    cx.update(|_, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.enqueue(
                TransferRequest {
                    id: 0,
                    kind: TransferKind::Move,
                    sources: vec![source.clone()],
                    destination: Some(elsewhere.clone()),
                },
                cx,
            )
        })
    });
    cx.run_until_parked();
    assert!(source.exists(), "the move must wait for the earlier paste");

    resume.send(()).unwrap();
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    assert_eq!(
        fs::read_to_string(folders.destination.join("file.txt")).unwrap(),
        "file.txt"
    );
    assert_eq!(
        fs::read_to_string(elsewhere.join("file.txt")).unwrap(),
        "file.txt"
    );
    assert!(!source.exists());
}

#[gpui_kit::test]
async fn a_delayed_paste_failure_skips_a_pane_that_left_its_folder(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    let errors = errors(&workspace, cx);
    recorder.set_foreign(None, Some(b"https://example.test/a".to_vec()), None);
    let resume = recorder.pause_reads();

    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    navigate(&workspace, &folders.source, cx);
    resume.send(()).unwrap();
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    cx.run_until_parked();

    assert!(errors.borrow().is_empty());
    assert!(cx.debug_bounds("file-ops-outcome").is_some());
}

#[gpui_kit::test]
async fn copy_and_paste_remain_available_without_a_global(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let source = folders.write("local.txt");
    let (workspace, cx) = open(cx, &folders.source, None);

    cx.simulate_keystrokes("ctrl-a ctrl-c");
    navigate(&workspace, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_row(&workspace, "local.txt", cx).await;

    assert!(source.exists());
    assert_eq!(
        fs::read_to_string(folders.destination.join("local.txt")).unwrap(),
        "local.txt"
    );
}

#[gpui_kit::test]
async fn a_closed_confirmation_cancels_waiting_and_later_speculative_cut_pastes(
    cx: &mut TestAppContext,
) {
    let folders = Folders::new();
    let source = folders.write("keep.txt");
    let (ws, recorder, cx) = open_recorded(cx, &folders.source);
    let release = recorder.pause_next_offer();
    let issues = errors(&ws, cx);
    cx.simulate_keystrokes("home ctrl-x");
    cx.run_until_parked();
    navigate(&ws, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    let queue = cx.update(|_, cx| ws.read(cx).file_operations().clone());
    assert!(cx.update(|_, cx| queue.read(cx).is_busy()));
    drop(release);
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    assert!(recorder.active_generation().is_none());
    assert!(
        issues
            .borrow()
            .iter()
            .any(|e| e.contains("selection was lost"))
    );
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    assert_eq!(cx.update(|_, cx| queue.read(cx).transfers_started()), 0);
    assert_eq!(fs::read(source).unwrap(), b"keep.txt");
    assert!(!folders.destination.join("keep.txt").exists());
}

#[gpui_kit::test]
async fn first_pending_paste_claims_the_cut_after_confirmation(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let source = folders.write("move.txt");
    let second = folders.destination.with_file_name("second-destination");
    fs::create_dir(&second).unwrap();
    let (ws, recorder, cx) = open_recorded(cx, &folders.source);
    let confirmed = recorder.pause_next_offer();
    cx.simulate_keystrokes("home ctrl-x");
    cx.run_until_parked();
    for dir in [&folders.destination, &second] {
        navigate(&ws, dir, cx);
        cx.simulate_keystrokes("ctrl-v");
        cx.run_until_parked();
    }
    let queue = cx.update(|_, cx| ws.read(cx).file_operations().clone());
    assert_eq!(cx.update(|_, cx| queue.read(cx).transfers_started()), 0);
    confirmed.send(()).unwrap();
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    assert_eq!(cx.update(|_, cx| queue.read(cx).transfers_started()), 1);
    assert_eq!(
        fs::read(folders.destination.join("move.txt")).unwrap(),
        b"move.txt"
    );
    assert!(!second.join("move.txt").exists());
    assert!(!source.exists());
}

#[gpui_kit::test]
async fn a_foreign_archive_member_is_reported_by_the_transfer_runner(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let archive = folders.write("archive.zip");
    let member = archive.join("inside.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    let errors = errors(&workspace, cx);
    let uri = file_explorer_core::clipboard_formats::file_uri(&member).unwrap();
    recorder.set_foreign(None, Some(uri.into_bytes()), None);
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |q, _| q.transfers_started() == 1 && !q.is_busy())
        .await;
    cx.run_until_parked();
    assert!(errors.borrow().is_empty());
    queue.read_with(cx, |queue, _| {
        assert!(
            queue
                .issues()
                .iter()
                .any(|e| e.contains("archive members are read-only") && e.contains("inside.txt"))
        )
    });
    assert!(cx.debug_bounds("file-ops-details").is_some());
    assert_eq!(fs::read_dir(&folders.destination).unwrap().count(), 0);
}

#[gpui_kit::test]
async fn foreign_archive_member_does_not_block_regular_files(cx: &mut TestAppContext) {
    use file_explorer_core::clipboard_formats::file_uri;
    let folders = Folders::new();
    let member = folders.write("archive.zip").join("inside.txt");
    let file = folders.write("regular.txt");
    let (workspace, recorder, cx) = open_recorded(cx, &folders.destination);
    let list = format!(
        "{}\r\n{}\r\n",
        file_uri(&member).unwrap(),
        file_uri(&file).unwrap()
    );
    recorder.set_foreign(None, Some(list.into_bytes()), None);
    cx.simulate_keystrokes("ctrl-v");
    wait_for_row(&workspace, "regular.txt", cx).await;
    cx.update(|_, cx| {
        assert!(
            workspace
                .read(cx)
                .file_operations()
                .read(cx)
                .issues()
                .iter()
                .any(|e| e.contains("archive members are read-only") && e.contains("inside.txt"))
        );
        assert_eq!(
            workspace
                .read(cx)
                .file_operations()
                .read(cx)
                .transfers_started(),
            1
        )
    });
    assert_eq!(
        fs::read(folders.destination.join("regular.txt")).unwrap(),
        fs::read(file).unwrap()
    );
    assert!(!folders.destination.join("inside.txt").exists());
}

#[gpui_kit::test]
async fn superseding_a_gated_cut_unblocks_later_work_before_confirmation(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let source = folders.write("a");
    let other = folders.write("b");
    let (ws, recorder, cx) = open_recorded(cx, &folders.source);
    let release = recorder.pause_next_offer();
    cx.simulate_keystrokes("home ctrl-x");
    navigate(&ws, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    let queue = cx.update(|_, cx| ws.read(cx).file_operations().clone());
    ws.update(cx, |ws, cx| {
        ws.enqueue(
            TransferRequest {
                id: 0,
                kind: TransferKind::Copy,
                sources: vec![other],
                destination: Some(folders.destination.clone()),
            },
            cx,
        )
    });
    assert_eq!(queue.read_with(cx, |q, _| q.transfers_started()), 0);
    navigate(&ws, &folders.source, cx);
    cx.simulate_keystrokes("home ctrl-c");
    cx.condition(&queue, |q, _| q.transfers_started() == 1 && !q.is_busy())
        .await;
    assert!(folders.destination.join("b").exists());
    assert!(source.exists());
    assert!(!folders.destination.join("a").exists());
    release.send(()).unwrap();
    cx.run_until_parked();
    assert_eq!(queue.read_with(cx, |q, _| q.transfers_started()), 1);
}

#[gpui_kit::test]
async fn a_waiting_cut_never_adopts_a_foreign_kde_cut(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let local = folders.write("a");
    let foreign = folders.write("b");
    let (ws, recorder, cx) = open_recorded(cx, &folders.source);
    let release = recorder.pause_next_offer();
    cx.simulate_keystrokes("home ctrl-x");
    navigate(&ws, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();
    let queue = cx.update(|_, cx| ws.read(cx).file_operations().clone());
    assert!(queue.read_with(cx, |q, _| q.is_busy()));
    recorder.set_foreign(
        None,
        Some(format!("file://{}", foreign.display()).into_bytes()),
        Some(b"1".to_vec()),
    );
    cx.run_until_parked();
    assert!(!queue.read_with(cx, |q, _| q.is_busy()));
    release.send(()).unwrap();
    cx.run_until_parked();
    assert_eq!(queue.read_with(cx, |q, _| q.transfers_started()), 0);
    assert!(foreign.exists() && local.exists());
    assert!(fs::read_dir(&folders.destination).unwrap().next().is_none());
    cx.simulate_keystrokes("ctrl-v");
    wait_for_row(&ws, "b", cx).await;
    assert!(local.exists() && !foreign.exists());
}

#[gpui_kit::test]
async fn confirmed_cut_is_revoked_while_blocked_by_an_earlier_transfer(cx: &mut TestAppContext) {
    let folders = Folders::new();
    let local = folders.write("chosen");
    let conflict = folders.write("collision");
    let target = folders.destination.join("collision");
    fs::write(&target, b"existing").unwrap();
    let (ws, recorder, cx) = open_recorded(cx, &folders.source);
    let queue = cx.update(|_, cx| ws.read(cx).file_operations().clone());
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.enqueue(
                TransferRequest {
                    id: 0,
                    kind: TransferKind::Copy,
                    sources: vec![conflict],
                    destination: Some(folders.destination.clone()),
                },
                cx,
            )
        })
    });
    cx.condition(&queue, |q, _| q.conflict() == Some(&target))
        .await;
    cx.run_until_parked();
    let confirm = recorder.pause_next_offer();
    cx.simulate_keystrokes("home ctrl-x");
    assert!(cx.update(|_, cx| ws.read(cx).is_cut(&local, cx)));
    navigate(&ws, &folders.destination, cx);
    cx.simulate_keystrokes("ctrl-v");
    confirm.send(()).unwrap();
    cx.run_until_parked();
    assert!(recorder.active_generation().is_some());
    assert!(
        recorder.active_payloads().is_none(),
        "the queued Cut was claimed"
    );
    recorder.set_foreign(None, Some(b"file:///foreign".to_vec()), None);
    cx.run_until_parked();
    let skip = cx.debug_bounds("file-ops-skip").unwrap();
    cx.simulate_click(skip.center(), Modifiers::none());
    cx.condition(&queue, |q, _| !q.is_busy()).await;
    assert_eq!(queue.read_with(cx, |q, _| q.transfers_started()), 1);
    assert_eq!(fs::read(&local).unwrap(), b"chosen");
    assert!(!folders.destination.join("chosen").exists());
    assert_eq!(fs::read(&target).unwrap(), b"existing");
}
