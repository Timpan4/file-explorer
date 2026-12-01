//! Entrances and value transitions: settled at once by default, played frame by
//! frame after `motion::enable`, and skipped again under reduce motion.

use file_explorer::Workspace;
use file_explorer::motion::{self, Speed};
use gpui_kit::base::Root;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers, Pixels, Render,
    TestAppContext, VisualTestContext, Window, div, px, size,
};
use std::cell::Cell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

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

fn sample_folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    fs::write(dir.path().join("notes.txt"), "first line\n").expect("write");
    fs::write(dir.path().join("other.txt"), "other").expect("write");
    dir
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not rendered"))
}

/// The theme tokens the helpers read, in window units.
struct Tokens {
    fast: Duration,
    normal: Duration,
    medium: Pixels,
    device_pixel: Pixels,
}

fn tokens(cx: &mut VisualTestContext) -> Tokens {
    cx.update(|window, cx| {
        let motion = &cx.theme().motion;
        Tokens {
            fast: motion.duration_fast,
            normal: motion.duration_normal,
            medium: motion.distance_medium.to_pixels(window.rem_size()),
            device_pixel: px(1.0 / window.scale_factor()),
        }
    })
}

/// Moves the clock, then delivers the frame the running animations asked for.
/// A test window has no frame loop of its own.
fn play(cx: &mut VisualTestContext, time: Duration) {
    cx.executor().advance_clock(time);
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    cx.run_until_parked();
}

fn toggle_palette(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();
}

fn toggle_inspector(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("ctrl-i");
    cx.run_until_parked();
}

/// Opens and closes the palette with motion off and returns where its panel rests.
fn settled_panel(cx: &mut VisualTestContext) -> Bounds<Pixels> {
    assert!(!cx.update(|_, cx| motion::enabled(cx)));
    toggle_palette(cx);
    let settled = bounds(cx, "overlay-panel");
    toggle_palette(cx);
    assert!(cx.debug_bounds("overlay-panel").is_none());
    settled
}

#[gpui_kit::test]
fn overlays_open_settled_while_motion_is_off(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (_workspace, cx) = open(cx, dir.path());
    let tokens = tokens(cx);

    toggle_palette(cx);
    let first = bounds(cx, "overlay-panel");
    play(cx, tokens.fast * 2);

    assert_eq!(bounds(cx, "overlay-panel"), first);
}

#[gpui_kit::test]
fn an_overlay_drops_in_once_and_replays_when_reopened(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (_workspace, cx) = open(cx, dir.path());
    let tokens = tokens(cx);
    let settled = settled_panel(cx);
    cx.update(|_, cx| motion::enable(cx));
    assert!(cx.update(|_, cx| motion::enabled(cx)));

    toggle_palette(cx);
    let start = bounds(cx, "overlay-panel");
    let lift = settled.top() - start.top();
    assert!(
        lift > px(0.0) && lift <= tokens.medium + tokens.device_pixel,
        "the panel starts {lift:?} above its place; the token is {:?}",
        tokens.medium
    );
    assert_eq!(start.left(), settled.left());
    assert_eq!(start.size, settled.size);

    play(cx, tokens.fast * 2);
    assert_eq!(bounds(cx, "overlay-panel"), settled);

    // A query re-renders the overlay; the entrance must not start over.
    cx.simulate_input("sel");
    cx.run_until_parked();
    assert_eq!(bounds(cx, "overlay-panel").top(), settled.top());

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    toggle_palette(cx);
    assert!(bounds(cx, "overlay-panel").top() < settled.top());
}

#[gpui_kit::test]
fn reduce_motion_skips_the_entrance(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (_workspace, cx) = open(cx, dir.path());
    let settled = settled_panel(cx);
    cx.update(|_, cx| {
        motion::enable(cx);
        cx.set_reduce_motion(true);
    });
    assert!(!cx.update(|_, cx| motion::enabled(cx)));

    toggle_palette(cx);
    assert_eq!(bounds(cx, "overlay-panel"), settled);
    toggle_palette(cx);

    cx.update(|_, cx| cx.set_reduce_motion(false));
    toggle_palette(cx);
    assert!(bounds(cx, "overlay-panel").top() < settled.top());
}

#[gpui_kit::test]
fn the_inspector_content_slides_in_while_the_dock_keeps_its_place(cx: &mut TestAppContext) {
    let dir = sample_folder();
    let (_workspace, cx) = open(cx, dir.path());
    let tokens = tokens(cx);
    cx.simulate_keystrokes("down");
    toggle_inspector(cx);
    let dock = bounds(cx, "inspector-dock");
    let settled = bounds(cx, "inspector-content");
    assert_eq!(settled.right(), dock.right());
    toggle_inspector(cx);
    assert!(cx.debug_bounds("inspector-dock").is_none());
    cx.update(|_, cx| motion::enable(cx));

    toggle_inspector(cx);
    let start = bounds(cx, "inspector-content");
    let shift = start.left() - settled.left();
    assert!(
        shift > px(0.0) && shift <= tokens.medium + tokens.device_pixel,
        "the content starts {shift:?} right of its place; the token is {:?}",
        tokens.medium
    );
    assert_eq!(start.top(), settled.top());
    assert_eq!(start.size, settled.size);
    assert_eq!(bounds(cx, "inspector-dock"), dock);

    play(cx, tokens.normal * 2);
    assert_eq!(bounds(cx, "inspector-content"), settled);
    assert_eq!(bounds(cx, "inspector-dock"), dock);

    // Following the cursor re-renders the dock; the entrance must not start over.
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(bounds(cx, "inspector-content"), settled);
}

fn write_png(path: &Path, width: u32, height: u32) {
    image::RgbImage::from_pixel(width, height, image::Rgb([32, 96, 160]))
        .save(path)
        .expect("write PNG");
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let center = bounds(cx, selector).center();
    cx.simulate_click(center, Modifiers::none());
    cx.run_until_parked();
}

#[gpui_kit::test]
fn an_image_preview_keeps_its_layout_while_it_fades_in(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    write_png(&dir.path().join("landscape.png"), 600, 300);
    let (_workspace, cx) = open(cx, dir.path());
    cx.simulate_resize(size(px(960.0), px(720.0)));
    let tokens = tokens(cx);
    cx.simulate_keystrokes("down");
    toggle_inspector(cx);
    let frame = bounds(cx, "inspector-image-frame");
    let fitted = bounds(cx, "inspector-image");
    assert_eq!(fitted, frame);
    click(cx, "inspector-zoom-in");
    let actual = bounds(cx, "inspector-image");
    assert_ne!(actual.size, fitted.size);
    toggle_inspector(cx);
    cx.update(|_, cx| motion::enable(cx));

    // Zoom while the dock and the picture are still arriving: the picture is
    // offset with the dock content but already has its zoomed size.
    toggle_inspector(cx);
    assert_eq!(bounds(cx, "inspector-image").size, fitted.size);
    click(cx, "inspector-zoom-in");
    assert_eq!(bounds(cx, "inspector-image").size, actual.size);
    assert_eq!(bounds(cx, "inspector-image-frame").size, frame.size);

    play(cx, tokens.normal * 2);
    assert_eq!(bounds(cx, "inspector-image-frame"), frame);
    assert_eq!(bounds(cx, "inspector-image"), actual);

    click(cx, "inspector-zoom-fit");
    assert_eq!(bounds(cx, "inspector-image-frame"), frame);
    assert_eq!(bounds(cx, "inspector-image"), fitted);
}

#[gpui_kit::test]
async fn the_queue_bar_settles_where_it_sits_without_motion(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().canonicalize().expect("canonical temp dir");
    fs::write(root.join("file.txt"), "file").expect("write");
    // The transfer runs on a real thread.
    cx.executor().allow_parking();
    let (workspace, cx) = open(cx, &root);
    let tokens = tokens(cx);
    let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());

    cx.simulate_keystrokes("ctrl-a ctrl-d");
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    cx.run_until_parked();
    let settled = bounds(cx, "file-ops-bar");
    click(cx, "file-ops-dismiss");
    assert!(cx.debug_bounds("file-ops-bar").is_none());
    cx.update(|_, cx| motion::enable(cx));

    cx.simulate_keystrokes("ctrl-a ctrl-d");
    cx.condition(&queue, |queue, _| !queue.is_busy()).await;
    cx.run_until_parked();
    // Waiting on the transfer moves the clock by real time, so only the end
    // state is deterministic here.
    play(cx, tokens.fast * 2);

    assert_eq!(bounds(cx, "file-ops-bar"), settled);
}

/// Samples one transition on every render and keeps the latest value.
struct Probe {
    target: f32,
    sampled: Rc<Cell<f32>>,
}

impl Render for Probe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sampled
            .set(motion::value("probe", self.target, Speed::Fast, window, cx));
        div()
    }
}

/// A probe mounted at `target`. `setup` runs after the theme is installed and
/// before the first render.
fn probe(
    cx: &mut TestAppContext,
    target: f32,
    setup: impl FnOnce(&mut gpui_kit::App),
) -> (Entity<Probe>, Rc<Cell<f32>>, &mut VisualTestContext) {
    cx.update(|cx| {
        file_explorer::init(cx);
        setup(cx);
    });
    let sampled = Rc::new(Cell::new(f32::NAN));
    let (view, cx) = cx.add_window_view({
        let sampled = sampled.clone();
        move |_, _| Probe { target, sampled }
    });
    cx.run_until_parked();
    (view, sampled, cx)
}

fn retarget(view: &Entity<Probe>, target: f32, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        view.update(cx, |probe, cx| {
            probe.target = target;
            cx.notify();
        })
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_value_follows_its_target_at_once_while_motion_is_off(cx: &mut TestAppContext) {
    let (view, sampled, cx) = probe(cx, 0.0, |_| {});
    assert_eq!(sampled.get(), 0.0);

    retarget(&view, 1.0, cx);

    assert_eq!(sampled.get(), 1.0);
}

#[gpui_kit::test]
fn a_value_adopts_its_first_target_and_eases_to_the_next(cx: &mut TestAppContext) {
    let (view, sampled, cx) = probe(cx, 1.0, motion::enable);
    let fast = tokens(cx).fast;
    assert_eq!(sampled.get(), 1.0, "nothing animates on mount");

    retarget(&view, 0.0, cx);
    play(cx, fast / 2);
    let midway = sampled.get();
    assert!(
        midway > 0.0 && midway < 1.0,
        "halfway through, the value is {midway}"
    );

    play(cx, fast * 2);
    assert_eq!(sampled.get(), 0.0);
}

#[gpui_kit::test]
fn a_value_jumps_to_its_target_under_reduce_motion(cx: &mut TestAppContext) {
    let (view, sampled, cx) = probe(cx, 1.0, |cx| {
        motion::enable(cx);
        cx.set_reduce_motion(true);
    });

    retarget(&view, 0.0, cx);

    assert_eq!(sampled.get(), 0.0);
}
