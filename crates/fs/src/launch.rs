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
        // A trailing slash or dot makes symlink_metadata follow the link.
        // Components strips those without collapsing parent traversals.
        let path = match intent {
            Intent::Open => path,
            Intent::Reveal | Intent::Properties => path.components().collect(),
        };
        let metadata = match intent {
            Intent::Open => path.metadata(),
            Intent::Reveal | Intent::Properties => path.symlink_metadata(),
        };
        let resolved = metadata.and_then(|metadata| {
            if intent == Intent::Open && metadata.is_dir() {
                return Ok((path.clone(), None));
            }
            // Let the filesystem interpret ".." across symlinks before
            // choosing the entry to select. A root has no parent.
            let target = if path.file_name().is_none() {
                path.canonicalize()?
            } else {
                path.clone()
            };
            Ok(match (target.parent(), target.file_name()) {
                (Some(parent), Some(name)) => (parent.to_owned(), Some(name.to_owned())),
                _ => (target, None),
            })
        });
        let (dir, name) = match resolved {
            Ok(target) => target,
            Err(error) => {
                result
                    .errors
                    .push(format!("Cannot open {}. {error}", path.display()));
                continue;
            }
        };
        let index = *by_parent.entry(dir.clone()).or_insert_with(|| {
            result.folders.push((dir, Vec::new()));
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
    fn open_needs_a_target_and_reveal_resolves_trailing_parent_components() {
        use std::{fs, os::unix::fs::symlink};
        let root = tempfile::tempdir().unwrap();
        let link = root.path().join("link");
        let target = root.path().join("project/sub");
        symlink(&target, &link).unwrap();
        let result = resolve(Intent::Open, vec![link.clone()]);
        assert_eq!(result.errors.len(), 1);
        assert!(result.folders.is_empty());
        fs::create_dir_all(&target).unwrap();
        assert_eq!(
            resolve(Intent::Open, vec![link.clone()]).folders,
            [(link.clone(), vec![])]
        );
        for intent in [Intent::Reveal, Intent::Properties] {
            let result = resolve(intent, vec![link.join(".."), "/".into()]);
            assert!(result.errors.is_empty());
            assert_eq!(
                result.folders,
                [
                    (root.path().canonicalize().unwrap(), vec!["project".into()]),
                    ("/".into(), vec![]),
                ]
            );
        }
    }
    #[test]
    fn reveal_groups_items_and_preserves_links() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink("gone", &link).unwrap();
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        for intent in [Intent::Reveal, Intent::Properties] {
            for path in [link.join(""), link.join(".")] {
                let targets = resolve(intent, vec![path]);
                assert!(targets.errors.is_empty());
                assert_eq!(
                    targets.folders,
                    [(dir.path().to_owned(), vec!["link".into()])]
                );
            }
        }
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
