//! Backwards-compatible multi-window session envelope. Named layouts remain
//! single-window snapshots and cannot recursively contain other windows.
use super::atomic::{load, save, save_error};
use super::session::{StoredSession, decode_session};
use super::{LoadOutcome, Locations};
use crate::FsError;
use file_explorer_core::SessionSnapshot;
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Deserialize, Serialize)]
struct StoredWindows {
    #[serde(flatten)]
    first: StoredSession,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    windows: Vec<serde_json::Value>,
}

fn decode(data: StoredWindows) -> io::Result<(Vec<SessionSnapshot>, usize)> {
    let (primary, mut skipped) = decode_session(data.first)?;
    let mut windows: Vec<_> = primary.into_iter().collect();
    for extra in data.windows {
        match serde_json::from_value(extra)
            .map_err(io::Error::from)
            .and_then(decode_session)
        {
            Ok((Some(window), invalid)) => {
                windows.push(window);
                skipped += invalid;
            }
            Ok((None, invalid)) => skipped += invalid.max(1),
            Err(_) => skipped += 1,
        }
    }
    Ok((windows, skipped))
}

pub fn load_windows(locations: &Locations) -> LoadOutcome<Vec<SessionSnapshot>> {
    load(&locations.state_dir.join("session.json"), decode)
}

pub fn save_windows(locations: &Locations, snapshots: &[SessionSnapshot]) -> Result<(), FsError> {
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
            first: StoredSession::encode(first)?,
            windows,
        })
    };
    encode()
        .and_then(|data| save(&path, data, decode))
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
