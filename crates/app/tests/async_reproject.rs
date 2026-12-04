//! Projection behavior on a real folder, with GPUI's deterministic task scheduler.

use file_explorer::pane::{LiveRefresh, Pane, ReprojectThreshold};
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
        cx.set_global(ReprojectThreshold(1));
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
        cx.set_global(ReprojectThreshold(1));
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
        cx.set_global(ReprojectThreshold(1));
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
fn hidden_toggle_projects_in_background_at_the_threshold(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".hidden"), b"").unwrap();
    std::fs::create_dir(dir.path().join("visible")).unwrap();
    let pane = open(cx, dir.path());

    cx.update(|cx| {
        cx.set_global(ReprojectThreshold(2));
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
        cx.set_global(ReprojectThreshold(3));
        pane.update(cx, |pane, cx| {
            pane.toggle_hidden(cx);
            assert_eq!(visible_names(pane), ["visible"]);
            assert_eq!(pane.counts().visible_files, 0);
        });
    });
}
