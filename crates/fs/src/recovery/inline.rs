use super::guarded::Holding;
use super::{EntryEdit, Stamp, fd_path, rename_noreplace};
use crate::FsError;
use rustix::fs::{Mode, OFlags, open};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

fn pin(path: &Path) -> io::Result<File> {
    Ok(File::from(open(
        path,
        OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?))
}

impl EntryEdit {
    fn verified(file: &File, path: PathBuf, previous: Option<PathBuf>) -> Option<Self> {
        let meta = file.metadata().ok()?;
        if previous.is_none() && !(meta.is_dir() || (meta.is_file() && meta.len() == 0)) {
            return None;
        }
        let stamp = Stamp::from(&meta);
        stamp.check(&path).ok()?;
        Some(Self {
            path,
            stamp,
            previous,
        })
    }

    pub fn create_file(dir: &Path) -> Result<(String, Option<Self>), FsError> {
        let (name, file) = crate::create_file::create_open(dir)?;
        let edit = Self::verified(&file, dir.join(&name), None);
        Ok((name, edit))
    }

    pub fn create_folder(dir: &Path) -> Result<(String, Option<Self>), FsError> {
        // mkdir has no return handle. Pin a new directory before exposing its
        // final name. Filesystems without no-replace rename can still use mkdir.
        let parent = File::from(
            open(
                dir,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)?,
        );
        let root = fd_path(&parent);
        let direct = || crate::create_folder(&root).map(|name| (name, None));
        let Ok(stage) = Holding::new(&parent) else {
            return direct();
        };
        let folder = stage.slot();
        if fs::create_dir(&folder).is_err() {
            drop(stage);
            return direct();
        }
        let created = pin(&folder).map_err(FsError::from).and_then(|file| {
            crate::ops::create_folder_with(&root, |path| rename_noreplace(&folder, path))
                .map(|name| (file, name))
        });
        let (file, name) = match created {
            Ok(pair) => pair,
            Err(error) => {
                fs::remove_dir(&folder)?;
                drop(stage);
                return match error {
                    FsError::Io(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
                        ) =>
                    {
                        direct()
                    }
                    other => Err(other),
                };
            }
        };
        let edit = Self::verified(&file, dir.join(&name), None);
        Ok((name, edit))
    }

    pub fn rename(
        dir: &Path,
        old_name: &OsStr,
        new_name: &str,
    ) -> Result<(PathBuf, Option<Self>), FsError> {
        if Path::new(old_name).file_name() != Some(old_name) {
            return Err(FsError::InvalidName(
                "source must be a name inside the folder",
            ));
        }
        let source = dir.join(old_name);
        let pinned = pin(&source)?;
        let target = crate::rename(dir, old_name, new_name)?;
        let edit = (source != target)
            .then(|| Self::verified(&pinned, target.clone(), Some(source)))
            .flatten();
        Ok((target, edit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_undo_never_claims_an_unrelated_arrival() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for create in [EntryEdit::create_file, EntryEdit::create_folder] {
            let (name, created) = create(root).unwrap();
            let original = root.join(&name);
            let pinned = pin(&original).unwrap();
            assert!(created.is_some());
            let (path, renamed) = EntryEdit::rename(root, name.as_ref(), "after").unwrap();
            assert!(renamed.is_some());
            fs::rename(&path, root.join(format!("moved-{name}"))).unwrap();
            fs::write(&path, b"").unwrap();
            assert!(EntryEdit::verified(&pinned, path.clone(), None).is_none());
            assert!(EntryEdit::verified(&pinned, path.clone(), Some(original)).is_none());
            let mut undo = super::super::Undo::inline(renamed.unwrap());
            assert!(undo.execute(&Default::default()).is_err());
            assert!(path.exists());
            fs::remove_file(path).unwrap();
        }
    }
}
