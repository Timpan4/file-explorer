//! Grid view: view and zoom keys, two-dimensional keyboard navigation, and
//! background thumbnails, driven through the real workspace.

use file_explorer::Workspace;
use file_explorer::pane::LiveRefresh;
use file_explorer_core::{GridDensity, ViewMode};
use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};
use image::{ImageFormat, Rgba, RgbaImage};
use std::path::Path;

fn open<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        file_explorer::init(cx);
        cx.set_global(LiveRefresh(false));
    });
    let dir = dir.to_path_buf();
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::new(dir, window, cx));
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();
    (workspace, cx)
}

fn view_mode(cx: &mut VisualTestContext, workspace: &Entity<Workspace>) -> ViewMode {
    cx.update(|_, cx| workspace.read(cx).active_panel().read(cx).view_mode())
}

fn density_percent(cx: &mut VisualTestContext, workspace: &Entity<Workspace>) -> u16 {
    match view_mode(cx, workspace) {
        ViewMode::Grid(density) => density.percentage(),
        ViewMode::Details => panic!("expected the grid view"),
    }
}

/// The cursor's display position and the number of selected entries.
fn cursor(cx: &mut VisualTestContext, workspace: &Entity<Workspace>) -> (Option<usize>, usize) {
    cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        let pane = pane.read(cx);
        (
            pane.selection().cursor_position(pane.rows()),
            pane.selection().len(),
        )
    })
}

#[gpui_kit::test]
fn view_keys_switch_modes_and_step_the_tile_size(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "a").unwrap();
    let (workspace, cx) = open(cx, dir.path());
    assert_eq!(view_mode(cx, &workspace), ViewMode::Details);
    assert!(cx.debug_bounds("grid-density").is_none());

    cx.simulate_keystrokes("ctrl-2");
    assert_eq!(
        view_mode(cx, &workspace),
        ViewMode::Grid(GridDensity::default())
    );
    assert!(cx.debug_bounds("grid-tile-a.txt").is_some());
    assert!(cx.debug_bounds("grid-density").is_some());

    let default = GridDensity::default().percentage();
    cx.simulate_keystrokes("ctrl-=");
    let larger = density_percent(cx, &workspace);
    assert!(larger > default, "{larger}% after zooming in");
    cx.simulate_keystrokes("ctrl-- ctrl--");
    let smaller = density_percent(cx, &workspace);
    assert!(smaller < default, "{smaller}% after zooming out twice");
    cx.simulate_keystrokes("ctrl-0");
    assert_eq!(density_percent(cx, &workspace), default);

    // The details view keeps the grid's last tile size for the next switch.
    cx.simulate_keystrokes("ctrl-= ctrl-1");
    assert_eq!(view_mode(cx, &workspace), ViewMode::Details);
    assert!(cx.debug_bounds("grid-tile-a.txt").is_none());
    assert!(cx.debug_bounds("file-row-a.txt").is_some());
    cx.simulate_keystrokes("ctrl-= ctrl-2");
    assert_eq!(density_percent(cx, &workspace), larger);
}

#[gpui_kit::test]
fn arrows_move_across_rows_and_clamp_into_the_last_row(cx: &mut TestAppContext) {
    // A prime count leaves a partial last row at any column count from 2 to 10.
    let count = 11;
    let dir = tempfile::tempdir().unwrap();
    for index in 0..count {
        std::fs::write(dir.path().join(format!("file-{index:02}.txt")), "x").unwrap();
    }
    let (workspace, cx) = open(cx, dir.path());

    // Left and Right do nothing in the details list.
    cx.simulate_keystrokes("right");
    assert_eq!(cursor(cx, &workspace), (None, 0));

    cx.simulate_keystrokes("ctrl-2");
    let cols = cx.update(|_, cx| workspace.read(cx).active_panel().read(cx).grid_columns());
    assert!((2..count).contains(&cols), "{cols} columns");
    assert_ne!(count % cols, 0);

    // With no cursor, Right starts at the first tile.
    cx.simulate_keystrokes("right");
    assert_eq!(cursor(cx, &workspace), (Some(0), 1));
    cx.simulate_keystrokes("right");
    assert_eq!(cursor(cx, &workspace), (Some(1), 1));
    cx.simulate_keystrokes("down");
    assert_eq!(cursor(cx, &workspace), (Some(1 + cols), 1));
    cx.simulate_keystrokes("left left");
    assert_eq!(
        cursor(cx, &workspace),
        (Some(cols), 1),
        "Left stops at the row start"
    );
    cx.simulate_keystrokes("up");
    assert_eq!(cursor(cx, &workspace), (Some(0), 1));

    // Down from a column the last row lacks lands on its last tile.
    let last = count - 1;
    let last_row_start = last / cols * cols;
    let column = cols - 1;
    cx.simulate_keystrokes("end");
    assert_eq!(cursor(cx, &workspace), (Some(last), 1));
    cx.simulate_keystrokes("up");
    assert_eq!(cursor(cx, &workspace), (Some(last - cols), 1));
    cx.simulate_keystrokes("home");
    for _ in 0..column {
        cx.simulate_keystrokes("right");
    }
    for _ in 0..last_row_start / cols - 1 {
        cx.simulate_keystrokes("down");
    }
    assert_eq!(
        cursor(cx, &workspace),
        (Some(last_row_start - cols + column), 1)
    );
    cx.simulate_keystrokes("down");
    assert_eq!(cursor(cx, &workspace), (Some(last), 1));
    cx.simulate_keystrokes("right");
    assert_eq!(
        cursor(cx, &workspace),
        (Some(last), 1),
        "Right stops at the end"
    );

    // Shift extends across the grid the same way.
    cx.simulate_keystrokes("home shift-right shift-down");
    assert_eq!(cursor(cx, &workspace), (Some(1 + cols), cols + 2));

    // Back in details, Down moves one row again.
    cx.simulate_keystrokes("ctrl-1 home down");
    assert_eq!(cursor(cx, &workspace), (Some(1), 1));
}

#[gpui_kit::test]
fn image_tiles_load_thumbnails_in_the_background(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.png");
    RgbaImage::from_pixel(32, 16, Rgba([200, 40, 40, 255]))
        .save_with_format(&photo, ImageFormat::Png)
        .unwrap();
    std::fs::write(dir.path().join("notes.txt"), "text").unwrap();
    let (workspace, cx) = open(cx, dir.path());
    let panel = cx.update(|_, cx| workspace.read(cx).active_panel().clone());
    let photo = cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.read(cx).dir().join(photo.file_name().unwrap())
    });
    let thumbnail = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let thumbnails = panel.read(cx).thumbnails().read(cx);
            (thumbnails.pending(), thumbnails.is_ready(&photo))
        })
    };

    // The first grid frame asks for the thumbnail and draws the type icon meanwhile.
    cx.update(|_, cx| {
        panel.update(cx, |panel, cx| {
            panel.set_view_mode(ViewMode::Grid(GridDensity::default()), cx)
        })
    });
    assert!(cx.debug_bounds("grid-tile-photo.png").is_some());
    assert_eq!(thumbnail(cx), (1, false), "only the image is decoded");

    cx.run_until_parked();
    assert_eq!(thumbnail(cx), (0, true));
    assert!(cx.debug_bounds("grid-tile-photo.png").is_some());

    // Leaving the grid stops nothing that finished and keeps it cached.
    cx.simulate_keystrokes("ctrl-1");
    assert_eq!(thumbnail(cx), (0, true));
}

#[gpui_kit::test]
fn leaving_a_folder_cancels_its_pending_thumbnails(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    RgbaImage::from_pixel(8, 8, Rgba([0, 0, 0, 255]))
        .save_with_format(dir.path().join("photo.png"), ImageFormat::Png)
        .unwrap();
    std::fs::create_dir(dir.path().join("other")).unwrap();
    let (workspace, cx) = open(cx, dir.path());
    let panel = cx.update(|_, cx| workspace.read(cx).active_panel().clone());
    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    let photo = cx.update(|_, cx| pane.read(cx).dir().join("photo.png"));
    let thumbnail = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let thumbnails = panel.read(cx).thumbnails().read(cx);
            (thumbnails.pending(), thumbnails.is_ready(&photo))
        })
    };

    cx.update(|_, cx| {
        panel.update(cx, |panel, cx| {
            panel.set_view_mode(ViewMode::Grid(GridDensity::default()), cx)
        })
    });
    assert_eq!(thumbnail(cx), (1, false));

    // The old rows stay on screen until the new listing lands, without decoding.
    let other = cx.update(|_, cx| pane.read(cx).dir().join("other"));
    cx.update(|_, cx| pane.update(cx, |pane, cx| pane.navigate(other, cx)));
    assert!(cx.debug_bounds("grid-tile-photo.png").is_some());
    assert_eq!(thumbnail(cx), (0, false));

    cx.run_until_parked();
    assert_eq!(thumbnail(cx), (0, false));
    assert_eq!(view_mode(cx, &workspace), ViewMode::Details);
}
