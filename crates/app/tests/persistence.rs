#[path = "common/archive_fixture.rs"]
#[allow(dead_code)]
mod archive_fixture;

use file_explorer::Workspace;
use file_explorer::pane::LiveRefresh;
use file_explorer::persistence::{AppLocations, SESSION_SAVE_DELAY, StartupState};
use file_explorer_core::state::{
    Bookmark, ColumnWidths, PanelSnapshot, SavedViewMode, SessionSnapshot, TabSnapshot,
};
use file_explorer_core::{GridDensity, ViewMode};
use file_explorer_fs::state_store::{
    Locations, load_bookmarks, load_session, save_bookmarks, save_session,
};
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use std::fs;
use std::path::{Path, PathBuf};

fn setup(cx: &mut TestAppContext, root: &Path) -> Locations {
    let locations = Locations::new(root.join("config"), root.join("state"));
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
        cx.set_global(AppLocations(locations.clone()));
    });
    locations
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    home: &Path,
    cli: Option<PathBuf>,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let startup = cx.update(|cx| StartupState::load(home.to_path_buf(), cli, cx));
    let startup = cx.foreground_executor().block_test(startup);
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::with_startup(startup, window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1000.), px(900.)));
    cx.run_until_parked();
    (workspace, cx)
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let center = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(center, Modifiers::none());
    cx.run_until_parked();
}

fn dir(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> PathBuf {
    cx.update(|_, cx| {
        workspace
            .read(cx)
            .active_pane(cx)
            .read(cx)
            .dir()
            .to_path_buf()
    })
}

fn bookmark(path: &Path) -> Bookmark {
    Bookmark {
        path: path.to_path_buf(),
        label: path.file_name().unwrap().to_string_lossy().into_owned(),
    }
}

fn folder(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir(&path).unwrap();
    path
}

#[gpui_kit::test]
fn keyboard_bookmarks_survive_a_new_workspace_and_can_be_unpinned(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let locations = setup(cx, root.path());
    let home = folder(root.path(), "home");
    let (_, window) = open(cx, &home, None);

    press(window, "ctrl-b");
    assert!(window.debug_bounds("bookmark-open-0").is_some());
    assert_eq!(load_bookmarks(&locations).value, [bookmark(&home)]);

    let (_, window) = open(cx, &home, None);
    assert!(window.debug_bounds("bookmark-open-0").is_some());
    click(window, "bookmarks-toggle");
    assert!(window.debug_bounds("bookmark-open-0").is_none());
    click(window, "bookmarks-toggle");
    assert!(window.debug_bounds("bookmark-open-0").is_some());

    press(window, "ctrl-b");
    assert!(window.debug_bounds("bookmark-open-0").is_none());
    assert!(load_bookmarks(&locations).value.is_empty());
}

#[gpui_kit::test]
fn unavailable_bookmarks_keep_their_order_and_can_be_moved_or_removed(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let locations = setup(cx, root.path());
    let missing = bookmark(&root.path().join("missing"));
    let present = bookmark(&folder(root.path(), "present"));
    save_bookmarks(&locations, &[missing.clone(), present.clone()]).unwrap();
    let (workspace, window) = open(cx, root.path(), None);

    click(window, "bookmark-unavailable-0");
    assert_eq!(dir(&workspace, window), root.path());
    assert!(window.debug_bounds("persistence-warning").is_some());
    assert_eq!(
        load_bookmarks(&locations).value,
        [missing.clone(), present.clone()]
    );

    click(window, "bookmark-down-0");
    assert_eq!(
        load_bookmarks(&locations).value,
        [present.clone(), missing.clone()]
    );
    click(window, "bookmark-open-0");
    assert_eq!(dir(&workspace, window), present.path);

    click(window, "bookmark-remove-0");
    assert_eq!(
        load_bookmarks(&locations).value,
        std::slice::from_ref(&missing)
    );
    assert!(window.debug_bounds("bookmark-unavailable-0").is_some());

    fs::create_dir(&missing.path).unwrap();
    click(window, "bookmarks-toggle");
    click(window, "bookmarks-toggle");
    click(window, "bookmark-open-0");
    assert_eq!(dir(&workspace, window), missing.path);
}

fn panel(dirs: &[&Path], active_tab: usize) -> PanelSnapshot {
    PanelSnapshot {
        tabs: dirs
            .iter()
            .map(|dir| TabSnapshot {
                first_visible: 0,
                mount: None,
                locked: false,
                dir: dir.to_path_buf(),
            })
            .collect(),
        active_tab,
        view_mode: SavedViewMode::Details,
    }
}

#[gpui_kit::test]
fn restore_lists_only_the_focused_tab_and_applies_the_cli_path(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let locations = setup(cx, root.path());
    let home = folder(root.path(), "home");
    let left = folder(root.path(), "left");
    let left_selected = folder(root.path(), "left-selected");
    let right = folder(root.path(), "right");
    let cli = folder(root.path(), "cli");
    let saved = SessionSnapshot {
        layout: file_explorer_core::layout::PanelLayout::columns(2),
        panels: vec![
            panel(&[&left, &left_selected], 1),
            panel(&[&right.join("gone/nested"), &home], 1),
        ],
        active_panel: 1,
        sidebar_collapsed: true,
        inspector_open: true,
        column_widths: ColumnWidths::default(),
        folder_sizes: false,
        pinned_menu_actions: Default::default(),
    };
    save_session(&locations, &saved).unwrap();
    let (workspace, window) = open(cx, &home, Some(cli.clone()));
    assert_eq!(dir(&workspace, window), cli);
    assert!(window.debug_bounds("inspector-dock").is_some());
    assert!(window.debug_bounds("bookmarks-toggle").is_none());
    assert_eq!(load_session(&locations).value.as_ref(), Some(&saved));

    // With watching disabled, an eagerly loaded tab would have cached the empty folder.
    for path in [&left, &left_selected, &right] {
        fs::write(path.join("created-before-activation"), "").unwrap();
    }
    let assert_tab_loaded = |window: &mut VisualTestContext, expected: &Path| {
        window.update(|_, cx| {
            let pane = workspace.read(cx).active_pane(cx);
            let pane = pane.read(cx);
            assert_eq!(pane.dir(), expected);
            assert_eq!(pane.entries()[0].name, "created-before-activation");
            assert!(pane.selection().is_empty());
        });
    };
    press(window, "ctrl-tab");
    assert_tab_loaded(window, &right);
    press(window, "tab");
    assert_tab_loaded(window, &left_selected);
    press(window, "ctrl-tab");
    assert_tab_loaded(window, &left);
    click(window, "sidebar-toggle");
    press(window, "ctrl-i");
    let executor = window.update(|_, cx| cx.background_executor().clone());
    executor.advance_clock(SESSION_SAVE_DELAY);
    window.run_until_parked();

    assert_eq!(
        load_session(&locations).value,
        Some(SessionSnapshot {
            layout: file_explorer_core::layout::PanelLayout::columns(2),
            panels: vec![
                panel(&[&left, &left_selected], 0),
                panel(&[&right, &cli], 0)
            ],
            active_panel: 0,
            sidebar_collapsed: false,
            inspector_open: false,
            ..saved
        })
    );
}

#[gpui_kit::test]
fn grid_view_and_density_survive_a_session_round_trip(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let locations = setup(cx, root.path());
    let home = folder(root.path(), "home");
    let view_mode = |workspace: &Entity<Workspace>, window: &mut VisualTestContext| {
        window.update(|_, cx| workspace.read(cx).active_panel().read(cx).view_mode())
    };

    let (workspace, window) = open(cx, &home, None);
    press(window, "ctrl-2 ctrl-=");
    let zoomed = view_mode(&workspace, window);
    let ViewMode::Grid(density) = zoomed else {
        panic!("expected the grid view, got {zoomed:?}");
    };
    assert_ne!(density, GridDensity::default());
    let executor = window.update(|_, cx| cx.background_executor().clone());
    executor.advance_clock(SESSION_SAVE_DELAY);
    window.run_until_parked();
    let saved = load_session(&locations).value.expect("saved session");
    assert_eq!(
        saved.panels[0].view_mode,
        SavedViewMode::Grid {
            tile_px: density.tile_px()
        }
    );

    let (workspace, window) = open(cx, &home, None);
    assert_eq!(view_mode(&workspace, window), zoomed);
}

#[gpui_kit::test]
fn quit_flushes_a_tab_lock_before_the_debounce_expires(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let locations = setup(cx, dir.path());
    let home = folder(dir.path(), "home");
    let snapshot = single_tab(&home);
    save_session(&locations, &snapshot).unwrap();
    let (ws, window) = open(cx, &home, None);
    press(window, "ctrl-shift-l");
    window.update(|_, cx| assert!(ws.read(cx).active_pane(cx).read(cx).is_locked()));
    assert_eq!(load_session(&locations).value, Some(snapshot));
    cx.quit();
    let saved = load_session(&locations).value.unwrap();
    assert!(saved.panels[0].tabs[0].locked);
}

#[gpui_kit::test]
fn latest_session_is_saved_on_quit_without_waiting_for_the_debounce(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let locations = setup(cx, root.path());
    let home = folder(root.path(), "home");
    let (_, window) = open(cx, &home, None);
    press(window, "ctrl-t ctrl-\\ ctrl-i");
    assert!(load_session(&locations).value.is_none());
    window.update(|window, _| window.remove_window());
    cx.quit();

    assert_eq!(
        load_session(&locations).value,
        Some(SessionSnapshot {
            layout: file_explorer_core::layout::PanelLayout::columns(2),
            panels: vec![panel(&[&home, &home], 1), panel(&[&home], 0)],
            active_panel: 1,
            sidebar_collapsed: false,
            inspector_open: true,
            column_widths: ColumnWidths::default(),
            folder_sizes: false,
            pinned_menu_actions: Default::default(),
        })
    );
}

#[gpui_kit::test]
fn details_preferences_are_saved_and_restored_together(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let locations = setup(cx, root.path());
    let home = folder(root.path(), "home");
    let alpha = folder(&home, "alpha");
    fs::write(alpha.join("child"), b"abc").unwrap();
    let (workspace, window) = open(cx, &home, None);
    let widths = ColumnWidths::new(280, 100, 58);
    window.update(|_, cx| {
        workspace.update(cx, |workspace, cx| workspace.set_column_widths(widths, cx));
    });
    press(window, "ctrl-shift-s down menu r e n alt-p escape escape");
    press(window, "menu");
    window.simulate_input("copy path");
    press(window, "alt-p escape escape");
    assert!(load_session(&locations).value.is_none());
    let executor = window.update(|_, cx| cx.background_executor().clone());
    executor.advance_clock(SESSION_SAVE_DELAY);
    window.run_until_parked();

    let saved = load_session(&locations).value.expect("saved session");
    assert_eq!(saved.column_widths, widths);
    assert!(saved.folder_sizes);
    assert_eq!(saved.pinned_menu_actions.ids(), ["rename", "copy-path"]);

    let (workspace, window) = open(cx, &home, None);
    workspace.read_with(window, |workspace, cx| {
        assert_eq!(workspace.column_widths(cx), widths);
        assert!(workspace.show_folder_sizes());
        assert_eq!(workspace.pinned_actions(cx), &saved.pinned_menu_actions);
    });
    assert_eq!(
        window.debug_bounds("col-size").unwrap().size.width,
        px(58.0)
    );
    assert!(window.debug_bounds("size-cell-alpha=3 B").is_some());
}

#[gpui_kit::test]
fn corrupt_bookmarks_warn_and_are_preserved_on_first_save(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let locations = setup(cx, root.path());
    let config = folder(root.path(), "config");
    let store = config.join("bookmarks.json");
    let corrupt = b"{broken json";
    fs::write(&store, corrupt).unwrap();
    let (_, window) = open(cx, root.path(), None);

    assert!(window.debug_bounds("persistence-warning").is_some());
    assert_eq!(fs::read(&store).unwrap(), corrupt);
    assert_eq!(fs::read_dir(&config).unwrap().count(), 1);
    click(window, "bookmark-current");
    assert_eq!(load_bookmarks(&locations).value, [bookmark(root.path())]);
    let backups: Vec<_> = fs::read_dir(&config)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("bookmarks.json.corrupt-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(&backups[0]).unwrap(), corrupt);
}

#[gpui_kit::test]
fn archive_tabs_restore_inside_the_archive(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let locations = setup(cx, root.path());
    let home = folder(root.path(), "home");
    archive_fixture::Format::Zip.write(root.path());
    let inner = root
        .path()
        .join(archive_fixture::Format::Zip.name())
        .join("docs");
    let gone = root.path().join("gone.zip/docs");
    save_session(
        &locations,
        &SessionSnapshot {
            layout: Default::default(),
            panels: vec![panel(&[&gone, &inner], 1)],
            active_panel: 0,
            sidebar_collapsed: false,
            inspector_open: false,
            column_widths: ColumnWidths::default(),
            folder_sizes: false,
            pinned_menu_actions: Default::default(),
        },
    )
    .unwrap();

    let (workspace, window) = open(cx, &home, None);
    assert_eq!(dir(&workspace, window), inner);
    assert!(window.debug_bounds("file-row-readme.txt").is_some());
    press(window, "ctrl-shift-tab");
    assert_eq!(dir(&workspace, window), root.path());
}

fn single_tab(dir: &Path) -> SessionSnapshot {
    SessionSnapshot {
        layout: Default::default(),
        panels: vec![panel(&[dir], 0)],
        active_panel: 0,
        sidebar_collapsed: false,
        inspector_open: false,
        column_widths: ColumnWidths::default(),
        folder_sizes: false,
        pinned_menu_actions: Default::default(),
    }
}

#[gpui_kit::test]
fn continuous_wheel_input_saves_the_last_viewport_after_a_quiet_period(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, ScrollEvent, point};

    let root = tempfile::tempdir().unwrap();
    let locations = setup(cx, root.path());
    let home = folder(root.path(), "home");
    for i in 0..160 {
        fs::write(home.join(format!("entry-{i:04}")), "").unwrap();
    }
    let (ws, window) = open(cx, &home, None);
    let executor = window.update(|_, cx| cx.background_executor().clone());
    let (position, step) = window.update(|_, cx| {
        let pane = ws.read(cx).active_pane(cx);
        let scroll = pane.read(cx).scroll.0.borrow();
        let row_height = scroll.last_item_size.unwrap().contents.height / 160.;
        (scroll.base_handle.bounds().center(), row_height * 8.)
    });
    let wheel = |window: &mut VisualTestContext| {
        window.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), -step)),
            ..Default::default()
        });
        window.run_until_parked();
    };
    for _ in 0..5 {
        wheel(window);
        executor.advance_clock(SESSION_SAVE_DELAY / 2);
        window.run_until_parked();
        assert!(load_session(&locations).value.is_none());
    }
    assert!(window.debug_bounds("file-row-entry-0040").is_some());
    assert!(window.debug_bounds("file-row-entry-0000").is_none());
    executor.advance_clock(SESSION_SAVE_DELAY / 2);
    window.run_until_parked();
    let saved = || load_session(&locations).value.unwrap().panels[0].tabs[0].first_visible;
    assert_eq!(saved(), 40);

    // Closing before the next timer fires must still preserve the final scroll.
    wheel(window);
    window.update(|window, _| window.remove_window());
    cx.quit();
    assert_eq!(saved(), 48);
}

#[gpui_kit::test]
fn restored_scroll_survives_the_preview_and_tracks_the_real_viewport(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let locations = setup(cx, dir.path());
    let home = folder(dir.path(), "home");
    for i in 0..400 {
        fs::write(home.join(format!("entry-{i:04}")), "").unwrap();
    }
    let mut snapshot = single_tab(&home);
    snapshot.panels[0].tabs[0].first_visible = 310;
    save_session(&locations, &snapshot).unwrap();
    let (ws, window) = open(cx, &home, None);
    assert!(window.debug_bounds("file-row-entry-0310").is_some());
    assert!(window.debug_bounds("file-row-entry-0000").is_none());
    window.update(|_, cx| {
        ws.read(cx).active_pane(cx).update(cx, |pane, cx| {
            pane.scroll
                .scroll_to_item_strict(81, gpui_kit::ScrollStrategy::Top);
            cx.notify();
        });
    });
    window.run_until_parked();
    assert!(window.debug_bounds("file-row-entry-0081").is_some());
    window
        .update(|_, cx| cx.background_executor().clone())
        .advance_clock(SESSION_SAVE_DELAY);
    window.run_until_parked();
    assert_eq!(
        load_session(&locations).value.unwrap().panels[0].tabs[0].first_visible,
        81
    );
    let offline = dir.path().join("offline");
    fs::rename(&home, &offline).unwrap();
    press(window, "f5");
    assert!(window.debug_bounds("file-row-entry-0081").is_some());
    assert!(window.debug_bounds("file-row-entry-0000").is_none());
    fs::rename(offline, &home).unwrap();
    press(window, "f5");
    assert!(window.debug_bounds("file-row-entry-0081").is_some());
    assert!(window.debug_bounds("file-row-entry-0000").is_none());
}

#[gpui_kit::test]
fn toggling_restore_cancels_the_pending_save_and_quit_flushes_the_new_layout(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let locations = setup(cx, dir.path());
    let home = folder(dir.path(), "home");
    let saved = single_tab(&home);
    save_session(&locations, &saved).unwrap();
    let (_, window) = open(cx, &home, None);
    let toggle = |window: &mut VisualTestContext| {
        press(window, "ctrl-,");
        click(window, "choice-Restore windows on startup");
        press(window, "escape");
    };
    press(window, "ctrl-t");
    toggle(window);
    window
        .update(|_, cx| cx.background_executor().clone())
        .advance_clock(SESSION_SAVE_DELAY);
    window.run_until_parked();
    assert!(
        !file_explorer_fs::state_store::load_preferences(&locations)
            .value
            .restore_session
    );
    assert_eq!(load_session(&locations).value, Some(saved));
    press(window, "ctrl-i");
    toggle(window);
    cx.quit();
    let restored = load_session(&locations).value.unwrap();
    assert_eq!(restored.panels[0].tabs.len(), 2);
    assert!(restored.inspector_open);
    assert!(
        file_explorer_fs::state_store::load_preferences(&locations)
            .value
            .restore_session
    );
}

#[gpui_kit::test]
fn disabling_restore_keeps_the_previous_session_even_on_quit(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let locations = setup(cx, dir.path());
    let home = folder(dir.path(), "home");
    let other = folder(dir.path(), "other");
    let saved = single_tab(&other);
    save_session(&locations, &saved).unwrap();
    file_explorer_fs::state_store::save_preferences(
        &locations,
        &file_explorer_core::state::Preferences {
            restore_session: false,
            ..Default::default()
        },
    )
    .unwrap();
    let (ws, window) = open(cx, &home, None);
    window.update(|_, cx| assert_eq!(ws.read(cx).active_pane(cx).read(cx).dir(), home));
    press(window, "ctrl-t ctrl-i");
    window
        .update(|_, cx| cx.background_executor().clone())
        .advance_clock(SESSION_SAVE_DELAY);
    window.run_until_parked();
    cx.quit();
    assert_eq!(load_session(&locations).value, Some(saved));
}

#[gpui_kit::test]
fn restored_mount_never_reads_the_unmounted_directory(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let locations = setup(cx, dir.path());
    let drive = folder(dir.path(), "drive");
    fs::write(drive.join("host-file"), "").unwrap();
    let mut snapshot = single_tab(&drive);
    snapshot.panels[0].tabs[0].mount = Some(file_explorer_core::state::MountHint {
        root: drive.clone(),
        uuid: Some("expected".into()),
    });
    save_session(&locations, &snapshot).unwrap();
    let (ws, window) = open(cx, dir.path(), None);
    window.update(|_, cx| {
        let pane = ws.read(cx).active_pane(cx);
        let pane = pane.read(cx);
        assert!(pane.entries().is_empty());
        assert!(pane.warning().is_some_and(|w| w.contains("reconnect")));
    });
    press(window, "f5");
    window.update(|_, cx| {
        let p = ws.read(cx).active_pane(cx);
        let p = p.read(cx);
        assert!(p.warning().unwrap().contains("reconnect"));
        assert_eq!(p.dir(), drive);
        assert!(p.entries().is_empty());
    });
    assert_eq!(load_session(&locations).value, Some(snapshot));
}

#[gpui_kit::test]
fn restored_missing_archive_folder_uses_the_deepest_surviving_folder(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let locations = setup(cx, dir.path());
    archive_fixture::Format::Zip.write(dir.path());
    let docs = dir
        .path()
        .join(archive_fixture::Format::Zip.name())
        .join("docs");
    save_session(&locations, &single_tab(&docs.join("old/missing"))).unwrap();
    let (workspace, window) = open(cx, dir.path(), None);
    assert_eq!(self::dir(&workspace, window), docs);
    assert!(window.debug_bounds("file-row-readme.txt").is_some());
    window.update(|_, cx| assert!(!workspace.read(cx).active_pane(cx).read(cx).can_go_back()));
}

#[gpui_kit::test]
fn restored_grid_targets_the_saved_entry_and_clamps_to_a_shorter_listing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let locations = setup(cx, dir.path());
    let home = folder(dir.path(), "home");
    for i in 0..313 {
        fs::write(home.join(format!("grid-{i:04}")), "").unwrap();
    }
    let mut snapshot = single_tab(&home);
    snapshot.panels[0].view_mode = SavedViewMode::Grid {
        tile_px: GridDensity::default().tile_px(),
    };
    snapshot.panels[0].tabs[0].first_visible = 178;
    save_session(&locations, &snapshot).unwrap();
    let (_, window) = open(cx, &home, None);
    assert!(window.debug_bounds("grid-tile-grid-0178").is_some());
    assert!(window.debug_bounds("grid-tile-grid-0000").is_none());
    snapshot.panels[0].tabs[0].first_visible = usize::MAX;
    save_session(&locations, &snapshot).unwrap();
    let (_, window) = open(cx, &home, None);
    assert!(window.debug_bounds("grid-tile-grid-0312").is_some());
    assert!(window.debug_bounds("grid-tile-grid-0000").is_none());
}
