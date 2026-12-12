use file_explorer::{Workspace, pane::LiveRefresh};
use file_explorer_core::{SortDirection, SortField};
use gpui_kit::{
    Bounds, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
    TestAppContext, VisualTestContext, point, px, size,
};

fn open(cx: &mut TestAppContext) -> (tempfile::TempDir, Entity<Workspace>, &mut VisualTestContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("sample.txt"), b"sample").unwrap();
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
    });
    let (workspace, window) =
        cx.add_window_view(|window, cx| Workspace::new(dir.path().to_path_buf(), window, cx));
    window.update(|window, _| window.activate_window());
    resize(window, 1600.0);
    (dir, workspace, window)
}

fn resize(window: &mut VisualTestContext, width: f32) {
    window.simulate_resize(size(px(width), px(640.0)));
    window.run_until_parked();
}

fn bounds(window: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} was not rendered"))
}

fn start_drag(window: &mut VisualTestContext, selector: &'static str) -> Point<Pixels> {
    let handle = bounds(window, selector).center();
    window.simulate_mouse_move(handle, None, Modifiers::none());
    window.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
    handle
}

fn drag_to(window: &mut VisualTestContext, origin: Point<Pixels>, dx: f32) -> Point<Pixels> {
    let position = point(origin.x + px(dx), origin.y);
    window.simulate_mouse_move(position, MouseButton::Left, Modifiers::none());
    window.run_until_parked();
    position
}

fn double_click(window: &mut VisualTestContext, selector: &'static str) {
    let position = bounds(window, selector).center();
    window.simulate_mouse_move(position, None, Modifiers::none());
    window.simulate_click(position, Modifiers::none());
    window.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    window.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers: Modifiers::none(),
        click_count: 2,
    });
    window.run_until_parked();
}

fn assert_size_aligned(window: &mut VisualTestContext, width: f32) {
    let header = bounds(window, "col-size");
    let cell = bounds(window, "size-cell-sample.txt");
    assert_eq!(header.size.width, px(width));
    assert_eq!((header.left(), header.right()), (cell.left(), cell.right()));
}

#[gpui_kit::test]
fn size_handle_resizes_live_and_double_click_resets_without_sorting(cx: &mut TestAppContext) {
    let (_dir, workspace, window) = open(cx);
    window.simulate_keystrokes("down");
    let original_cursor_bar = bounds(window, "cursor-bar-sample.txt");
    let original_sort = workspace.read_with(window, |workspace, cx| {
        workspace.active_pane(cx).read(cx).sort()
    });
    assert_size_aligned(window, 90.0);
    let start = start_drag(window, "resize-col-size");
    drag_to(window, start, -42.0);
    assert_size_aligned(window, 132.0);
    let end = drag_to(window, start, -75.0);
    assert_size_aligned(window, 165.0);
    window.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    assert_size_aligned(window, 165.0);
    assert_eq!(bounds(window, "cursor-bar-sample.txt"), original_cursor_bar);
    double_click(window, "resize-col-size");
    assert_size_aligned(window, 90.0);
    let sort = |window: &mut VisualTestContext| {
        workspace.read_with(window, |workspace, cx| {
            workspace.active_pane(cx).read(cx).sort()
        })
    };
    assert_eq!(sort(window), original_sort);
    let label = bounds(window, "col-size").center();
    window.simulate_click(label, Modifiers::none());
    assert_eq!(sort(window).field, SortField::Size);
    assert_eq!(sort(window).direction, SortDirection::Ascending);
}

#[gpui_kit::test]
fn widening_type_at_the_fit_threshold_keeps_its_handle_visible(cx: &mut TestAppContext) {
    let (_dir, _, window) = open(cx);
    resize(window, 960.0);
    let initial_name_width = bounds(window, "col-name").size.width;
    let chrome_and_columns = 960.0 - f32::from(initial_name_width);
    // Name's header includes 40px of padding on top of its 200px content minimum.
    resize(window, chrome_and_columns + 243.0);
    assert_eq!(bounds(window, "col-type").size.width, px(120.0));

    let start = start_drag(window, "resize-col-type");
    drag_to(window, start, -42.0);
    assert_eq!(bounds(window, "col-type").size.width, px(123.0));
    bounds(window, "resize-col-type");
    let end = drag_to(window, start, 20.0);
    window.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    assert_eq!(bounds(window, "col-type").size.width, px(100.0));
}

#[gpui_kit::test]
fn dragging_back_restores_the_start_width_after_a_hidden_column_reappears(cx: &mut TestAppContext) {
    let (_dir, _, window) = open(cx);
    resize(window, 960.0);
    let initial_name_width = bounds(window, "col-name").size.width;
    let chrome_and_columns = 960.0 - f32::from(initial_name_width);
    // Seven pixels short of keeping Type, so Type starts hidden.
    resize(window, chrome_and_columns + 233.0);
    assert!(window.debug_bounds("col-type").is_none());
    let size_width = bounds(window, "col-size").size.width;

    let start = start_drag(window, "resize-col-size");
    drag_to(window, start, 20.0);
    assert!(window.debug_bounds("col-type").is_some());
    let end = drag_to(window, start, 0.0);
    window.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    assert_eq!(bounds(window, "col-size").size.width, size_width);
}

#[gpui_kit::test]
fn wider_modified_column_still_drops_type_then_size_then_modified(cx: &mut TestAppContext) {
    let (_dir, _, window) = open(cx);
    let start = start_drag(window, "resize-col-modified");
    let end = drag_to(window, start, -420.0);
    window.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    assert_eq!(bounds(window, "col-modified").size.width, px(480.0));
    for (width, visible) in [
        (1600.0, [true, true, true]),
        (1100.0, [true, false, true]),
        (980.0, [true, false, false]),
        (900.0, [false, false, false]),
        (1600.0, [true, true, true]),
    ] {
        resize(window, width);
        for ((header, cell), shown) in [
            ("col-modified", "modified-cell-sample.txt"),
            ("col-type", "type-cell-sample.txt"),
            ("col-size", "size-cell-sample.txt"),
        ]
        .into_iter()
        .zip(visible)
        {
            assert_eq!(
                window.debug_bounds(header).is_some(),
                shown,
                "{width} {header}"
            );
            assert_eq!(window.debug_bounds(cell).is_some(), shown, "{width} {cell}");
        }
    }

    window.simulate_keystrokes("ctrl-shift-p");
    window.simulate_input("reset column widths");
    window.simulate_keystrokes("enter");
    assert_eq!(bounds(window, "col-modified").size.width, px(140.0));
}

#[gpui_kit::test]
fn shrinking_the_panel_reduces_the_limit_of_an_active_drag(cx: &mut TestAppContext) {
    let (_dir, _, window) = open(cx);
    let initial_name_width = bounds(window, "col-name").size.width;
    let chrome = 1600. - f32::from(initial_name_width);
    let start = start_drag(window, "resize-col-type");
    drag_to(window, start, -10.);
    resize(window, chrome + 255.);
    let end = drag_to(window, start, -50.);
    window.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    bounds(window, "resize-col-type");
    assert_eq!(bounds(window, "col-type").size.width, px(135.));
}
