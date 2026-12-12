//! Validation for the portal picker. Choosing a destination never writes it.
use file_explorer_core::keep_both_name;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Selection {
    Ready(Vec<PathBuf>),
    Overwrite(PathBuf),
    Navigate(PathBuf),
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

pub fn save(dir: &Path, name: &OsStr, confirmed: Option<&Path>) -> io::Result<Selection> {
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
        Ok(_) if Some(path.as_path()) != confirmed => return Ok(Selection::Overwrite(path)),
        Ok(_) => {}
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
            let path = dir.join(candidate);
            if reserved.contains(&path) {
                continue;
            }
            match path.symlink_metadata() {
                Ok(_) => continue,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    reserved.insert(path.clone());
                    result.push(path);
                    break;
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(Selection::Ready(result))
}

pub fn open(paths: Vec<PathBuf>, directory: bool) -> io::Result<Selection> {
    if paths.is_empty() {
        return Err(io::Error::other("Choose an item first"));
    }
    for path in &paths {
        let meta = path
            .metadata()
            .map_err(|e| io::Error::other(format!("Cannot open {}. {e}", path.display())))?;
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
        assert_eq!(
            save(d, "a.pdf".as_ref(), None).unwrap(),
            Selection::Overwrite(d.join("a.pdf"))
        );
        assert_eq!(
            save(d, "a.pdf".as_ref(), Some(&d.join("a.pdf"))).unwrap(),
            Selection::Ready(vec![d.join("a.pdf")])
        );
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
