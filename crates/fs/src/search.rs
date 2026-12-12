//! Breadth-first walk below a folder for recursive search. Ranking lives in
//! `file_explorer_core::rank_hits`.

use crate::{CancelFlag, FsError};
use file_explorer_core::SearchCandidate;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Folder names skipped unless `include_ignored` is set.
pub(crate) const IGNORED_DIRS: [&str; 3] = [".git", "target", "node_modules"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    /// Descend into `.git`, `target` and `node_modules`. `.git` is also hidden, so it
    /// needs `include_hidden` too.
    pub include_ignored: bool,
    /// Include names that start with a dot.
    pub include_hidden: bool,
    /// Stop after emitting this many candidates. `None` walks the whole tree.
    pub max_results: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchStats {
    /// Directory entries read, including ones the filters skipped.
    pub scanned: usize,
    /// Candidates passed to `on_batch`.
    pub emitted: usize,
    /// Folders that could not be listed in full: the listing failed, an entry could
    /// not be read, or an entry's type was unknown. Each counts once. A failed
    /// subfolder still appears as a candidate.
    pub unreadable_dirs: usize,
    pub cancelled: bool,
    /// The walk stopped at `max_results`.
    pub truncated: bool,
}

/// Walks every entry below `root`, shallow folders first, and hands each folder's
/// matching entries to `on_batch` as one non-empty batch.
///
/// Symlinks are reported but never followed, so link loops cannot recurse. A
/// subfolder that cannot be read is counted in `unreadable_dirs` and skipped; one
/// read only in part keeps its readable entries and is counted too.
/// Cancellation returns `Ok` with `cancelled` set and keeps the batches already sent.
/// Returns `Err` only when `root` itself cannot be listed.
pub fn walk_search(
    root: &Path,
    opts: &SearchOptions,
    cancel: &CancelFlag,
    mut on_batch: impl FnMut(Vec<SearchCandidate>),
) -> Result<SearchStats, FsError> {
    let mut stats = SearchStats::default();
    let mut queue: VecDeque<(PathBuf, String)> = VecDeque::new();
    queue.push_back((root.to_path_buf(), String::new()));
    let mut is_root = true;

    while let Some((dir, rel)) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            stats.cancelled = true;
            return Ok(stats);
        }
        let items = match fs::read_dir(&dir) {
            Ok(items) => items,
            Err(error) if is_root => return Err(error.into()),
            Err(_) => {
                stats.unreadable_dirs += 1;
                continue;
            }
        };
        is_root = false;

        let mut batch = Vec::new();
        // Set, not incremented, at each failed entry: the folder counts once, and
        // already counted if the loop returns early.
        let with_this_folder = stats.unreadable_dirs + 1;
        for item in items {
            if cancel.load(Ordering::Relaxed) {
                stats.cancelled = true;
                flush(&mut batch, &mut stats, &mut on_batch);
                return Ok(stats);
            }
            let Ok(item) = item else {
                stats.unreadable_dirs = with_this_folder;
                continue;
            };
            stats.scanned += 1;
            let name = item.file_name().to_string_lossy().into_owned();
            if !opts.include_hidden && name.starts_with('.') {
                continue;
            }
            // file_type() comes from d_type and never follows a symlink.
            let is_dir = match item.file_type() {
                Ok(kind) => kind.is_dir(),
                Err(_) => {
                    stats.unreadable_dirs = with_this_folder;
                    false
                }
            };
            if is_dir && !opts.include_ignored && IGNORED_DIRS.contains(&name.as_str()) {
                continue;
            }
            if opts
                .max_results
                .is_some_and(|max| stats.emitted + batch.len() >= max)
            {
                stats.truncated = true;
                flush(&mut batch, &mut stats, &mut on_batch);
                return Ok(stats);
            }
            let rel_path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let raw_path = item.path();
            if is_dir {
                queue.push_back((raw_path.clone(), rel_path.clone()));
            }
            batch.push(SearchCandidate {
                rel_path,
                file_name: name,
                raw_path,
                parent_rel: rel.clone(),
                is_dir,
            });
        }
        flush(&mut batch, &mut stats, &mut on_batch);
    }
    Ok(stats)
}

fn flush(
    batch: &mut Vec<SearchCandidate>,
    stats: &mut SearchStats,
    on_batch: &mut impl FnMut(Vec<SearchCandidate>),
) {
    if batch.is_empty() {
        return;
    }
    stats.emitted += batch.len();
    on_batch(std::mem::take(batch));
}

#[cfg(test)]
mod tests {
    use super::*;
    use file_explorer_core::rank_hits;
    use std::sync::atomic::AtomicBool;

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in [
            "src/nested",
            ".git/objects",
            "target/debug",
            "node_modules/pkg",
            ".config",
        ] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in [
            "README.md",
            "src/main.rs",
            "src/nested/deep.rs",
            ".git/HEAD",
            "target/debug/app",
            "node_modules/pkg/index.js",
            ".config/settings",
            ".env",
        ] {
            fs::write(root.join(file), "x").unwrap();
        }
        dir
    }

    fn walk(root: &Path, opts: SearchOptions) -> (Vec<String>, SearchStats) {
        let mut found = Vec::new();
        let stats = walk_search(root, &opts, &AtomicBool::new(false), |batch| {
            assert!(!batch.is_empty());
            found.extend(batch.into_iter().map(|c| c.rel_path));
        })
        .unwrap();
        found.sort();
        (found, stats)
    }

    #[test]
    fn default_walk_skips_ignored_and_hidden_and_stays_in_root() {
        let dir = tree();
        let (found, stats) = walk(&dir.path().join("src"), SearchOptions::default());
        assert_eq!(found, ["main.rs", "nested", "nested/deep.rs"]);
        assert!(!stats.cancelled && !stats.truncated);

        let (found, _) = walk(dir.path(), SearchOptions::default());
        assert_eq!(
            found,
            [
                "README.md",
                "src",
                "src/main.rs",
                "src/nested",
                "src/nested/deep.rs"
            ]
        );
    }

    #[test]
    fn candidate_fields_describe_the_entry() {
        let dir = tree();
        let mut all = Vec::new();
        walk_search(
            dir.path(),
            &SearchOptions::default(),
            &AtomicBool::new(false),
            |batch| all.extend(batch),
        )
        .unwrap();
        let deep = all
            .iter()
            .find(|c| c.rel_path == "src/nested/deep.rs")
            .unwrap();
        assert_eq!(deep.file_name, "deep.rs");
        assert_eq!(deep.parent_rel, "src/nested");
        assert_eq!(deep.raw_path, dir.path().join("src/nested/deep.rs"));
        assert!(!deep.is_dir);
        let src = all.iter().find(|c| c.rel_path == "src").unwrap();
        assert!(src.is_dir);
        assert_eq!(src.parent_rel, "");
    }

    #[test]
    fn ignored_and_hidden_flags_are_independent() {
        let dir = tree();
        let opts = |include_ignored, include_hidden| SearchOptions {
            include_ignored,
            include_hidden,
            max_results: None,
        };

        let (found, _) = walk(dir.path(), opts(true, false));
        assert!(found.contains(&"target/debug/app".to_owned()));
        assert!(found.contains(&"node_modules/pkg/index.js".to_owned()));
        assert!(!found.iter().any(|path| path.starts_with('.')));

        let (found, _) = walk(dir.path(), opts(false, true));
        assert!(found.contains(&".env".to_owned()));
        assert!(found.contains(&".config/settings".to_owned()));
        assert!(!found.iter().any(|path| path.starts_with(".git")));
        assert!(!found.iter().any(|path| path.starts_with("target")));

        let (found, _) = walk(dir.path(), opts(true, true));
        assert!(found.contains(&".git/HEAD".to_owned()));
        assert!(found.contains(&"target/debug/app".to_owned()));
    }

    #[test]
    fn a_file_named_like_an_ignored_folder_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("target"), "x").unwrap();
        let (found, _) = walk(dir.path(), SearchOptions::default());
        assert_eq!(found, ["target"]);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_loops_are_listed_but_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("a")).unwrap();
        std::os::unix::fs::symlink("..", dir.path().join("a/up")).unwrap();
        std::os::unix::fs::symlink(".", dir.path().join("self")).unwrap();
        let (found, _) = walk(dir.path(), SearchOptions::default());
        assert_eq!(found, ["a", "a/up", "self"]);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subfolders_are_counted_not_fatal() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("secret"), "x").unwrap();
        fs::write(dir.path().join("open.txt"), "x").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let readable_anyway = fs::read_dir(&locked).is_ok();
        let (found, stats) = walk(dir.path(), SearchOptions::default());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        // Running as root ignores the mode, so there is nothing to observe.
        if readable_anyway {
            return;
        }
        assert_eq!(found, ["locked", "open.txt"]);
        assert_eq!(stats.unreadable_dirs, 1);
    }

    #[test]
    fn missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let result = walk_search(
            &dir.path().join("missing"),
            &SearchOptions::default(),
            &AtomicBool::new(false),
            |_| {},
        );
        assert!(matches!(result, Err(FsError::Io(_))));
    }

    #[test]
    fn max_results_truncates() {
        let dir = tree();
        let opts = SearchOptions {
            max_results: Some(2),
            ..SearchOptions::default()
        };
        let (found, stats) = walk(dir.path(), opts);
        assert_eq!(found.len(), 2);
        assert_eq!(stats.emitted, 2);
        assert!(stats.truncated);
    }

    #[test]
    fn cancel_mid_walk_stops_after_the_current_batch() {
        let dir = tree();
        let cancel = AtomicBool::new(false);
        let mut batches = 0;
        let stats = walk_search(dir.path(), &SearchOptions::default(), &cancel, |_| {
            batches += 1;
            cancel.store(true, Ordering::Relaxed);
        })
        .unwrap();
        assert_eq!(batches, 1);
        assert!(stats.cancelled);
        // Only the root's entries were read.
        assert_eq!(stats.emitted, 2);
    }

    #[test]
    fn walked_candidates_rank_deterministically() {
        let dir = tree();
        let mut all = Vec::new();
        walk_search(
            dir.path(),
            &SearchOptions::default(),
            &AtomicBool::new(false),
            |batch| all.extend(batch),
        )
        .unwrap();
        let first = rank_hits("rs", &all);
        all.reverse();
        let second = rank_hits("rs", &all);
        assert_eq!(first, second);
        let names: Vec<_> = first
            .iter()
            .map(|hit| hit.candidate.rel_path.as_str())
            .collect();
        assert_eq!(names[..2], ["src/main.rs", "src/nested/deep.rs"]);
    }
}
