//! Blocking Unix storage for bookmarks and session snapshots.

mod atomic;
mod bookmarks;
mod preferences;
mod session;
mod windows;
pub use preferences::{load_preferences, save_preferences};
pub use windows::{load_windows, save_windows, save_windows_if_enabled};
mod stored_path;

pub use bookmarks::{load_bookmarks, save_bookmarks};
pub use session::{load_session, save_session};

use crate::places::config_home;
use std::path::{Path, PathBuf};

/// Keep bad optional lists local to their field. A malformed container
/// contributes one invalid row to the same warning as bad elements.
fn optional_rows<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<serde_json::Value>, D::Error> {
    use serde::Deserialize as _;
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Array(rows) => rows,
        _ => vec![serde_json::Value::Null],
    })
}

#[derive(Clone, Debug)]
pub struct Locations {
    config_dir: PathBuf,
    state_dir: PathBuf,
}

impl Locations {
    /// Takes the application directories that directly contain the JSON files.
    pub fn new(config_dir: PathBuf, state_dir: PathBuf) -> Self {
        Self {
            config_dir,
            state_dir,
        }
    }

    /// Resolves the application directories from XDG or HOME. Returns None if
    /// either location has no absolute base directory.
    pub fn from_environment() -> Option<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let config = config_home(&home);
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".local/state"));
        (config.is_absolute() && state.is_absolute())
            .then(|| Self::new(config.join("file-explorer"), state.join("file-explorer")))
    }
}

#[derive(Debug)]
pub struct LoadOutcome<T> {
    pub value: T,
    pub warning: Option<String>,
}

/// Returns the nearest existing directory, including the path itself, or the fallback.
pub fn resolve_existing_ancestor(path: &Path, fallback: &Path) -> PathBuf {
    path.ancestors()
        .find(|ancestor| ancestor.is_dir())
        .unwrap_or(fallback)
        .to_path_buf()
}

#[cfg(test)]
fn test_locations(root: &Path) -> Locations {
    Locations::new(root.join("config"), root.join("state"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;
    use tempfile::tempdir;

    use super::test_locations as locations;

    #[test]
    fn missing_stores_are_silent_and_do_not_create_directories() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        let bookmarks = load_bookmarks(&locations);
        assert!(bookmarks.value.is_empty());
        assert_eq!(bookmarks.warning, None);
        let session = load_session(&locations);
        assert_eq!(session.value, None);
        assert_eq!(session.warning, None);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn xdg_locations_use_absolute_overrides_or_home_defaults() {
        const HOME: &str = "FILE_EXPLORER_TEST_STATE_HOME";
        const CONFIG: &str = "FILE_EXPLORER_TEST_EXPECTED_CONFIG_DIR";
        const STATE: &str = "FILE_EXPLORER_TEST_EXPECTED_STATE_DIR";
        if std::env::var_os(HOME).is_some() {
            let actual = Locations::from_environment();
            match (std::env::var_os(CONFIG), std::env::var_os(STATE)) {
                (Some(config), Some(state)) => {
                    let locations = actual.unwrap();
                    assert_eq!(locations.config_dir, PathBuf::from(config));
                    assert_eq!(locations.state_dir, PathBuf::from(state));
                }
                _ => assert!(actual.is_none()),
            }
            return;
        }

        let root = tempdir().unwrap();
        let home = root.path().join("home");
        let config = root.path().join("config");
        let state = root.path().join("state");
        for (config_home, state_home, has_home) in [
            (Some(config.as_path()), Some(state.as_path()), false),
            (Some(config.as_path()), Some(Path::new("")), true),
            (Some(Path::new("")), Some(state.as_path()), true),
            (
                Some(Path::new("relative")),
                Some(Path::new("relative")),
                true,
            ),
            (None, None, true),
            (None, None, false),
        ] {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "state_store::tests::xdg_locations_use_absolute_overrides_or_home_defaults",
                ])
                .env(HOME, &home)
                .env_remove(CONFIG)
                .env_remove(STATE)
                .env_remove("HOME")
                .env_remove("XDG_CONFIG_HOME")
                .env_remove("XDG_STATE_HOME");
            if has_home {
                child.env("HOME", &home);
            }
            if let Some(config_home) = config_home {
                child.env("XDG_CONFIG_HOME", config_home);
            }
            if let Some(state_home) = state_home {
                child.env("XDG_STATE_HOME", state_home);
            }
            if has_home || (config_home.is_some() && state_home.is_some()) {
                let expected_config = if config_home == Some(config.as_path()) {
                    &config
                } else {
                    &home.join(".config")
                };
                let expected_state = if state_home == Some(state.as_path()) {
                    &state
                } else {
                    &home.join(".local/state")
                };
                child
                    .env(CONFIG, expected_config.join("file-explorer"))
                    .env(STATE, expected_state.join("file-explorer"));
            }
            let output = child.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn restore_resolves_directories_files_and_missing_paths() {
        let root = tempdir().unwrap();
        let existing = root.path().join("existing");
        let fallback = root.path().join("fallback");
        fs::create_dir(&existing).unwrap();
        fs::create_dir(&fallback).unwrap();
        let file = existing.join("file");
        fs::write(&file, "").unwrap();
        assert_eq!(resolve_existing_ancestor(&existing, &fallback), existing);
        assert_eq!(
            resolve_existing_ancestor(&existing.join("missing/nested"), &fallback),
            existing
        );
        assert_eq!(
            resolve_existing_ancestor(&file.join("missing"), &fallback),
            existing
        );
        assert_eq!(resolve_existing_ancestor(&file, &fallback), existing);
        assert_eq!(
            resolve_existing_ancestor(Path::new(""), &fallback),
            fallback
        );
    }
}
