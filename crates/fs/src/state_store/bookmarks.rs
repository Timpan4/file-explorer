use super::atomic::{load, save, save_error};
use super::stored_path::{StoredPath, lenient_path};
use super::{LoadOutcome, Locations};
use crate::FsError;
use file_explorer_core::Bookmark;
use serde::{Deserialize, Serialize};
use std::io;

const BOOKMARKS_FILE: &str = "bookmarks.json";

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

#[derive(Deserialize, Serialize)]
struct StoredBookmarks {
    bookmarks: Vec<StoredBookmark>,
}

#[derive(Deserialize, Serialize)]
struct StoredBookmark {
    #[serde(default, deserialize_with = "lenient_path")]
    path: Option<StoredPath>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use tempfile::tempdir;

    use super::super::test_locations as locations;

    fn bookmark(path: impl Into<PathBuf>, label: &str) -> Bookmark {
        Bookmark {
            path: path.into(),
            label: label.into(),
        }
    }

    #[test]
    fn malformed_path_containers_drop_only_their_bookmarks() {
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
}
