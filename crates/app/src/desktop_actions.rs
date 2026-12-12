//! User-initiated desktop launches defined by ADR 0004.
//!
//! Every launch goes through the [`DesktopLauncher`] global. Without one, launches are
//! refused, so a test or headless run never starts a process on the host desktop.
//! `main.rs` installs [`DesktopLauncher::System`]; tests install a recorder.

use gio::prelude::*;
use gpui_kit::{App, AppContext as _, Global, Task};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

/// A launch the user asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopLaunch {
    /// Open a file with the system default handler.
    Default(PathBuf),
    /// Open a file with the handler the user picked from "Open with".
    With { app: OpenWithApp, path: PathBuf },
    /// Open a terminal at a folder.
    Terminal(PathBuf),
}

/// Where desktop launches go. Install one with `cx.set_global`.
#[derive(Clone)]
pub enum DesktopLauncher {
    /// Start real processes on the host desktop.
    System,
    /// Record launches without starting anything.
    Recording(LaunchRecorder),
}

impl Global for DesktopLauncher {}

/// Launches captured by [`DesktopLauncher::Recording`].
#[derive(Clone, Default)]
pub struct LaunchRecorder {
    launches: Arc<Mutex<Vec<DesktopLaunch>>>,
    open_with: Option<Vec<OpenWithApp>>,
}

impl LaunchRecorder {
    /// Installs a recording launcher and returns its log.
    pub fn install(cx: &mut App) -> Self {
        let recorder = Self::default();
        cx.set_global(DesktopLauncher::Recording(recorder.clone()));
        recorder
    }

    /// Installs a recorder with a deterministic list of Open with handlers.
    pub fn install_with_apps(cx: &mut App, apps: &[(&str, &str)]) -> Self {
        let recorder = Self {
            open_with: Some(
                apps.iter()
                    .map(|(id, name)| OpenWithApp {
                        id: (*id).into(),
                        name: (*name).into(),
                        content_type: "application/octet-stream".into(),
                    })
                    .collect(),
            ),
            ..Self::default()
        };
        cx.set_global(DesktopLauncher::Recording(recorder.clone()));
        recorder
    }

    /// Returns and clears the launches recorded so far.
    pub fn take(&self) -> Vec<DesktopLaunch> {
        std::mem::take(&mut *self.launches.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn record(&self, launch: DesktopLaunch) {
        self.launches
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(launch);
    }
}

/// Routes `launch` to the installed [`DesktopLauncher`]. Blocking work runs on the
/// background executor.
pub(crate) fn launch(launch: DesktopLaunch, cx: &mut App) -> Task<Result<(), String>> {
    match cx.try_global::<DesktopLauncher>().cloned() {
        None => Task::ready(Err(refused(&launch))),
        Some(DesktopLauncher::Recording(recorder)) => {
            recorder.record(launch);
            Task::ready(Ok(()))
        }
        Some(DesktopLauncher::System) => match launch {
            DesktopLaunch::Default(path) => {
                cx.open_with_system(&path);
                Task::ready(Ok(()))
            }
            DesktopLaunch::With { app, path } => {
                cx.background_spawn(async move { launch_with_app(&app, &path) })
            }
            DesktopLaunch::Terminal(dir) => {
                cx.background_spawn(async move { open_in_terminal(&dir) })
            }
        },
    }
}

/// The archive cache needs a dispatch result to decide whether to retain a copy.
pub(crate) fn launch_copy(path: PathBuf, cx: &mut App) -> Task<Result<(), String>> {
    if !matches!(
        cx.try_global::<DesktopLauncher>(),
        Some(DesktopLauncher::System)
    ) {
        return launch(DesktopLaunch::Default(path), cx);
    }
    cx.background_spawn(async move {
        let uri = gio::File::for_path(path).uri();
        gio::AppInfo::launch_default_for_uri(&uri, gio::AppLaunchContext::NONE)
            .map_err(|error| error.to_string())
    })
}

fn refused(launch: &DesktopLaunch) -> String {
    let reason = "desktop launches are not enabled in this context.";
    match launch {
        DesktopLaunch::Default(path) => format!("Could not open {}: {reason}", path.display()),
        DesktopLaunch::With { app, path } => {
            format!(
                "Could not open {} with {}: {reason}",
                path.display(),
                app.name
            )
        }
        DesktopLaunch::Terminal(dir) => {
            format!("Could not open a terminal at {}: {reason}", dir.display())
        }
    }
}

const TERMINALS: &[&str] = &[
    "cosmic-term",
    "ghostty",
    "alacritty",
    "kitty",
    "wezterm",
    "foot",
    "gnome-terminal",
    "konsole",
];

fn open_in_terminal(dir: &Path) -> Result<(), String> {
    open_in_terminal_with(dir, |command| {
        let status = command.status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "{} exited with {status}",
                command.get_program().to_string_lossy()
            )))
        }
    })
}

fn open_in_terminal_with(
    dir: &Path,
    mut launch: impl FnMut(&mut Command) -> io::Result<()>,
) -> Result<(), String> {
    let failed = |reason: &dyn std::fmt::Display| {
        format!("Could not open a terminal at {}: {reason}", dir.display())
    };
    let mut arg = OsString::from("--dir=");
    arg.push(dir.as_os_str());
    match launch(Command::new("xdg-terminal-exec").arg(arg)) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(failed(&error)),
    }

    for terminal in TERMINALS {
        match launch(Command::new(terminal).current_dir(dir)) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(failed(&error)),
        }
    }
    Err(failed(
        &"xdg-terminal-exec is not installed and no fallback terminal was found.",
    ))
}

/// GIO's `AppInfo` is thread-bound. Carry its registered identity across executors
/// and resolve the selected `AppInfo` on the worker that launches it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWithApp {
    id: String,
    content_type: gio::glib::GString,
    pub(crate) name: String,
}

impl OpenWithApp {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// The handler's display name, as the menu shows it.
    pub fn name(&self) -> &str {
        &self.name
    }
}

pub(crate) fn open_with_apps(path: PathBuf, cx: &App) -> Task<Result<Vec<OpenWithApp>, String>> {
    if let Some(DesktopLauncher::Recording(recorder)) = cx.try_global::<DesktopLauncher>()
        && let Some(apps) = &recorder.open_with
    {
        return Task::ready(Ok(apps.clone()));
    }
    cx.background_spawn(async move { list_open_with_apps(&path) })
}

fn list_open_with_apps(path: &Path) -> Result<Vec<OpenWithApp>, String> {
    let file = gio::File::for_path(path);
    let info = file
        .query_info(
            "standard::content-type",
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .map_err(|error| format!("Could not find apps for {}: {error}", path.display()))?;
    let Some(content_type) = info.content_type() else {
        return Ok(Vec::new());
    };
    Ok(gio::AppInfo::all_for_type(&content_type)
        .into_iter()
        .filter_map(|app| {
            Some(OpenWithApp {
                id: app.id()?.into(),
                content_type: content_type.clone(),
                name: app.display_name().into(),
            })
        })
        .collect())
}

fn launch_with_app(app: &OpenWithApp, path: &Path) -> Result<(), String> {
    let failed = |reason: &dyn std::fmt::Display| {
        format!(
            "Could not open {} with {}: {reason}",
            path.display(),
            app.name
        )
    };
    let handler = gio::AppInfo::all_for_type(&app.content_type)
        .into_iter()
        .find(|handler| handler.id().is_some_and(|id| id == app.id))
        .ok_or_else(|| failed(&"the selected handler is no longer registered."))?;
    handler
        .launch(&[gio::File::for_path(path)], gio::AppLaunchContext::NONE)
        .map_err(|error| failed(&error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[gpui_kit::test]
    async fn launches_are_refused_until_a_launcher_is_installed(cx: &mut gpui_kit::TestAppContext) {
        let dir = PathBuf::from("/test/terminal");
        let refused = cx
            .update(|cx| launch(DesktopLaunch::Terminal(dir.clone()), cx))
            .await;
        assert_eq!(
            refused.unwrap_err(),
            "Could not open a terminal at /test/terminal: \
             desktop launches are not enabled in this context."
        );

        let recorder = cx.update(LaunchRecorder::install);
        cx.update(|cx| launch(DesktopLaunch::Terminal(dir.clone()), cx))
            .await
            .unwrap();
        assert_eq!(recorder.take(), [DesktopLaunch::Terminal(dir)]);
        assert!(recorder.take().is_empty());
    }

    #[test]
    fn terminal_keeps_path_bytes_in_one_argument_and_uses_cwd_for_fallbacks() {
        for dir in ["folder with spaces", "a'quote\"\nand newline", "-rf"] {
            let path = Path::new(dir);
            let expected = OsString::from(format!("--dir={dir}"));
            let mut programs = Vec::new();
            open_in_terminal_with(path, |command| {
                programs.push(command.get_program().to_os_string());
                if command.get_program() == "xdg-terminal-exec" {
                    assert_eq!(command.get_args().collect::<Vec<_>>(), [&expected]);
                    assert_eq!(command.get_current_dir(), None);
                } else {
                    assert_eq!(command.get_args().len(), 0);
                    assert_eq!(command.get_current_dir(), Some(path));
                }
                if command.get_program() == "konsole" {
                    Ok(())
                } else {
                    Err(io::ErrorKind::NotFound.into())
                }
            })
            .unwrap();
            let expected_programs = std::iter::once("xdg-terminal-exec")
                .chain(TERMINALS.iter().copied())
                .map(OsStr::new)
                .collect::<Vec<_>>();
            assert_eq!(programs, expected_programs);
        }
    }

    #[test]
    fn installed_terminal_helper_is_used_without_fallback() {
        for result in [Ok(()), Err(io::ErrorKind::PermissionDenied)] {
            let dir = Path::new("/test/terminal");
            let mut calls = 0;
            let success = result.is_ok();
            let launched = open_in_terminal_with(dir, |_| {
                calls += 1;
                result.map_err(io::Error::from)
            });
            assert_eq!(calls, 1);
            assert_eq!(launched.is_ok(), success);
            if let Err(message) = launched {
                assert!(message.starts_with("Could not open a terminal at /test/terminal:"));
            }
        }
    }
}
