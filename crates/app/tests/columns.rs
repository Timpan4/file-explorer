use file_explorer::{LaunchRecorder, Workspace, pane::LiveRefresh};
use gpui_kit::{Bounds, Pixels, TestAppContext, VisualTestContext, px, size};

fn open<'a>(cx: &'a mut TestAppContext, dir: &std::path::Path) -> &'a mut VisualTestContext {
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
        LaunchRecorder::install(cx);
    });
    let dir = dir.to_path_buf();
    let (_, cx) = cx.add_window_view(|window, cx| Workspace::new(dir, window, cx));
    cx.update(|window, _| window.activate_window());
    cx
}

fn horizontal(bounds: Bounds<Pixels>) -> (Pixels, Pixels) {
    (bounds.origin.x, bounds.origin.x + bounds.size.width)
}

#[gpui_kit::test]
fn header_columns_line_up_with_row_cells_at_every_width(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.rs"), b"fn main() {}").unwrap();
    let cx = open(cx, dir.path());

    let columns = [
        ("col-modified", "modified-cell-main.rs"),
        ("col-type", "type-cell-main.rs"),
        ("col-size", "size-cell-main.rs"),
    ];
    for (width, all_columns) in [(1600.0, true), (960.0, true), (520.0, false)] {
        cx.simulate_resize(size(px(width), px(640.0)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-row-main.rs").is_some(), "{width}");

        let mut shown = 0;
        for (header_id, cell_id) in columns {
            let (header, cell) = (cx.debug_bounds(header_id), cx.debug_bounds(cell_id));
            assert_eq!(header.is_some(), cell.is_some(), "{width}: {cell_id}");
            if let (Some(header), Some(cell)) = (header, cell) {
                assert_eq!(horizontal(header), horizontal(cell), "{width}");
                shown += 1;
            }
        }
        assert_eq!(shown == columns.len(), all_columns, "{width}");

        let name = cx.debug_bounds("col-name").unwrap();
        if let Some(modified) = cx.debug_bounds("modified-cell-main.rs") {
            assert_eq!(horizontal(name).1, modified.origin.x, "{width}");
        }
    }
}
