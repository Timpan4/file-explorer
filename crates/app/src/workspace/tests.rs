use super::*;
use file_explorer_core::TransferKind;
use gpui_kit::{Modifiers, TestAppContext, VisualTestContext, size};

#[gpui_kit::test]
async fn file_operations_bar_takes_space_only_while_it_has_content(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    cx.executor().allow_parking();
    let root = tempfile::tempdir().expect("temp dir");
    let source = root.path().join("notes.txt");
    let destination = root.path().join("destination");
    std::fs::write(&source, "new").expect("write source");
    std::fs::create_dir(&destination).expect("create destination");
    std::fs::write(destination.join("notes.txt"), "old").expect("write existing");
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::new(root.path().to_path_buf(), window, cx));
    cx.update(|window, _| window.activate_window());
    let height = px(640.0);
    cx.simulate_resize(size(px(960.0), height));
    cx.run_until_parked();

    let view_bottom = |cx: &mut VisualTestContext| {
        cx.debug_bounds("bottom-view")
            .expect("bottom view")
            .bottom()
    };
    let idle = |cx: &mut VisualTestContext| {
        assert!(cx.debug_bounds("file-ops-bar").is_none());
        assert!(view_bottom(cx) > height - px(BAR_HEIGHT));
    };
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    };
    idle(cx);

    workspace.update(cx, |workspace, cx| {
        workspace.enqueue(
            TransferRequest {
                id: 0,
                kind: TransferKind::Copy,
                sources: vec![source],
                destination: Some(destination),
            },
            cx,
        )
    });
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |queue, _| queue.conflict().is_some())
        .await;
    cx.run_until_parked();
    let bar = cx.debug_bounds("file-ops-bar").expect("bar while busy");
    assert_eq!(bar.bottom(), height);
    assert!(view_bottom(cx) <= bar.top());

    click(cx, "file-ops-skip");
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-ops-outcome").is_some());
    click(cx, "file-ops-dismiss");
    idle(cx);
}

// Windows routes the control through native hit testing, not this click handler.
#[cfg(not(target_os = "windows"))]
#[gpui_kit::test]
async fn the_title_bar_close_control_waits_for_running_file_operations(cx: &mut TestAppContext) {
    check_title_close(cx, true).await;
}

#[cfg(not(target_os = "windows"))]
#[gpui_kit::test]
async fn the_undocked_close_control_works_after_the_queue_drains(cx: &mut TestAppContext) {
    check_title_close(cx, false).await;
}

#[cfg(not(target_os = "windows"))]
async fn check_title_close(cx: &mut TestAppContext, show_inspector: bool) {
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    cx.executor().allow_parking();
    let root = tempfile::tempdir().expect("temp dir");
    let source = root.path().join("notes.txt");
    let destination = root.path().join("destination");
    std::fs::write(&source, "new").expect("write source");
    std::fs::create_dir(&destination).expect("create destination");
    std::fs::write(destination.join("notes.txt"), "old").expect("write existing");
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::new(root.path().to_path_buf(), window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(960.0), px(640.0)));
    let handle = cx.update(|window, _| window.window_handle());
    cx.cx.simulate_window_decorations_change(
        handle,
        gpui_kit::Decorations::Client {
            tiling: gpui_kit::Tiling::default(),
        },
    );
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    workspace.update(cx, |workspace, cx| {
        workspace.enqueue(
            TransferRequest {
                id: 0,
                kind: TransferKind::Copy,
                sources: vec![source],
                destination: Some(destination),
            },
            cx,
        )
    });
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
    cx.condition(&queue, |queue, _| queue.conflict().is_some())
        .await;
    cx.run_until_parked();

    // The tab strip's controls, then the inspector dock's.
    for docked in [false, true] {
        if docked && !show_inspector {
            break;
        }
        if docked {
            cx.dispatch_action(ShowInspector);
            cx.run_until_parked();
        }
        let close = cx.debug_bounds("window-close").expect("close control");
        cx.simulate_click(close.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(
            !cx.cx.update(|cx| cx.windows().is_empty()),
            "docked: {docked}"
        );
    }
    assert!(cx.debug_bounds("file-ops-bar").is_some());

    let skip = cx.debug_bounds("file-ops-skip").expect("skip");
    cx.simulate_click(skip.center(), Modifiers::none());
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    let close = cx.debug_bounds("window-close").expect("close control");
    cx.simulate_click(close.center(), Modifiers::none());
    assert!(cx.cx.update(|cx| cx.windows().is_empty()));
}

#[gpui_kit::test]
fn sidebar_disclosures_keep_recents_available_to_the_active_panel(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    let root = tempfile::tempdir().expect("temp dir");
    let child = root.path().join("child");
    std::fs::create_dir(&child).expect("create child");
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::new(root.path().to_path_buf(), window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1000.0), px(900.0)));
    workspace.update(cx, |workspace, cx| {
        workspace.places.clear();
        cx.notify();
    });
    cx.run_until_parked();
    cx.dispatch_action(ToggleSplit);
    cx.update(|window, cx| {
        let panel = workspace.read(cx).active_panel().clone();
        panel.update(cx, |panel, cx| {
            panel.navigate(child.clone(), window, cx);
        });
    });
    cx.run_until_parked();

    for (selector, sidebar_open, recents_open) in [
        ("recents-toggle", true, false),
        ("sidebar-toggle", false, false),
        ("sidebar-toggle", true, false),
        ("recents-toggle", true, true),
    ] {
        let button = cx.debug_bounds(selector).expect("disclosure button");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("recents-toggle").is_some(), sidebar_open);
        assert_eq!(
            cx.update(|_, cx| workspace.read(cx).recents_open),
            recents_open
        );
    }
    let previous_folder = cx
        .debug_bounds(format!("recent-{}", root.path().display()).leak())
        .expect("original folder")
        .center();
    cx.simulate_click(previous_folder, Modifiers::none());
    cx.run_until_parked();

    cx.update(|_, cx| {
        let workspace = workspace.read(cx);
        assert_eq!(workspace.active, 1);
        assert_eq!(workspace.active_pane(cx).read(cx).dir(), root.path());
    });
}

#[gpui_kit::test]
fn empty_bookmarks_show_a_hint_until_one_is_added(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    let root = tempfile::tempdir().expect("temp dir");
    let (_, cx) =
        cx.add_window_view(|window, cx| Workspace::new(root.path().to_path_buf(), window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();

    let hint = cx.debug_bounds("bookmarks-empty").expect("empty hint");
    let toggle = cx
        .debug_bounds("bookmarks-toggle")
        .expect("Bookmarks heading");
    assert!(hint.top() >= toggle.bottom());
    assert!(hint.size.height > px(0.0));
    cx.simulate_keystrokes("ctrl-b");
    cx.run_until_parked();
    assert!(cx.debug_bounds("bookmarks-empty").is_none());
    assert!(cx.debug_bounds("bookmark-open-0").is_some());
    cx.simulate_keystrokes("ctrl-b");
    cx.run_until_parked();
    assert!(cx.debug_bounds("bookmarks-empty").is_some());

    cx.simulate_click(toggle.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("bookmarks-empty").is_none());
}

#[gpui_kit::test]
fn enter_prefers_manage_drives_to_a_matching_recent_folder(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    let home = tempfile::tempdir().unwrap();
    let drive = home.path().join("Drive");
    std::fs::create_dir(&drive).unwrap();
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(home.path().to_owned(), w, cx));
    cx.update(|w, _| w.activate_window());
    cx.simulate_resize(size(px(1000.), px(900.)));
    cx.run_until_parked();
    ws.update(cx, |ws, cx| {
        ws.places.clear();
        ws.recent.visit(&drive);
        cx.notify();
    });
    cx.run_until_parked();
    let input = cx.debug_bounds("sidebar-filter").unwrap();
    cx.simulate_click(input.center(), Modifiers::none());
    cx.simulate_input("drive");
    cx.run_until_parked();
    let action = cx.debug_bounds("manage-drives").unwrap();
    let recent = cx
        .debug_bounds(format!("recent-{}", drive.display()).leak())
        .unwrap();
    assert!(action.top() < recent.top());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert!(ws.read(cx).sheet_open());
        assert_eq!(ws.read(cx).active_pane(cx).read(cx).dir(), home.path());
    });
}

#[gpui_kit::test]
fn grid_resize_and_tab_switch_preserve_a_viewport_scrolled_away_from_the_cursor(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{ScrollDelta, ScrollEvent, point};
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    let dir = tempfile::tempdir().unwrap();
    for index in 0..180 {
        std::fs::write(dir.path().join(format!("entry-{index:04}")), b"").unwrap();
    }
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(dir.path().to_owned(), w, cx));
    cx.update(|w, _| w.activate_window());
    cx.simulate_resize(size(px(1100.), px(640.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-2 home");
    cx.run_until_parked();
    let pane = cx.update(|_, cx| ws.read(cx).active_pane(cx));
    let selected = dir.path().join("entry-0000");
    cx.update(|_, cx| {
        assert_eq!(
            pane.read(cx).selected_paths(),
            std::slice::from_ref(&selected)
        )
    });
    let position = cx.debug_bounds("file-list-body").unwrap().center();
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-1350.))),
        ..Default::default()
    });
    cx.run_until_parked();
    let anchor = cx.update(|_, cx| pane.read(cx).first_visible());
    assert!(anchor > 10);
    let tile: &'static str = format!("grid-tile-entry-{anchor:04}").leak();
    assert!(cx.debug_bounds(tile).is_some());
    cx.simulate_keystrokes("ctrl-=");
    cx.run_until_parked();
    assert!(cx.debug_bounds(tile).is_some());
    assert!(cx.debug_bounds("grid-tile-entry-0000").is_none());
    cx.simulate_resize(size(px(750.), px(640.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds(tile).is_some());
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    cx.update(|_, cx| assert_ne!(ws.read(cx).active_pane(cx), pane));
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(cx.debug_bounds(tile).is_some());
    assert!(cx.debug_bounds("grid-tile-entry-0000").is_none());
    cx.update(|_, cx| assert_eq!(pane.read(cx).selected_paths(), [selected]));

    // A real single-row viewport and the row used for measurement can
    // both render the range 0..1. Only prepaint has the final scroll.
    cx.simulate_resize(size(px(750.), px(225.)));
    cx.run_until_parked();
    let body = cx.debug_bounds("file-list-body").unwrap();
    let row = cx.debug_bounds(tile).unwrap();
    assert!(body.size.height < row.size.height);
    assert!(cx.update(|_, cx| pane.read(cx).first_visible()) > 0);
    cx.simulate_event(ScrollEvent {
        position: body.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(5000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("grid-tile-entry-0000").is_some());
    cx.update(|_, cx| assert_eq!(pane.read(cx).first_visible(), 0));
}

#[gpui_kit::test]
fn separate_panel_edits_preserve_the_other_folder_preferences(cx: &mut TestAppContext) {
    use file_explorer_core::{GridDensity, SavedViewMode, SortField, ViewMode};
    let root = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(root.path().to_owned(), w, cx));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-\\");
    cx.run_until_parked();
    let (one, two) = cx.update(|_, cx| {
        let slots = &ws.read(cx).panels;
        (slots[0].panel.clone(), slots[1].panel.clone())
    });
    let first = cx.update(|_, cx| one.read(cx).active_pane().clone());
    cx.update(|_, cx| first.update(cx, |p, cx| p.toggle_hidden(cx)));
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert!(!two.read(cx).active_pane().read(cx).show_hidden());
        two.update(cx, |p, cx| {
            p.set_view_mode(ViewMode::Grid(GridDensity::default()), cx)
        });
        first.update(cx, |p, cx| p.sort_by(SortField::Size, cx));
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        let saved = crate::preferences::folder(root.path(), cx).unwrap();
        assert!(saved.hidden);
        assert!(matches!(saved.mode, SavedViewMode::Grid { .. }));
        assert_eq!(saved.sort.field, SortField::Size);
    });
    let child = root.path().join("child");
    std::fs::create_dir(&child).unwrap();
    cx.update(|_, cx| first.update(cx, |p, cx| p.navigate(child, cx)));
    cx.run_until_parked();
    cx.update(|_, cx| {
        let pane = first.read(cx);
        assert!(!pane.show_hidden());
        assert_eq!(pane.sort(), file_explorer_core::View::default().sort);
    });
}

#[gpui_kit::test]
fn git_preference_reaches_other_windows_and_inactive_tabs(cx: &mut TestAppContext) {
    use std::{ffi::OsStr, fs};
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join(".git");
    fs::create_dir_all(repo.join("objects")).unwrap();
    fs::create_dir_all(repo.join("refs/heads")).unwrap();
    fs::write(repo.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(dir.path().join("untracked"), "new").unwrap();
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    let make = |cx: &mut TestAppContext| {
        let mut ws = None;
        let handle = cx.open_window(size(px(1000.), px(670.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(dir.path().to_owned(), w, cx));
            ws = Some(view.clone());
            gpui_kit::base::Root::new(view, w, cx)
        });
        (
            ws.unwrap(),
            VisualTestContext::from_window(handle.into(), cx),
        )
    };
    let (_first, mut origin) = make(cx);
    let (ws, mut other) = make(cx);
    other.run_until_parked();
    let hidden = cx.update(|cx| ws.read(cx).active_pane(cx));
    let marked = |pane: &Entity<Pane>, cx: &mut TestAppContext| {
        cx.update(|cx| pane.read(cx).git_change(OsStr::new("untracked")).is_some())
    };
    assert!(marked(&hidden, cx));
    other.update(|w, _| w.activate_window());
    other.simulate_keystrokes("ctrl-t");
    other.run_until_parked();
    let visible = cx.update(|cx| ws.read(cx).active_pane(cx));
    assert_ne!(hidden, visible);
    assert!(marked(&visible, cx));
    origin.update(|w, _| w.activate_window());
    for enabled in [false, true] {
        origin.simulate_keystrokes("ctrl-, down down down enter escape");
        origin.run_until_parked();
        assert_eq!(marked(&visible, cx), enabled);
        assert!(!marked(&hidden, cx));
    }
    other.update(|w, _| w.activate_window());
    other.simulate_keystrokes("ctrl-shift-tab");
    other.run_until_parked();
    assert!(marked(&hidden, cx));
}

#[gpui_kit::test]
fn filtering_does_not_change_section_state_and_connecting_opens_the_cancel_sheet(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    let home = tempfile::tempdir().unwrap();
    let test = home.path().join("match");
    std::fs::create_dir(&test).unwrap();
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(home.path().to_owned(), w, cx));
    cx.update(|w, _| w.activate_window());
    cx.simulate_resize(size(px(1000.), px(900.)));
    cx.run_until_parked();
    ws.update(cx, |ws, cx| {
        ws.bookmarks = vec![Bookmark {
            label: "match".into(),
            path: test.clone(),
        }];
        ws.recent.visit(&test);
        ws.places = [PlaceKind::Home, PlaceKind::Mount]
            .into_iter()
            .map(|kind| Place {
                kind,
                label: "match".into(),
                path: test.clone(),
            })
            .collect();
        ws.volumes.pending = Some(ws.active_panel().downgrade());
        ws.bookmarks_open = false;
        ws.places_open = false;
        ws.recents_open = false;
        ws.devices_open = false;
        cx.notify();
    });
    cx.run_until_parked();
    let input = cx.debug_bounds("sidebar-filter").unwrap();
    cx.simulate_click(input.center(), Modifiers::none());
    cx.simulate_input("match");
    cx.run_until_parked();
    for name in [
        "bookmarks-toggle",
        "places-toggle",
        "devices-toggle",
        "recents-toggle",
    ] {
        let toggle = cx.debug_bounds(name).expect(name);
        cx.simulate_click(toggle.center(), Modifiers::none());
        cx.run_until_parked();
    }
    ws.read_with(cx, |ws, _| {
        assert!(!ws.places_open && !ws.devices_open && !ws.bookmarks_open && !ws.recents_open);
    });
    cx.simulate_click(input.center(), Modifiers::none());
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("connecting");
    cx.run_until_parked();
    assert!(cx.debug_bounds("manage-drives").is_some());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| assert!(ws.sheet_open()));
    assert!(cx.debug_bounds("choice-Cancel operation").is_some());
}

#[gpui_kit::test]
fn device_capacity_and_bookmark_probe_errors_have_independent_lifetimes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(dir.path().into(), w, cx));
    cx.run_until_parked();
    ws.update(cx, |ws, cx| {
        let current = dir.path().to_owned();
        ws.places = vec![Place {
            kind: PlaceKind::Mount,
            label: "drive".into(),
            path: current.clone(),
        }];
        ws.usage = [current.clone(), current.join("gone")]
            .into_iter()
            .map(|p| (p, Usage { total: 10, free: 2 }))
            .collect();
        ws.merge_usage(None);
        assert!(ws.usage.is_empty());
        ws.merge_usage(Some(HashMap::from([(
            current.clone(),
            Usage { total: 10, free: 8 },
        )])));
        assert_eq!(ws.usage[&current].free, 8);
        ws.merge_usage(Some(HashMap::new()));
        assert!(ws.usage.is_empty());
        ws.bookmark_error = Some("opening failed".into());
        ws.bookmark_refresh_error = Some("refresh failed".into());
        ws.bookmarks = vec![Bookmark {
            label: "here".into(),
            path: current,
        }];
        ws.refresh_bookmarks(cx);
    });
    cx.run_until_parked();
    ws.update(cx, |ws, cx| {
        assert!(ws.bookmark_refresh_error.is_none());
        assert_eq!(ws.bookmark_error.as_deref(), Some("opening failed"));
        ws.bookmark_refresh_error = Some("refresh failed".into());
        ws.bookmarks.clear();
        ws.refresh_bookmarks(cx);
        assert!(ws.bookmark_refresh_error.is_none());
    });
}

#[gpui_kit::test]
fn late_bookmark_results_respect_tab_switches_and_sidebar_focus(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    std::fs::create_dir(&target).unwrap();
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(crate::pane::LiveRefresh(false));
    });
    let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(dir.path().into(), w, cx));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    cx.update(|w, cx| {
        ws.update(cx, |ws, cx| {
            ws.bookmarks = vec![Bookmark {
                path: target.clone(),
                label: "Target".into(),
            }];
            ws.open_bookmark(target.clone(), w, cx);
            ws.active_panel().update(cx, |panel, cx| {
                panel.open_tab(target.clone(), w, cx);
                panel.show_folder(dir.path().into(), vec![], w, cx);
            });
        })
    });
    cx.run_until_parked();
    cx.update(|w, cx| {
        ws.update(cx, |ws, cx| {
            assert_eq!(ws.active_pane(cx).read(cx).dir(), dir.path());
            ws.open_bookmark(target.clone(), w, cx);
            ws.sidebar_filter
                .update(cx, |filter, cx| filter.focus(w, cx));
        })
    });
    cx.run_until_parked();
    cx.update(|w, cx| {
        ws.update(cx, |ws, cx| {
            assert_eq!(ws.active_pane(cx).read(cx).dir(), target);
            assert!(ws.sidebar_filter.read(cx).focus_handle(cx).is_focused(w));
            ws.apply_bookmark_probe(target.as_os_str().to_owned(), false);
            assert!(!ws.unavailable_bookmarks.contains(target.as_os_str()));
        })
    });
}
