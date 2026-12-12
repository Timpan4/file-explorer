use std::io;
use std::path::Path;

#[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "redox"))]
pub(crate) fn rename_noreplace(source: &Path, dest: &Path) -> io::Result<()> {
    rename_to(source, rustix::fs::CWD, dest.as_os_str())
}

#[cfg(any(target_os = "linux", target_vendor = "apple", target_os = "redox"))]
fn rename_to(
    source: &Path,
    directory: impl std::os::fd::AsFd,
    name: &std::ffi::OsStr,
) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, source, directory, name, RenameFlags::NOREPLACE).map_err(Into::into)
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple", target_os = "redox")))]
pub(crate) fn rename_noreplace(_source: &Path, _dest: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic no-replace rename is unavailable on this platform",
    ))
}

#[cfg(target_os = "linux")]
pub(crate) use linux::fd_path;

#[cfg(target_os = "linux")]
pub(super) mod linux {
    use super::*;
    use crate::transfer::check_cancel;
    use crate::{CancelFlag, FsError};
    use file_explorer_core::{ConflictChoice, keep_both_name};
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::ffi::{OsStr, OsString};
    use std::fs::{self, File, Metadata};
    use std::hash::{BuildHasher, RandomState};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::path::PathBuf;

    pub(crate) fn identity(metadata: &Metadata) -> (u64, u64) {
        (metadata.dev(), metadata.ino())
    }

    pub(crate) struct Destination {
        pub(crate) path: PathBuf,
        pub(crate) dir: File,
    }

    impl Destination {
        pub(crate) fn open(path: &Path, approved: Option<&File>) -> io::Result<Self> {
            let path = path.canonicalize()?;
            let dir = if let Some(approved) = approved {
                if identity(&path.metadata()?) != identity(&approved.metadata()?) {
                    return Err(io::Error::other("a folder changed during transfer"));
                }
                approved.try_clone()?
            } else {
                open_dir(&path)?
            };
            Ok(Self { path, dir })
        }

        pub(crate) fn reject_ancestor(&self, source: &Metadata) -> io::Result<()> {
            if identity(&self.dir.metadata()?) == identity(source) {
                return Err(into_descendant());
            }
            for ancestor in self.path.ancestors().skip(1) {
                if identity(&ancestor.metadata()?) == identity(source) {
                    return Err(into_descendant());
                }
            }
            Ok(())
        }

        pub(crate) fn sync(&self) -> io::Result<()> {
            sync_dir(&self.dir)
        }
    }

    pub(crate) fn into_descendant() -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot transfer a folder into itself or one of its descendants",
        )
    }

    pub(crate) struct Target<'a> {
        directory: &'a Destination,
        original: &'a OsStr,
        name: OsString,
        is_directory: bool,
        sibling_index: Option<usize>,
    }

    impl<'a> Target<'a> {
        pub(crate) fn new(directory: &'a Destination, name: &'a OsStr, is_directory: bool) -> Self {
            Self {
                directory,
                original: name,
                name: name.to_owned(),
                is_directory,
                sibling_index: None,
            }
        }

        pub(crate) fn path(&self) -> PathBuf {
            self.directory.path.join(&self.name)
        }

        pub(crate) fn exists(&self) -> io::Result<bool> {
            match fs::symlink_metadata(fd_path(&self.directory.dir).join(&self.name)) {
                Ok(_) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error),
            }
        }

        pub(crate) fn resolve_collision(
            &mut self,
            cancel: &CancelFlag,
            prompt: &mut impl FnMut(&Path) -> ConflictChoice,
        ) -> Result<bool, FsError> {
            check_cancel(cancel)?;
            if self.sibling_index.is_none() {
                let choice = prompt(&self.path());
                check_cancel(cancel)?;
                match choice {
                    ConflictChoice::Skip => return Ok(false),
                    ConflictChoice::KeepBoth => {}
                    ConflictChoice::Replace | ConflictChoice::Merge => {
                        return Err(io::Error::other("destination changed during transfer").into());
                    }
                }
            }
            let index = match self.sibling_index {
                None => 2,
                Some(index) => index
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("no Keep Both name is available"))?,
            };
            self.name = keep_both_name(self.original, self.is_directory, index);
            self.sibling_index = Some(index);
            Ok(true)
        }

        /// Prompt before staging a user entry. Only the no-replace rename
        /// decides whether the final name is free.
        pub(crate) fn claim(
            &mut self,
            source: &Path,
            cancel: &CancelFlag,
            prompt: &mut impl FnMut(&Path) -> ConflictChoice,
            mut moving: Option<&mut crate::recovery::Stamp>,
        ) -> Result<Option<PathBuf>, FsError> {
            loop {
                check_cancel(cancel)?;
                let result = if let Some(expected) = moving.as_deref_mut() {
                    if self.exists()? {
                        if !self.resolve_collision(cancel, prompt)? {
                            return Ok(None);
                        }
                        continue;
                    }
                    expected.check(source).map_err(|_| {
                        io::Error::other("source changed while waiting; it was not moved")
                    })?;
                    crate::recovery::guarded::take_retryable(source, expected, |slot| {
                        check_cancel(cancel)?;
                        rename_to(slot, &self.directory.dir, &self.name)?;
                        Ok(())
                    })
                } else {
                    rename_to(source, &self.directory.dir, &self.name).map_err(FsError::from)
                };
                match result {
                    Ok(()) => return Ok(Some(self.path())),
                    Err(FsError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists => {
                        if !self.resolve_collision(cancel, prompt)? {
                            return Ok(None);
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    pub(crate) struct Staging<'a> {
        directory: &'a Destination,
        name: OsString,
        dir: File,
    }

    impl<'a> Staging<'a> {
        pub(crate) fn new(
            directory: &'a Destination,
            cancel: &CancelFlag,
        ) -> Result<Self, FsError> {
            let parent = fd_path(&directory.dir);
            loop {
                check_cancel(cancel)?;
                let nonce = RandomState::new().hash_one(());
                let name = OsString::from(format!(".file-explorer-stage-{nonce:x}"));
                let path = parent.join(&name);
                match fs::DirBuilder::new().mode(0o700).create(&path) {
                    Ok(()) => {
                        let dir = open_dir(&path)?;
                        let staging = Self {
                            directory,
                            name,
                            dir,
                        };
                        fs::set_permissions(
                            fd_path(&staging.dir),
                            fs::Permissions::from_mode(0o700),
                        )?;
                        if staging.dir.metadata()?.mode() & 0o7777 != 0o700 {
                            return Err(io::Error::other(
                                "could not make the staging folder private",
                            )
                            .into());
                        }
                        return Ok(staging);
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error.into()),
                }
            }
        }

        pub(crate) fn item(&self) -> PathBuf {
            fd_path(&self.dir).join("item")
        }

        pub(crate) fn sync(&self) -> io::Result<()> {
            sync_dir(&self.dir)
        }
    }

    impl Drop for Staging<'_> {
        fn drop(&mut self) {
            let item = self.item();
            if let Ok(metadata) = item.symlink_metadata() {
                if metadata.is_dir() {
                    if fs::remove_dir_all(&item).is_err() {
                        make_tree_removable(&item, metadata);
                        let _ = fs::remove_dir_all(item);
                    }
                } else {
                    let _ = fs::remove_file(item);
                }
            }
            let path = fd_path(&self.directory.dir).join(&self.name);
            if let Ok(staging) = self.dir.metadata()
                && let Ok(current) = path.symlink_metadata()
                && identity(&staging) == identity(&current)
            {
                let _ = fs::remove_dir(path);
            }
        }
    }

    fn make_tree_removable(path: &Path, metadata: Metadata) {
        let mode = metadata.mode();
        if mode & 0o700 != 0o700 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
        }
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                if let Ok(metadata) = entry.metadata()
                    && metadata.is_dir()
                {
                    make_tree_removable(&entry.path(), metadata);
                }
            }
        }
    }

    pub(crate) fn fd_path(dir: &File) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
    }

    fn sync_dir(dir: &File) -> io::Result<()> {
        let fd = openat(
            dir,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        File::from(fd).sync_all()
    }

    fn open_dir(path: &Path) -> io::Result<File> {
        open(
            path,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(Into::into)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use crate::transfer::tests::{assert_only_entries, request};
    use crate::{CancelFlag, execute_transfer};
    use file_explorer_core::{ConflictChoice, ItemOutcome, TransferKind};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn copy_handles_names_claimed_after_staging_begins() {
        for choice in [ConflictChoice::Skip, ConflictChoice::KeepBoth] {
            let from = tempfile::tempdir().unwrap();
            let to = tempfile::tempdir().unwrap();
            let source = from.path().join("file.txt");
            let dest = to.path().canonicalize().unwrap();
            fs::write(&source, "source").unwrap();
            let mut inserted = false;
            let mut prompts = 0;
            let reports = execute_transfer(
                &request(TransferKind::Copy, vec![source.clone()], Some(&dest)),
                &CancelFlag::default(),
                |progress| {
                    if progress.bytes_copied > 0 && !inserted {
                        let stages: Vec<_> = fs::read_dir(&dest)
                            .unwrap()
                            .collect::<Result<_, _>>()
                            .unwrap();
                        assert_eq!(stages.len(), 1);
                        assert!(
                            stages[0]
                                .file_name()
                                .to_string_lossy()
                                .starts_with(".file-explorer-stage-")
                        );
                        assert_eq!(
                            stages[0].metadata().unwrap().permissions().mode() & 0o777,
                            0o700
                        );
                        fs::write(dest.join("file.txt"), "another writer").unwrap();
                        inserted = true;
                    }
                },
                |actual_source, actual_dest| {
                    prompts += 1;
                    assert_eq!(actual_source, source);
                    assert_eq!(actual_dest, dest.join("file.txt"));
                    fs::write(dest.join("file (2).txt"), "another sibling").unwrap();
                    choice
                },
            );
            assert_eq!(prompts, 1);
            assert_eq!(
                fs::read_to_string(dest.join("file.txt")).unwrap(),
                "another writer"
            );
            assert_eq!(
                fs::read_to_string(dest.join("file (2).txt")).unwrap(),
                "another sibling"
            );
            match choice {
                ConflictChoice::Merge | ConflictChoice::Replace => {
                    unreachable!("only Skip and Keep Both in this test")
                }
                ConflictChoice::Skip => {
                    assert_eq!(reports[0].outcome, ItemOutcome::Skipped);
                    assert_only_entries(&dest, &["file (2).txt", "file.txt"]);
                }
                ConflictChoice::KeepBoth => {
                    let published = dest.join("file (3).txt");
                    assert_eq!(fs::read_to_string(&published).unwrap(), "source");
                    assert_eq!(
                        reports[0].outcome,
                        ItemOutcome::Completed {
                            dest: Some(published)
                        }
                    );
                    assert_only_entries(&dest, &["file (2).txt", "file (3).txt", "file.txt"]);
                }
            }
        }
    }
}
