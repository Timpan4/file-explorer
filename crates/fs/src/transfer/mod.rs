//! Blocking execution for one queued file operation. The caller owns scheduling.

pub(crate) mod publish;
mod trash;

use crate::{CancelFlag, FsError};
use file_explorer_core::{
    ConflictChoice, ConflictPolicy, ConflictResolution, ItemOutcome, ItemReport, TransferKind,
    TransferProgress, TransferRequest,
};
use std::io;
use std::path::Path;
use std::sync::atomic::Ordering;

/// Runs items in request order and returns one report per source. After cancellation
/// the remaining items receive Cancelled reports without touching their paths.
///
/// The conflict callback runs on the worker. If it waits for UI input, the caller
/// must wake it on cancellation. Duplicate resolves conflicts without calling it.
pub fn execute_transfer<R: Into<ConflictResolution>>(
    request: &TransferRequest,
    cancel: &CancelFlag,
    mut on_progress: impl FnMut(&TransferProgress),
    mut on_conflict: impl FnMut(&Path, &Path) -> R,
) -> Vec<ItemReport> {
    let mut reports = Vec::with_capacity(request.sources.len());
    let mut policy = ConflictPolicy::new(request.kind);
    let mut progress = TransferProgress {
        job_id: request.id,
        kind: request.kind,
        current_item: None,
        completed_items: 0,
        total_items: request.sources.len(),
        bytes_copied: 0,
    };
    for source in &request.sources {
        let result = if check_cancel(cancel).is_err() {
            Err(FsError::Cancelled)
        } else {
            progress.current_item = Some(source.clone());
            on_progress(&progress);
            let mut conflict = |dest: &Path| policy.choose(|| on_conflict(source, dest).into());
            let mut copied = |bytes| {
                progress.bytes_copied = progress.bytes_copied.saturating_add(bytes);
                on_progress(&progress);
            };
            check_cancel(cancel).and_then(|()| match request.kind {
                TransferKind::Trash => trash::trash_item(source),
                _ => transfer_item(
                    request.kind,
                    source,
                    request.destination.as_deref(),
                    cancel,
                    &mut copied,
                    &mut conflict,
                ),
            })
        };
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(FsError::Cancelled) => ItemOutcome::Cancelled,
            Err(error) => {
                let action = match request.kind {
                    TransferKind::Copy => "copy",
                    TransferKind::Move => "move",
                    TransferKind::Duplicate => "duplicate",
                    TransferKind::Trash => "trash",
                };
                ItemOutcome::Failed {
                    message: format!("Could not {action} {}: {error}", source.display()),
                }
            }
        };
        reports.push(ItemReport {
            source: source.clone(),
            outcome,
        });
        progress.completed_items += 1;
    }
    progress.current_item = None;
    on_progress(&progress);
    reports
}

fn check_cancel(cancel: &CancelFlag) -> Result<(), FsError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FsError::Cancelled);
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn transfer_item(
    _kind: TransferKind,
    _source: &Path,
    _destination: Option<&Path>,
    _cancel: &CancelFlag,
    _copied: &mut impl FnMut(u64),
    _conflict: &mut impl FnMut(&Path) -> ConflictChoice,
) -> Result<ItemOutcome, FsError> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic file transfers are unavailable on this platform",
    )
    .into())
}

#[cfg(target_os = "linux")]
use linux::transfer_item;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::transfer::publish::linux::{
        Destination, Staging, Target, fd_path, identity, into_descendant,
    };
    use rustix::fs::{
        AtFlags, Dir, Mode, OFlags, Timespec, Timestamps, UTIME_OMIT, openat, readlinkat, utimensat,
    };
    use std::fs::{self, File, FileTimes, Metadata};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
    use std::path::PathBuf;

    pub(super) fn transfer_item(
        kind: TransferKind,
        source: &Path,
        destination: Option<&Path>,
        cancel: &CancelFlag,
        copied: &mut impl FnMut(u64),
        conflict: &mut impl FnMut(&Path) -> ConflictChoice,
    ) -> Result<ItemOutcome, FsError> {
        let name = source
            .file_name()
            .ok_or(FsError::InvalidName("source must name a file or folder"))?;
        let parent = source
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let source_path = parent.join(name);
        let source_folder = Destination::open(parent).map_err(|error| at_path(parent, error))?;
        let anchored = fd_path(&source_folder.dir).join(name);
        // Held until the item is done, so the selected inode cannot be freed and
        // reused by a replacement while a conflict prompt waits.
        let pinned = File::from(
            openat(
                &source_folder.dir,
                name,
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)?,
        );
        let metadata = pinned.metadata()?;
        let folder = if kind == TransferKind::Duplicate {
            parent
        } else {
            destination.ok_or(FsError::InvalidName("destination folder is required"))?
        };
        let destination = Destination::open(folder).map_err(|error| at_path(folder, error))?;
        let destination_identity = identity(&destination.dir.metadata()?);
        if kind == TransferKind::Move
            && identity(&source_folder.dir.metadata()?) == destination_identity
        {
            return Ok(ItemOutcome::Skipped);
        }
        if metadata.is_dir() {
            destination.reject_ancestor(&metadata)?;
        }

        let mut target = Target::new(&destination, name, metadata.is_dir());
        let cross_device = kind == TransferKind::Move;
        if cross_device {
            // A prompt can wait while another process replaces `name`; `pinned`
            // keeps the replacement from taking the selected identity. The check
            // narrows that window; no syscall closes it between the check and the
            // rename.
            let selected = identity(&metadata);
            let still_source = || match anchored.symlink_metadata() {
                Ok(current) if identity(&current) == selected => Ok(()),
                Ok(_) => Err(io::Error::other(
                    "source changed while waiting; it was not moved",
                )),
                Err(error) => Err(error),
            };
            match target.claim(&anchored, cancel, conflict, still_source) {
                Err(FsError::Io(error)) if error.kind() == io::ErrorKind::CrossesDevices => {}
                result => {
                    return result
                        .map(published)
                        .map_err(|error| at_target(&target, error));
                }
            }
        }
        // The preliminary lookup avoids copying an item the user intends to skip.
        // Only claim() decides whether the final name is free.
        if (kind == TransferKind::Duplicate || target.exists()?)
            && !target.resolve_collision(cancel, conflict)?
        {
            return Ok(ItemOutcome::Skipped);
        }
        let staging =
            Staging::new(&destination, cancel).map_err(|error| at_target(&target, error))?;
        let staged = staging.item();
        let mut copy = CopyTree {
            cancel,
            copied,
            destination_identity,
            verify: cross_device,
            source_stamps: Vec::new(),
        };
        copy.entry(&source_folder.dir, &source_path, &staged, &metadata)?;
        if cross_device {
            copy.revalidate()?;
            staging.sync().map_err(|error| at_target(&target, error))?;
        }
        let Some(dest) = target
            .claim(&staged, cancel, conflict, || Ok(()))
            .map_err(|error| at_target(&target, error))?
        else {
            return Ok(ItemOutcome::Skipped);
        };
        if cross_device {
            let retire = || -> Result<(), FsError> {
                check_cancel(cancel)?;
                destination.sync().map_err(|error| at_path(&dest, error))?;
                copy.revalidate()?;
                trash::retire(&source_path, cancel)
            };
            if let Err(error) = retire() {
                return Ok(ItemOutcome::CopiedSourceRetained {
                    source: source.to_path_buf(),
                    dest,
                    reason: error.to_string(),
                });
            }
        }
        Ok(ItemOutcome::Completed { dest: Some(dest) })
    }

    fn published(dest: Option<PathBuf>) -> ItemOutcome {
        match dest {
            Some(dest) => ItemOutcome::Completed { dest: Some(dest) },
            None => ItemOutcome::Skipped,
        }
    }

    struct CopyTree<'a, F> {
        cancel: &'a CancelFlag,
        copied: &'a mut F,
        destination_identity: (u64, u64),
        verify: bool,
        source_stamps: Vec<(PathBuf, Stamp)>,
    }

    impl<F: FnMut(u64)> CopyTree<'_, F> {
        fn entry(
            &mut self,
            parent: &File,
            source: &Path,
            staged: &Path,
            metadata: &Metadata,
        ) -> Result<(), FsError> {
            check_cancel(self.cancel)?;
            let name = source
                .file_name()
                .ok_or(FsError::InvalidName("source must name a file or folder"))?;
            self.copy(parent, name, source, staged, metadata)
                .map_err(|error| at_path(source, error))?;
            if self.verify {
                self.source_stamps
                    .push((source.to_path_buf(), Stamp::new(metadata)));
            }
            Ok(())
        }

        fn copy(
            &mut self,
            parent: &File,
            name: &std::ffi::OsStr,
            source: &Path,
            staged: &Path,
            metadata: &Metadata,
        ) -> Result<(), FsError> {
            if !(metadata.is_symlink() || metadata.is_dir() || metadata.is_file()) {
                return Err(
                    io::Error::new(io::ErrorKind::Unsupported, "unsupported special file").into(),
                );
            }
            // Validate an O_PATH handle before opening file data. A replaced name
            // cannot make the reader follow a symlink or open a device or FIFO.
            let pinned = File::from(
                openat(
                    parent,
                    name,
                    OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(io::Error::from)?,
            );
            if Stamp::new(&pinned.metadata()?) != Stamp::new(metadata) {
                return Err(io::Error::other("source changed before copying").into());
            }
            if metadata.is_symlink() {
                let target = readlinkat(&pinned, "", Vec::new()).map_err(io::Error::from)?;
                let target = Path::new(std::ffi::OsStr::from_bytes(target.to_bytes()));
                symlink(target, staged)?;
                let modified = Timespec {
                    tv_sec: metadata.mtime(),
                    tv_nsec: metadata.mtime_nsec(),
                };
                utimensat(
                    rustix::fs::CWD,
                    staged,
                    &Timestamps {
                        last_access: Timespec {
                            tv_sec: 0,
                            tv_nsec: UTIME_OMIT,
                        },
                        last_modification: modified,
                    },
                    AtFlags::SYMLINK_NOFOLLOW,
                )
                .map_err(io::Error::from)?;
                if self.verify
                    && (!staged.symlink_metadata()?.is_symlink()
                        || fs::read_link(staged)?.as_os_str() != target.as_os_str())
                {
                    return Err(io::Error::other("staged link differs from source").into());
                }
            } else {
                let input = File::open(fd_path(&pinned))?;
                if metadata.is_dir() {
                    self.directory(input, source, staged, metadata)?;
                } else {
                    self.file(input, staged, metadata)?;
                }
            }
            Ok(())
        }

        fn directory(
            &mut self,
            input: File,
            source: &Path,
            staged: &Path,
            metadata: &Metadata,
        ) -> Result<(), FsError> {
            // A bind mount of a descendant can hide the source from the destination's
            // ancestor walk. The source walk still sees the destination inode.
            if identity(metadata) == self.destination_identity {
                return Err(into_descendant().into());
            }
            fs::DirBuilder::new().mode(0o700).create(staged)?;
            fs::set_permissions(staged, fs::Permissions::from_mode(0o700))?;
            let input_path = fd_path(&input);
            for entry in Dir::read_from(&input).map_err(io::Error::from)? {
                check_cancel(self.cancel)?;
                let entry = entry.map_err(io::Error::from)?;
                let name = entry.file_name().to_bytes();
                if name == b"." || name == b".." {
                    continue;
                }
                let name = std::ffi::OsStr::from_bytes(name);
                let path = source.join(name);
                let metadata = input_path
                    .join(name)
                    .symlink_metadata()
                    .map_err(|error| at_path(&path, error))?;
                self.entry(&input, &path, &staged.join(name), &metadata)?;
            }
            let output = File::open(staged)?;
            if self.verify && !output.metadata()?.is_dir() {
                return Err(io::Error::other("staged folder differs from source").into());
            }
            self.finish(&output, metadata)
        }

        fn file(&mut self, input: File, staged: &Path, metadata: &Metadata) -> Result<(), FsError> {
            let mut input = BufReader::new(input);
            let mut output = File::create_new(staged)?;
            loop {
                check_cancel(self.cancel)?;
                let bytes = match input.fill_buf() {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    result => result?,
                };
                if bytes.is_empty() {
                    break;
                }
                output.write_all(bytes)?;
                let len = bytes.len();
                input.consume(len);
                (self.copied)(len as u64);
            }
            if self.verify {
                let staged = output.metadata()?;
                if !staged.is_file() || staged.len() != metadata.len() {
                    return Err(io::Error::other("staged file differs from source").into());
                }
            }
            self.finish(&output, metadata)
        }

        fn finish(&self, output: &File, metadata: &Metadata) -> Result<(), FsError> {
            check_cancel(self.cancel)?;
            output.set_permissions(metadata.permissions())?;
            output.set_times(FileTimes::new().set_modified(metadata.modified()?))?;
            if self.verify {
                output.sync_all()?;
            }
            Ok(())
        }

        fn revalidate(&self) -> Result<(), FsError> {
            for (source, stamp) in &self.source_stamps {
                check_cancel(self.cancel)?;
                let metadata = source
                    .symlink_metadata()
                    .map_err(|error| at_path(source, error))?;
                if Stamp::new(&metadata) != *stamp {
                    return Err(
                        io::Error::other(format!("Source changed: {}", source.display())).into(),
                    );
                }
            }
            Ok(())
        }
    }

    #[derive(Eq, PartialEq)]
    struct Stamp {
        identity: (u64, u64),
        mode: u32,
        size: u64,
        modified: (i64, i64),
        changed: (i64, i64),
    }

    impl Stamp {
        fn new(metadata: &Metadata) -> Self {
            Self {
                identity: identity(metadata),
                mode: metadata.mode(),
                size: metadata.len(),
                modified: (metadata.mtime(), metadata.mtime_nsec()),
                changed: (metadata.ctime(), metadata.ctime_nsec()),
            }
        }
    }

    fn at_target(target: &Target<'_>, error: impl Into<FsError>) -> FsError {
        at_path(&target.path(), error)
    }

    fn at_path(path: &Path, error: impl Into<FsError>) -> FsError {
        match error.into() {
            FsError::Io(error) => {
                io::Error::new(error.kind(), format!("{}: {error}", path.display())).into()
            }
            other => other,
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::PathBuf;

    pub(super) fn request(
        kind: TransferKind,
        sources: Vec<PathBuf>,
        destination: Option<&Path>,
    ) -> TransferRequest {
        TransferRequest {
            id: 1,
            kind,
            sources,
            destination: destination.map(Path::to_path_buf),
        }
    }

    fn never_conflicts(_source: &Path, dest: &Path) -> ConflictChoice {
        panic!("unexpected conflict at {}", dest.display());
    }

    pub(super) fn assert_only_entries(dir: &Path, names: &[&str]) {
        let mut actual: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        actual.sort();
        assert_eq!(actual, names);
    }

    #[test]
    fn copy_checks_existing_conflicts_and_remembers_skip() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let sources = ["one", "two"].map(|name| {
            let source = from.path().join(name);
            fs::write(&source, "source").unwrap();
            symlink("missing", to.path().join(name)).unwrap();
            source
        });
        let mut prompts = 0;
        let reports = execute_transfer(
            &request(TransferKind::Copy, sources.to_vec(), Some(to.path())),
            &CancelFlag::default(),
            |_| {},
            |source, dest| {
                prompts += 1;
                assert_eq!(source, sources[0]);
                assert_eq!(dest, to.path().canonicalize().unwrap().join("one"));
                ConflictResolution {
                    choice: ConflictChoice::Skip,
                    apply_to_remaining: true,
                }
            },
        );
        assert_eq!(prompts, 1);
        assert_eq!(reports.len(), sources.len());
        for report in reports {
            assert_eq!(report.outcome, ItemOutcome::Skipped);
            assert_eq!(
                fs::read_link(to.path().join(report.source.file_name().unwrap())).unwrap(),
                Path::new("missing")
            );
        }
        assert_only_entries(to.path(), &["one", "two"]);
    }

    #[test]
    fn duplicate_uses_the_source_parent_and_first_available_sibling() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("report.tar.gz");
        fs::write(&source, "archive").unwrap();
        fs::write(root.path().join("report.tar (2).gz"), "untouched").unwrap();
        let reports = execute_transfer(
            &request(TransferKind::Duplicate, vec![source.clone()], None),
            &CancelFlag::default(),
            |_| {},
            never_conflicts,
        );
        let dest = root
            .path()
            .canonicalize()
            .unwrap()
            .join("report.tar (3).gz");
        assert_eq!(
            reports[0].outcome,
            ItemOutcome::Completed {
                dest: Some(dest.clone())
            }
        );
        assert_eq!(fs::read(&source).unwrap(), fs::read(dest).unwrap());
        assert_eq!(
            fs::read(root.path().join("report.tar (2).gz")).unwrap(),
            b"untouched"
        );
    }

    #[test]
    fn copy_directory_preserves_contents_modes_times_and_links() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let source = from.path().join("tree");
        fs::create_dir_all(source.join("child")).unwrap();
        fs::write(source.join("child/file"), "payload").unwrap();
        symlink("child/file", source.join("good-link")).unwrap();
        symlink("missing", source.join("broken-link")).unwrap();
        symlink(".", source.join("self-link")).unwrap();
        for (path, mode) in [("child/file", 0o640), ("child", 0o750), ("", 0o755)] {
            let entry = if path.is_empty() {
                source.clone()
            } else {
                source.join(path)
            };
            fs::set_permissions(&entry, fs::Permissions::from_mode(mode)).unwrap();
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(123_456);
            fs::File::open(entry)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(time))
                .unwrap();
        }
        let reports = execute_transfer(
            &request(TransferKind::Copy, vec![source.clone()], Some(to.path())),
            &CancelFlag::default(),
            |_| {},
            never_conflicts,
        );
        let dest = to.path().canonicalize().unwrap().join("tree");
        assert_eq!(
            reports[0].outcome,
            ItemOutcome::Completed {
                dest: Some(dest.clone())
            }
        );
        assert_eq!(fs::read(dest.join("child/file")).unwrap(), b"payload");
        for path in [
            "",
            "child",
            "child/file",
            "good-link",
            "broken-link",
            "self-link",
        ] {
            let before = source.join(path).symlink_metadata().unwrap();
            let after = dest.join(path).symlink_metadata().unwrap();
            assert_eq!(before.mode(), after.mode(), "{path}");
            assert_eq!(
                before.modified().unwrap(),
                after.modified().unwrap(),
                "{path}"
            );
            if before.is_symlink() {
                assert!(after.is_symlink());
                assert_eq!(
                    fs::read_link(source.join(path)).unwrap(),
                    fs::read_link(dest.join(path)).unwrap()
                );
            }
        }
        assert_only_entries(to.path(), &["tree"]);
    }

    #[test]
    fn copy_and_move_reject_self_and_descendants_including_symlink_aliases() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("tree");
        let child = source.join("child");
        let alias = root.path().join("alias");
        fs::create_dir_all(&child).unwrap();
        symlink(&child, &alias).unwrap();
        for kind in [TransferKind::Copy, TransferKind::Move] {
            for dest in [&source, &child, &alias] {
                let reports = execute_transfer(
                    &request(kind, vec![source.clone()], Some(dest)),
                    &CancelFlag::default(),
                    |_| {},
                    never_conflicts,
                );
                assert!(
                    matches!(&reports[0].outcome, ItemOutcome::Failed { message } if message.contains("descendants"))
                );
                assert_only_entries(&source, &["child"]);
                assert_only_entries(&child, &[]);
            }
        }
    }

    #[test]
    fn same_folder_move_is_skipped_and_other_same_mount_move_keeps_the_inode() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("file");
        let alias = root.path().join("alias");
        fs::write(&source, "source").unwrap();
        symlink(root.path(), &alias).unwrap();
        let before = source.metadata().unwrap();
        let cancel = CancelFlag::default();
        let reports = execute_transfer(
            &request(TransferKind::Move, vec![source.clone()], Some(&alias)),
            &cancel,
            |_| {},
            never_conflicts,
        );
        assert_eq!(reports[0].outcome, ItemOutcome::Skipped);
        assert_eq!(source.metadata().unwrap().ctime_nsec(), before.ctime_nsec());

        let target_folder = root.path().join("destination");
        fs::create_dir(&target_folder).unwrap();
        let reports = execute_transfer(
            &request(
                TransferKind::Move,
                vec![source.clone()],
                Some(&target_folder),
            ),
            &cancel,
            |progress| assert_eq!(progress.bytes_copied, 0),
            never_conflicts,
        );
        let dest = target_folder.canonicalize().unwrap().join("file");
        assert_eq!(
            reports[0].outcome,
            ItemOutcome::Completed {
                dest: Some(dest.clone())
            }
        );
        assert_eq!(dest.metadata().unwrap().ino(), before.ino());
        assert!(!source.exists());
    }

    #[test]
    fn same_mount_move_refuses_a_source_replaced_during_the_prompt() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let source = from.path().join("a");
        fs::write(&source, "original").unwrap();
        fs::write(to.path().join("a"), "existing").unwrap();
        let reports = execute_transfer(
            &request(TransferKind::Move, vec![source.clone()], Some(to.path())),
            &CancelFlag::default(),
            |_| {},
            |_, _| {
                // Create first, then swap in, so the new file cannot reuse the inode.
                let replacement = from.path().join("a.new");
                fs::write(&replacement, "replacement").unwrap();
                fs::rename(&replacement, &source).unwrap();
                ConflictChoice::KeepBoth
            },
        );
        assert!(
            matches!(&reports[0].outcome, ItemOutcome::Failed { message } if message.contains("source changed")),
            "{:?}",
            reports[0].outcome
        );
        assert_eq!(fs::read(&source).unwrap(), b"replacement");
        assert_only_entries(to.path(), &["a"]);
    }

    #[test]
    fn cancellation_cleans_only_current_stage_and_preserves_completed_items() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let sources = ["first", "second", "third"].map(|name| {
            let source = from.path().join(name);
            fs::File::create(&source)
                .unwrap()
                .set_len(64 * 1024)
                .unwrap();
            source
        });
        fs::create_dir(to.path().join(".file-explorer-stage-unrelated")).unwrap();
        let cancel = CancelFlag::default();
        let mut final_progress = None;
        let reports = execute_transfer(
            &request(TransferKind::Copy, sources.to_vec(), Some(to.path())),
            &cancel,
            |progress| {
                if progress.current_item.as_ref() == Some(&sources[1])
                    && progress.bytes_copied > 64 * 1024
                {
                    assert!(progress.bytes_copied < 128 * 1024);
                    cancel.store(true, Ordering::Relaxed);
                }
                final_progress = Some(progress.clone());
            },
            never_conflicts,
        );
        let first = to.path().canonicalize().unwrap().join("first");
        assert_eq!(
            reports[0].outcome,
            ItemOutcome::Completed {
                dest: Some(first.clone())
            }
        );
        assert_eq!(first.metadata().unwrap().len(), 64 * 1024);
        assert_eq!(reports[1].outcome, ItemOutcome::Cancelled);
        assert_eq!(reports[2].outcome, ItemOutcome::Cancelled);
        assert_only_entries(to.path(), &[".file-explorer-stage-unrelated", "first"]);
        let final_progress = final_progress.unwrap();
        assert!(final_progress.current_item.is_none());
        assert_eq!(final_progress.completed_items, sources.len());
    }

    #[test]
    fn special_file_fails_without_leaving_partial_directory() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let tree = from.path().join("tree");
        fs::create_dir(&tree).unwrap();
        fs::write(tree.join("regular"), "data").unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            tree.join("pipe"),
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR,
            0,
        )
        .unwrap();
        let reports = execute_transfer(
            &request(TransferKind::Copy, vec![tree], Some(to.path())),
            &CancelFlag::default(),
            |_| {},
            never_conflicts,
        );
        assert!(
            matches!(&reports[0].outcome, ItemOutcome::Failed { message } if message.contains("tree/pipe") && message.contains("special file"))
        );
        assert_only_entries(to.path(), &[]);
    }
}
