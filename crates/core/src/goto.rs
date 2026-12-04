//! Pure parts of the GoTo bar: reading a typed path, ranking child folders for
//! completion, and the most-recent-first folder list.

use crate::{fuzzy_score, natural_cmp};
use std::path::{Path, PathBuf};

/// A typed path split at its last separator: the folder to list and the partial
/// name of the child being typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathQuery {
    pub parent: PathBuf,
    pub partial: String,
}

/// Splits `typed` into the folder to complete in and the partial last segment.
///
/// Only absolute paths and `~` paths count; anything else returns `None` so the
/// caller can treat it as a search instead. `~` alone means the home folder.
pub fn parse_path_query(typed: &str, home: &Path) -> Option<PathQuery> {
    let typed = typed.trim();
    // `~` paths join onto `home` as a `Path`, so a non-UTF-8 home stays exact.
    let (base, rest) = if typed == "~" {
        (home, "")
    } else if let Some(rest) = typed.strip_prefix("~/") {
        (home, rest)
    } else if typed.starts_with('/') {
        (Path::new("/"), typed)
    } else {
        return None;
    };
    let (folder, partial) = match rest.rfind('/') {
        Some(split) => (&rest[..=split], &rest[split + 1..]),
        None => ("", rest),
    };
    Some(PathQuery {
        // Collecting components drops the trailing separator for display.
        parent: base
            .join(folder.trim_start_matches('/'))
            .components()
            .collect(),
        partial: partial.to_string(),
    })
}

/// Indices of `names` to offer as completions for `partial`, best first.
///
/// Hidden names (leading `.`) show only when `partial` starts with `.`. An empty
/// partial lists every visible name in natural order; otherwise names rank by
/// fuzzy score, ties in natural order.
pub fn rank_completions(names: &[String], partial: &str) -> Vec<usize> {
    let show_hidden = partial.starts_with('.');
    let mut scored: Vec<(usize, i64)> = names
        .iter()
        .enumerate()
        .filter(|(_, name)| show_hidden || !name.starts_with('.'))
        .filter_map(|(index, name)| fuzzy_score(partial, name).map(|score| (index, score)))
        .collect();
    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| natural_cmp(&names[a.0], &names[b.0]))
    });
    scored.into_iter().map(|(index, _)| index).collect()
}

/// The text the GoTo input holds after accepting child `name` of the folder being
/// completed in `typed`: everything up to the last separator as typed, the name,
/// and a trailing separator so completion continues one level down.
pub fn accept_completion(typed: &str, name: &str) -> String {
    let typed = typed.trim();
    let prefix = match typed.rfind('/') {
        Some(split) => &typed[..=split],
        None if typed == "~" => "~/",
        None => "",
    };
    format!("{prefix}{name}/")
}

/// `path` for display, with the home folder shortened to `~`.
pub fn display_path(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Absolute `path` as GoTo input text, with the home folder shortened to `~`. With a
/// `/` appended, `parse_path_query` reads it back with `path` as the parent and an
/// empty partial. `None` when a name it must spell is not UTF-8; the home folder's
/// own name never has to be spelled.
pub fn typeable_path(path: &Path, home: &Path) -> Option<String> {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => Some("~".to_string()),
        Ok(rest) => rest.to_str().map(|rest| format!("~/{rest}")),
        Err(_) => path.to_str().map(str::to_string),
    }
}

/// Folders visited this session, most recent first, each path once.
#[derive(Debug, Clone, Default)]
pub struct RecentFolders {
    paths: Vec<PathBuf>,
}

impl RecentFolders {
    /// Records a visit, moving `path` to the front if it was already listed.
    pub fn visit(&mut self, path: &Path) {
        if self.paths.first().is_some_and(|first| first == path) {
            return;
        }
        self.paths.retain(|known| known != path);
        self.paths.insert(0, path.to_path_buf());
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from("/home/me")
    }

    fn query(parent: &str, partial: &str) -> Option<PathQuery> {
        Some(PathQuery {
            parent: PathBuf::from(parent),
            partial: partial.to_string(),
        })
    }

    #[test]
    fn parses_absolute_and_home_paths() {
        assert_eq!(parse_path_query("/usr/li", &home()), query("/usr/", "li"));
        assert_eq!(parse_path_query("/usr/", &home()), query("/usr/", ""));
        assert_eq!(parse_path_query("/", &home()), query("/", ""));
        assert_eq!(
            parse_path_query("~/dev/ru", &home()),
            query("/home/me/dev/", "ru")
        );
        assert_eq!(parse_path_query("~", &home()), query("/home/me/", ""));
        assert_eq!(parse_path_query("  /tmp ", &home()), query("/", "tmp"));
        assert_eq!(
            parse_path_query("~//etc", &home()),
            query("/home/me/", "etc")
        );
        assert_eq!(parse_path_query("//usr/li", &home()), query("/usr/", "li"));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_home_is_joined_exactly() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let home = Path::new(OsStr::from_bytes(b"/home/m\xe9"));
        assert_eq!(
            parse_path_query("~/dev/ru", home),
            Some(PathQuery {
                parent: home.join("dev"),
                partial: "ru".into(),
            })
        );
        assert_eq!(
            parse_path_query("~", home),
            Some(PathQuery {
                parent: home.to_path_buf(),
                partial: String::new(),
            })
        );
    }

    #[test]
    fn non_paths_are_searches() {
        assert_eq!(parse_path_query("", &home()), None);
        assert_eq!(parse_path_query("dev", &home()), None);
        assert_eq!(parse_path_query("~other/x", &home()), None);
    }

    #[test]
    fn completions_hide_dotfiles_unless_asked() {
        let names: Vec<String> = [".config", "Documents", "dev", ".cache", "Downloads"]
            .map(String::from)
            .to_vec();
        let shown = |partial| -> Vec<&str> {
            rank_completions(&names, partial)
                .into_iter()
                .map(|index| names[index].as_str())
                .collect()
        };
        assert_eq!(shown(""), vec!["dev", "Documents", "Downloads"]);
        assert_eq!(shown("do"), vec!["Documents", "Downloads"]);
        assert_eq!(shown(".c"), vec![".cache", ".config"]);
        assert_eq!(shown("dev")[0], "dev");
        assert!(shown("zz").is_empty());
    }

    #[test]
    fn accepting_keeps_the_typed_prefix() {
        assert_eq!(accept_completion("~/de", "dev"), "~/dev/");
        assert_eq!(accept_completion("/usr/", "lib"), "/usr/lib/");
        assert_eq!(accept_completion("~", "dev"), "~/dev/");
        assert_eq!(accept_completion("/", "etc"), "/etc/");
    }

    #[test]
    fn display_shortens_home() {
        assert_eq!(display_path(Path::new("/home/me"), &home()), "~");
        assert_eq!(display_path(Path::new("/home/me/dev"), &home()), "~/dev");
        assert_eq!(display_path(Path::new("/home/meow"), &home()), "/home/meow");
        assert_eq!(display_path(Path::new("/usr"), &home()), "/usr");
    }

    #[cfg(unix)]
    #[test]
    fn typeable_paths_spell_only_names_below_home_when_home_is_not_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let home = Path::new(OsStr::from_bytes(b"/home/m\xe9"));
        assert_eq!(typeable_path(home, home).as_deref(), Some("~"));
        assert_eq!(
            typeable_path(&home.join("dev"), home).as_deref(),
            Some("~/dev")
        );
        assert_eq!(
            typeable_path(Path::new("/usr"), home).as_deref(),
            Some("/usr")
        );
        let bad = Path::new(OsStr::from_bytes(b"/data/caf\xe9"));
        assert_eq!(typeable_path(bad, home), None);
        assert_eq!(
            typeable_path(&home.join(bad.strip_prefix("/").unwrap()), home),
            None
        );
    }

    #[test]
    fn recent_folders_dedupe_most_recent_first() {
        let mut recent = RecentFolders::default();
        for path in ["/a", "/b", "/a", "/c", "/c"] {
            recent.visit(Path::new(path));
        }
        let paths: Vec<&str> = recent
            .paths()
            .iter()
            .map(|path| path.to_str().unwrap_or_default())
            .collect();
        assert_eq!(paths, vec!["/c", "/a", "/b"]);
    }
}
