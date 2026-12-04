//! The GPUI explorer. `main.rs` opens the window; the screenshot example renders the
//! same workspace headlessly.

pub mod actions;
mod desktop_actions;
mod file_grid;
mod file_list;
mod file_ops;
mod format;
pub mod glass;
mod goto;
pub mod inspector;
pub mod motion;
mod overlay;
mod palette;
pub mod pane;
mod panel;
pub mod persistence;
pub mod search;
pub mod thumbnails;
pub mod workspace;

pub use desktop_actions::{DesktopLaunch, DesktopLauncher, LaunchRecorder, OpenWithApp};
pub use file_ops::native_clipboard::{ClipboardRecorder, NativeClipboard, RecordedOffer};
pub use workspace::Workspace;

/// Registers framework state and key bindings. Call once before opening a window.
pub fn init(cx: &mut gpui_kit::App) {
    gpui_kit::init(cx);
    actions::bind_keys(cx);
    actions::bind_search_keys(cx);
    actions::bind_batch_keys(cx);
}
