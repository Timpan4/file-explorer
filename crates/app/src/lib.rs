//! The GPUI explorer. `main.rs` opens the window; the screenshot example renders the
//! same workspace headlessly.

pub mod actions;
mod desktop_actions;
pub mod devices;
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
pub mod portal;
mod preferences;
pub mod search;
pub mod thumbnails;
pub mod workspace;

pub use desktop_actions::{DesktopLaunch, DesktopLauncher, LaunchRecorder, OpenWithApp};
pub use file_ops::native_clipboard::{ClipboardRecorder, NativeClipboard, RecordedOffer};
pub use workspace::Workspace;

/// Registers framework state and key bindings. Call once before opening a window.
pub fn init(cx: &mut gpui_kit::App) {
    gpui_kit::init(cx);
    actions::remember_base(cx);
    actions::bind_keys(cx);
    actions::bind_search_keys(cx);
    actions::bind_batch_keys(cx);
}

/// Use the compositor's cadence for active Explorer and picker windows. GPUI
/// otherwise limits a focused window to 30 Hz under the power-saver profile.
/// Background and thermal limits stay enabled. Idle windows request no frames.
pub fn window_options() -> gpui_kit::WindowOptions {
    gpui_kit::WindowOptions {
        low_power_frame_interval: None,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn high_refresh_keeps_the_background_and_thermal_limits() {
        let options = super::window_options();
        let defaults = gpui_kit::WindowOptions::default();
        assert!(options.low_power_frame_interval.is_none());
        assert_eq!(
            options.inactive_frame_interval,
            defaults.inactive_frame_interval
        );
        assert_eq!(
            options.thermal_frame_interval,
            defaults.thermal_frame_interval
        );
        assert!(
            options
                .inactive_frame_interval
                .is_some_and(|d| !d.is_zero())
        );
        assert!(options.thermal_frame_interval.is_some_and(|d| !d.is_zero()));
    }
}
