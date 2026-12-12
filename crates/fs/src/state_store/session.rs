use super::atomic::{load, save, save_error};
use super::stored_path::{StoredPath, lenient_path};
use super::{LoadOutcome, Locations};
use crate::FsError;
use file_explorer_core::layout::PanelLayout;
use file_explorer_core::menu::{PinnedActions, is_pinnable_action_id};
use file_explorer_core::state::{ColumnWidths, DetailColumn, MountHint};
use file_explorer_core::{PanelSnapshot, SavedViewMode, SessionSnapshot, TabSnapshot};
use serde::{Deserialize, Serialize};
use std::io;

const SESSION_FILE: &str = "session.json";

/// Loads the saved layout, if present, with any unreadable tab paths removed.
pub fn load_session(locations: &Locations) -> LoadOutcome<Option<SessionSnapshot>> {
    load(&locations.state_dir.join(SESSION_FILE), decode_session)
}

/// Saves the current layout. Callers serialize writes to this store.
///
/// # Errors
///
/// Returns an error if the layout or a tab path is invalid or if the store
/// cannot be written or an unreadable file cannot be preserved.
pub fn save_session(locations: &Locations, session: &SessionSnapshot) -> Result<(), FsError> {
    let path = locations.state_dir.join(SESSION_FILE);
    let result =
        StoredSession::encode(session).and_then(|stored| save(&path, stored, decode_session));
    result.map_err(|error| save_error(&path, error))
}

#[derive(Deserialize, Serialize)]
pub(super) struct StoredSession {
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    layout: Option<PanelLayout>,
    panels: Vec<StoredPanel>,
    active_panel: usize,
    sidebar_collapsed: bool,
    inspector_open: bool,
    // Preferences decode on their own, so a bad value resets only that preference
    // and never the panels and tabs.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    column_widths: Option<StoredColumnWidths>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    folder_sizes: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lenient_pins",
        skip_serializing_if = "Option::is_none"
    )]
    pinned_menu_actions: Option<Vec<String>>,
}

fn lenient<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// Keeps the string pins of a list and skips any other value in it.
fn lenient_pins<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<String>>, D::Error> {
    let serde_json::Value::Array(values) = serde_json::Value::deserialize(deserializer)? else {
        return Ok(None);
    };
    Ok(Some(
        values
            .into_iter()
            .filter_map(|value| match value {
                serde_json::Value::String(id) => Some(id),
                _ => None,
            })
            .collect(),
    ))
}

#[derive(Deserialize, Serialize)]
struct StoredColumnWidths {
    modified: i64,
    #[serde(rename = "type")]
    kind: i64,
    size: i64,
}

impl From<ColumnWidths> for StoredColumnWidths {
    fn from(widths: ColumnWidths) -> Self {
        Self {
            modified: widths.width(DetailColumn::Modified).into(),
            kind: widths.width(DetailColumn::Type).into(),
            size: widths.width(DetailColumn::Size).into(),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct StoredPanel {
    tabs: Vec<serde_json::Value>,
    active_tab: usize,
    view_mode: StoredViewMode,
}

fn is_zero(index: &usize) -> bool {
    *index == 0
}

#[derive(Deserialize, Serialize)]
struct StoredMount {
    root: StoredPath,
    uuid: Option<String>,
}

fn present_mount<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<StoredMount>, D::Error> {
    StoredMount::deserialize(d).map(Some)
}

fn viewport<'de, D: serde::Deserializer<'de>>(d: D) -> Result<usize, D::Error> {
    Ok(lenient(d)?.unwrap_or_default())
}

#[derive(Deserialize, Serialize)]
struct StoredTab {
    #[serde(
        default,
        deserialize_with = "present_mount",
        skip_serializing_if = "Option::is_none"
    )]
    mount: Option<StoredMount>,
    #[serde(
        default,
        deserialize_with = "viewport",
        skip_serializing_if = "is_zero"
    )]
    first_visible: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    locked: bool,
    #[serde(default, deserialize_with = "lenient_path")]
    dir: Option<StoredPath>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum StoredViewMode {
    Details,
    Grid { tile_px: u16 },
}

impl StoredSession {
    pub(super) fn encode(session: &SessionSnapshot) -> io::Result<Self> {
        check_active("panel", session.active_panel, session.panels.len())?;
        let panels = session
            .panels
            .iter()
            .map(|panel| {
                check_active("tab", panel.active_tab, panel.tabs.len())?;
                let tabs = panel
                    .tabs
                    .iter()
                    .map(|tab| {
                        Ok(serde_json::to_value(StoredTab {
                            mount: tab
                                .mount
                                .as_ref()
                                .map(|mount| -> io::Result<_> {
                                    Ok(StoredMount {
                                        root: StoredPath::encode(&mount.root)?,
                                        uuid: mount.uuid.clone(),
                                    })
                                })
                                .transpose()?,
                            first_visible: tab.first_visible,
                            locked: tab.locked,
                            dir: Some(StoredPath::encode(&tab.dir)?),
                        })?)
                    })
                    .collect::<io::Result<_>>()?;
                let view_mode = match panel.view_mode {
                    SavedViewMode::Details => StoredViewMode::Details,
                    SavedViewMode::Grid { tile_px } => StoredViewMode::Grid { tile_px },
                };
                Ok(StoredPanel {
                    tabs,
                    active_tab: panel.active_tab,
                    view_mode,
                })
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            layout: (session.layout != PanelLayout::columns(session.panels.len()))
                .then(|| session.layout.clone()),
            panels,
            active_panel: session.active_panel,
            sidebar_collapsed: session.sidebar_collapsed,
            inspector_open: session.inspector_open,
            column_widths: (session.column_widths != ColumnWidths::default())
                .then(|| session.column_widths.into()),
            folder_sizes: session.folder_sizes.then_some(true),
            pinned_menu_actions: (!session.pinned_menu_actions.ids().is_empty())
                .then(|| session.pinned_menu_actions.ids().to_vec()),
        })
    }
}

pub(super) fn decode_session(
    stored: StoredSession,
) -> io::Result<(Option<SessionSnapshot>, usize)> {
    check_active("panel", stored.active_panel, stored.panels.len())?;
    for panel in &stored.panels {
        check_active("tab", panel.active_tab, panel.tabs.len())?;
    }
    let mut dropped = 0;
    let split = stored
        .layout
        .filter(|layout| layout.valid_for(stored.panels.len()));
    let mut removed = Vec::new();
    let (panels, active_panel) = retain_selection(
        stored.panels.into_iter().enumerate().collect(),
        stored.active_panel,
        |(slot, panel)| {
            let count = panel.tabs.len();
            let (tabs, active_tab) = retain_selection(panel.tabs, panel.active_tab, |tab| {
                let tab: StoredTab = serde_json::from_value(tab).ok()?;
                let dir = tab.dir.and_then(StoredPath::decode)?;
                let mount = if let Some(mount) = tab.mount {
                    let root = mount.root.decode()?;
                    if !dir.starts_with(&root)
                        || root.parent().is_none()
                        || dir
                            .components()
                            .chain(root.components())
                            .any(|part| matches!(part, std::path::Component::ParentDir))
                    {
                        return None;
                    }
                    Some(MountHint {
                        root,
                        uuid: mount.uuid.filter(|id| !id.trim().is_empty()),
                    })
                } else {
                    None
                };
                Some(TabSnapshot {
                    dir,
                    mount,
                    first_visible: tab.first_visible,
                    locked: tab.locked,
                })
            });
            dropped += count - tabs.len();
            if tabs.is_empty() {
                removed.push(slot);
            }
            let view_mode = match panel.view_mode {
                StoredViewMode::Details => SavedViewMode::Details,
                StoredViewMode::Grid { tile_px } => SavedViewMode::Grid { tile_px },
            };
            (!tabs.is_empty()).then_some(PanelSnapshot {
                tabs,
                active_tab,
                view_mode,
            })
        },
    );
    let layout = if let Some(mut layout) = split {
        for index in removed.into_iter().rev() {
            layout.remove(index);
        }
        layout
    } else {
        PanelLayout::columns(panels.len())
    };
    let session = (!panels.is_empty()).then_some(SessionSnapshot {
        layout,
        panels,
        active_panel,
        sidebar_collapsed: stored.sidebar_collapsed,
        inspector_open: stored.inspector_open,
        column_widths: stored
            .column_widths
            .map_or_else(ColumnWidths::default, |widths| {
                ColumnWidths::new(widths.modified, widths.kind, widths.size)
            }),
        folder_sizes: stored.folder_sizes.unwrap_or_default(),
        pinned_menu_actions: PinnedActions::from_ids(
            stored
                .pinned_menu_actions
                .into_iter()
                .flatten()
                .filter(|id| is_pinnable_action_id(id)),
        ),
    });
    Ok((session, dropped))
}

fn check_active(kind: &str, index: usize, len: usize) -> io::Result<()> {
    if index < len {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid active {kind} index"),
        ))
    }
}

// Keep the selected item if it survives. Otherwise select the next survivor,
// or the last one if nothing follows it.
fn retain_selection<T, U>(
    items: Vec<T>,
    selected: usize,
    mut decode: impl FnMut(T) -> Option<U>,
) -> (Vec<U>, usize) {
    let mut kept = Vec::new();
    let mut active = 0;
    for (index, item) in items.into_iter().enumerate() {
        if let Some(value) = decode(item) {
            active += usize::from(index < selected);
            kept.push(value);
        }
    }
    let active = active.min(kept.len().saturating_sub(1));
    (kept, active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;
    use tempfile::tempdir;

    use super::super::test_locations as locations;

    fn session(path: PathBuf) -> SessionSnapshot {
        SessionSnapshot {
            layout: PanelLayout::columns(2),
            panels: vec![
                PanelSnapshot {
                    tabs: vec![TabSnapshot {
                        first_visible: 0,
                        mount: None,
                        locked: false,
                        dir: "/one".into(),
                    }],
                    active_tab: 0,
                    view_mode: SavedViewMode::Details,
                },
                PanelSnapshot {
                    tabs: vec![
                        TabSnapshot {
                            first_visible: 0,
                            mount: None,
                            locked: false,
                            dir: "/two".into(),
                        },
                        TabSnapshot {
                            first_visible: 0,
                            mount: None,
                            locked: false,
                            dir: path,
                        },
                    ],
                    active_tab: 1,
                    view_mode: SavedViewMode::Grid { tile_px: 96 },
                },
            ],
            active_panel: 1,
            sidebar_collapsed: true,
            inspector_open: true,
            column_widths: ColumnWidths::default(),
            folder_sizes: false,
            pinned_menu_actions: PinnedActions::default(),
        }
    }

    #[test]
    fn session_round_trips_layout_view_modes_and_raw_tab_paths() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        let raw_path = PathBuf::from(OsString::from_vec(b"/folder/\xfe".to_vec()));
        let session = session(raw_path.clone());
        save_session(&locations, &session).unwrap();
        let path = locations.state_dir.join(SESSION_FILE);
        let stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["schema_version"], 1);
        assert_eq!(
            stored["panels"][1]["tabs"][1]["dir"]["bytes"],
            "2f666f6c6465722ffe"
        );
        let loaded = load_session(&locations);
        assert_eq!(loaded.warning, None);
        let actual = loaded.value.unwrap();
        assert_eq!(actual, session);
        assert_eq!(
            actual.panels[1].tabs[1].dir.as_os_str(),
            raw_path.as_os_str()
        );
    }

    #[test]
    fn malformed_preferences_reset_only_themselves() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        let snapshot = session("/selected".into());
        save_session(&locations, &snapshot).unwrap();
        let path = locations.state_dir.join(SESSION_FILE);
        let mut stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        stored["column_widths"] = json!({ "modified": 200 });
        stored["folder_sizes"] = json!("yes");
        stored["pinned_menu_actions"] = json!(["copy", 7, null, "rename"]);
        fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
        let loaded = load_session(&locations);
        assert_eq!(loaded.warning, None);
        let restored = loaded.value.unwrap();
        assert_eq!(restored.panels, snapshot.panels);
        assert_eq!(restored.column_widths, ColumnWidths::default());
        assert!(!restored.folder_sizes);
        assert_eq!(
            restored.pinned_menu_actions,
            PinnedActions::from_ids(["copy", "rename"].map(String::from))
        );
    }

    #[test]
    fn malformed_tab_path_containers_drop_only_their_tabs() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        let snapshot = session("/selected".into());
        save_session(&locations, &snapshot).unwrap();
        let path = locations.state_dir.join(SESSION_FILE);
        let mut stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        stored["panels"][0]["tabs"][0]["dir"] = Value::Null;
        stored["panels"][1]["tabs"][0]
            .as_object_mut()
            .unwrap()
            .remove("dir");
        fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
        let loaded = load_session(&locations);
        assert!(loaded.warning.unwrap().contains("2 invalid entries"));
        let restored = loaded.value.unwrap();
        assert_eq!(restored.panels.len(), 1);
        assert_eq!(
            restored.panels[0].tabs,
            [TabSnapshot {
                first_visible: 0,
                mount: None,
                locked: false,
                dir: "/selected".into()
            }]
        );
    }

    #[test]
    fn dropping_a_panel_keeps_the_surviving_split() {
        use file_explorer_core::layout::SplitAxis;
        let mut snapshot = session("/chosen".into());
        snapshot.panels.push(snapshot.panels[0].clone());
        snapshot.layout = PanelLayout::columns(2);
        assert!(snapshot.layout.split(1, 2, SplitAxis::Down));
        assert!(snapshot.layout.adjust(2, 89));
        let mut stored = StoredSession::encode(&snapshot).unwrap();
        stored.panels[0].tabs.fill(Value::Null);
        let (restored, _) = decode_session(stored).unwrap();
        snapshot.layout.remove(0);
        assert_eq!(restored.unwrap().layout, snapshot.layout);
    }

    #[test]
    fn malformed_tab_paths_drop_empty_panels_and_remap_active_indices() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        let snapshot = session("/selected".into());
        save_session(&locations, &snapshot).unwrap();
        let path = locations.state_dir.join(SESSION_FILE);
        let mut stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        stored["panels"][0]["tabs"][0]["dir"]["bytes"] = json!("2f?");
        stored["panels"][1]["tabs"][0]["dir"]["bytes"] = json!("");
        fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
        let loaded = load_session(&locations);
        assert!(loaded.warning.unwrap().contains("2 invalid entries"));
        assert_eq!(
            loaded.value.unwrap(),
            SessionSnapshot {
                layout: PanelLayout::default(),
                panels: vec![PanelSnapshot {
                    tabs: vec![TabSnapshot {
                        first_visible: 0,
                        mount: None,
                        locked: false,
                        dir: "/selected".into()
                    }],
                    active_tab: 0,
                    view_mode: snapshot.panels[1].view_mode,
                }],
                active_panel: 0,
                sidebar_collapsed: true,
                inspector_open: true,
                ..snapshot
            }
        );
    }

    #[test]
    fn old_version_one_session_loads_defaults_and_can_be_replaced() {
        const OLD_SESSION: &str = r#"{
  "schema_version": 1,
  "panels": [
    {
      "tabs": [
        {
          "dir": {
            "bytes": "2f6f6e65",
            "display": "/one"
          }
        }
      ],
      "active_tab": 0,
      "view_mode": "details"
    },
    {
      "tabs": [
        {
          "dir": {
            "bytes": "2f74776f",
            "display": "/two"
          }
        },
        {
          "dir": {
            "bytes": "2f666f6c6465722ffe",
            "display": "/folder/�"
          }
        }
      ],
      "active_tab": 1,
      "view_mode": {
        "grid": {
          "tile_px": 96
        }
      }
    }
  ],
  "active_panel": 1,
  "sidebar_collapsed": true,
  "inspector_open": true
}"#;
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        fs::create_dir(&locations.state_dir).unwrap();
        let path = locations.state_dir.join(SESSION_FILE);
        fs::write(&path, OLD_SESSION).unwrap();

        let loaded = load_session(&locations);
        assert_eq!(loaded.warning, None);
        let expected = session(PathBuf::from(OsString::from_vec(b"/folder/\xfe".to_vec())));
        assert_eq!(loaded.value, Some(expected.clone()));
        save_session(&locations, &expected).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), OLD_SESSION);
        assert_eq!(fs::read_dir(&locations.state_dir).unwrap().count(), 1);
    }

    #[test]
    fn preferences_round_trip_and_restore_normalizes_stored_widths_and_pins() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        let mut snapshot = session("/selected".into());
        snapshot.column_widths = ColumnWidths::new(280, 100, 58);
        snapshot.folder_sizes = true;
        snapshot.pinned_menu_actions = PinnedActions::from_ids(
            ["copy-path", "open-with:editor.desktop", "rename"].map(str::to_owned),
        );
        save_session(&locations, &snapshot).unwrap();
        assert_eq!(load_session(&locations).value, Some(snapshot.clone()));

        let path = locations.state_dir.join(SESSION_FILE);
        let mut stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["schema_version"], 1);
        assert_eq!(
            stored["column_widths"],
            json!({ "modified": 280, "type": 100, "size": 58 })
        );
        assert_eq!(stored["folder_sizes"], true);
        assert_eq!(
            stored["pinned_menu_actions"],
            json!(snapshot.pinned_menu_actions.ids())
        );
        stored["column_widths"] = json!({ "modified": 600, "type": -10, "size": 0 });
        stored["pinned_menu_actions"] = json!([
            "copy-path",
            "retired-action",
            "open-with:editor.desktop",
            "open-with:",
            "rename",
            "rename"
        ]);
        fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();

        let loaded = load_session(&locations);
        assert_eq!(loaded.warning, None);
        let loaded = loaded.value.unwrap();
        assert_eq!(
            [
                DetailColumn::Modified,
                DetailColumn::Type,
                DetailColumn::Size
            ]
            .map(|column| loaded.column_widths.width(column)),
            [480, 60, 56]
        );
        assert_eq!(loaded.pinned_menu_actions, snapshot.pinned_menu_actions);
    }

    #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "redox"))]
    #[test]
    fn missing_and_unsupported_schema_versions_return_defaults_and_are_preserved() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        let snapshot = session("/selected".into());
        save_session(&locations, &snapshot).unwrap();
        let path = locations.state_dir.join(SESSION_FILE);
        let mut stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        stored.as_object_mut().unwrap().remove("schema_version");
        for (index, version) in [None, Some(2), Some(0)].into_iter().enumerate() {
            if let Some(version) = version {
                stored["schema_version"] = version.into();
            }
            let bytes = serde_json::to_vec(&stored).unwrap();
            fs::write(&path, &bytes).unwrap();
            let loaded = load_session(&locations);
            assert_eq!(loaded.value, None);
            let warning = loaded.warning.unwrap();
            assert!(warning.contains("schema_version"));
            assert!(warning.contains(path.to_str().unwrap()));
            assert_eq!(fs::read(&path).unwrap(), bytes);
            if index == 2 {
                save_session(&locations, &snapshot).unwrap();
                let backup = fs::read_dir(&locations.state_dir)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|entry| entry != &path)
                    .unwrap();
                assert_eq!(fs::read(backup).unwrap(), bytes);
                assert_eq!(load_session(&locations).value, Some(snapshot.clone()));
            }
        }
    }
}
