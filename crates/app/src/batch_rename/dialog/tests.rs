use super::Checked;
use crate::{Workspace, pane::LiveRefresh};
use file_explorer_core::batch_rename::{Plan, Row, Status};
use file_explorer_fs::batch_rename::Snapshot;
use gpui_kit::{AppContext as _, Keystroke, Task, TestAppContext, base::Root};
use std::fs;

#[gpui_kit::test]
fn escape_on_an_empty_selection_discards_a_pending_batch_restore(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let old = folder.path().join("old");
    let new = folder.path().join("new");
    fs::write(&old, "").unwrap();
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(LiveRefresh(false));
    });
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(folder.path().to_owned(), window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();

    cx.simulate_keystrokes("down");
    let plan = Plan::from_preview(&[Row {
        old: "old".into(),
        new: Some("new".into()),
        status: Status::Renamed,
    }])
    .unwrap();
    let (refresh, pane) = cx.update(|_, cx| {
        workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane(cx);
            assert_eq!(pane.read(cx).selected_paths(), std::slice::from_ref(&old));
            (
                workspace.batch_refresh(folder.path(), None, &plan, cx),
                pane,
            )
        })
    });
    // This tab was never captured with the selection. It still needs the completed listing.
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    let late = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    assert_ne!(pane, late);
    assert_eq!(
        cx.update(|_, cx| late.read(cx).entries()[0].name.clone()),
        "old"
    );
    cx.simulate_keystrokes("ctrl-shift-tab");
    cx.run_until_parked();

    // Let a pane refresh see the renamed file before the worker delivers its restore.
    fs::rename(old, new).unwrap();
    cx.update(|_, cx| pane.update(cx, |pane, cx| pane.refresh(cx)));
    cx.run_until_parked();
    assert!(cx.update(|_, cx| pane.read(cx).selected_paths().is_empty()));
    cx.simulate_keystrokes("escape");
    cx.update(|_, cx| refresh.finish(true, cx));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| late.read(cx).entries()[0].name.clone()),
        "new"
    );
    assert!(cx.update(|_, cx| pane.read(cx).selected_paths().is_empty()));
}

#[gpui_kit::test]
fn committed_batch_refresh_survives_the_origin_window(cx: &mut TestAppContext) {
    use gpui_kit::{VisualTestContext, px, size};
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("folder");
    let alias = root.path().join("alias");
    fs::create_dir(&folder).unwrap();
    std::os::unix::fs::symlink(&folder, &alias).unwrap();
    let dir = folder.as_path();
    // Create in reverse order. Directory iteration order differs across filesystems.
    fs::write(dir.join("second"), "two").unwrap();
    fs::write(dir.join("before"), "one").unwrap();
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(LiveRefresh(false));
    });
    let make = |cx: &mut TestAppContext, dir: &std::path::Path| {
        let mut workspace = None;
        let handle = cx.open_window(size(px(1100.), px(720.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(dir.to_owned(), window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        (
            workspace.unwrap(),
            VisualTestContext::from_window(handle.into(), cx),
        )
    };
    let (first, mut origin) = make(cx, dir);
    let (second, mut survivor) = make(cx, &alias);
    origin.update(|window, _| window.activate_window());
    origin.run_until_parked();
    let (release, gate) = futures::channel::oneshot::channel();
    first.update(cx, |ws, _| ws.batch_rename.completion_gate = Some(gate));
    origin.simulate_keystrokes("ctrl-a f2");
    origin.run_until_parked();
    origin.simulate_input("after-{n}");
    origin.run_until_parked();
    origin.simulate_keystrokes("enter");
    origin.run_until_parked();
    assert_eq!(fs::read(dir.join("after-1")).unwrap(), b"one");
    assert_eq!(fs::read(dir.join("after-2")).unwrap(), b"two");
    assert!(!dir.join("before").exists() && !dir.join("second").exists());
    let queue = second.read_with(cx, |ws, _| ws.file_operations().clone());
    assert!(queue.read_with(cx, |q, _| q.is_busy()));
    origin.update(|window, _| window.remove_window());
    let weak = first.downgrade();
    drop(first);
    survivor.run_until_parked();
    assert!(weak.upgrade().is_none());
    let pane = cx.update(|cx| second.read(cx).active_pane(cx));
    let assert_visible = |cx: &mut TestAppContext, expected: [&str; 2]| {
        pane.read_with(cx, |pane, _| {
            assert_eq!(pane.dir(), alias);
            let names = pane
                .rows()
                .iter()
                .map(|&row| pane.entries()[row as usize].name.as_str())
                .collect::<Vec<_>>();
            assert_eq!(names, expected);
        });
    };
    assert_visible(cx, ["before", "second"]);
    release.send(()).unwrap();
    survivor.run_until_parked();
    assert!(!queue.read_with(cx, |q, _| q.is_busy()));
    assert_visible(cx, ["after-1", "after-2"]);
    survivor.update(|w, _| w.activate_window());
    survivor.simulate_keystrokes("ctrl-z");
    survivor.run_until_parked();
    assert_eq!(fs::read(dir.join("before")).unwrap(), b"one");
    assert_eq!(fs::read(dir.join("second")).unwrap(), b"two");
    assert!(!dir.join("after-1").exists() && !dir.join("after-2").exists());
    assert_visible(cx, ["before", "second"]);
}

#[gpui_kit::test]
fn reload_finishing_before_capture_rechecks_the_stale_listing(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    for name in ["a", "b", "new-2"] {
        fs::write(folder.path().join(name), name).unwrap();
    }
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(LiveRefresh(false));
    });
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(folder.path().to_owned(), window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let expected = cx.update(|_, cx| {
        workspace
            .read(cx)
            .active_pane(cx)
            .read(cx)
            .entries()
            .iter()
            .filter(|entry| entry.name == "a" || entry.name == "b")
            .map(|entry| (entry.raw_name.clone(), entry.identity.unwrap()))
            .collect()
    });
    let snapshot = Snapshot::capture(folder.path(), &expected).unwrap();
    assert!(
        snapshot
            .listing
            .names
            .contains(std::ffi::OsStr::new("new-2"))
    );

    cx.simulate_keystrokes("down shift-down");
    let dialog = cx.update(|window, cx| {
        window.dispatch_keystroke(Keystroke::parse("f2").unwrap(), cx);
        let dialog = workspace.read(cx).batch_dialog().unwrap();
        // Hold the real, pre-refresh snapshot here and deliver it after the pane's
        // Ready notification, independently of the executor's scheduling order.
        dialog.update(cx, |dialog, _| dialog.recheck_task = Some(Task::ready(())));
        dialog
    });
    cx.simulate_input("new-{n}");
    fs::remove_file(folder.path().join("new-2")).unwrap();
    cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.update(cx, |pane, cx| pane.refresh(cx));
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.rechecked(Ok(Checked::Captured(snapshot)), false, cx)
        });
    });
    cx.run_until_parked();

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert_eq!(
        fs::read_to_string(folder.path().join("new-1")).unwrap(),
        "a"
    );
    assert_eq!(
        fs::read_to_string(folder.path().join("new-2")).unwrap(),
        "b"
    );
}
