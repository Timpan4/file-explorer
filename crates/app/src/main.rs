use file_explorer::Workspace;
use file_explorer::glass::Backdrop;
use file_explorer::persistence::{AppLocations, StartupState};
use file_explorer::workspace::APP_TITLE;
use file_explorer_fs::state_store::Locations;
use gpui_kit::base::Root;
use gpui_kit::component::Theme;
use gpui_kit::{
    App, AppContext as _, Bounds, Styled as _, TitlebarOptions, WindowBackgroundAppearance,
    WindowBounds, WindowDecorations, WindowOptions, px, size, transparent_black,
};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set when the main window fails to open, so the process exits with failure
/// after the app quits gracefully.
static WINDOW_FAILED: AtomicBool = AtomicBool::new(false);

fn main() -> ExitCode {
    let start = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .and_then(|path| match path.canonicalize() {
            Ok(path) => Some(path),
            Err(error) => {
                // Start anyway, as with no folder given, but say why.
                eprintln!("file-explorer: cannot open {}: {error}", path.display());
                None
            }
        });

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            file_explorer::init(cx);
            file_explorer::motion::enable(cx);
            // Must come with `WindowDecorations::Client` in `open_window`.
            file_explorer::workspace::titlebar::round_window_corners(cx);
            // Must match `window_background` in `open_window`.
            file_explorer::glass::set_backdrop(Backdrop::Translucent, cx);
            cx.set_global(file_explorer::DesktopLauncher::System);
            #[cfg(target_os = "linux")]
            match file_explorer::NativeClipboard::wayland(cx) {
                Ok(clipboard) => cx.set_global(clipboard),
                Err(error) => eprintln!("Native file clipboard unavailable: {error}"),
            }
            if let Some(locations) = Locations::from_environment() {
                cx.set_global(AppLocations(locations));
            }
            let startup = StartupState::load(file_explorer_fs::home_dir(), start, cx);
            cx.spawn(async move |cx| {
                let startup = startup.await;
                cx.update(|cx| open_window(startup, cx));
            })
            .detach();
        });
    if WINDOW_FAILED.load(Ordering::Relaxed) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn open_window(startup: StartupState, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1200.0), px(760.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(APP_TITLE.into()),
            appears_transparent: true,
            ..Default::default()
        }),
        // The workspace's top row is the title bar; see `workspace::titlebar`.
        // `Root` draws the frame, its corners and the resize edges.
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some("dev.file-explorer".into()),
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        // Wayland reads the title from here, not from `TitlebarOptions`.
        window.set_window_title(APP_TITLE);
        // Wayland reports appearance per window, so sync from the window and
        // keep following it when the system switches light/dark.
        Theme::sync_system_appearance(Some(window), cx);
        window
            .observe_window_appearance(|window, cx| Theme::sync_system_appearance(Some(window), cx))
            .detach();
        let workspace = cx.new(|cx| Workspace::with_startup(startup, window, cx));
        // The component layer fills the root with the theme's opaque background,
        // which would cover the backdrop the sheet and the content well let
        // through. `gpui_kit::open_window` offers no way to clear that fill.
        cx.new(|cx| Root::new(workspace, window, cx).bg(transparent_black()))
    });
    if let Err(error) = opened {
        eprintln!("file-explorer: cannot open the main window: {error:#}");
        WINDOW_FAILED.store(true, Ordering::Relaxed);
        cx.quit();
    }
}
