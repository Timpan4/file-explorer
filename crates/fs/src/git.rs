//! Read-only repository decoration. libgit2 performs the comparison itself.
//! No git executable, shell, hooks, external filters or transport callbacks.
use crate::CancelFlag;
use git2::{Repository, Status, StatusOptions};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    Untracked,
    Added,
    Modified,
    Deleted,
    Conflict,
}
pub type Changes = HashMap<OsString, Change>;

fn classify(status: Status) -> Change {
    if status.contains(Status::CONFLICTED) {
        Change::Conflict
    } else if status.intersects(Status::INDEX_DELETED | Status::WT_DELETED) {
        Change::Deleted
    } else if status.intersects(
        Status::INDEX_MODIFIED
            | Status::WT_MODIFIED
            | Status::INDEX_TYPECHANGE
            | Status::WT_TYPECHANGE,
    ) {
        Change::Modified
    } else if status.contains(Status::INDEX_NEW) {
        Change::Added
    } else {
        Change::Untracked
    }
}

pub fn changes(dir: &Path, cancel: &CancelFlag) -> Changes {
    scan(dir, cancel).unwrap_or_default()
}

fn scan(dir: &Path, cancel: &CancelFlag) -> Option<Changes> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let repo = Repository::discover(dir).ok()?;
    let canonical = dir.canonicalize().ok()?;
    let relative = canonical.strip_prefix(repo.workdir()?).ok()?;
    let mut options = StatusOptions::new();
    options
        .include_untracked(true)
        .recurse_untracked_dirs(false)
        .exclude_submodules(true)
        .include_ignored(false)
        .update_index(false)
        .disable_pathspec_match(true);
    if !relative.as_os_str().is_empty() {
        options.pathspec(relative);
    }
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let statuses = repo
        .statuses(Some(&mut options))
        .inspect_err(|error| {
            if !cancel.load(Ordering::Relaxed) {
                eprintln!("Cannot read Git status for {}. {error}", dir.display());
            }
        })
        .ok()?;
    let mut result = Changes::new();
    for entry in statuses.iter() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let path = Path::new(OsStr::from_bytes(entry.path_bytes()));
        let Ok(local) = path.strip_prefix(relative) else {
            continue;
        };
        let Some(name) = local.iter().next() else {
            continue;
        };
        let kind = classify(entry.status());
        result
            .entry(name.to_owned())
            .and_modify(|old| *old = (*old).max(kind))
            .or_insert(kind);
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn nested_and_untracked_paths_get_their_own_decoration() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = Repository::init(root).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/a"), "staged").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("src/a")).unwrap();
        index.write().unwrap();
        fs::write(root.join("loose"), "untracked").unwrap();
        let cancel = CancelFlag::default();
        let marks = changes(root, &cancel);
        assert_eq!(marks[OsStr::new("src")], Change::Added);
        assert_eq!(marks[OsStr::new("loose")], Change::Untracked);
        fs::write(root.join("src/a"), "different").unwrap();
        assert_eq!(
            changes(&root.join("src"), &cancel)[OsStr::new("a")],
            Change::Modified
        );
        assert!(changes(root, &CancelFlag::new(true)).is_empty());
    }
}
