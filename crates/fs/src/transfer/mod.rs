//! Blocking execution for one queued file operation. The caller owns scheduling.

#[cfg(target_os = "linux")]
mod conflicts;
#[cfg(all(test, target_os = "linux"))]
#[path = "../../tests/support/mod.rs"]
pub(crate) mod fixture;
pub(crate) mod publish;
mod trash;
#[cfg(target_os = "linux")]
use crate::recovery::Undo;
#[cfg(not(target_os = "linux"))]
#[derive(Default)]
pub struct Undo;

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
    on_progress: impl FnMut(&TransferProgress),
    mut on_conflict: impl FnMut(&Path, &Path) -> R,
) -> Vec<ItemReport> {
    execute_inner(request, cancel, false, on_progress, |source, dest, _| {
        on_conflict(source, dest)
    })
    .0
}

/// Run one job and return the evidence needed to undo its completed items.
pub fn execute_recoverable<R: Into<ConflictResolution>>(
    request: &TransferRequest,
    cancel: &CancelFlag,
    on_progress: impl FnMut(&TransferProgress),
    on_conflict: impl FnMut(&Path, &Path, Option<ConflictChoice>) -> R,
) -> (Vec<ItemReport>, Undo) {
    execute_inner(request, cancel, true, on_progress, on_conflict)
}

fn execute_inner<R: Into<ConflictResolution>>(
    request: &TransferRequest,
    cancel: &CancelFlag,
    track: bool,
    mut on_progress: impl FnMut(&TransferProgress),
    mut on_conflict: impl FnMut(&Path, &Path, Option<ConflictChoice>) -> R,
) -> (Vec<ItemReport>, Undo) {
    #[cfg(target_os = "linux")]
    let mut undo = Undo::default();
    #[cfg(not(target_os = "linux"))]
    let undo = {
        let _ = track;
        Undo
    };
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
        #[cfg(target_os = "linux")]
        let mut changed_directories = std::collections::BTreeSet::new();
        #[cfg(not(target_os = "linux"))]
        let changed_directories = Vec::new();
        #[cfg(target_os = "linux")]
        let mut merged_children = false;
        #[cfg(not(target_os = "linux"))]
        let merged_children = false;
        let result = if check_cancel(cancel).is_err() {
            Err(FsError::Cancelled)
        } else if let Err(error) = check_locations(source, request.destination.as_deref()) {
            Err(error)
        } else {
            progress.current_item = Some(source.clone());
            on_progress(&progress);
            let mut conflict = |source: &Path, dest: &Path, extra| {
                policy.choose_for(extra, || on_conflict(source, dest, extra).into())
            };
            let mut copied = |bytes| {
                progress.bytes_copied = progress.bytes_copied.saturating_add(bytes);
                on_progress(&progress);
            };
            #[cfg(target_os = "linux")]
            let result = conflicts::Job {
                track,
                kind: request.kind,
                cancel,
                copied: &mut copied,
                conflict: &mut conflict,
                undo: &mut undo,
                changed: &mut changed_directories,
                merged_children: &mut merged_children,
            }
            .run(source, request.destination.as_deref(), 0);
            #[cfg(not(target_os = "linux"))]
            let result = check_cancel(cancel).and_then(|()| match request.kind {
                TransferKind::Trash => trash::trash_item(source),
                _ => transfer_item(
                    request.kind,
                    source,
                    request.destination.as_deref(),
                    cancel,
                    &mut copied,
                    &mut |dest| conflict(source, dest, None),
                ),
            });
            result
        };
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(FsError::Cancelled) => ItemOutcome::Cancelled,
            Err(FsError::TrashCleanup(message)) => ItemOutcome::Failed { message },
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
        let outcome = if !merged_children || matches!(outcome, ItemOutcome::Completed { .. }) {
            outcome
        } else {
            let reason = match outcome {
                ItemOutcome::Cancelled => "Cancelled".into(),
                ItemOutcome::Failed { message } => message,
                ItemOutcome::CopiedSourceRetained { reason, .. } => reason,
                _ => "Some entries were skipped".into(),
            };
            ItemOutcome::PartialMerge {
                message: format!("Partially merged {}. {reason}", source.display()),
            }
        };
        #[cfg(target_os = "linux")]
        if !track {
            undo = Undo::default();
        }
        reports.push(ItemReport {
            changed_directories: changed_directories.into_iter().collect(),
            source: source.clone(),
            outcome,
        });
        progress.completed_items += 1;
    }
    progress.current_item = None;
    on_progress(&progress);
    (reports, undo)
}

/// A real archive file can be copied, renamed or trashed. Its virtual members
/// cannot be used as filesystem sources, even when supplied by another app.
pub fn check_source(path: &Path) -> Result<(), FsError> {
    if path
        .parent()
        .and_then(crate::archive::containing_archive)
        .is_some()
    {
        return Err(FsError::InvalidName(
            "archive members are read-only. Extract the file first",
        ));
    }
    Ok(())
}

fn check_locations(source: &Path, destination: Option<&Path>) -> Result<(), FsError> {
    check_source(source)?;
    if destination
        .and_then(crate::archive::containing_archive)
        .is_some()
    {
        return Err(FsError::InvalidName(
            "archive folders are read-only. Choose a real folder",
        ));
    }
    Ok(())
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

    use crate::recovery::{OutputProof, ReturnPath, Stamp as Original, Stored};

    pub(super) enum Effect {
        Copied,
        Renamed(ReturnPath),
        Retired(Stored, Original),
        Held(String),
        Retained(String),
    }

    pub(super) struct Published {
        dest: PathBuf,
        proof: OutputProof,
        effect: Effect,
    }

    impl Published {
        pub(super) fn record(self, source: &Path, undo: &mut Undo) -> Result<ItemOutcome, FsError> {
            let Self {
                dest,
                proof,
                effect,
            } = self;
            let back = match effect {
                Effect::Renamed(back) => Some(back),
                Effect::Copied => None,
                Effect::Retired(stored, stamp) => {
                    undo.trashed(stored.entry, stamp);
                    if proof.verify(&dest).is_err() {
                        return Err(FsError::TrashCleanup(format!(
                            "{} is in Trash. {} changed. Undo can restore the source only.",
                            source.display(),
                            dest.display()
                        )));
                    }
                    undo.record_verified(dest.clone(), None, proof);
                    if let Some(message) = stored.warning {
                        return Err(FsError::TrashCleanup(message));
                    }
                    return Ok(ItemOutcome::Completed { dest: Some(dest) });
                }
                Effect::Held(reason) => {
                    return Err(FsError::InHolding(format!(
                        "Copied to {}. {reason}",
                        dest.display()
                    )));
                }
                Effect::Retained(reason) => {
                    undo.published(dest.clone(), None, proof)?;
                    return Ok(ItemOutcome::CopiedSourceRetained {
                        source: source.to_owned(),
                        dest,
                        reason,
                    });
                }
            };
            undo.published(dest.clone(), back, proof)?;
            Ok(ItemOutcome::Completed { dest: Some(dest) })
        }
    }

    pub(super) fn transfer_item(
        kind: TransferKind,
        (source, mut original, track): (&Path, Original, bool),
        destination: Option<&Path>,
        approved: Option<(&File, &File)>,
        cancel: &CancelFlag,
        copied: &mut impl FnMut(u64),
        conflict: &mut impl FnMut(&Path) -> ConflictChoice,
    ) -> Result<Option<Published>, FsError> {
        let name = source
            .file_name()
            .ok_or(FsError::InvalidName("source must name a file or folder"))?;
        let parent = source
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let source_path = parent.join(name);
        let source_folder = Destination::open(parent, approved.map(|(from, _)| from))
            .map_err(|error| at_path(parent, error))?;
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
        let mut metadata = pinned.metadata()?;
        if Original::from(&metadata) != original {
            return Err(io::Error::other("source changed before transfer").into());
        }
        let folder = if kind == TransferKind::Duplicate {
            parent
        } else {
            destination.ok_or(FsError::InvalidName("destination folder is required"))?
        };
        let destination = Destination::open(folder, approved.map(|(_, to)| to))
            .map_err(|error| at_path(folder, error))?;
        let destination_identity = identity(&destination.dir.metadata()?);
        if kind == TransferKind::Move
            && identity(&source_folder.dir.metadata()?) == destination_identity
        {
            return Ok(None);
        }
        if metadata.is_dir() {
            destination.reject_ancestor(&metadata)?;
        }

        let mut target = Target::new(&destination, name, metadata.is_dir());
        let cross_device = kind == TransferKind::Move;
        if cross_device && metadata.dev() == destination_identity.0 {
            let proof = OutputProof::for_transfer(pinned.try_clone()?, cancel, track)?;
            let back = ReturnPath::new(&source_folder.dir, name)?;
            match target.claim(&anchored, cancel, conflict, Some(&mut original)) {
                Err(FsError::Io(error)) if error.kind() == io::ErrorKind::CrossesDevices => {
                    // A rolled-back claim changed only ctime. Validate the
                    // restored entry before falling back to a checked copy.
                    metadata = pinned.metadata()?;
                    original.check(&anchored)?;
                    if Original::from(&metadata) != original {
                        return Err(io::Error::other("source changed after rollback").into());
                    }
                }
                Ok(Some(dest)) => {
                    let proof = proof.published(&dest)?;
                    return Ok(Some(Published {
                        dest,
                        proof,
                        effect: Effect::Renamed(back),
                    }));
                }
                Ok(None) => return Ok(None),
                Err(error) => return Err(at_target(&target, error)),
            }
        }
        // The preliminary lookup avoids copying an item the user intends to skip.
        // Only claim() decides whether the final name is free.
        if (kind == TransferKind::Duplicate || target.exists()?)
            && !target.resolve_collision(cancel, conflict)?
        {
            return Ok(None);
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
        let output = File::from(
            rustix::fs::open(
                &staged,
                OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .map_err(io::Error::from)?,
        );
        let proof = OutputProof::for_transfer(output, cancel, track)?;
        let Some(dest) = target
            .claim(&staged, cancel, conflict, None)
            .map_err(|error| at_target(&target, error))?
        else {
            return Ok(None);
        };
        let proof = proof.published(&dest)?;
        let effect = if cross_device {
            let retire = || -> Result<Stored, FsError> {
                check_cancel(cancel)?;
                destination.sync().map_err(|error| at_path(&dest, error))?;
                copy.revalidate()?;
                proof.verify(&dest)?;
                trash::retire_checked(&anchored, &source_path, original, cancel)
            };
            match retire() {
                Ok(original_path) => Effect::Retired(original_path, original),
                Err(FsError::InHolding(message)) => Effect::Held(message),
                Err(error) => Effect::Retained(error.to_string()),
            }
        } else {
            Effect::Copied
        };
        Ok(Some(Published {
            dest,
            proof,
            effect,
        }))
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
            let mut output = File::create_new(staged)?;
            if share_extents(&input, &output)? {
                (self.copied)(output.metadata()?.len());
            } else {
                self.bytes(input, &mut output)?;
            }
            if self.verify {
                let staged = output.metadata()?;
                if !staged.is_file() || staged.len() != metadata.len() {
                    return Err(io::Error::other("staged file differs from source").into());
                }
            }
            self.finish(&output, metadata)
        }

        fn bytes(&mut self, input: File, output: &mut File) -> Result<(), FsError> {
            let mut input = BufReader::new(input);
            loop {
                check_cancel(self.cancel)?;
                let bytes = match input.fill_buf() {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    result => result?,
                };
                if bytes.is_empty() {
                    return Ok(());
                }
                output.write_all(bytes)?;
                let len = bytes.len();
                input.consume(len);
                (self.copied)(len as u64);
            }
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

    /// Makes `output` a copy-on-write clone of `input` where the filesystem can (Btrfs,
    /// XFS, bcachefs), so a local copy moves no file data. Returns false, with `output`
    /// still empty, when the bytes have to be copied.
    pub(super) fn share_extents(input: &File, output: &File) -> io::Result<bool> {
        if rustix::fs::ioctl_ficlone(output, input).is_ok() {
            return Ok(true);
        }
        // A clone can fail after sharing part of the file.
        output.set_len(0)?;
        Ok(false)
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
mod tests;
