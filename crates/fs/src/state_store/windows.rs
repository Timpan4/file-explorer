//! Backwards-compatible multi-window session envelope. Named layouts remain
//! single-window snapshots and cannot recursively contain other windows.
use super::atomic::{load, save_error, save_if_enabled};
use super::session::{StoredSession, decode_session};
use super::{LoadOutcome, Locations};
use crate::FsError;
use file_explorer_core::SessionSnapshot;
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Deserialize, Serialize)]
struct StoredWindows {
    #[serde(flatten)]
    first: serde_json::Value,
    #[serde(
        default,
        deserialize_with = "super::optional_rows",
        skip_serializing_if = "Vec::is_empty"
    )]
    windows: Vec<serde_json::Value>,
}

fn decode(data: StoredWindows) -> io::Result<(Vec<SessionSnapshot>, usize)> {
    let mut skipped = 0;
    let mut windows = Vec::new();
    let mut first_error = None;
    for extra in std::iter::once(data.first).chain(data.windows) {
        match serde_json::from_value(extra)
            .map_err(io::Error::from)
            .and_then(decode_session)
        {
            Ok((Some(window), invalid)) => {
                windows.push(window);
                skipped += invalid;
            }
            Ok((None, invalid)) => skipped += invalid.max(1),
            Err(error) => {
                skipped += 1;
                first_error.get_or_insert(error);
            }
        }
    }
    if windows.is_empty()
        && let Some(error) = first_error
    {
        return Err(error);
    }
    Ok((windows, skipped))
}

pub fn load_windows(locations: &Locations) -> LoadOutcome<Vec<SessionSnapshot>> {
    load(&locations.state_dir.join("session.json"), decode)
}

pub fn save_windows(locations: &Locations, snapshots: &[SessionSnapshot]) -> Result<(), FsError> {
    save_windows_if_enabled(locations, snapshots, &crate::WritePermit::default())
}

pub fn save_windows_if_enabled(
    locations: &Locations,
    snapshots: &[SessionSnapshot],
    permit: &crate::WritePermit,
) -> Result<(), FsError> {
    let path = locations.state_dir.join("session.json");
    let encode = || -> io::Result<StoredWindows> {
        let (first, rest) = snapshots
            .split_first()
            .ok_or_else(|| io::Error::other("no open windows"))?;
        let windows = rest
            .iter()
            .map(|s| serde_json::to_value(StoredSession::encode(s)?).map_err(io::Error::from))
            .collect::<io::Result<_>>()?;
        Ok(StoredWindows {
            first: serde_json::to_value(StoredSession::encode(first)?)?,
            windows,
        })
    };
    encode()
        .and_then(|data| save_if_enabled(&path, data, decode, permit))
        .map_err(|error| save_error(&path, error))
}

#[cfg(test)]
mod tests {
    use super::super::{load_session, save_session, test_locations};
    use super::*;
    use file_explorer_core::state::{PanelSnapshot, SavedViewMode, TabSnapshot};
    use std::{fs, path::PathBuf};
    fn window(dir: &str) -> SessionSnapshot {
        SessionSnapshot {
            panels: vec![PanelSnapshot {
                active_tab: 0,
                view_mode: SavedViewMode::Details,
                tabs: vec![TabSnapshot {
                    dir: PathBuf::from(dir),
                    locked: true,
                    first_visible: 73,
                    mount: None,
                }],
            }],
            active_panel: 0,
            layout: Default::default(),
            sidebar_collapsed: false,
            inspector_open: true,
            column_widths: Default::default(),
            folder_sizes: false,
            pinned_menu_actions: Default::default(),
        }
    }

    #[test]
    fn parent_components_do_not_escape_a_restored_mount() {
        use file_explorer_core::state::MountHint;
        let temp = tempfile::tempdir().unwrap();
        let loc = test_locations(temp.path());
        let mut primary = window("/safe");
        for (root, path) in [
            ("/drive", "/drive/../other"),
            ("/drive/../alias", "/drive/../alias/leaf"),
        ] {
            let mut tab = window(path).panels[0].tabs[0].clone();
            tab.mount = Some(MountHint {
                root: root.into(),
                uuid: Some("same-id".into()),
            });
            primary.panels[0].tabs.push(tab);
        }
        save_windows(&loc, &[primary]).unwrap();
        let loaded = load_windows(&loc);
        assert!(loaded.warning.unwrap().contains("2 invalid"));
        assert_eq!(loaded.value, [window("/safe")]);
    }

    #[test]
    fn malformed_mount_and_viewport_are_confined_to_the_affected_tabs() {
        let root = tempfile::tempdir().unwrap();
        let loc = test_locations(root.path());
        let mut primary = window("/safe");
        primary.panels[0]
            .tabs
            .push(window("/drive").panels[0].tabs[0].clone());
        save_windows(&loc, &[primary, window("/extra")]).unwrap();
        let path = loc.state_dir.join("session.json");
        let mut data: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        data["panels"][0]["tabs"][0]["first_visible"] = serde_json::json!("invalid");
        data["panels"][0]["tabs"][1]["mount"] = serde_json::json!({"root":null});
        fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        let result = load_windows(&loc);
        let mut expected = window("/safe");
        expected.panels[0].tabs[0].first_visible = 0;
        assert!(result.warning.is_some());
        assert_eq!(result.value, [expected, window("/extra")]);
        for invalid in [serde_json::json!(17), serde_json::json!(null)] {
            data["active_panel"] = invalid;
            fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
            let recovered = load_windows(&loc);
            assert!(recovered.warning.is_some());
            assert_eq!(recovered.value, [window("/extra")]);
        }
    }

    #[test]
    fn malformed_extra_windows_still_load_the_primary_with_a_warning() {
        let root = tempfile::tempdir().unwrap();
        let loc = test_locations(root.path());
        save_windows(&loc, &[window("/primary")]).unwrap();
        let path = loc.state_dir.join("session.json");
        let mut data: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for invalid in [serde_json::json!(null), serde_json::json!({"not":"a list"})] {
            data["windows"] = invalid;
            fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
            let recovered = load_windows(&loc);
            assert_eq!(recovered.value, [window("/primary")]);
            assert!(recovered.warning.unwrap().contains("1 invalid"));
        }
    }

    #[test]
    fn legacy_reader_and_multi_window_writer_agree_on_primary() {
        let root = tempfile::tempdir().unwrap();
        let loc = test_locations(root.path());
        let all = [window("/alpha"), window("/beta"), window("/gamma")];
        save_session(&loc, &all[0]).unwrap();
        assert_eq!(load_windows(&loc).value, all[..1]);
        save_windows(&loc, &all).unwrap();
        assert_eq!(load_session(&loc).value.as_ref(), Some(&all[0]));
        assert_eq!(load_windows(&loc).value, all);
        let file = loc.state_dir.join("session.json");
        let timestamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(12345);
        fs::File::open(&file)
            .unwrap()
            .set_modified(timestamp)
            .unwrap();
        assert_eq!(load_windows(&loc).value, all);
        let mut data: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        data["windows"][0] = serde_json::json!({"bad":"record"});
        fs::write(file, serde_json::to_vec(&data).unwrap()).unwrap();
        let result = load_windows(&loc);
        assert!(result.warning.is_some());
        assert_eq!(result.value, [window("/alpha"), window("/gamma")]);
        assert!(save_windows(&loc, &[]).is_err());
    }
}
