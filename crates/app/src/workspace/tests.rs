use super::*;
use file_explorer_core::TransferKind;
use gpui_kit::{Modifiers, TestAppContext, VisualTestContext, point, size};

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
    let recents = cx.debug_bounds("recents-toggle").expect("Recents heading");
    let previous_folder = point(recents.center().x, recents.bottom() + px(1.5 * SIDEBAR_ROW));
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
