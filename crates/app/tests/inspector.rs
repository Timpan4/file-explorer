//! Inspector dock: toggling from the keyboard, following the active pane, and what it
//! shows for each selection state.

use file_explorer::Workspace;
use file_explorer::actions::{ShowInspector, ToggleSplit};
use file_explorer::inspector::Status;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, point, px, size,
};
use std::fs;
use std::path::{Path, PathBuf};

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

/// `notes.txt` (two lines), `other.txt`, and a `folder`, listed folder first.
fn sample_folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    fs::create_dir(dir.path().join("folder")).expect("create folder");
    fs::write(dir.path().join("notes.txt"), "first line\nsecond line\n").expect("write");
    fs::write(dir.path().join("other.txt"), "other").expect("write");
    dir
}

fn inspector_open(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| workspace.read(cx).inspector().is_some())
}

fn list_focused(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.read(cx).focus.is_focused(window)
    })
}

/// Runs `f` on the inspector's status. Panics if the dock is closed.
fn status<R>(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(Status<'_>) -> R,
) -> R {
    cx.update(|_, cx| {
        let inspector = workspace.read(cx).inspector().expect("inspector open");
        f(inspector.read(cx).status())
    })
}

fn shown_path(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    status(workspace, cx, |status| match status {
        Status::Ready(path) => Some(path.to_path_buf()),
        _ => None,
    })
}

fn rendered(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn write_png(path: &Path, width: u32, height: u32) {
    image::RgbImage::from_pixel(width, height, image::Rgb([32, 96, 160]))
        .save(path)
        .expect("write PNG");
}

#[gpui_kit::test]
fn inspector_names_the_file_type_in_both_places(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    write_png(&dir.path().join("photo.png"), 2, 1);
    fs::write(dir.path().join("readme.md"), "notes").expect("write Markdown");
    fs::write(dir.path().join("source.rs"), "fn main() {}").expect("write Rust");
    fs::create_dir(dir.path().join("folder.rs")).expect("create folder");
    let (workspace, cx) = open(cx, dir.path());
    cx.simulate_keystrokes("ctrl-i");

    for (name, label) in [
        ("folder.rs", "Folder"),
        ("photo.png", "PNG image"),
        ("readme.md", "Markdown"),
        ("source.rs", "Rust source"),
    ] {
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert_eq!(shown_path(&workspace, cx), Some(dir.path().join(name)));
        cx.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("inspector-header-kind").value(), Some(label));
            assert_eq!(window.find("Kind").value(), Some(label));
        });
    }
}

#[gpui_kit::test]
fn image_preview_fits_zooms_scrolls_and_resets(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    write_png(&dir.path().join("landscape.png"), 600, 300);
    write_png(&dir.path().join("portrait.png"), 300, 600);
    let (workspace, cx) = open(cx, dir.path());
    cx.simulate_resize(size(px(960.0), px(720.0)));
    cx.simulate_keystrokes("ctrl-i down");
    cx.run_until_parked();

    let bounds = |cx: &mut VisualTestContext, selector| {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not rendered"))
    };
    let level = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window
                .find("inspector-zoom-label")
                .value()
                .unwrap()
                .to_owned()
        })
    };
    let click = |cx: &mut VisualTestContext, selector| {
        let center = bounds(cx, selector).center();
        cx.simulate_click(center, Modifiers::none());
        cx.run_until_parked();
    };

    let frame = bounds(cx, "inspector-image-frame");
    let caption = bounds(cx, "inspector-image-caption");
    // GPUI snaps both edges to device pixels after laying out the image.
    let device_pixel = cx.update(|window, _| px(1.0 / window.scale_factor()));
    assert_eq!(level(cx), "Fit");
    assert!((frame.size.width / 2.0 - frame.size.height).abs() <= device_pixel);
    assert_eq!(bounds(cx, "inspector-image"), frame);
    assert_eq!(caption.top(), frame.bottom());
    assert!(bounds(cx, "inspector-properties").top() >= caption.bottom());

    for (control, label, factor) in [
        ("inspector-zoom-in", "100%", 1.0),
        ("inspector-zoom-in", "150%", 1.5),
        ("inspector-zoom-in", "200%", 2.0),
        ("inspector-zoom-in", "200%", 2.0),
        ("inspector-zoom-out", "150%", 1.5),
    ] {
        click(cx, control);
        assert_eq!(level(cx), label);
        assert_eq!(bounds(cx, "inspector-image-frame"), frame);
        let pixels = bounds(cx, "inspector-image").size;
        assert!((pixels.width - px(600.0 * factor)).abs() <= device_pixel);
        assert!((pixels.height - px(300.0 * factor)).abs() <= device_pixel);
    }
    let before_scroll = bounds(cx, "inspector-image");
    assert_eq!(before_scroll.origin, frame.origin);
    for (x, y) in [(-1.0, 0.0), (0.0, -1.0)] {
        cx.simulate_event(ScrollEvent {
            position: frame.center(),
            delta: ScrollDelta::Lines(point(x, y)),
            ..Default::default()
        });
        cx.run_until_parked();
    }
    let scrolled = bounds(cx, "inspector-image");
    assert!(scrolled.left() < before_scroll.left());
    assert!(scrolled.top() < before_scroll.top());

    click(cx, "inspector-zoom-fit");
    assert_eq!(level(cx), "Fit");
    assert_eq!(bounds(cx, "inspector-image"), frame);

    click(cx, "inspector-zoom-in");
    click(cx, "inspector-zoom-out");
    click(cx, "inspector-zoom-out");
    assert_eq!(level(cx), "Fit");
    click(cx, "inspector-zoom-in");
    assert_eq!(level(cx), "100%");
    assert!(list_focused(&workspace, cx));

    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(
        shown_path(&workspace, cx),
        Some(dir.path().join("portrait.png"))
    );
    let portrait = bounds(cx, "inspector-image-frame");
    assert_eq!(level(cx), "Fit");
    assert_eq!(portrait.size.height, portrait.size.width);
    let fitted = bounds(cx, "inspector-image");
    assert_eq!(fitted.size.height, portrait.size.height);
    assert!((fitted.size.width - fitted.size.height / 2.0).abs() <= device_pixel);
    assert!((fitted.center().x - portrait.center().x).abs() <= device_pixel);
    assert_eq!(
        bounds(cx, "inspector-image-caption").top(),
        portrait.bottom()
    );
    assert!(bounds(cx, "inspector-properties").bottom() <= bounds(cx, "inspector-dock").bottom());

    cx.simulate_resize(size(px(960.0), px(440.0)));
    cx.run_until_parked();
    let short = bounds(cx, "inspector-image-frame");
    assert!(short.size.height < portrait.size.height);
    let fitted = bounds(cx, "inspector-image");
    assert!((fitted.size.width - fitted.size.height / 2.0).abs() <= device_pixel);
    assert!(bounds(cx, "inspector-properties").bottom() <= bounds(cx, "inspector-dock").bottom());
}

#[gpui_kit::test]
fn ctrl_i_and_space_toggle_the_dock_and_keep_list_focus(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (workspace, cx) = open(cx, dir.path());

    for key in ["ctrl-i", "space"] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert!(inspector_open(&workspace, cx), "{key} opens the dock");
        assert!(rendered(cx, "inspector-dock"));
        assert!(list_focused(&workspace, cx), "{key} keeps list focus");

        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert!(!inspector_open(&workspace, cx), "{key} closes the dock");
        assert!(!rendered(cx, "inspector-dock"));
        assert!(list_focused(&workspace, cx));
    }
}

/// The filter and address inputs sit outside the list, so inline rename is the case
/// where `!Input` in the binding context matters.
#[gpui_kit::test]
fn space_types_into_inputs_instead_of_toggling(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (workspace, cx) = open(cx, dir.path());

    cx.simulate_keystrokes("down down f2");
    cx.run_until_parked();
    let renaming = cx.update(|_, cx| {
        let pane = workspace.read(cx).active_pane(cx);
        pane.read(cx).rename_input("notes.txt").is_some()
    });
    assert!(renaming, "F2 opens the inline editor");
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    assert!(
        !inspector_open(&workspace, cx),
        "space in rename must not toggle"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    cx.simulate_keystrokes("ctrl-f space");
    cx.run_until_parked();
    assert!(
        !inspector_open(&workspace, cx),
        "space in the filter must not toggle"
    );
}

/// The dock is removed on click; keys must still reach the workspace afterwards.
#[gpui_kit::test]
fn close_button_hides_the_dock_and_keys_still_work(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (workspace, cx) = open(cx, dir.path());
    cx.simulate_keystrokes("ctrl-i");
    cx.run_until_parked();

    let close = cx.debug_bounds("inspector-close").expect("close button");
    cx.simulate_click(close.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(!inspector_open(&workspace, cx));

    cx.simulate_keystrokes("ctrl-i");
    cx.run_until_parked();
    assert!(
        inspector_open(&workspace, cx),
        "ctrl-i reopens after a click"
    );
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert!(status(&workspace, cx, |s| matches!(s, Status::Ready(_))));
}

#[gpui_kit::test]
fn show_inspector_opens_and_never_closes(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (workspace, cx) = open(cx, dir.path());

    for _ in 0..2 {
        cx.dispatch_action(ShowInspector);
        cx.run_until_parked();
        assert!(inspector_open(&workspace, cx));
    }
}

#[gpui_kit::test]
fn shows_prompt_preview_properties_and_selection_count(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (workspace, cx) = open(cx, dir.path());

    cx.simulate_keystrokes("ctrl-i");
    cx.run_until_parked();
    assert!(status(&workspace, cx, |s| s == Status::Empty));
    assert!(rendered(cx, "inspector-empty"));

    cx.simulate_keystrokes("down down");
    cx.run_until_parked();
    assert_eq!(
        shown_path(&workspace, cx),
        Some(dir.path().join("notes.txt"))
    );
    let text = cx.update(|_, cx| {
        let inspector = workspace.read(cx).inspector().expect("inspector open");
        inspector.read(cx).preview_text().map(str::to_owned)
    });
    assert_eq!(text.as_deref(), Some("first line\nsecond line\n"));
    assert!(rendered(cx, "inspector-text"));
    assert!(rendered(cx, "inspector-properties"));

    cx.simulate_keystrokes("shift-down");
    cx.run_until_parked();
    assert!(status(&workspace, cx, |s| s == Status::Many(2)));
    assert!(rendered(cx, "inspector-multi"));
    assert!(!rendered(cx, "inspector-text"));
}

/// Long lines wrap inside the inset frame by default; the wrap chip switches to one
/// row per line with horizontal scrolling and back, and leaves the list focused.
#[gpui_kit::test]
fn text_preview_wraps_by_default_and_toggles_to_scrolling(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    fs::write(dir.path().join("long.txt"), "word ".repeat(2000)).expect("write");
    fs::write(dir.path().join("short.txt"), "short").expect("write");
    let (workspace, cx) = open(cx, dir.path());
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(960.0), gpui_kit::px(640.0)));
    cx.simulate_keystrokes("down ctrl-i");
    cx.run_until_parked();
    assert_eq!(
        shown_path(&workspace, cx),
        Some(dir.path().join("long.txt"))
    );

    let bounds = |cx: &mut VisualTestContext, selector| {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not rendered"))
    };
    let dock = bounds(cx, "inspector-dock");
    let frame = bounds(cx, "inspector-text-frame");
    // The scroll content: as wide as the frame when wrapping, as wide as the longest
    // line when scrolling.
    let wrapped = bounds(cx, "inspector-text");
    assert_eq!(frame.right(), dock.right());
    assert!(
        wrapped.left() > frame.left() && wrapped.right() < frame.right(),
        "the preview has no inset from the dock"
    );

    let chip = bounds(cx, "inspector-wrap").center();
    cx.simulate_click(chip, Modifiers::none());
    cx.run_until_parked();
    let scrolled = bounds(cx, "inspector-text");
    assert!(
        scrolled.size.width > frame.size.width,
        "without wrapping, a long line scrolls past the frame"
    );
    assert!(
        wrapped.size.height > scrolled.size.height,
        "wrapping breaks the long line into rows instead of cutting it"
    );
    assert!(list_focused(&workspace, cx), "the chip keeps list focus");

    // The choice holds across selections.
    cx.simulate_keystrokes("down up");
    cx.run_until_parked();
    assert_eq!(
        shown_path(&workspace, cx),
        Some(dir.path().join("long.txt"))
    );
    assert_eq!(bounds(cx, "inspector-text").size, scrolled.size);

    let chip = bounds(cx, "inspector-wrap").center();
    cx.simulate_click(chip, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(bounds(cx, "inspector-text"), wrapped);
}

/// Two changes in separate updates with no parking between them: the first load is
/// still pending when the selection clears, and its result must not land.
#[gpui_kit::test]
fn a_load_superseded_mid_flight_never_shows(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (workspace, cx) = open(cx, dir.path());
    cx.dispatch_action(ShowInspector);
    cx.run_until_parked();

    let pane = cx.update(|_, cx| workspace.read(cx).active_pane(cx));
    pane.update(cx, |pane, cx| pane.move_cursor_to(1, false, cx));
    let loading = status(&workspace, cx, |s| matches!(s, Status::Loading(_)));
    assert!(loading, "selecting a file starts a load");

    pane.update(cx, |pane, cx| pane.clear_selection(cx));
    cx.run_until_parked();

    assert!(status(&workspace, cx, |s| s == Status::Empty));
    assert!(rendered(cx, "inspector-empty"));
    let text = cx.update(|_, cx| {
        let inspector = workspace.read(cx).inspector().expect("inspector open");
        inspector.read(cx).preview_text().is_some()
    });
    assert!(!text, "the superseded snapshot is not kept");
}

#[gpui_kit::test]
fn follows_the_active_panel_and_tab(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (workspace, cx) = open(cx, dir.path());
    cx.simulate_keystrokes("ctrl-i down down");
    cx.run_until_parked();
    assert_eq!(
        shown_path(&workspace, cx),
        Some(dir.path().join("notes.txt"))
    );

    // The new panel has no cursor row; switching back shows the first panel's again.
    cx.dispatch_action(ToggleSplit);
    cx.run_until_parked();
    assert!(status(&workspace, cx, |s| s == Status::Empty));
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    assert_eq!(
        shown_path(&workspace, cx),
        Some(dir.path().join("other.txt"))
    );
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(
        shown_path(&workspace, cx),
        Some(dir.path().join("notes.txt"))
    );

    // A new tab in the active panel starts with nothing selected.
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    assert!(status(&workspace, cx, |s| s == Status::Empty));
    cx.simulate_keystrokes("ctrl-shift-tab");
    cx.run_until_parked();
    assert_eq!(
        shown_path(&workspace, cx),
        Some(dir.path().join("notes.txt"))
    );
}

#[gpui_kit::test]
fn inspector_execute_toggle_does_not_change_a_replacement(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let dir = sample_folder();
    let file = dir.path().join("notes.txt");
    let (ws, cx) = open(cx, dir.path());
    cx.simulate_resize(size(px(1150.), px(880.)));
    cx.simulate_keystrokes("down down ctrl-i");
    cx.run_until_parked();
    assert_eq!(shown_path(&ws, cx), Some(file.clone()));
    let toggle = cx.debug_bounds("toggle-owner-execute").unwrap();
    fs::rename(&file, dir.path().join("moved")).unwrap();
    fs::write(&file, b"new").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    cx.simulate_click(toggle.center(), Modifiers::none());
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert!(ws.read(cx).overlay_open());
        assert!(!ws.read(cx).file_operations().read(cx).is_busy());
    });
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[gpui_kit::test]
async fn checksum_follows_one_entry_and_drops_on_navigation(cx: &mut TestAppContext) {
    let dir = sample_folder();
    fs::write(dir.path().join("notes.txt"), "abc").unwrap();
    let (workspace, cx) = open(cx, dir.path());
    cx.simulate_keystrokes("down down ctrl-alt-h");
    cx.run_until_parked();
    cx.update(|_, cx| {
        let inspector = workspace.read(cx).inspector().unwrap().read(cx);
        assert_eq!(
            inspector.checksum(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
    });
    cx.update(|_, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("kept".into())));
    fs::write(dir.path().join("notes.txt"), "changed contents").unwrap();
    cx.simulate_keystrokes("ctrl-alt-h");
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("kept")
        );
        assert!(
            workspace
                .read(cx)
                .inspector()
                .unwrap()
                .read(cx)
                .checksum()
                .is_none()
        );
    });
    cx.simulate_keystrokes("f5");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-alt-h");
    cx.run_until_parked();
    assert_eq!(
        shown_path(&workspace, cx),
        Some(dir.path().join("notes.txt"))
    );
    cx.update(|_, cx| {
        assert_eq!(
            workspace.read(cx).inspector().unwrap().read(cx).checksum(),
            Some("e4078bc2d702296df11a8d0e26ef334e7d25eab72a88f5c36036136c8cec0349")
        )
    });
    cx.update(|window, cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("still here".into()));
        for key in ["ctrl-alt-h", "down"] {
            window.dispatch_keystroke(gpui_kit::Keystroke::parse(key).unwrap(), cx);
        }
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some("still here")
        )
    });
    assert_eq!(
        shown_path(&workspace, cx),
        Some(dir.path().join("other.txt"))
    );
    cx.update(|_, cx| {
        let inspector = workspace.read(cx).inspector().unwrap().read(cx);
        assert_eq!(inspector.checksum(), None);
    });
}
