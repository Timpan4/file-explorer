use file_explorer::Workspace;
use file_explorer::glass::Backdrop;
use file_explorer::persistence::{AppLocations, StartupState};
use file_explorer_fs::state_store::Locations;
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
    let from_manager = args.first().is_some_and(|s| s == desktop_bus::LAUNCH_FLAG);
    let request = if from_manager {
        Request::from_manager()
    } else {
        Request::parse(args)
    };
    let request = match request {
        Ok(request) => request,
        Err(error) => {
            eprintln!("file-explorer: {error}");
            return ExitCode::FAILURE;
        }
    };
    let instance = match Instance::acquire(&request) {
        Ok(Some(instance)) => instance,
        Ok(None) => {
            if from_manager {
                desktop_bus::acknowledge();
            }
            return ExitCode::SUCCESS;
        }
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
                cx.set_global(file_explorer::thumbnails::DiskCache::new(cache));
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
            let opened_window = instance.listen(cx);
            let startup = StartupState::load(file_explorer_fs::home_dir(), None, cx);
            let executor = cx.background_executor().clone();
            let initial = cx.spawn(async move |_| request.resolve(&executor).await);
            cx.spawn(async move |cx| {
                let mut startup = startup.await;
                let initial = match initial.await {
                    Ok(targets) => targets,
                    Err(error) => {
                        eprintln!("file-explorer: {error}");
                        WINDOW_FAILED.store(true, Ordering::Relaxed);
                        cx.update(|cx| cx.quit());
                        return;
                    }
                };
                startup.start_in(initial.folders.first().map(|(dir, _)| dir.clone()));
                let opened = cx.update(|cx| Workspace::open_main(startup, initial, cx));
                if let Err(error) = opened.await {
                    eprintln!("file-explorer: cannot open the main window: {error:#}");
                    WINDOW_FAILED.store(true, Ordering::Relaxed);
                    cx.update(|cx| cx.quit());
                    return;
                }
                let _ = opened_window.send(());
                if from_manager {
                    desktop_bus::acknowledge();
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
