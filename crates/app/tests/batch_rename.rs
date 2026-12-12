//! Drive the batch rename dialog and list through the real Workspace keymap.

use file_explorer::{
    Workspace,
    pane::{LoadState, Pane},
};
use gpui_kit::base::{Root, test_support::texts};
use gpui_kit::{
    AppContext as _, Entity, KeyUpEvent, Keystroke, TestAppContext, VisualTestContext, px, size,
};
use std::fs;
use std::path::Path;

fn open<'a>(
    cx: &'a mut TestAppContext,
    names: &[&str],
) -> (
    tempfile::TempDir,
    Entity<Workspace>,
    &'a mut VisualTestContext,
) {
    let (folder, workspace, cx) = open_before_listing(cx, names);
    cx.run_until_parked();
    (folder, workspace, cx)
}

fn open_before_listing<'a>(
    cx: &'a mut TestAppContext,
    names: &[&str],
) -> (
    tempfile::TempDir,
    Entity<Workspace>,
    &'a mut VisualTestContext,
) {
    let folder = tempfile::tempdir().unwrap();
    for &name in names {
        fs::write(folder.path().join(name), name).unwrap();
    }
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(file_explorer::pane::LiveRefresh(false));
    });
    let mut workspace = None;
    let window = cx.open_window(size(px(1100.), px(720.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(folder.path().to_owned(), window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    (folder, workspace.unwrap(), cx)
}

fn keys(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn type_text(cx: &mut VisualTestContext, value: &str) {
    cx.simulate_input(value);
    cx.run_until_parked();
}

fn painted(cx: &mut VisualTestContext, fragment: &str) -> bool {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        texts(window)
            .iter()
            .any(|text| text.visible() && text.text().contains(fragment))
    })
}

fn contents(folder: &Path) -> Vec<(String, String)> {
    let mut contents: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().into_string().unwrap(),
                fs::read_to_string(entry.path()).unwrap(),
            )
        })
        .collect();
    contents.sort_unstable();
    contents
}

fn assert_contents(folder: &Path, expected: &[(&str, &str)]) {
    assert_eq!(
        contents(folder),
        expected
            .iter()
            .map(|&(name, content)| (name.to_owned(), content.to_owned()))
            .collect::<Vec<_>>()
    );
}

fn selected(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| {
        workspace
            .read(cx)
            .active_pane(cx)
            .read(cx)
            .selected_paths()
            .iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect()
    })
}

#[gpui_kit::test]
fn f2_previews_applies_and_undoes_in_visible_order(cx: &mut TestAppContext) {
    let names = ["a.txt", "b.txt", "c.txt"];
    let (folder, workspace, cx) = open(cx, &names);
    keys(cx, "down shift-down shift-down f2");
    assert!(cx.debug_bounds("batch-rename-panel").is_some());
    type_text(cx, "photo-{n:2}");
    for name in ["photo-01.txt", "photo-02.txt", "photo-03.txt"] {
        assert!(painted(cx, name), "preview should paint {name}");
    }
    keys(cx, "enter");
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert_contents(
        folder.path(),
        &[
            ("photo-01.txt", "a.txt"),
            ("photo-02.txt", "b.txt"),
            ("photo-03.txt", "c.txt"),
        ],
    );
    assert_eq!(
        selected(&workspace, cx),
        ["photo-01.txt", "photo-02.txt", "photo-03.txt"]
    );
    for row in [
        "file-row-photo-01.txt",
        "file-row-photo-02.txt",
        "file-row-photo-03.txt",
    ] {
        assert!(cx.debug_bounds(row).is_some());
    }
    keys(cx, "ctrl-z");
    assert_contents(
        folder.path(),
        &[("a.txt", "a.txt"), ("b.txt", "b.txt"), ("c.txt", "c.txt")],
    );
    assert_eq!(selected(&workspace, cx), names);
}

#[gpui_kit::test]
fn regex_capture_groups_can_swap_names_via_tab_and_space(cx: &mut TestAppContext) {
    let (folder, _, cx) = open(cx, &["12.txt", "21.txt"]);
    keys(cx, "down shift-down f2 tab tab");
    type_text(cx, "^(.)(.)$");
    keys(cx, "tab");
    type_text(cx, "$2$1");
    keys(cx, "tab space");
    // The test keystroke helper only sends key-down. A checkbox activates on release.
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("space").unwrap(),
    });
    keys(cx, "shift-tab");
    assert!(painted(cx, "2 of 2 names will change"));
    keys(cx, "enter");
    assert_contents(folder.path(), &[("12.txt", "21.txt"), ("21.txt", "12.txt")]);
}

#[gpui_kit::test]
fn unselected_conflict_blocks_enter_and_escape_restores_list_focus(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a1.txt", "a2.txt", "z1.txt"]);
    let original = contents(folder.path());
    keys(cx, "down shift-down f2 tab tab");
    type_text(cx, "a");
    keys(cx, "tab");
    type_text(cx, "z");
    assert!(painted(cx, "Name taken by an unselected entry"));
    assert!(painted(cx, "Resolve 1 conflicting name to apply"));
    keys(cx, "enter");
    assert!(cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert_eq!(contents(folder.path()), original);
    cx.simulate_keystrokes("escape");
    assert!(cx.update(|window, cx| {
        let workspace = workspace.read(cx);
        !workspace.overlay_open() && workspace.active_pane(cx).read(cx).focus.is_focused(window)
    }));
    assert_eq!(contents(folder.path()), original);
}

#[gpui_kit::test]
fn undo_after_an_outside_rename_names_the_changed_entry(cx: &mut TestAppContext) {
    let (folder, _, cx) = open(cx, &["a", "b"]);
    keys(cx, "down shift-down f2");
    type_text(cx, "new-{n}");
    keys(cx, "enter");
    fs::rename(folder.path().join("new-2"), folder.path().join("moved")).unwrap();
    keys(cx, "ctrl-z");
    assert_contents(folder.path(), &[("moved", "b"), ("new-1", "a")]);
    assert!(painted(cx, "new-2"));
    assert!(painted(cx, "Undo batch rename"));
}

#[gpui_kit::test]
fn undo_ignores_a_deleted_unchanged_selection(cx: &mut TestAppContext) {
    let (folder, _, cx) = open(cx, &["a1.txt", "a2.txt", "b.txt"]);
    keys(cx, "down shift-down shift-down f2 tab tab");
    type_text(cx, "a");
    keys(cx, "tab");
    type_text(cx, "z");
    assert!(painted(cx, "2 of 3 names will change"));
    keys(cx, "enter");
    fs::remove_file(folder.path().join("b.txt")).unwrap();
    keys(cx, "ctrl-z");
    assert_contents(folder.path(), &[("a1.txt", "a1.txt"), ("a2.txt", "a2.txt")]);
}

#[gpui_kit::test]
fn replacing_a_listed_entry_on_open_blocks_apply(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a.txt", "b.txt"]);
    keys(cx, "down shift-down");
    cx.update(|window, cx| {
        window.dispatch_keystroke(Keystroke::parse("f2").unwrap(), cx);
        fs::rename(folder.path().join("a.txt"), folder.path().join("aside")).unwrap();
        fs::write(folder.path().join("a.txt"), "replacement").unwrap();
    });
    type_text(cx, "new-{n}");
    keys(cx, "enter");
    assert_contents(
        folder.path(),
        &[
            ("a.txt", "replacement"),
            ("aside", "a.txt"),
            ("b.txt", "b.txt"),
        ],
    );
    assert!(painted(cx, "Entry changed since it was listed"));
    assert!(cx.update(|_, cx| workspace.read(cx).overlay_open()));
}

// Selection is by name until the dialog opens, as everywhere in the pane: a
// refresh carries it to whatever now holds the name. The dialog binds the
// identities it is opened with (ADR 0007).
#[gpui_kit::test]
fn selection_follows_a_name_across_refresh_until_the_dialog_opens(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a.txt", "b.txt"]);
    keys(cx, "down shift-down");
    fs::rename(folder.path().join("a.txt"), folder.path().join("aside")).unwrap();
    fs::write(folder.path().join("a.txt"), "replacement").unwrap();
    keys(cx, "f5");
    assert_eq!(selected(&workspace, cx), ["a.txt", "b.txt"]);
    keys(cx, "f2");
    type_text(cx, "new-{n}");
    assert!(painted(cx, "2 of 2 names will change"));
    keys(cx, "enter");
    assert_contents(
        folder.path(),
        &[
            ("aside", "a.txt"),
            ("new-1.txt", "replacement"),
            ("new-2.txt", "b.txt"),
        ],
    );
}

fn select_before_metadata(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    while cx.update(|_, cx| pane.read(cx).entries().is_empty()) {
        assert!(cx.executor().tick(), "the first listing pass should finish");
    }
    cx.update(|window, cx| {
        assert!(
            pane.read(cx)
                .entries()
                .iter()
                .all(|entry| entry.identity.is_none())
        );
        pane.update(cx, |pane, cx| pane.select_all(cx));
        workspace
            .read(cx)
            .active_panel()
            .clone()
            .update(cx, |panel, cx| {
                panel.focus_list(window, cx);
            });
        window.draw(cx).clear(cx);
    });
}

#[gpui_kit::test]
fn f2_refuses_batch_rename_while_metadata_is_pending(cx: &mut TestAppContext) {
    let (_folder, workspace, cx) = open_before_listing(cx, &["a.txt", "b.txt"]);
    select_before_metadata(&workspace, cx);
    cx.update(|window, cx| window.dispatch_keystroke(Keystroke::parse("f2").unwrap(), cx));
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert!(painted(cx, "file details are still loading"));
}

#[gpui_kit::test]
fn f2_names_an_entry_whose_details_could_not_be_read(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open_before_listing(cx, &["a.txt", "b.txt"]);
    select_before_metadata(&workspace, cx);
    fs::remove_file(folder.path().join("a.txt")).unwrap();
    cx.run_until_parked();
    keys(cx, "f2");
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert!(painted(cx, "a.txt changed or couldn't be read"));
    assert!(painted(cx, "Refresh (F5) and try again"));
}

#[gpui_kit::test]
fn a_folder_replacing_a_listed_file_needs_a_refresh_before_batch_rename(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open_before_listing(cx, &["a.txt", "b.txt"]);
    select_before_metadata(&workspace, cx);
    fs::remove_file(folder.path().join("a.txt")).unwrap();
    fs::create_dir(folder.path().join("a.txt")).unwrap();
    cx.run_until_parked();
    keys(cx, "f2");
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert!(painted(cx, "a.txt changed or couldn't be read"));
    assert!(folder.path().join("a.txt").is_dir());
}

#[gpui_kit::test]
fn a_replacement_between_listing_passes_requires_a_new_batch_rename(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open_before_listing(cx, &["a.txt", "b.txt"]);
    select_before_metadata(&workspace, cx);
    fs::rename(folder.path().join("a.txt"), folder.path().join("aside")).unwrap();
    fs::write(folder.path().join("a.txt"), "replacement").unwrap();
    cx.update(|window, cx| window.dispatch_keystroke(Keystroke::parse("f2").unwrap(), cx));
    // The dialog must not open on an entry whose identity hasn't been read.
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    cx.run_until_parked();
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert_contents(
        folder.path(),
        &[
            ("a.txt", "replacement"),
            ("aside", "a.txt"),
            ("b.txt", "b.txt"),
        ],
    );

    keys(cx, "f2");
    type_text(cx, "new-{n}");
    assert!(painted(cx, "2 of 2 names will change"));
    keys(cx, "enter");
    assert_contents(
        folder.path(),
        &[
            ("aside", "a.txt"),
            ("new-1.txt", "replacement"),
            ("new-2.txt", "b.txt"),
        ],
    );
}

fn retry_initial_capture(cx: &mut TestAppContext, manual: bool) {
    let (folder, workspace, cx) = open(cx, &["a", "b"]);
    let holding = tempfile::tempdir().unwrap();
    let moved = holding.path().join("moved");
    keys(cx, "down shift-down");
    cx.update(|window, cx| {
        window.dispatch_keystroke(Keystroke::parse("f2").unwrap(), cx);
        fs::rename(folder.path(), &moved).unwrap();
    });
    type_text(cx, "new-{n}");
    assert!(painted(cx, "Cannot read folder"));
    fs::rename(&moved, folder.path()).unwrap();

    keys(cx, "enter");
    assert_contents(folder.path(), &[("a", "a"), ("b", "b")]);
    if manual {
        keys(cx, "shift-tab shift-tab enter");
    } else {
        cx.update(|_, cx| {
            let pane = workspace.read(cx).active_pane(cx);
            pane.update(cx, |pane, cx| pane.refresh(cx));
        });
        cx.run_until_parked();
    }
    assert!(painted(cx, "2 of 2 names will change"));
    if manual {
        keys(cx, "tab tab tab");
    }
    keys(cx, "enter");
    assert_contents(folder.path(), &[("new-1", "a"), ("new-2", "b")]);
}

#[gpui_kit::test]
fn recheck_retries_a_failed_initial_capture(cx: &mut TestAppContext) {
    retry_initial_capture(cx, true);
}

#[gpui_kit::test]
fn pane_reload_retries_a_failed_initial_capture(cx: &mut TestAppContext) {
    retry_initial_capture(cx, false);
}

#[gpui_kit::test]
fn tab_and_shift_tab_keep_cancel_focused_during_apply(cx: &mut TestAppContext) {
    let (folder, _workspace, cx) = open(cx, &["a", "b"]);
    keys(cx, "down shift-down f2");
    type_text(cx, "new-{n}");
    assert!(painted(cx, "2 of 2 names will change"));
    let template = cx.update(|window, cx| window.focused(cx).unwrap());
    cx.update(|window, cx| {
        window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
    });
    let cancel = cx.update(|window, cx| window.focused(cx).unwrap());
    assert_ne!(cancel, template);
    for key in ["tab", "shift-tab"] {
        cx.update(|window, cx| {
            window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
            assert!(cancel.is_focused(window), "{key} moved focus off Cancel");
        });
    }
    // A repeated Enter lands on the focused Cancel and must not cancel the run.
    cx.update(|window, cx| {
        window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
    });
    cx.run_until_parked();
    assert_contents(folder.path(), &[("new-1", "a"), ("new-2", "b")]);
}

#[gpui_kit::test]
fn enter_on_cancel_closes_without_renaming_while_apply_is_enabled(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a", "b"]);
    keys(cx, "down shift-down f2");
    type_text(cx, "new-{n}");
    assert!(painted(cx, "2 of 2 names will change"));
    // Backwards from the template: Apply, then Cancel.
    keys(cx, "shift-tab shift-tab");
    keys(cx, "enter");
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert_contents(folder.path(), &[("a", "a"), ("b", "b")]);
}

#[gpui_kit::test]
fn apply_revalidation_updates_the_preview_for_a_new_sibling(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a", "b"]);
    keys(cx, "down shift-down f2");
    type_text(cx, "new-{n}");
    assert!(painted(cx, "2 of 2 names will change"));
    fs::write(folder.path().join("new-2"), "outside").unwrap();
    keys(cx, "enter");
    assert!(painted(cx, "Name taken by an unselected entry"));
    assert!(cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert_contents(
        folder.path(),
        &[("a", "a"), ("b", "b"), ("new-2", "outside")],
    );
}

#[gpui_kit::test]
fn an_apply_error_clears_once_a_reload_resolves_it(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a", "b"]);
    keys(cx, "down shift-down f2");
    type_text(cx, "new-{n}");
    let sibling = folder.path().join("new-2");
    fs::write(&sibling, "outside").unwrap();
    keys(cx, "enter");
    assert!(painted(cx, "already exists"));

    // A reload of the unchanged folder keeps the explanation.
    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    cx.update(|_, cx| pane.update(cx, |pane, cx| pane.refresh(cx)));
    cx.run_until_parked();
    assert!(painted(cx, "already exists"));

    fs::remove_file(&sibling).unwrap();
    cx.update(|_, cx| pane.update(cx, |pane, cx| pane.refresh(cx)));
    cx.run_until_parked();
    assert!(painted(cx, "2 of 2 names will change"));
    assert!(!painted(cx, "already exists"));
}

#[gpui_kit::test]
fn a_held_enter_cannot_close_the_dialog_over_a_failed_apply(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a", "b"]);
    keys(cx, "down shift-down f2");
    type_text(cx, "new-{n}");
    fs::write(folder.path().join("new-2"), "outside").unwrap();
    keys(cx, "enter");
    assert!(painted(cx, "already exists"));

    // Key repeats of the Enter that started the run land on Cancel.
    keys(cx, "enter");
    assert!(cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert!(painted(cx, "already exists"));

    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    keys(cx, "enter");
    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
}

#[cfg(unix)]
#[gpui_kit::test]
fn an_apply_error_stays_when_the_folder_could_not_be_observed(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    let (folder, workspace, cx) = open(cx, &["a", "b"]);
    keys(cx, "down shift-down f2");
    type_text(cx, "new-{n}");
    assert!(painted(cx, "2 of 2 names will change"));
    // Search permission alone fails both the rename and the observation after it.
    let permissions = |mode| fs::Permissions::from_mode(mode);
    fs::set_permissions(folder.path(), permissions(0o100)).unwrap();
    if fs::read_dir(folder.path()).is_ok() {
        fs::set_permissions(folder.path(), permissions(0o755)).unwrap();
        eprintln!("skipped: permissions do not restrict this user");
        return;
    }
    keys(cx, "enter");
    fs::set_permissions(folder.path(), permissions(0o755)).unwrap();
    assert!(painted(cx, "failed."));

    // The reload shows the folder the preview was built from, so the error stays.
    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    cx.update(|_, cx| pane.update(cx, |pane, cx| pane.refresh(cx)));
    cx.run_until_parked();
    assert!(painted(cx, "failed."));
    assert_contents(folder.path(), &[("a", "a"), ("b", "b")]);
}

#[gpui_kit::test]
fn a_deleted_sibling_clears_the_conflict_after_recheck_and_pane_reload(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a", "b", "new-2"]);
    keys(cx, "down shift-down f2");
    type_text(cx, "new-{n}");
    assert!(painted(cx, "Resolve 1 conflicting name to apply"));

    let sibling = folder.path().join("new-2");
    fs::remove_file(&sibling).unwrap();
    keys(cx, "shift-tab shift-tab enter");
    assert!(painted(cx, "2 of 2 names will change"));

    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    fs::write(&sibling, "outside").unwrap();
    cx.update(|_, cx| pane.update(cx, |pane, cx| pane.refresh(cx)));
    cx.run_until_parked();
    assert!(painted(cx, "Resolve 1 conflicting name to apply"));

    fs::remove_file(&sibling).unwrap();
    cx.update(|_, cx| pane.update(cx, |pane, cx| pane.refresh(cx)));
    cx.run_until_parked();
    assert!(painted(cx, "2 of 2 names will change"));
    keys(cx, "tab tab enter");
    assert_contents(folder.path(), &[("new-1", "a"), ("new-2", "b")]);
}

#[gpui_kit::test]
fn a_failed_recheck_blocks_apply_until_validation_succeeds(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a", "b"]);
    keys(cx, "down shift-down f2");
    type_text(cx, "new-{n}");
    keys(cx, "shift-tab shift-tab shift-tab enter");
    assert!(painted(cx, "2 of 2 names will change"));
    keys(cx, "tab tab tab");

    let holding = tempfile::tempdir().unwrap();
    let moved = holding.path().join("moved");
    fs::rename(folder.path(), &moved).unwrap();
    keys(cx, "shift-tab shift-tab shift-tab enter");
    assert!(painted(cx, "Cannot read folder"));

    fs::rename(&moved, folder.path()).unwrap();
    keys(cx, "tab tab enter");
    assert!(cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert_contents(folder.path(), &[("a", "a"), ("b", "b")]);

    keys(cx, "ctrl-a");
    type_text(cx, "later-{n}");
    assert!(painted(cx, "Cannot read folder"));
    keys(cx, "enter");
    assert_contents(folder.path(), &[("a", "a"), ("b", "b")]);
    keys(cx, "shift-tab shift-tab enter");
    assert!(painted(cx, "2 of 2 names will change"));
    keys(cx, "tab tab enter");
    assert_contents(folder.path(), &[("later-1", "a"), ("later-2", "b")]);
}

fn start_undo_reload(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<Pane> {
    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    cx.update(|window, cx| window.dispatch_keystroke(Keystroke::parse("ctrl-z").unwrap(), cx));
    while !cx.update(|_, cx| matches!(pane.read(cx).load_state(), LoadState::Loading { .. })) {
        assert!(cx.executor().tick(), "undo should start a pane reload");
    }
    pane
}

fn rename_first_two(cx: &mut VisualTestContext) {
    keys(cx, "down shift-down f2");
    type_text(cx, "new-{n}");
    keys(cx, "enter");
}

#[gpui_kit::test]
fn undo_reload_keeps_a_selection_made_after_the_reload_started(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a", "b", "z-keep"]);
    rename_first_two(cx);
    assert_eq!(selected(&workspace, cx), ["new-1", "new-2"]);

    start_undo_reload(&workspace, cx);
    assert_contents(
        folder.path(),
        &[("a", "a"), ("b", "b"), ("z-keep", "z-keep")],
    );
    keys(cx, "end");
    assert_eq!(selected(&workspace, cx), ["z-keep"]);
}

#[gpui_kit::test]
fn undo_reload_preserves_an_immediate_same_folder_reveal(cx: &mut TestAppContext) {
    let (folder, workspace, cx) = open(cx, &["a", "b", "z-keep"]);
    rename_first_two(cx);
    assert_eq!(selected(&workspace, cx), ["new-1", "new-2"]);

    let pane = start_undo_reload(&workspace, cx);
    cx.update(|_, cx| {
        pane.update(cx, |pane, cx| {
            assert!(pane.entries().iter().any(|entry| entry.name == "z-keep"));
            pane.reveal_path(folder.path().join("z-keep"), cx);
        });
    });
    assert_eq!(selected(&workspace, cx), ["z-keep"]);
    cx.run_until_parked();
    assert_eq!(selected(&workspace, cx), ["z-keep"]);
    assert_contents(
        folder.path(),
        &[("a", "a"), ("b", "b"), ("z-keep", "z-keep")],
    );
}

#[gpui_kit::test]
fn undo_reload_maps_the_selection_after_a_no_op_row_click(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent};

    let (folder, workspace, cx) = open(cx, &["a", "b"]);
    rename_first_two(cx);
    keys(cx, "home");
    assert_eq!(selected(&workspace, cx), ["new-1"]);
    let position = cx.debug_bounds("file-row-new-1").unwrap().center();

    start_undo_reload(&workspace, cx);
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.run_until_parked();
    assert_eq!(selected(&workspace, cx), ["a"]);
    assert_contents(folder.path(), &[("a", "a"), ("b", "b")]);
}

#[gpui_kit::test]
fn palette_opens_batch_rename_and_case_and_counter_are_keyboard_reachable(cx: &mut TestAppContext) {
    let (folder, _, cx) = open(cx, &["alpha.txt", "beta.txt"]);
    keys(cx, "down shift-down ctrl-shift-p");
    type_text(cx, "batch rename");
    keys(cx, "enter");
    assert!(cx.debug_bounds("batch-rename-panel").is_some());
    type_text(cx, "{name}-{n}");
    keys(cx, "tab tab tab tab tab tab space down down enter");
    assert!(painted(cx, "ALPHA-1.txt"));
    keys(cx, "tab ctrl-a");
    type_text(cx, "7");
    assert!(painted(cx, "ALPHA-7.txt"));
    keys(cx, "enter");
    assert_contents(
        folder.path(),
        &[("ALPHA-7.txt", "alpha.txt"), ("BETA-8.txt", "beta.txt")],
    );
}

#[gpui_kit::test]
fn undo_in_a_second_window_restores_the_latest_batch(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt"] {
        fs::write(dir.path().join(name), name).unwrap();
    }
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(file_explorer::pane::LiveRefresh(false));
    });
    let make_window = |cx: &mut TestAppContext| {
        let handle = cx.open_window(size(px(1100.), px(720.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(dir.path().to_owned(), window, cx));
            Root::new(view, window, cx)
        });
        VisualTestContext::from_window(handle.into(), cx)
    };
    let mut first = make_window(cx);
    let mut second = make_window(cx);
    first.update(|window, _| window.activate_window());
    first.run_until_parked();
    keys(&mut first, "ctrl-a f2");
    type_text(&mut first, "photo-{n}");
    keys(&mut first, "enter");
    assert_contents(
        dir.path(),
        &[("photo-1.txt", "a.txt"), ("photo-2.txt", "b.txt")],
    );
    assert!(first.debug_bounds("file-ops-undo").is_some());
    let dismiss = first.debug_bounds("file-ops-dismiss").unwrap();
    first.simulate_click(dismiss.center(), gpui_kit::Modifiers::none());
    first.run_until_parked();
    assert!(first.debug_bounds("file-ops-bar").is_none());
    second.update(|window, _| window.activate_window());
    assert!(second.debug_bounds("file-row-photo-1.txt").is_some());
    keys(&mut second, "ctrl-z");
    assert_contents(dir.path(), &[("a.txt", "a.txt"), ("b.txt", "b.txt")]);
}
