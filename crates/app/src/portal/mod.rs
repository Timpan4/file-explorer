//! Independent, non-persisting GPUI picker windows for XDG Desktop Portal.
mod bus;
mod options;
#[cfg(target_os = "linux")]
mod parent;
mod picker;
mod view;

use gpui_kit::base::Root;
use gpui_kit::component::Theme;
use gpui_kit::*;
use picker::Picker;
use std::process::ExitCode;

pub fn serve() -> ExitCode {
    let (connection, requests) = match bus::listen() {
        Ok(service) => service,
        Err(error) => {
            eprintln!("Cannot start the file picker. {error}");
            return ExitCode::FAILURE;
        }
    };
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            crate::workspace::titlebar::round_window_corners(cx);
            crate::glass::set_backdrop(crate::glass::Backdrop::Translucent, cx);
            crate::actions::bind_picker(cx);
            cx.spawn(async move |cx| {
                let _connection = connection;
                while let Ok(request) = requests.recv().await {
                    if request.cancel.try_recv().is_ok() {
                        let _ = request.reply.send((1, Default::default()));
                        continue;
                    }
                    let opened = cx.update(|cx| open(request, cx));
                    if let Err(error) = opened.await {
                        eprintln!("Cannot display the file picker. {error}");
                    }
                }
            })
            .detach();
        });
    ExitCode::SUCCESS
}

fn open(request: bus::Request, cx: &mut App) -> Task<Result<WindowHandle<Root>>> {
    let bounds = Bounds::centered(None, size(px(820.), px(550.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(500.), px(340.))),
        app_id: Some("dev.file-explorer".into()),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Blurred,
        titlebar: Some(TitlebarOptions {
            title: Some(request.options.title.clone().into()),
            appears_transparent: true,
            ..Default::default()
        }),
        ..crate::window_options()
    };
    cx.open_window(options, move |window, cx| {
        window.set_window_title(&request.options.title);
        Theme::sync_system_appearance(Some(window), cx);
        window
            .observe_window_appearance(|w, cx| Theme::sync_system_appearance(Some(w), cx))
            .detach();
        let view = cx.new(|cx| Picker::new(request, window, cx));
        cx.new(|cx| Root::new(view, window, cx).bg(transparent_black()))
    })
}

#[cfg(test)]
mod tests;
