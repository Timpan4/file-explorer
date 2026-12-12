//! Validation for the portal picker. Choosing a destination never writes it.
use file_explorer_core::keep_both_name;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Selection {
    Ready(Vec<PathBuf>),
    Overwrite(Overwrite),
    Navigate(PathBuf),
}

/// The user approved this version of this entry, not any future occupant.
#[derive(Debug, PartialEq)]
pub struct Overwrite {
    pub path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    size: u64,
    modified: Option<std::time::SystemTime>,
}
impl Overwrite {
    fn new(path: PathBuf, meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            path,
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
            size: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

pub fn initial_dir(suggested: Option<PathBuf>) -> PathBuf {
    suggested
        .filter(|p| p.is_absolute() && p.is_dir())
        .unwrap_or_else(crate::home_dir)
}

fn check_name(name: &OsStr) -> io::Result<()> {
    if Path::new(name).file_name() != Some(name) || name.as_encoded_bytes().contains(&0) {
        return Err(io::Error::other("Enter a single file name without slashes"));
    }
    Ok(())
}

pub fn new_folder(dir: &Path, name: &OsStr) -> io::Result<Selection> {
    check_name(name)?;
    let path = dir.join(name);
    std::fs::create_dir(&path)?;
    Ok(Selection::Navigate(path))
}

pub fn save(dir: &Path, name: &OsStr, confirmed: Option<&Overwrite>) -> io::Result<Selection> {
    check_name(name)?;
    if !dir.is_dir() {
        return Err(io::Error::other(format!(
            "Cannot save in {}",
            dir.display()
        )));
    }
    let path = dir.join(name);
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => return Ok(Selection::Navigate(path)),
        Ok(meta) if !meta.is_file() => {
            return Err(io::Error::other(
                "Choose a regular file. Links cannot be replaced here",
            ));
        }
        Ok(meta) => {
            let current = Overwrite::new(path.clone(), &meta);
            if Some(&current) != confirmed {
                return Ok(Selection::Overwrite(current));
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(Selection::Ready(vec![path]))
}

pub fn save_files(dir: &Path, names: &[OsString]) -> io::Result<Selection> {
    if names.is_empty() || !dir.is_dir() {
        return Err(io::Error::other("Choose a folder for the files"));
    }
    let mut reserved = HashSet::new();
    let mut result = Vec::with_capacity(names.len());
    let mut counters = std::collections::HashMap::new();
    for name in names {
        check_name(name)?;
        let index = counters.entry(name).or_insert(0);
        loop {
            if *index >= 10_000 {
                return Err(io::Error::other("Too many files with the same name"));
            }
            let candidate = if *index == 0 {
                name.clone()
            } else {
                keep_both_name(name, false, *index)
            };
            *index += 1;
            // SaveFiles must not write probes to the destination. Avoid
            // case-only collisions within the proposed batch conservatively.
            let key = candidate
                .to_str()
                .map(|s| OsString::from(s.to_lowercase()))
                .unwrap_or_else(|| candidate.to_ascii_lowercase());
            let path = dir.join(candidate);
            if reserved.contains(&key) {
                continue;
            }
            match path.symlink_metadata() {
                Ok(_) => continue,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    reserved.insert(key);
                    result.push(path);
                    break;
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(Selection::Ready(result))
}

#[derive(Debug)]
struct OpenError(PathBuf, io::Error);
impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cannot open {}. {}", self.0.display(), self.1)
    }
}
impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.1)
    }
}

pub fn open(paths: Vec<PathBuf>, directory: bool) -> io::Result<Selection> {
    if paths.is_empty() {
        return Err(io::Error::other("Choose an item first"));
    }
    for path in &paths {
        let meta = path
            .metadata()
            .map_err(|e| io::Error::new(e.kind(), OpenError(path.clone(), e)))?;
        if !directory && paths.len() == 1 && meta.is_dir() {
            return Ok(Selection::Navigate(path.clone()));
        }
        if !(if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        }) {
            return Err(io::Error::other(if directory {
                "Choose folders only"
            } else {
                "Choose regular files only"
            }));
        }
    }
    Ok(Selection::Ready(paths))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn save_preserves_order_avoids_collisions_and_never_touches_files() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("a.pdf"), "original").unwrap();
        assert_eq!(
            save_files(d, &["a.pdf".into(), "a.pdf".into(), "b".into()]).unwrap(),
            Selection::Ready(vec![d.join("a (1).pdf"), d.join("a (2).pdf"), d.join("b")])
        );
        let Selection::Overwrite(approved) = save(d, "a.pdf".as_ref(), None).unwrap() else {
            panic!("missing overwrite prompt")
        };
        assert_eq!(approved.path, d.join("a.pdf"));
        assert_eq!(
            save(d, "a.pdf".as_ref(), Some(&approved)).unwrap(),
            Selection::Ready(vec![d.join("a.pdf")])
        );
        assert_eq!(
            save_files(d, &["Report.pdf".into(), "report.pdf".into()]).unwrap(),
            Selection::Ready(vec![d.join("Report.pdf"), d.join("report (1).pdf")])
        );
        let err = open(vec![d.join("missing")], false).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert!(err.to_string().contains("missing"));
        assert_eq!(
            std::fs::read_to_string(d.join("a.pdf")).unwrap(),
            "original"
        );
        assert_eq!(d.read_dir().unwrap().count(), 1);
        for bad in ["", "..", ".", "name/", "name/.", "/outside", "../outside"] {
            assert!(save_files(d, &[bad.into()]).is_err());
            assert!(save(d, bad.as_ref(), None).is_err());
        }
    }
}
