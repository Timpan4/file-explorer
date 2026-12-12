use file_explorer::Workspace;
use file_explorer::glass::Backdrop;
use file_explorer::persistence::{AppLocations, StartupState};
use file_explorer_fs::state_store::Locations;
use gpui_kit::AppContext as _;
mod desktop_bus;
use desktop_bus::{Instance, Request};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set when the main window fails to open, so the process exits with failure
/// after the app quits gracefully.
static WINDOW_FAILED: AtomicBool = AtomicBool::new(false);

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|s| s == "--portal") {
        return file_explorer::portal::serve();
    }
    if args.first().is_some_and(|s| s == "--volume-service") {
        return file_explorer::devices::serve();
    }
    if args.first().is_some_and(|s| s == "--desktop-service") {
        return desktop_bus::serve();
    }
    let request = match Request::parse(args) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("file-explorer: {error}");
            return ExitCode::FAILURE;
        }
    };
    let instance = match Instance::acquire(&request) {
        Ok(Some(instance)) => Some(instance),
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("file-explorer: {error}");
            return ExitCode::FAILURE;
        }
    };
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            file_explorer::init(cx);
            if let Some(cache) = file_explorer_fs::cache::location() {
                file_explorer::search::install_index(&cache, cx);
                cx.set_global(file_explorer::thumbnails::DiskCache(cache));
            }
            file_explorer::motion::enable(cx);
            // Must come with `WindowDecorations::Client` in `open_window`.
            file_explorer::workspace::titlebar::round_window_corners(cx);
            // Must match `window_background` in `open_window`.
            file_explorer::glass::set_backdrop(Backdrop::Translucent, cx);
            cx.set_global(file_explorer::DesktopLauncher::System);
            cx.set_global(file_explorer::devices::Enabled);
            #[cfg(target_os = "linux")]
            match file_explorer::NativeClipboard::wayland(cx) {
                Ok(clipboard) => cx.set_global(clipboard),
                Err(error) => eprintln!("Native file clipboard unavailable: {error}"),
            }
            if let Some(locations) = Locations::from_environment() {
                cx.set_global(AppLocations(locations));
            }
            let startup = StartupState::load(file_explorer_fs::home_dir(), None, cx);
            let initial = cx.background_spawn(async move { request.resolve() });
            cx.spawn(async move |cx| {
                let mut startup = startup.await;
                let initial = initial.await;
                startup.start_in(initial.folders.first().map(|(dir, _)| dir.clone()));
                let opened = cx.update(|cx| Workspace::open_main(startup, initial, cx));
                if let Err(error) = opened.await {
                    eprintln!("file-explorer: cannot open the main window: {error:#}");
                    WINDOW_FAILED.store(true, Ordering::Relaxed);
                    cx.update(|cx| cx.quit());
                    return;
                }
                if let Some(instance) = instance {
                    while let Ok(request) = instance.requests.recv().await {
                        let targets = cx.background_spawn(async move { request.resolve() }).await;
                        cx.update(|cx| Workspace::route_targets(targets, cx));
                    }
                }
            })
            .detach();
        });
    if WINDOW_FAILED.load(Ordering::Relaxed) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
