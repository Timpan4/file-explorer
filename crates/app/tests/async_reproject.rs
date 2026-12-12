//! Projection behavior on a real folder, with GPUI's deterministic task scheduler.

use file_explorer::pane::{LiveRefresh, Pane};
use file_explorer_core::SortField;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::path::Path;

fn open(cx: &mut TestAppContext, dir: &Path) -> Entity<Pane> {
    let pane = cx.update(|cx| {
        cx.set_global(LiveRefresh(false));
        cx.new(|cx| Pane::new(dir.to_path_buf(), cx))
    });
    cx.run_until_parked();
    pane
}

fn visible_names(pane: &Pane) -> Vec<&str> {
    pane.rows()
        .iter()
        .map(|&row| pane.entries()[row as usize].name.as_str())
        .collect()
}

#[gpui_kit::test]
fn rapid_filter_edits_publish_only_the_latest_rows(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for name in ["apple", "banana", "grape"] {
        std::fs::write(dir.path().join(name), b"").unwrap();
    }
    let pane = open(cx, dir.path());

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.move_cursor_to(1, false, cx);
            pane.set_filter("app", cx);
            pane.set_filter("gr", cx);
            pane.set_filter("bn", cx);
            assert_eq!(pane.filter(), "bn");
            assert_eq!(visible_names(pane), ["apple", "banana", "grape"]);
        });
    });
    cx.run_until_parked();

    cx.update(|cx| {
        let pane = pane.read(cx);
        assert_eq!(visible_names(pane), ["banana"]);
        assert_eq!(pane.selected_paths(), [dir.path().join("banana")]);
        assert_eq!(pane.counts().files, 3);
        assert_eq!(pane.counts().visible_files, 1);
    });
}

#[gpui_kit::test]
fn navigation_supersedes_projection_and_keeps_new_folder_input(cx: &mut TestAppContext) {
    let old = tempfile::tempdir().unwrap();
    let new = tempfile::tempdir().unwrap();
    for name in ["old-apple", "old-banana", "old-grape"] {
        std::fs::write(old.path().join(name), b"").unwrap();
    }
    for name in ["new-kept", "new-skip"] {
        std::fs::write(new.path().join(name), b"").unwrap();
    }
    let pane = open(cx, old.path());

    cx.update(|cx| {
        pane.update(cx, |pane, cx| pane.set_filter("gr", cx));
    });
    // Let the foreground task submit its projection to the background executor.
    assert!(cx.executor().tick());

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            assert_eq!(
                visible_names(pane),
                ["old-apple", "old-banana", "old-grape"]
            );
            pane.navigate(new.path().to_path_buf(), cx);
            pane.set_filter("kpt", cx);
            assert!(pane.is_showing_previous_folder());
        });
    });
    cx.run_until_parked();

    cx.update(|cx| {
        let pane = pane.read(cx);
        assert_eq!(pane.dir(), new.path());
        assert_eq!(pane.filter(), "kpt");
        assert!(!pane.is_showing_previous_folder());
        assert_eq!(visible_names(pane), ["new-kept"]);
        assert_eq!(pane.counts().files, 2);
        assert_eq!(pane.counts().visible_files, 1);
    });
}

#[gpui_kit::test]
fn asynchronous_size_sort_keeps_the_selected_entry(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for (name, contents) in [
        ("large", b"123".as_slice()),
        ("medium", b"12"),
        ("small", b"1"),
    ] {
        std::fs::write(dir.path().join(name), contents).unwrap();
    }
    let pane = open(cx, dir.path());

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.move_cursor_to(0, false, cx);
            pane.sort_by(SortField::Size, cx);
            assert_eq!(visible_names(pane), ["large", "medium", "small"]);
        });
    });
    cx.run_until_parked();

    cx.update(|cx| {
        let pane = pane.read(cx);
        assert_eq!(visible_names(pane), ["small", "medium", "large"]);
        assert_eq!(pane.selected_paths(), [dir.path().join("large")]);
        assert_eq!(pane.active_target_path(), Some(dir.path().join("large")));
    });
}

#[gpui_kit::test]
fn hidden_toggle_projects_in_background_even_for_two_entries(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".hidden"), b"").unwrap();
    std::fs::create_dir(dir.path().join("visible")).unwrap();
    let pane = open(cx, dir.path());

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.toggle_hidden(cx);
            assert!(pane.show_hidden());
            assert_eq!(visible_names(pane), ["visible"]);
        });
    });
    cx.run_until_parked();

    cx.update(|cx| {
        let pane = pane.read(cx);
        assert_eq!(visible_names(pane), ["visible", ".hidden"]);
        assert_eq!(pane.counts().visible_files, 1);
        assert_eq!(pane.counts().visible_folders, 1);
    });

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.toggle_hidden(cx);
            assert_eq!(visible_names(pane), ["visible", ".hidden"]);
        });
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let pane = pane.read(cx);
        assert_eq!(visible_names(pane), ["visible"]);
        assert_eq!(pane.counts().visible_files, 0);
    });
}

#[gpui_kit::test]
fn same_folder_reveal_is_deferred_and_respects_newer_input(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join(".hidden");
    std::fs::write(&target, b"").unwrap();
    std::fs::write(dir.path().join("file"), b"").unwrap();
    let pane = open(cx, dir.path());
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.reveal_path(target.clone(), cx);
            assert!(pane.projection_pending());
            assert_eq!(visible_names(pane), ["file"]);
            assert!(pane.selected_paths().is_empty());
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            assert_eq!(pane.selected_paths(), std::slice::from_ref(&target));
            pane.set_filter("hidden", cx);
        })
    });
    cx.run_until_parked();
    pane.update(cx, |pane, cx| {
        assert_eq!(visible_names(pane), [".hidden"]);
        pane.reveal_path(dir.path().join("file"), cx);
        assert!(pane.projection_pending());
        pane.set_filter("hid", cx);
        assert_eq!(pane.selected_paths(), std::slice::from_ref(&target));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(visible_names(pane.read(cx)), [".hidden"]);
        assert_eq!(pane.read(cx).selected_paths(), [target]);
    });
}

#[gpui_kit::test]
fn failed_refresh_keeps_rows_but_rejects_stale_file_actions_and_recovers(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("drive");
    let offline = root.path().join("ejected");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("kept"), b"").unwrap();
    let pane = open(cx, &dir);
    std::fs::rename(&dir, &offline).unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.select_all(cx);
            pane.refresh(cx);
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let p = pane.read(cx);
        assert!(
            p.warning()
                .is_some_and(|s| s.contains("drive") && s.contains("F5"))
        );
        assert_eq!(visible_names(p), ["kept"]);
        assert!(p.is_showing_previous_folder());
        assert!(p.selected_paths().is_empty());
        assert!(p.active_target_path().is_none());
    });
    std::fs::rename(offline, &dir).unwrap();
    std::fs::write(dir.join("added"), b"").unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.refresh(cx)));
    cx.run_until_parked();
    cx.update(|cx| {
        let p = pane.read(cx);
        assert_eq!(visible_names(p), ["added", "kept"]);
        assert!(p.warning().is_none());
        assert_eq!(p.selected_paths(), [dir.join("kept")]);
    });
}

#[gpui_kit::test]
fn cold_load_publishes_one_provisional_batch_and_refresh_does_not(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for index in 0..800 {
        std::fs::write(dir.path().join(format!("row{index}")), []).unwrap();
    }
    let pane = cx.update(|cx| {
        cx.set_global(LiveRefresh(false));
        cx.new(|cx| Pane::new(dir.path().to_owned(), cx))
    });
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = seen.clone();
    let _observe = cx.update(|cx| {
        cx.observe(&pane, move |p, cx| {
            let p = p.read(cx);
            if p.is_provisional() {
                record.borrow_mut().push((p.is_loading(), p.rows().len()));
            }
        })
    });
    cx.run_until_parked();
    assert_eq!(*seen.borrow(), [(true, 256)]);
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            let expected = (0..800).map(|i| format!("row{i}")).collect::<Vec<_>>();
            assert_eq!(visible_names(pane), expected);
            pane.refresh(cx);
            assert_eq!(pane.rows().len(), 800);
        })
    });
    cx.run_until_parked();
    assert_eq!(*seen.borrow(), [(true, 256)]);
}

#[gpui_kit::test]
fn refresh_during_an_unfinished_reveal_preserves_later_selection(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join(".hidden");
    let other = dir.path().join("file");
    std::fs::write(&target, b"").unwrap();
    std::fs::write(&other, b"").unwrap();
    let pane = open(cx, dir.path());
    pane.update(cx, |p, cx| {
        p.reveal_path(target, cx);
        assert!(p.projection_pending());
        p.refresh(cx);
        p.click_row(0, false, false, cx);
        assert_eq!(p.selected_paths(), std::slice::from_ref(&other));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let p = pane.read(cx);
        assert_eq!(visible_names(p), [".hidden", "file"]);
        assert_eq!(p.selected_paths(), [other]);
    });
}
