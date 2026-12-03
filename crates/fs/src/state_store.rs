//! Blocking Unix storage for bookmarks and session snapshots.

use crate::FsError;
use crate::places::config_home;
use crate::transfer::publish::rename_noreplace;
use file_explorer_core::{Bookmark, PanelSnapshot, SavedViewMode, SessionSnapshot, TabSnapshot};
use serde::{Deserialize, Serialize, de, de::DeserializeOwned};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA_VERSION: u32 = 1;
const BOOKMARKS_FILE: &str = "bookmarks.json";
const SESSION_FILE: &str = "session.json";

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

/// Loads pins in sidebar order, deriving labels from the stored paths.
pub fn load_bookmarks(locations: &Locations) -> LoadOutcome<Vec<Bookmark>> {
    load(&locations.config_dir.join(BOOKMARKS_FILE), decode_bookmarks)
}

/// Saves pins in sidebar order. Callers serialize writes to this store.
///
/// # Errors
///
/// Returns an error if a path is invalid or if the store cannot be written
/// or an unreadable file cannot be preserved.
pub fn save_bookmarks(locations: &Locations, bookmarks: &[Bookmark]) -> Result<(), FsError> {
    let path = locations.config_dir.join(BOOKMARKS_FILE);
    let result = (|| {
        let bookmarks = bookmarks
            .iter()
            .map(|bookmark| {
                Ok(StoredBookmark {
                    path: Some(StoredPath::encode(&bookmark.path)?),
                })
            })
            .collect::<io::Result<_>>()?;
        save(&path, StoredBookmarks { bookmarks }, decode_bookmarks)
    })();
    result.map_err(|error| save_error(&path, error))
}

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

/// Returns the nearest existing directory, including the path itself, or the fallback.
pub fn resolve_existing_ancestor(path: &Path, fallback: &Path) -> PathBuf {
    path.ancestors()
        .find(|ancestor| ancestor.is_dir())
        .unwrap_or(fallback)
        .to_path_buf()
}

#[derive(Deserialize, Serialize)]
struct Versioned<T> {
    #[serde(deserialize_with = "check_version")]
    schema_version: u32,
    #[serde(flatten)]
    data: T,
}

fn check_version<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let version = u32::deserialize(deserializer)?;
    if version != SCHEMA_VERSION {
        return Err(de::Error::custom(format_args!(
            "unsupported schema_version {version}"
        )));
    }
    Ok(version)
}

#[derive(Deserialize, Serialize)]
struct StoredPath {
    #[serde(default)]
    bytes: serde_json::Value,
    #[serde(skip_deserializing)]
    display: String,
}

impl StoredPath {
    fn encode(path: &Path) -> io::Result<Self> {
        use std::fmt::Write as _;
        let raw = path.as_os_str().as_bytes();
        if !path.is_absolute() || raw.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "saved paths must be absolute filesystem paths",
            ));
        }
        let mut bytes = String::new();
        for byte in raw {
            write!(bytes, "{byte:02x}").map_err(io::Error::other)?;
        }
        Ok(Self {
            bytes: bytes.into(),
            display: path.to_string_lossy().into_owned(),
        })
    }

    fn decode(self) -> Option<PathBuf> {
        fn digit(byte: u8) -> Option<u8> {
            match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                _ => None,
            }
        }

        let (pairs, remainder) = self.bytes.as_str()?.as_bytes().as_chunks::<2>();
        if !remainder.is_empty() {
            return None;
        }
        let bytes = pairs
            .iter()
            .map(|&[hi, lo]| {
                let byte = digit(hi)? << 4 | digit(lo)?;
                (byte != 0).then_some(byte)
            })
            .collect::<Option<Vec<_>>>()?;
        let path = PathBuf::from(OsString::from_vec(bytes));
        path.is_absolute().then_some(path)
    }
}

#[derive(Deserialize, Serialize)]
struct StoredBookmarks {
    bookmarks: Vec<StoredBookmark>,
}

#[derive(Deserialize, Serialize)]
struct StoredBookmark {
    #[serde(default, deserialize_with = "lenient_path")]
    path: Option<StoredPath>,
}

/// Reads a path container that may be missing, null or the wrong shape as `None`,
/// so only the entry holding it is dropped.
fn lenient_path<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<StoredPath>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

fn decode_bookmarks(stored: StoredBookmarks) -> io::Result<(Vec<Bookmark>, usize)> {
    let count = stored.bookmarks.len();
    let bookmarks: Vec<_> = stored
        .bookmarks
        .into_iter()
        .filter_map(|bookmark| {
            let path = bookmark.path?.decode()?;
            let label = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned();
            Some(Bookmark { path, label })
        })
        .collect();
    let dropped = count - bookmarks.len();
    Ok((bookmarks, dropped))
}

#[derive(Deserialize, Serialize)]
struct StoredSession {
    panels: Vec<StoredPanel>,
    active_panel: usize,
    sidebar_collapsed: bool,
    inspector_open: bool,
}

#[derive(Deserialize, Serialize)]
struct StoredPanel {
    tabs: Vec<StoredTab>,
    active_tab: usize,
    view_mode: StoredViewMode,
}

#[derive(Deserialize, Serialize)]
struct StoredTab {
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
    fn encode(session: &SessionSnapshot) -> io::Result<Self> {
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
                        Ok(StoredTab {
                            dir: Some(StoredPath::encode(&tab.dir)?),
                        })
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
            panels,
            active_panel: session.active_panel,
            sidebar_collapsed: session.sidebar_collapsed,
            inspector_open: session.inspector_open,
        })
    }
}

fn decode_session(stored: StoredSession) -> io::Result<(Option<SessionSnapshot>, usize)> {
    check_active("panel", stored.active_panel, stored.panels.len())?;
    for panel in &stored.panels {
        check_active("tab", panel.active_tab, panel.tabs.len())?;
    }
    let mut dropped = 0;
    let (panels, active_panel) = retain_selection(stored.panels, stored.active_panel, |panel| {
        let count = panel.tabs.len();
        let (tabs, active_tab) = retain_selection(panel.tabs, panel.active_tab, |tab| {
            tab.dir
                .and_then(StoredPath::decode)
                .map(|dir| TabSnapshot { dir })
        });
        dropped += count - tabs.len();
        let view_mode = match panel.view_mode {
            StoredViewMode::Details => SavedViewMode::Details,
            StoredViewMode::Grid { tile_px } => SavedViewMode::Grid { tile_px },
        };
        (!tabs.is_empty()).then_some(PanelSnapshot {
            tabs,
            active_tab,
            view_mode,
        })
    });
    let session = (!panels.is_empty()).then_some(SessionSnapshot {
        panels,
        active_panel,
        sidebar_collapsed: stored.sidebar_collapsed,
        inspector_open: stored.inspector_open,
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

fn read_state<D: DeserializeOwned, T>(
    path: &Path,
    decode: fn(D) -> io::Result<(T, usize)>,
) -> io::Result<Option<(T, usize)>> {
    let Some(mut file) = open_store(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let stored: Versioned<D> = serde_json::from_slice(&bytes)?;
    decode(stored.data).map(Some)
}

/// Refuses anything but a regular file before opening it. That precheck is best
/// effort: a swap between it and the open can still reach a device's open. The open
/// then neither follows a final symlink nor blocks on a FIFO, and the descriptor is
/// checked again, so a swap cannot make the read come from anything but a regular
/// file.
fn open_store(path: &Path) -> io::Result<Option<File>> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    let not_regular = || io::Error::new(io::ErrorKind::InvalidData, "expected a regular file");
    match path.symlink_metadata() {
        Ok(metadata) if !metadata.is_file() => return Err(not_regular()),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(not_regular()),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(not_regular());
    }
    Ok(Some(file))
}

fn load<D: DeserializeOwned, T: Default>(
    path: &Path,
    decode: fn(D) -> io::Result<(T, usize)>,
) -> LoadOutcome<T> {
    match read_state(path, decode) {
        Ok(Some((value, dropped))) => LoadOutcome {
            value,
            warning: (dropped > 0).then(|| {
                format!(
                    "Some paths in {} could not be restored ({dropped} invalid entries)",
                    path.display(),
                )
            }),
        },
        Ok(None) => LoadOutcome {
            value: T::default(),
            warning: None,
        },
        Err(error) => LoadOutcome {
            value: T::default(),
            warning: Some(format!("Could not load {}: {error}", path.display())),
        },
    }
}

fn save<D: DeserializeOwned + Serialize, T>(
    path: &Path,
    data: D,
    decode: fn(D) -> io::Result<(T, usize)>,
) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(&Versioned {
        schema_version: SCHEMA_VERSION,
        data,
    })?;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing store directory"))?;
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    fs::create_dir_all(dir)?;
    let parent = File::open(dir)?;
    let (temporary, mut file) = open_temporary(dir)?;
    let publish = (|| {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(&json)?;
        file.sync_all()?;
        if read_state(path, decode).is_err() {
            preserve_corrupt(path)?;
            parent.sync_all()?;
        }
        fs::rename(&temporary, path)
    })();
    if publish.is_err() {
        let _ = fs::remove_file(temporary);
    }
    publish?;
    parent.sync_all()
}

fn open_temporary(dir: &Path) -> io::Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    loop {
        let nonce = RandomState::new().hash_one(());
        let path = dir.join(format!(
            ".file-explorer-state-{}-{nonce:x}",
            std::process::id()
        ));
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

fn preserve_corrupt(path: &Path) -> io::Result<()> {
    let metadata = path.symlink_metadata()?;
    if !(metadata.is_file() || metadata.is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file",
        ));
    }
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".corrupt-{seconds}"));
    let backup = PathBuf::from(name);
    rename_noreplace(path, &backup).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not preserve it as {}: {error}", backup.display()),
        )
    })
}

fn save_error(path: &Path, error: io::Error) -> FsError {
    io::Error::new(
        error.kind(),
        format!("Could not save {}: {error}", path.display()),
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::process::Command;
    use tempfile::tempdir;

    fn locations(root: &Path) -> Locations {
        Locations::new(root.join("config"), root.join("state"))
    }

    fn bookmark(path: impl Into<PathBuf>, label: &str) -> Bookmark {
        Bookmark {
            path: path.into(),
            label: label.into(),
        }
    }

    fn session(path: PathBuf) -> SessionSnapshot {
        SessionSnapshot {
            panels: vec![
                PanelSnapshot {
                    tabs: vec![TabSnapshot { dir: "/one".into() }],
                    active_tab: 0,
                    view_mode: SavedViewMode::Details,
                },
                PanelSnapshot {
                    tabs: vec![
                        TabSnapshot { dir: "/two".into() },
                        TabSnapshot { dir: path },
                    ],
                    active_tab: 1,
                    view_mode: SavedViewMode::Grid { tile_px: 96 },
                },
            ],
            active_panel: 1,
            sidebar_collapsed: true,
            inspector_open: true,
        }
    }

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
    fn ordered_bookmarks_round_trip_raw_bytes_and_ignore_display() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        let raw_path = PathBuf::from(OsString::from_vec(b"/raw//n\xff".to_vec()));
        let bookmarks = [
            bookmark(raw_path.clone(), "n�"),
            bookmark("/missing", "missing"),
            bookmark("/", "/"),
        ];
        save_bookmarks(&locations, &bookmarks).unwrap();
        let path = locations.config_dir.join(BOOKMARKS_FILE);
        let mut stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["schema_version"], 1);
        assert_eq!(
            stored["bookmarks"][0],
            json!({
                "path": { "bytes": "2f7261772f2f6eff", "display": "/raw//n�" },
            })
        );
        stored["bookmarks"][0]["path"]["display"] = json!({"ignore": true});
        fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
        let loaded = load_bookmarks(&locations);
        assert_eq!(loaded.warning, None);
        assert_eq!(loaded.value, bookmarks);
        assert_eq!(loaded.value[0].path.as_os_str(), raw_path.as_os_str());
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
    fn malformed_bookmark_path_bytes_drop_only_the_affected_entries() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        fs::create_dir(&locations.config_dir).unwrap();
        let path = locations.config_dir.join(BOOKMARKS_FILE);
        let stored = json!({ "schema_version": 1, "bookmarks": [
            {"path": {"bytes": "2f61"}},
            {"path": {"bytes": "xyz"}},
            {"path": {"bytes": 42}},
            {"path": {"display": "/fake"}},
            {"path": {"bytes": "2f0061"}},
            {"path": {"bytes": "72656c6174697665"}},
            {"path": {"bytes": "2f62", "display": "/wrong"}},
        ]});
        let bytes = serde_json::to_vec(&stored).unwrap();
        fs::write(&path, &bytes).unwrap();
        let loaded = load_bookmarks(&locations);
        assert_eq!(loaded.value, [bookmark("/a", "a"), bookmark("/b", "b")]);
        let warning = loaded.warning.unwrap();
        assert!(warning.contains(path.to_str().unwrap()));
        assert!(warning.contains("5 invalid entries"));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn malformed_path_containers_drop_only_their_entries() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        fs::create_dir(&locations.config_dir).unwrap();
        let stored = json!({ "schema_version": 1, "bookmarks": [
            {"path": null},
            {},
            {"path": "2f61"},
            {"path": {"bytes": "2f61"}},
        ]});
        fs::write(
            locations.config_dir.join(BOOKMARKS_FILE),
            serde_json::to_vec(&stored).unwrap(),
        )
        .unwrap();
        let loaded = load_bookmarks(&locations);
        assert_eq!(loaded.value, [bookmark("/a", "a")]);
        assert!(loaded.warning.unwrap().contains("3 invalid entries"));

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
                dir: "/selected".into()
            }]
        );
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
                panels: vec![PanelSnapshot {
                    tabs: vec![TabSnapshot {
                        dir: "/selected".into()
                    }],
                    active_tab: 0,
                    view_mode: snapshot.panels[1].view_mode,
                }],
                active_panel: 0,
                sidebar_collapsed: true,
                inspector_open: true,
            }
        );
    }

    #[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "redox"))]
    #[test]
    fn corrupt_json_is_preserved_once_and_replacement_has_private_permissions() {
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        fs::create_dir(&locations.config_dir).unwrap();
        let path = locations.config_dir.join(BOOKMARKS_FILE);
        fs::write(&path, b"{broken JSON").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let loaded = load_bookmarks(&locations);
        assert!(loaded.value.is_empty());
        assert!(loaded.warning.unwrap().contains(path.to_str().unwrap()));
        assert_eq!(fs::read(&path).unwrap(), b"{broken JSON");
        assert_eq!(fs::read_dir(&locations.config_dir).unwrap().count(), 1);

        save_bookmarks(&locations, &[bookmark("/first", "first")]).unwrap();
        save_bookmarks(&locations, &[bookmark("/replacement", "replacement")]).unwrap();
        assert_eq!(
            load_bookmarks(&locations).value,
            [bookmark("/replacement", "replacement")]
        );
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let mut files = fs::read_dir(&locations.config_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| entry != &path);
        let backup = files.next().unwrap();
        let name = backup.file_name().unwrap().to_str().unwrap();
        assert!(
            name.strip_prefix("bookmarks.json.corrupt-")
                .unwrap()
                .parse::<u64>()
                .is_ok()
        );
        assert_eq!(fs::read(backup).unwrap(), b"{broken JSON");
        assert_eq!(files.next(), None);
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

    #[test]
    fn special_or_linked_stores_are_refused_before_opening() {
        use rustix::fs::{CWD, FileType, Mode, mknodat};
        let root = tempdir().unwrap();
        let locations = locations(root.path());
        fs::create_dir(&locations.config_dir).unwrap();
        let path = locations.config_dir.join(BOOKMARKS_FILE);
        mknodat(CWD, &path, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
        let warning = load_bookmarks(&locations).warning.unwrap();
        assert!(warning.contains("expected a regular file"), "{warning}");

        // Opening a socket fails with its own error, so this refusal comes from the
        // type check that runs before any open.
        fs::remove_file(&path).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let warning = load_bookmarks(&locations).warning.unwrap();
        assert!(warning.contains("expected a regular file"), "{warning}");

        fs::remove_file(&path).unwrap();
        let real = root.path().join("real.json");
        fs::write(&real, br#"{"schema_version": 1, "bookmarks": []}"#).unwrap();
        std::os::unix::fs::symlink(&real, &path).unwrap();
        let warning = load_bookmarks(&locations).warning.unwrap();
        assert!(warning.contains("expected a regular file"), "{warning}");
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
