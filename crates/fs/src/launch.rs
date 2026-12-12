//! Resolve external requests without dereferencing a link being revealed.
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Intent {
    Open,
    Reveal,
    Properties,
}

#[derive(Debug, Default)]
pub struct Targets {
    pub folders: Vec<(PathBuf, Vec<OsString>)>,
    pub properties: bool,
    pub errors: Vec<String>,
}

pub fn resolve(intent: Intent, paths: Vec<PathBuf>) -> Targets {
    let mut result = Targets {
        properties: intent == Intent::Properties,
        ..Targets::default()
    };
    let mut by_parent = HashMap::new();
    for path in paths {
        let show = intent != Intent::Open || !path.is_dir();
        let (dir, name) =
            if show && let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                (parent, Some(name.to_owned()))
            } else {
                (path.as_path(), None)
            };
        if let Err(error) = path.symlink_metadata() {
            result
                .errors
                .push(format!("Cannot open {}. {error}", path.display()));
            continue;
        }
        let index = *by_parent.entry(dir.to_owned()).or_insert_with(|| {
            result.folders.push((dir.to_owned(), Vec::new()));
            result.folders.len() - 1
        });
        if let Some(name) = name {
            result.folders[index].1.push(name);
        }
    }
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn reveal_groups_items_and_preserves_links() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink("gone", &link).unwrap();
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        let targets = resolve(
            Intent::Properties,
            vec![link, folder, dir.path().join("missing")],
        );
        assert_eq!(
            targets.folders,
            vec![(dir.path().to_owned(), vec!["link".into(), "folder".into()])]
        );
        assert!(targets.properties);
        assert_eq!(targets.errors.len(), 1);
    }
}
