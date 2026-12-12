//! Real GPUI/Wayland workspace benchmark. Run with scripts/bench-wayland.sh.
//! Observe a rendered view, not just worker completion. No persistent telemetry.
use file_explorer::{
    Workspace,
    pane::{LoadState, Pane},
    persistence::{AppLocations, StartupState},
};
use file_explorer_core::SortField;
use file_explorer_fs::state_store::Locations;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, MouseMoveEvent, ParentElement as _,
    PlatformInput, Render, ScrollDelta, ScrollEvent, Styled as _, Subscription, TitlebarOptions,
    Window, WindowBounds, WindowDecorations, WindowOptions, base::Root, div, point, px, size,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[path = "bench_workspace/presentation.rs"]
mod presentation;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Startup,
    Load,
    Sort,
    Filter,
    Reset,
    Cut,
    Scroll,
    Empty,
    Missing,
    Cancel,
    Drain,
}

struct Probe {
    workspace: Entity<Workspace>,
    pane: Entity<Pane>,
    _subscription: Subscription,
    empty: PathBuf,
    large: PathBuf,
    expected: usize,
    runs: usize,
    run: usize,
    stage: Stage,
    started: Instant,
    first: Option<Duration>,
    full: Option<Duration>,
    loaded_rows: usize,
    frame_count: usize,
    min_fps: u16,
    passed: std::rc::Rc<std::cell::Cell<bool>>,
    passive: bool,
    recorder: Option<presentation::Recorder>,
    frames: Vec<(Duration, Duration)>,
    previous_offset: f32,
    dispatched_step: Option<f32>,
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

struct Frame {
    started: Instant,
    visible: usize,
    entries: usize,
    provisional: bool,
    ready: bool,
    settled: bool,
    failed: bool,
}

impl Render for Probe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pane.read(cx);
        let frame = Frame {
            started: Instant::now(),
            visible: if p.is_showing_previous_folder() {
                0
            } else {
                p.rows().len()
            },
            entries: p.entries().len(),
            provisional: p.is_provisional(),
            ready: matches!(p.load_state(), LoadState::Ready { .. }),
            settled: !p.is_loading() && !p.projection_pending(),
            failed: matches!(p.load_state(), LoadState::Failed(_)),
        };
        if self.dispatched_step.is_some()
            && let Err(error) = self
                .recorder
                .as_mut()
                .expect("scroll timer")
                .request(window)
        {
            eprintln!("Cannot request presentation timestamp: {error:#}");
            cx.quit();
            return div().size_full().child(self.workspace.clone());
        }
        let this = cx.weak_entity();
        // GPUI drains deferred callbacks after the draw. Keep the observations
        // belonging to that exact frame, even when a worker finishes meanwhile.
        window.defer(cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| this.rendered(frame, window, cx));
        });
        div().size_full().child(self.workspace.clone())
    }
}

impl Probe {
    fn begin(&mut self, stage: Stage) {
        self.stage = stage;
        self.started = Instant::now();
    }

    fn show_large(&mut self, cx: &mut Context<Self>) {
        self.run += 1;
        self.first = None;
        self.full = None;
        self.begin(Stage::Load);
        self.pane
            .update(cx, |p, cx| p.navigate(self.large.clone(), cx));
    }

    fn rendered(&mut self, frame: Frame, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        if frame.started < self.started {
            return;
        }
        let elapsed = now.duration_since(self.started);
        assert!(
            !frame.failed || self.stage == Stage::Missing,
            "unexpected failed load"
        );
        match self.stage {
            Stage::Startup if frame.ready && frame.settled => {
                assert_eq!(frame.entries, 0);
                assert!(window.viewport_size().width > px(0.));
                println!("startup_empty_ms {:.3}", ms(elapsed));
                println!(
                    "output {:?} active {} power {:?} thermal {:?} GPU {:?} size {:?}",
                    window.refresh_interval(cx),
                    window.is_window_active(),
                    cx.power_mode(),
                    cx.thermal_state(),
                    window.gpu_specs(),
                    window.viewport_size()
                );
                self.show_large(cx);
            }
            Stage::Load => {
                if frame.visible > 0 && self.first.is_none() {
                    let scroll = self.pane.read(cx).scroll.0.borrow();
                    assert!(scroll.base_handle.bounds().size.height > px(0.));
                    self.first = Some(elapsed);
                    println!(
                        "run {} first_visible_ms {:.3} rows {} provisional {}",
                        self.run,
                        ms(elapsed),
                        frame.visible,
                        frame.provisional
                    );
                }
                if !frame.ready {
                    return;
                }
                assert_eq!(frame.entries, self.expected);
                assert!(self.first.is_some() && !frame.provisional);
                let full = *self.full.get_or_insert(elapsed);
                if !frame.settled {
                    return;
                }
                self.loaded_rows = frame.visible;
                assert!(
                    self.pane
                        .read(cx)
                        .entries()
                        .iter()
                        .all(|e| e.metadata.is_some())
                );
                println!(
                    "run {} full_names_ms {:.3} metadata_ms {:.3}",
                    self.run,
                    ms(full),
                    ms(elapsed)
                );
                self.begin(Stage::Sort);
                self.pane.update(cx, |p, cx| p.sort_by(SortField::Type, cx));
            }
            Stage::Sort if frame.settled => {
                assert_eq!(frame.visible, self.loaded_rows);
                assert_eq!(self.pane.read(cx).sort().field, SortField::Type);
                println!("run {} type_sort_ms {:.3}", self.run, ms(elapsed));
                self.begin(Stage::Filter);
                self.pane.update(cx, |p, cx| p.set_filter("report", cx));
            }
            Stage::Filter if frame.settled => {
                assert!(frame.visible > 0 && frame.visible < self.loaded_rows);
                println!(
                    "run {} filter_ms {:.3} matches {}",
                    self.run,
                    ms(elapsed),
                    frame.visible
                );
                self.begin(Stage::Reset);
                self.pane.update(cx, |p, cx| {
                    p.set_filter("", cx);
                    p.sort_by(SortField::Name, cx);
                });
            }
            Stage::Reset if frame.settled => {
                assert_eq!(frame.visible, self.loaded_rows);
                if self.run < self.runs {
                    self.begin(Stage::Empty);
                    self.pane
                        .update(cx, |p, cx| p.navigate(self.empty.clone(), cx));
                } else if std::env::var_os("EXPLORER_BENCH_CUT").is_some_and(|v| v == "1") {
                    // This process has no native clipboard adapter. Exercise
                    // file markers without publishing a desktop selection.
                    self.begin(Stage::Cut);
                    self.pane.update(cx, |p, cx| {
                        p.click_row(self.loaded_rows / 2, false, false, cx);
                        p.click_row(self.loaded_rows - 1, false, true, cx);
                    });
                    window.dispatch_action(Box::new(file_explorer::actions::CutSelection), cx);
                } else {
                    self.start_scroll(window, cx);
                }
            }
            Stage::Cut => {
                let p = self.pane.read(cx);
                let ws = self.workspace.read(cx);
                let path = p.entry_path(p.rows()[self.loaded_rows - 1]);
                if ws.is_cut(&path, cx) {
                    assert!(!ws.is_cut(&p.entry_path(p.rows()[0]), cx));
                    println!("cut_markers {}", p.selection().len());
                    self.start_scroll(window, cx);
                }
            }
            Stage::Scroll => {
                let offset =
                    -f32::from(self.pane.read(cx).scroll.0.borrow().base_handle.offset().y);
                let Some(step) = self.dispatched_step.take() else {
                    return;
                };
                assert!(
                    file_explorer_drag_icon::submission::take_success(),
                    "no successful renderer submission for the scroll frame"
                );
                assert!(
                    offset > self.previous_offset,
                    "scroll stalled at {offset}px (previous {}px, requested {step}px)",
                    self.previous_offset
                );
                self.previous_offset = offset;
                self.frames
                    .push((elapsed, now.duration_since(frame.started)));
                if self.frames.len() < self.frame_count {
                    self.scroll(window, cx);
                } else {
                    self.begin(Stage::Empty);
                    self.pane
                        .update(cx, |p, cx| p.navigate(self.empty.clone(), cx));
                }
            }
            Stage::Empty if frame.ready && frame.settled => {
                assert_eq!(frame.entries, 0);
                println!("run {} empty_ms {:.3}", self.run, ms(elapsed));
                if self.run < self.runs {
                    self.show_large(cx);
                } else {
                    self.begin(Stage::Missing);
                    self.pane
                        .update(cx, |p, cx| p.navigate(self.empty.join("missing"), cx));
                }
            }
            Stage::Missing if frame.failed => {
                assert_eq!(frame.visible, 0);
                println!("error_ms {:.3}", ms(elapsed));
                self.begin(Stage::Cancel);
                self.pane.update(cx, |p, cx| {
                    p.navigate(self.large.clone(), cx);
                    p.navigate(self.empty.clone(), cx);
                });
            }
            Stage::Cancel if frame.ready && frame.settled => {
                assert_eq!(self.pane.read(cx).dir(), self.empty);
                assert_eq!(frame.entries, 0);
                println!("cancel_to_empty_ms {:.3}", ms(elapsed));
                self.begin(Stage::Drain);
                self.drain_feedback(cx);
            }
            _ => {}
        }
    }

    fn drain_feedback(&mut self, cx: &mut Context<Self>) {
        let pending = match self.recorder.as_mut().expect("scroll recorder").pending() {
            Ok(pending) => pending,
            Err(error) => {
                eprintln!("Cannot read Wayland presentation feedback: {error:#}");
                cx.quit();
                return;
            }
        };
        if pending > 0 {
            if self.started.elapsed() >= Duration::from_secs(2) {
                eprintln!("Timed out waiting for {pending} presentation results");
                cx.quit();
                return;
            }
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(5))
                    .await;
                this.update(cx, |this, cx| this.drain_feedback(cx)).ok();
            })
            .detach();
            return;
        }
        match self.report_frames() {
            Ok(fps) if fps >= f64::from(self.min_fps) => {
                self.passed.set(true);
                println!("BENCHMARK_COMPLETE");
            }
            Ok(fps) => println!(
                "Presented {fps:.3} fps, below the requested {} fps",
                self.min_fps
            ),
            Err(error) => eprintln!("Cannot measure presentation timing: {error:#}"),
        }
        cx.quit();
    }

    fn start_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        println!(
            "scrolling {:?} active {} power {:?} thermal {:?}",
            window.refresh_interval(cx),
            window.is_window_active(),
            cx.power_mode(),
            cx.thermal_state()
        );
        match presentation::Recorder::new(window) {
            Ok(recorder) => {
                self.recorder = Some(recorder);
                self.scroll(window, cx);
            }
            Err(error) => {
                eprintln!("Cannot attach presentation timing: {error:#}");
                cx.quit();
            }
        }
    }

    fn scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.begin(Stage::Scroll);
        cx.on_next_frame(window, |this, window, cx| {
            assert_eq!(
                window.is_window_active(),
                !this.passive,
                "unexpected benchmark focus"
            );
            let (position, step) = {
                let scroll = this.pane.read(cx).scroll.0.borrow();
                let bounds = scroll.base_handle.bounds();
                let height = scroll
                    .last_item_size
                    .expect("laid out list")
                    .contents
                    .height;
                let row_height = f32::from(height) / this.loaded_rows as f32;
                // Leave room for the viewport even in a small fixture.
                let available = f32::from(height - bounds.size.height);
                let step = (row_height * 3.).min((available / this.frame_count as f32).floor());
                if step<1. {
                    eprintln!("Not enough scroll travel for {} frames ({available:.0} px available). Increase the file count or reduce EXPLORER_BENCH_FRAMES.",this.frame_count);
                    cx.quit();
                    return;
                }
                (bounds.center(), step)
            };
            // The unfocused layer needs sustained pointer input to exercise
            // GPUI's normal high-rate path. Always count one offset per draw.
            let events = if this.passive { 3 } else { 1 };
            if this.frames.is_empty() {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
                println!("scroll_step_px {step:.2} events_per_draw {events}");
            }
            this.dispatched_step = Some(step);
            for _ in 0..events {
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta: ScrollDelta::Pixels(point(px(0.), px(-step / events as f32))),
                        ..Default::default()
                    }),
                    cx,
                );
            }
            cx.notify();
        });
    }

    fn report_frames(&mut self) -> anyhow::Result<f64> {
        let n = self.frames.len();
        let stats = self.recorder.take().expect("scroll recorder").finish(n)?;
        let mut draws: Vec<_> = self.frames.iter().map(|f| f.1).collect();
        let mut intervals = stats.intervals;
        let distinct = intervals.len() + 1;
        let elapsed = intervals.iter().sum::<Duration>().as_secs_f64();
        let fps = intervals.len() as f64 / elapsed;
        let wall_time = self
            .frames
            .iter()
            .map(|f| f.0)
            .sum::<Duration>()
            .as_secs_f64();
        let draw_rate = n as f64 / wall_time;
        // Don't let a run with discards at either edge pass on a short burst.
        let delivered = distinct as f64 / wall_time;
        intervals.sort_unstable();
        draws.sort_unstable();
        let over = |times: &[Duration]| {
            times
                .iter()
                .filter(|d| d.as_secs_f64() > 1.0 / 120.0)
                .count()
        };
        let pct = |times: &[Duration], percent: usize| {
            ms(times[(times.len() * percent).div_ceil(100) - 1])
        };
        println!(
            "scroll frames {n} drawn_fps {draw_rate:.2} draw_p50_ms {:.3} draw_p95_ms {:.3} draw_over_budget {}",
            pct(&draws, 50),
            pct(&draws, 95),
            over(&draws)
        );
        println!(
            "presented frames {distinct} discarded {} coalesced {} fps {fps:.2} interval_p50_ms {:.3} interval_p95_ms {:.3} interval_p99_ms {:.3} intervals_over_budget {} delivered_fps {delivered:.2}",
            stats.discarded,
            stats.coalesced,
            pct(&intervals, 50),
            pct(&intervals, 95),
            pct(&intervals, 99),
            over(&intervals)
        );
        Ok(fps.min(delivered))
    }
}

/// Use the same pacing as a normal Explorer window on a particular monitor,
/// without changing keyboard focus, intercepting clicks or reserving screen space.
fn passive_output(cx: &App, rate_mhz: u32, options: &mut WindowOptions) -> anyhow::Result<()> {
    use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
    let mut matching = cx.displays().into_iter().filter(|display| {
        display
            .refresh_interval()
            .is_some_and(|dt| (1000. / dt.as_secs_f64()).round() as u32 == rate_mhz)
    });
    let display = matching
        .next()
        .ok_or_else(|| anyhow::anyhow!("no output at {rate_mhz} mHz"))?;
    anyhow::ensure!(
        matching.next().is_none(),
        "multiple outputs at {rate_mhz} mHz"
    );
    options.display_id = Some(display.id());
    options.focus = false;
    options.kind = gpui_kit::WindowKind::LayerShell(LayerShellOptions {
        namespace: "dev.file-explorer.Benchmark".into(),
        layer: Layer::Top,
        keyboard_interactivity: KeyboardInteractivity::None,
        anchor: Anchor::LEFT | Anchor::TOP,
        exclusive_zone: Some(px(0.)),
        ..Default::default()
    });
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let started = Instant::now();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [large, empty, expected, runs] = args.as_slice() else {
        anyhow::bail!("Usage: bench_workspace FIXTURE EMPTY_DIRECTORY ENTRIES RUNS");
    };
    let large = PathBuf::from(large).canonicalize()?;
    let empty = PathBuf::from(empty).canonicalize()?;
    let expected: usize = expected.to_string_lossy().parse()?;
    let runs: usize = runs.to_string_lossy().parse()?;
    anyhow::ensure!(
        expected >= 1000 && runs >= 2,
        "need at least 1000 entries and two runs"
    );
    let min_fps = std::env::var("EXPLORER_BENCH_MIN_FPS")
        .unwrap_or_else(|_| "0".into())
        .parse::<u16>()?;
    let frame_count = std::env::var("EXPLORER_BENCH_FRAMES")
        .unwrap_or_else(|_| "600".into())
        .parse::<usize>()?;
    anyhow::ensure!((2..=100_000).contains(&frame_count));
    let width = std::env::var("EXPLORER_BENCH_WIDTH")
        .unwrap_or_else(|_| "1200".into())
        .parse::<u16>()?;
    let height = std::env::var("EXPLORER_BENCH_HEIGHT")
        .unwrap_or_else(|_| "760".into())
        .parse::<u16>()?;
    anyhow::ensure!((640..=8192).contains(&width) && (480..=4096).contains(&height));
    let control = std::env::var_os("EXPLORER_BENCH_GPUI_DEFAULTS").is_some_and(|v| v == "1");
    let output = std::env::var("EXPLORER_BENCH_OUTPUT_MHZ")
        .ok()
        .map(|v| v.parse::<u32>())
        .transpose()?;
    let passive = output.is_some();
    let state = tempfile::tempdir()?;
    let locations = Locations::new(state.path().join("config"), state.path().join("state"));
    let outcome = std::rc::Rc::new(std::cell::Cell::new(false));
    let passed = outcome.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx: &mut App| {
            file_explorer::init(cx);
            file_explorer::motion::enable(cx);
            file_explorer::workspace::titlebar::round_window_corners(cx);
            file_explorer::glass::set_backdrop(file_explorer::glass::Backdrop::Translucent, cx);
            cx.set_global(AppLocations(locations));
            let startup = StartupState::load(empty.clone(), None, cx);
            let mut options = WindowOptions {
                app_id: Some("dev.file-explorer.Benchmark".into()),
                window_background: gpui_kit::WindowBackgroundAppearance::Blurred,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(f32::from(width)), px(f32::from(height))),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    appears_transparent: true,
                    ..Default::default()
                }),
                window_decorations: Some(WindowDecorations::Client),
                ..if control {
                    WindowOptions::default()
                } else {
                    file_explorer::window_options()
                }
            };
            if let Some(rate) = output
                && let Err(error) = passive_output(cx, rate, &mut options)
            {
                eprintln!("Cannot select benchmark output. {error}");
                cx.quit();
                return;
            }
            println!(
                "low_power_frame_interval {:?}",
                options.low_power_frame_interval
            );
            cx.spawn(async move |cx| {
                let startup = startup.await;
                let opened = cx.update(|cx| {
                    cx.open_window(options, move |window, cx| {
                        if passive {
                            window.set_input_region(Some(&[]));
                        }
                        window.set_window_title("Explorer scrolling benchmark");
                        let workspace = cx.new(|cx| Workspace::with_startup(startup, window, cx));
                        let pane = workspace.read(cx).active_pane(cx);
                        let probe = cx.new(|cx| Probe {
                            workspace,
                            _subscription: cx.observe(&pane, |_, _, cx| cx.notify()),
                            pane,
                            large,
                            empty,
                            expected,
                            runs,
                            run: 0,
                            stage: Stage::Startup,
                            started,
                            first: None,
                            full: None,
                            loaded_rows: 0,
                            recorder: None,
                            frame_count,
                            min_fps,
                            passed,
                            passive,
                            frames: Vec::with_capacity(frame_count),
                            previous_offset: 0.,
                            dispatched_step: None,
                        });
                        // A stalled load or a compositor withholding the next
                        // frame must also fail when the example is run directly.
                        let monitor = probe.downgrade();
                        cx.spawn(async move |cx| {
                            loop {
                                cx.background_executor().timer(Duration::from_secs(5)).await;
                                let Ok((stage, elapsed)) = monitor.read_with(cx, |probe, _| {
                                    (probe.stage, probe.started.elapsed())
                                }) else {
                                    break;
                                };
                                if elapsed >= Duration::from_secs(30) {
                                    eprintln!(
                                        "Benchmark timed out in {stage:?} after {elapsed:.1?}"
                                    );
                                    cx.update(|cx| cx.quit());
                                    break;
                                }
                            }
                        })
                        .detach();
                        cx.new(|cx| Root::new(probe, window, cx).bg(gpui_kit::transparent_black()))
                    })
                });
                if let Err(error) = opened.await {
                    eprintln!("benchmark window failed: {error}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
    anyhow::ensure!(outcome.get(), "benchmark failed or did not finish");
    Ok(())
}
