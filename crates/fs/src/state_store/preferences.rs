use super::atomic::{load, save, save_error};
use super::session::{StoredSession, decode_session};
use super::stored_path::StoredPath;
use super::{LoadOutcome, Locations};
use crate::FsError;
use file_explorer_core::{
    SavedViewMode, SortSpec,
    state::{FolderView, Preferences},
};
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Serialize, Deserialize)]
struct StoredFolder {
    path: StoredPath,
    mode: SavedViewMode,
    sort: SortSpec,
    hidden: bool,
}

fn enabled() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(default = "enabled")]
    restore_session: bool,
    #[serde(default = "enabled")]
    remember_views: bool,
    #[serde(default = "enabled")]
    git: bool,
    #[serde(default = "enabled")]
    media: bool,
    #[serde(default = "enabled")]
    disk_thumbnails: bool,
    #[serde(default = "empty_map")]
    shortcuts: serde_json::Value,
    #[serde(default = "empty_map")]
    layouts: serde_json::Value,
    #[serde(default, deserialize_with = "super::optional_rows")]
    folders: Vec<serde_json::Value>,
}

fn empty_map() -> serde_json::Value {
    serde_json::Value::Object(Default::default())
}

fn entries(
    value: serde_json::Value,
    skipped: &mut usize,
) -> serde_json::Map<String, serde_json::Value> {
    if let serde_json::Value::Object(entries) = value {
        entries
    } else {
        *skipped += 1;
        Default::default()
    }
}

fn decode(data: Stored) -> io::Result<(Preferences, usize)> {
    let mut skipped = 0;
    let mut settings = Preferences {
        restore_session: data.restore_session,
        remember_views: data.remember_views,
        git: data.git,
        media: data.media,
        disk_thumbnails: data.disk_thumbnails,
        ..Preferences::default()
    };
    for (action, shortcut) in entries(data.shortcuts, &mut skipped) {
        if let serde_json::Value::String(shortcut) = shortcut {
            settings.shortcuts.insert(action, shortcut);
        } else {
            skipped += 1;
        }
    }
    for (name, layout) in entries(data.layouts, &mut skipped) {
        match serde_json::from_value(layout)
            .map_err(io::Error::from)
            .and_then(decode_session)
        {
            Ok((Some(snapshot), dropped)) => {
                skipped += dropped;
                settings.layouts.insert(name, snapshot);
            }
            _ => skipped += 1,
        }
    }
    let count = data.folders.len();
    for row in data.folders.into_iter().skip(count.saturating_sub(256)) {
        if let Ok(row) = serde_json::from_value::<StoredFolder>(row)
            && let Some(path) = row.path.decode()
        {
            settings.folders.push(FolderView {
                path,
                mode: row.mode,
                sort: row.sort,
                hidden: row.hidden,
            });
        } else {
            skipped += 1;
        }
    }
    Ok((settings, skipped))
}

pub fn load_preferences(locations: &Locations) -> LoadOutcome<Preferences> {
    load(&locations.config_dir.join("settings.json"), decode)
}

pub fn save_preferences(locations: &Locations, preferences: &Preferences) -> Result<(), FsError> {
    let path = locations.config_dir.join("settings.json");
    let layouts = preferences
        .layouts
        .iter()
        .map(|(name, layout)| {
            Ok((
                name.clone(),
                serde_json::to_value(StoredSession::encode(layout)?)?,
            ))
        })
        .collect::<io::Result<_>>()?;
    let folders = preferences
        .folders
        .iter()
        .map(|view| {
            Ok(serde_json::to_value(StoredFolder {
                path: StoredPath::encode(&view.path)?,
                mode: view.mode,
                sort: view.sort,
                hidden: view.hidden,
            })?)
        })
        .collect::<io::Result<_>>()?;
    let stored = Stored {
        restore_session: preferences.restore_session,
        remember_views: preferences.remember_views,
        git: preferences.git,
        media: preferences.media,
        disk_thumbnails: preferences.disk_thumbnails,
        shortcuts: serde_json::to_value(&preferences.shortcuts).map_err(io::Error::from)?,
        folders,
        layouts: serde_json::Value::Object(layouts),
    };
    save(&path, stored, decode).map_err(|error| save_error(&path, error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use file_explorer_core::{
        PanelSnapshot, SessionSnapshot, TabSnapshot,
        layout::{PanelLayout, SplitAxis},
    };
    #[test]
    fn damaged_maps_never_reenable_session_restore() {
        let dir = tempfile::tempdir().unwrap();
        let loc = super::super::test_locations(dir.path());
        std::fs::create_dir(&loc.config_dir).unwrap();
        for shortcuts in [
            serde_json::json!({"Keep":"ctrl-u","Drop":false}),
            serde_json::json!(17),
        ] {
            let valid = shortcuts.is_object();
            let data = serde_json::json!({"schema_version":1,"restore_session":false,"git":false,
                "shortcuts":shortcuts,"layouts":[]});
            std::fs::write(loc.config_dir.join("settings.json"), data.to_string()).unwrap();
            let recovered = load_preferences(&loc);
            assert!(recovered.warning.unwrap().contains("2 invalid"));
            assert!(!recovered.value.restore_session);
            assert!(!recovered.value.git);
            assert_eq!(
                recovered.value.shortcuts.get("Keep").map(String::as_str),
                valid.then_some("ctrl-u")
            );
            assert!(!recovered.value.shortcuts.contains_key("Drop"));
        }
    }

    #[test]
    fn settings_round_trip_mixed_axes_locks_shortcuts_and_folder_choices() {
        let dir = tempfile::tempdir().unwrap();
        let loc = super::super::test_locations(dir.path());
        let mut prefs = Preferences {
            git: false,
            restore_session: false,
            ..Preferences::default()
        };
        prefs.shortcuts.insert("NewTab".into(), "ctrl-j".into());
        let mode = SavedViewMode::Grid { tile_px: 112 };
        let path = dir.path().to_owned();
        prefs.remember(FolderView {
            path: path.clone(),
            mode,
            sort: Default::default(),
            hidden: true,
        });
        let mut layout = PanelLayout::columns(2);
        layout.split(0, 2, SplitAxis::Down);
        layout.adjust(2, 50);
        prefs.layouts.insert(
            "Work".into(),
            SessionSnapshot {
                layout,
                panels: vec![
                    PanelSnapshot {
                        tabs: vec![TabSnapshot {
                            first_visible: 7,
                            mount: None,
                            dir: path,
                            locked: true
                        }],
                        active_tab: 0,
                        view_mode: mode
                    };
                    3
                ],
                active_panel: 2,
                sidebar_collapsed: false,
                inspector_open: true,
                column_widths: Default::default(),
                folder_sizes: false,
                pinned_menu_actions: Default::default(),
            },
        );
        save_preferences(&loc, &prefs).unwrap();
        assert_eq!(load_preferences(&loc).value, prefs);
        let file = loc.config_dir.join("settings.json");
        let mut data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let valid = data["folders"][0].clone();
        for field in ["mode", "hidden"] {
            let mut bad = valid.clone();
            bad[field] = serde_json::json!("old setting");
            data["folders"].as_array_mut().unwrap().push(bad);
        }
        std::fs::write(&file, serde_json::to_vec(&data).unwrap()).unwrap();
        let recovered = load_preferences(&loc);
        assert!(recovered.warning.unwrap().contains("2 invalid"));
        assert_eq!(recovered.value, prefs);
        data["layouts"]["broken"] = serde_json::Value::Null;
        std::fs::write(&file, serde_json::to_vec(&data).unwrap()).unwrap();
        let recovered = load_preferences(&loc);
        assert!(recovered.warning.is_some());
        assert_eq!(recovered.value, prefs);
    }
}
