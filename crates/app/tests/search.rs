//! Recursive folder search, driven through real keystrokes in a headless window.

use file_explorer::Workspace;
use file_explorer::pane::Pane;
use gpui_kit::base::Root;
use gpui_kit::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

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

/// A temp tree of empty-ish files at the given relative paths.
fn tree(files: &[&str]) -> (TempDir, PathBuf) {
    let dir = tempfile::Builder::new()
        .prefix("search")
        .tempdir()
        .expect("temp dir");
    let root = dir.path().canonicalize().expect("canonical temp dir");
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().expect("file has a parent")).expect("create folders");
        fs::write(&path, "x").expect("write file");
    }
    (dir, root)
}

fn pane(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<Pane> {
    cx.update(|_, cx| workspace.read(cx).active_pane(cx))
}

fn results(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    cx.update(|_, cx| workspace.read(cx).search_results(cx))
        .expect("search is open")
}

fn list_focused(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    let pane = pane(workspace, cx);
    cx.update(|window, cx| pane.read(cx).focus.is_focused(window))
}

fn open_search(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("ctrl-shift-f");
    cx.run_until_parked();
}

/// Types `query`, then Enter on the hit at `down` presses below the top.
fn reveal(query: &str, down: usize, cx: &mut VisualTestContext) {
    cx.simulate_input(query);
    cx.run_until_parked();
    for _ in 0..down {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

#[gpui_kit::test]
fn search_finds_nested_entries_below_the_current_folder_and_typing_refines(
    cx: &mut TestAppContext,
) {
    let (_dir, root) = tree(&["outside.txt", "src/main.rs", "src/deep/nested/main.rs"]);
    let (workspace, cx) = open(cx, &root.join("src"));

    open_search(cx);
    assert!(cx.update(|_, cx| workspace.read(cx).overlay_open()));
    let mut all = results(&workspace, cx);
    all.sort();
    let src = root.join("src");
    assert_eq!(
        all,
        [
            src.join("deep"),
            src.join("deep/nested"),
            src.join("deep/nested/main.rs"),
            src.join("main.rs"),
        ],
        "everything below the folder, nothing beside it"
    );

    cx.simulate_input("main");
    cx.run_until_parked();
    assert_eq!(
        results(&workspace, cx),
        [src.join("deep/nested/main.rs"), src.join("main.rs")],
        "equal prefix matches order by relative path"
    );

    cx.simulate_input(".rs");
    cx.run_until_parked();
    assert_eq!(
        results(&workspace, cx),
        [src.join("main.rs"), src.join("deep/nested/main.rs")],
        "exact name matches, shallower first"
    );
    cx.simulate_input("x");
    cx.run_until_parked();
    assert!(results(&workspace, cx).is_empty());
}

#[gpui_kit::test]
fn enter_reveals_a_nested_file_selected_in_its_folder(cx: &mut TestAppContext) {
    let (_dir, root) = tree(&["a/b/target.txt", "a/b/other.txt", "top.txt"]);
    let (workspace, cx) = open(cx, &root);
    let pane = pane(&workspace, cx);
    // A filter in the starting folder must not hide anything after the reveal.
    pane.update(cx, |pane, cx| pane.set_filter("top", cx));

    open_search(cx);
    reveal("target", 0, cx);

    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert!(list_focused(&workspace, cx));
    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.dir(), root.join("a/b"));
        assert_eq!(pane.filter(), "");
        assert!(!pane.show_hidden());
        assert_eq!(pane.selected_paths(), [root.join("a/b/target.txt")]);
        assert_eq!(pane.active_target_path(), Some(root.join("a/b/target.txt")));
    });
}

#[gpui_kit::test]
fn reveal_in_the_current_folder_clears_the_filter_and_selects(cx: &mut TestAppContext) {
    let (_dir, root) = tree(&["alpha.txt", "beta.txt"]);
    let (workspace, cx) = open(cx, &root);
    let pane = pane(&workspace, cx);
    // Typing in the list starts the filter through the panel's filter input.
    cx.simulate_input("alp");
    cx.run_until_parked();
    pane.read_with(cx, |pane, _| assert_eq!(pane.filter(), "alp"));

    open_search(cx);
    reveal("beta", 0, cx);

    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.dir(), root);
        assert_eq!(pane.filter(), "");
        assert_eq!(pane.selected_paths(), [root.join("beta.txt")]);
    });
    // The filter input was emptied too: typing starts a fresh filter.
    cx.simulate_input("b");
    cx.run_until_parked();
    pane.read_with(cx, |pane, _| assert_eq!(pane.filter(), "b"));
}

#[gpui_kit::test]
fn hidden_entries_need_the_toggle_and_reveal_shows_hidden_files(cx: &mut TestAppContext) {
    let (_dir, root) = tree(&["nested/.secret.txt", "nested/plain.txt"]);
    let (workspace, cx) = open(cx, &root);
    let pane = pane(&workspace, cx);

    open_search(cx);
    cx.simulate_input("secret");
    cx.run_until_parked();
    assert!(results(&workspace, cx).is_empty());

    cx.simulate_keystrokes("alt-h");
    cx.run_until_parked();
    assert_eq!(results(&workspace, cx), [root.join("nested/.secret.txt")]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.dir(), root.join("nested"));
        assert!(pane.show_hidden());
        assert_eq!(pane.selected_paths(), [root.join("nested/.secret.txt")]);
    });
}

#[gpui_kit::test]
fn reveal_inside_a_hidden_folder_keeps_hidden_files_off(cx: &mut TestAppContext) {
    let (_dir, root) = tree(&[".config/app/settings.txt", ".config/app/.state"]);
    let (workspace, cx) = open(cx, &root);
    let pane = pane(&workspace, cx);

    open_search(cx);
    cx.simulate_keystrokes("alt-h");
    reveal("settings", 0, cx);

    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.dir(), root.join(".config/app"));
        assert!(!pane.show_hidden());
        assert_eq!(
            pane.selected_paths(),
            [root.join(".config/app/settings.txt")]
        );
    });
}

#[gpui_kit::test]
fn escape_closes_the_search_and_returns_focus_to_the_list(cx: &mut TestAppContext) {
    let (_dir, root) = tree(&["one/two.txt"]);
    let (workspace, cx) = open(cx, &root);

    open_search(cx);
    cx.simulate_input("two");
    cx.run_until_parked();
    assert!(!list_focused(&workspace, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    assert!(!cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert!(list_focused(&workspace, cx));
    assert_eq!(
        pane(&workspace, cx).read_with(cx, |pane, _| pane.dir().to_path_buf()),
        root
    );
}

#[gpui_kit::test]
fn the_ignored_toggle_searches_build_and_dependency_folders(cx: &mut TestAppContext) {
    let (_dir, root) = tree(&[
        "src/lib.rs",
        "target/debug/lib.rlib",
        "node_modules/pkg/lib.js",
    ]);
    let (workspace, cx) = open(cx, &root);

    open_search(cx);
    cx.simulate_input("lib");
    cx.run_until_parked();
    assert_eq!(results(&workspace, cx), [root.join("src/lib.rs")]);

    cx.simulate_keystrokes("alt-i");
    cx.run_until_parked();
    let mut found = results(&workspace, cx);
    found.sort();
    assert_eq!(
        found,
        [
            root.join("node_modules/pkg/lib.js"),
            root.join("src/lib.rs"),
            root.join("target/debug/lib.rlib"),
        ]
    );

    // Turning it off restarts the walk without the earlier results.
    cx.simulate_keystrokes("alt-i");
    cx.run_until_parked();
    assert_eq!(results(&workspace, cx), [root.join("src/lib.rs")]);

    // Clicking the chip toggles it too, and focus stays in the search.
    let chip = cx.debug_bounds("search-ignored").expect("Ignored chip");
    cx.simulate_click(chip.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(cx.update(|_, cx| workspace.read(cx).overlay_open()));
    assert_eq!(results(&workspace, cx).len(), 3);
    cx.simulate_input(".rlib");
    cx.run_until_parked();
    assert_eq!(
        results(&workspace, cx),
        [root.join("target/debug/lib.rlib")]
    );
}

#[cfg(unix)]
#[gpui_kit::test]
fn reveal_selects_the_exact_non_utf8_name_not_its_look_alike(cx: &mut TestAppContext) {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;

    let invalid = OsString::from_vec(b"bad\xff.txt".to_vec());
    let replacement = OsString::from("bad\u{FFFD}.txt");
    let (_dir, root) = tree(&[]);
    let nested = root.join("nested");
    fs::create_dir(&nested).expect("create folder");
    fs::write(nested.join(&invalid), "invalid").expect("write invalid-UTF-8 file");
    fs::write(nested.join(&replacement), "replacement").expect("write U+FFFD file");
    let (workspace, cx) = open(cx, &root);
    let pane = pane(&workspace, cx);

    open_search(cx);
    cx.simulate_input("bad");
    cx.run_until_parked();
    let hits = results(&workspace, cx);
    assert_eq!(hits.len(), 2, "both look-alikes are found");
    let target = nested.join(&invalid);
    let position = hits
        .iter()
        .position(|hit| *hit == target)
        .expect("the invalid-UTF-8 file is a hit");
    reveal("", position, cx);

    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.dir(), nested);
        assert_eq!(pane.selected_paths(), std::slice::from_ref(&target));
        assert_eq!(pane.active_target_path(), Some(target.clone()));
    });
}

#[gpui_kit::test]
fn search_switches_scope_and_opens_index_management_from_empty_results(cx: &mut TestAppContext) {
    let (_temp, root) = tree(&["one/needle.txt", "one/other.txt", "two/needle.md"]);
    cx.update(|cx| file_explorer::search::install_index(&root.join("cache"), cx));
    let (workspace, cx) = open(cx, &root.join("one"));
    cx.simulate_keystrokes("ctrl-alt-f ctrl-alt-i");
    cx.run_until_parked();
    assert!(cx.debug_bounds("choice-sheet").is_some());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_input("needle");
    cx.run_until_parked();
    let expected = root.join("one/needle.txt");
    file_explorer_fs::index::Index::new(&root.join("cache"))
        .rebuild(&root.join("two"), Default::default(), |_| {})
        .unwrap();
    for key in ["ctrl-shift-f", "ctrl-alt-f"] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        let mut found = results(&workspace, cx);
        found.sort();
        if key == "ctrl-shift-f" {
            assert_eq!(found, std::slice::from_ref(&expected));
        } else {
            assert_eq!(found, [expected.clone(), root.join("two/needle.md")]);
        }
    }
    cx.simulate_keystrokes("ctrl-alt-f");
    cx.run_until_parked();
    assert!(list_focused(&workspace, cx));
}

#[gpui_kit::test]
fn indexed_search_refreshes_explicitly_and_reveals_across_roots(cx: &mut TestAppContext) {
    let (_temp, root) = tree(&["one/needle.txt", "two/other.txt", "one/.secret-needle"]);
    let cache = root.join("cache");
    cx.update(|cx| file_explorer::search::install_index(&cache, cx));
    let (workspace, cx) = open(cx, &root.join("one"));
    cx.simulate_keystrokes("ctrl-alt-f alt-r");
    cx.run_until_parked();
    cx.simulate_input("needle");
    cx.run_until_parked();
    assert_eq!(results(&workspace, cx), [root.join("one/needle.txt")]);
    cx.simulate_keystrokes("alt-h");
    cx.run_until_parked();
    assert_eq!(results(&workspace, cx).len(), 2);
    cx.simulate_keystrokes("escape");
    let other = root.join("two");
    cx.update(|window, cx| {
        let panel = workspace.read(cx).active_panel().clone();
        panel.update(cx, |p, cx| p.navigate(other, window, cx));
    });
    cx.run_until_parked();
    fs::write(root.join("two/needle.md"), "new").unwrap();
    cx.simulate_keystrokes("ctrl-alt-f");
    cx.simulate_input("needle");
    cx.run_until_parked();
    assert_eq!(results(&workspace, cx), [root.join("one/needle.txt")]);
    cx.simulate_keystrokes("alt-r");
    cx.run_until_parked();
    let mut found = results(&workspace, cx);
    found.sort();
    assert_eq!(
        found,
        [root.join("one/needle.txt"), root.join("two/needle.md")]
    );
    cx.simulate_input(".txt");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let pane = pane(&workspace, cx);
    cx.update(|_, cx| {
        assert_eq!(
            pane.read(cx).active_target_path(),
            Some(root.join("one/needle.txt"))
        )
    });
}

#[gpui_kit::test]
fn the_index_manager_can_forget_a_damaged_snapshot(cx: &mut TestAppContext) {
    let (_temp, root) = tree(&["one/needle.txt"]);
    let cache = root.join("cache");
    let index = file_explorer_fs::index::Index::new(&cache);
    let home = root.join("one");
    index.rebuild(&home, Default::default(), |_| {}).unwrap();
    let file = std::fs::read_dir(cache.join("indexes"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(&file, b"broken").unwrap();
    cx.update(|cx| file_explorer::search::install_index(&cache, cx));
    let (_, cx) = open(cx, &home);
    cx.simulate_keystrokes("ctrl-alt-i");
    cx.run_until_parked();
    assert!(cx.debug_bounds("choice-sheet").is_some());
    let row = cx
        .debug_bounds("choice-Forget unavailable index")
        .expect("damaged index");
    cx.simulate_click(row.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(!file.exists());
    assert_eq!(
        index
            .query("", Default::default(), Default::default())
            .unwrap()
            .failed,
        0
    );
}
