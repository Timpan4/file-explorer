use file_explorer::Workspace;
use gpui_kit::component::Theme;
use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use std::path::PathBuf;

fn main() {
    let start = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .and_then(|path| path.canonicalize().ok())
        .unwrap_or_else(file_explorer_fs::home_dir);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            file_explorer::init(cx);
            cx.set_global(file_explorer::DesktopLauncher::System);

            let bounds = Bounds::centered(None, size(px(1200.0), px(760.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some("dev.file-explorer".into()),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("Files");
                // Wayland reports appearance per window, so sync from the window and
                // keep following it when the system switches light/dark.
                Theme::sync_system_appearance(Some(window), cx);
                window
                    .observe_window_appearance(|window, cx| {
                        Theme::sync_system_appearance(Some(window), cx)
                    })
                    .detach();
                cx.new(|cx| Workspace::new(start, window, cx))
            })
            .expect("failed to open the main window");
        });
}
