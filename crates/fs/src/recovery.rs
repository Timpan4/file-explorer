//! Snapshots of XDG Trash records and in-memory undo for file operations.
mod bin;
pub(crate) mod guarded;
use crate::transfer::publish::{fd_path, rename_noreplace};
use crate::{CancelFlag, FsError};
pub(crate) use bin::Bin;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) id: (u64, u64),
    changed: (i64, i64),
    len: u64,
    modified: (i64, i64),
    mode: u32,
}

impl Stamp {
    pub(crate) fn from(meta: &fs::Metadata) -> Self {
        Self {
            id: (meta.dev(), meta.ino()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            len: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            mode: meta.mode(),
        }
    }

    // The holding rename itself changes ctime. All other fields must match.
    fn same_after_move(self, before: Self) -> bool {
        Self {
            changed: before.changed,
            ..self
        } == before
    }

    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        path.symlink_metadata().map(|m| Self::from(&m))
    }

    pub(crate) fn check(&self, path: &Path) -> io::Result<()> {
        if Self::read(path)? != *self {
            return Err(io::Error::other(format!("{} changed", path.display())));
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct TrashEntry {
    info: PathBuf,
    file: PathBuf,
    original: PathBuf,
    pub deleted: i64,
    info_stamp: Stamp,
    stamp: Stamp,
    tree: Option<Arc<BTreeMap<PathBuf, Stamp>>>,
    original_parent: Option<(u64, u64)>,
}

impl TrashEntry {
    fn from_item(item: trash::TrashItem) -> Option<Self> {
        let info = PathBuf::from(&item.id);
        let name = info.file_stem()?;
        if Path::new(name).file_name()? != name || info.extension()? != "trashinfo" {
            return None;
        }
        let root = info.parent()?.parent()?;
        let file = root.join("files").join(name);
        let original = item.original_path();
        if !original.is_absolute()
            || original.file_name()? != item.name
            || original.starts_with(root)
            || original
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return None;
        }
        let info_stamp = Stamp::read(&info).ok()?;
        let stamp = Stamp::read(&file).ok()?;
        let original_parent = original
            .parent()?
            .metadata()
            .ok()
            .map(|m| Stamp::from(&m).id);
        Some(Self {
            original_parent,
            tree: None,
            info,
            file,
            original,
            deleted: item.time_deleted,
            info_stamp,
            stamp,
        })
    }

    pub fn original(&self) -> &Path {
        &self.original
    }
    pub fn id(&self) -> &Path {
        &self.info
    }

    fn verify(&self) -> io::Result<()> {
        self.info_stamp.check(&self.info)?;
        self.stamp.check(&self.file)
    }

    pub fn restore(&self) -> Result<(), FsError> {
        self.restore_payload()?;
        self.finish_restore()
    }

    fn restore_payload(&self) -> Result<(), FsError> {
        self.verify()?;
        let (parent, target) = guarded::target(&self.original, self.original_parent.is_none())?;
        if self
            .original_parent
            .is_some_and(|id| !parent.metadata().is_ok_and(|m| Stamp::from(&m).id == id))
        {
            return Err(io::Error::other("original folder changed").into());
        }
        if target.symlink_metadata().is_ok() {
            return Err(FsError::AlreadyExists(self.original.display().to_string()));
        }
        let (_files, source) = guarded::target(&self.file, false)?;
        guarded::take(&source, self.stamp, |slot| {
            self.info_stamp.check(&self.info)?;
            rename_noreplace(slot, &target)?;
            Ok(())
        })
    }

    fn finish_restore(&self) -> Result<(), FsError> {
        self.remove_info().map_err(|error| {
            FsError::TrashCleanup(format!(
                "Restored {}. Cannot remove the old Trash record {}. {error}",
                self.original.display(),
                self.info.display()
            ))
        })
    }

    fn remove_info(&self) -> Result<(), FsError> {
        let (_info, path) = guarded::target(&self.info, false)?;
        guarded::take(&path, self.info_stamp, |slot| {
            fs::remove_file(slot)?;
            Ok(())
        })
    }

    /// The caller confirms the displayed snapshot before invoking this.
    pub fn purge(&self) -> Result<(), FsError> {
        self.verify()?;
        let (_files, source) = guarded::target(&self.file, false)?;
        let cancel = CancelFlag::default();
        if source.symlink_metadata()?.is_dir() {
            let tree = self
                .tree
                .as_deref()
                .ok_or_else(|| io::Error::other("cannot verify every item in this folder"))?;
            verify_tree(&source, tree, false, &cancel)?;
        }
        guarded::take(&source, self.stamp, |slot| {
            self.info_stamp.check(&self.info)?;
            if let Some(tree) = self.tree.as_deref() {
                verify_tree(slot, tree, true, &cancel)?;
                let root = fs::File::open(slot)?;
                for (relative, stamp) in tree.iter().rev() {
                    if !relative.as_os_str().is_empty() {
                        guarded::remove_descendant(&root, relative, *stamp)?;
                    }
                }
                fs::remove_dir(slot)?;
            } else {
                fs::remove_file(slot)?;
            }
            Ok(())
        })?;
        self.remove_info()
    }
}

pub fn trash_entries() -> Result<Vec<TrashEntry>, FsError> {
    let mut entries = records()?;
    let mut remaining = MAX_STAMPS;
    for entry in &mut entries {
        if entry.file.symlink_metadata().is_ok_and(|m| m.is_dir())
            && remaining > 0
            && let Ok(tree) = snapshot(&entry.file, remaining, &CancelFlag::default())
        {
            remaining -= tree.len();
            entry.tree = Some(Arc::new(tree));
        }
    }
    Ok(entries)
}

fn records() -> Result<Vec<TrashEntry>, FsError> {
    let items = trash::os_limited::list().map_err(|e| FsError::Trash(e.to_string()))?;
    let mut entries: Vec<_> = items
        .into_iter()
        .filter_map(TrashEntry::from_item)
        .collect();
    entries.sort_by(|a, b| {
        b.deleted
            .cmp(&a.deleted)
            .then_with(|| a.original.cmp(&b.original))
    });
    Ok(entries)
}

/// Evidence retained for a single inline edit. A rename can move the same
/// directory back without inspecting or deleting any of its children.
#[derive(Clone, Debug)]
pub struct EntryEdit {
    path: PathBuf,
    stamp: Stamp,
    previous: Option<PathBuf>,
}

impl EntryEdit {
    pub fn record(path: &Path, previous: Option<PathBuf>) -> Option<Self> {
        let meta = path.symlink_metadata().ok()?;
        if previous.is_none() && !(meta.is_dir() || (meta.is_file() && meta.len() == 0)) {
            return None;
        }
        Some(Self {
            path: path.to_owned(),
            stamp: Stamp::from(&meta),
            previous,
        })
    }
}

#[derive(Debug)]
enum Step {
    Inline(EntryEdit),
    Mode(crate::properties::Permissions, u32),
    Restore {
        original: PathBuf,
        id: (u64, u64),
    },
    Transfer {
        destination: PathBuf,
        source: Option<PathBuf>,
        stamps: BTreeMap<PathBuf, Stamp>,
    },
    Recreate(PathBuf, u32),
}

#[derive(Debug, Default)]
pub struct Undo {
    steps: Vec<Step>,
    entries: usize,
    incomplete: bool,
}

// Bound retained metadata for a job. Refuse an incomplete undo rather than
// trashing a tree that might now include other people's work.
const MAX_STAMPS: usize = 100_000;

fn snapshot(
    root: &Path,
    budget: usize,
    cancel: &CancelFlag,
) -> io::Result<BTreeMap<PathBuf, Stamp>> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let pinned =
        fs::File::from(rustix::fs::open(root, flags, Mode::empty()).map_err(io::Error::from)?);
    snapshot_pinned(&pinned, budget, cancel)
}

fn snapshot_pinned(
    pinned: &fs::File,
    budget: usize,
    cancel: &CancelFlag,
) -> io::Result<BTreeMap<PathBuf, Stamp>> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut pending = vec![PathBuf::new()];
    let mut stamps = BTreeMap::new();
    while let Some(relative) = pending.pop() {
        if cancel.load(Ordering::Relaxed) || stamps.len() >= budget {
            return Err(io::Error::other("cannot verify the entire operation"));
        }
        let entry = if relative.as_os_str().is_empty() {
            pinned.try_clone()?
        } else {
            fs::File::from(openat2(
                pinned,
                &relative,
                flags,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
            )?)
        };
        let stat = entry.metadata()?;
        if stat.is_dir() {
            for child in fs::read_dir(fd_path(&entry))? {
                if cancel.load(Ordering::Relaxed) {
                    return Err(io::Error::other("snapshot cancelled"));
                }
                if pending.len() + stamps.len() + 1 >= budget {
                    return Err(io::Error::other("too many entries for undo"));
                }
                pending.push(relative.join(child?.file_name()));
            }
        }
        stamps.insert(relative, Stamp::from(&stat));
    }
    Ok(stamps)
}

fn verify_tree(
    root: &Path,
    expected: &BTreeMap<PathBuf, Stamp>,
    moved: bool,
    cancel: &CancelFlag,
) -> io::Result<()> {
    let mut current = snapshot(root, expected.len(), cancel)?;
    if moved
        && let (Some(stamp), Some(before)) =
            (current.get_mut(Path::new("")), expected.get(Path::new("")))
    {
        stamp.changed = before.changed;
    }
    if current != *expected {
        return Err(io::Error::other(format!("{} has changed", root.display())));
    }
    Ok(())
}

fn undo_entry(
    path: &Path,
    stamp: Stamp,
    back: Option<&Path>,
    tree: Option<&BTreeMap<PathBuf, Stamp>>,
    cancel: &CancelFlag,
) -> Result<(), FsError> {
    stamp.check(path)?;
    if let Some(tree) = tree {
        verify_tree(path, tree, false, cancel)?;
    }
    let to = back.map(|path| guarded::target(path, false)).transpose()?;
    if let Some((_, target)) = &to
        && target.symlink_metadata().is_ok()
    {
        return Err(FsError::AlreadyExists(
            back.unwrap_or(target).display().to_string(),
        ));
    }
    let bin = if to.is_none() {
        Some(Bin::for_entry(path, stamp)?)
    } else {
        None
    };
    guarded::take(path, stamp, |slot| {
        if let Some(tree) = tree {
            verify_tree(slot, tree, true, cancel)?;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(FsError::Cancelled);
        }
        if let Some((_, target)) = &to {
            rename_noreplace(slot, target)?;
        } else if let Some(bin) = bin {
            bin.store(slot)?;
        }
        Ok(())
    })
}

impl Undo {
    pub fn inline(edit: EntryEdit) -> Self {
        Self {
            steps: vec![Step::Inline(edit)],
            ..Default::default()
        }
    }

    pub fn archive_output(
        output: &crate::archive::Published,
        cancel: &CancelFlag,
    ) -> Result<Self, FsError> {
        let stamps = snapshot_pinned(&output.file, MAX_STAMPS, cancel);
        output.verify()?;
        let mut undo = Self::default();
        if let Ok(stamps) = stamps {
            if stamps.get(Path::new("")) != Some(&output.stamp) {
                return Err(FsError::PublishedElsewhere(output.path().to_owned()));
            }
            undo.entries = stamps.len();
            undo.steps.push(Step::Transfer {
                destination: output.path().to_owned(),
                source: None,
                stamps,
            });
        } else {
            undo.invalidate();
        }
        Ok(undo)
    }

    pub fn permission_change(current: crate::properties::Permissions, previous: u32) -> Self {
        Self {
            steps: vec![Step::Mode(current, previous)],
            ..Default::default()
        }
    }

    pub fn available(&self) -> bool {
        !self.steps.is_empty() && !self.incomplete
    }
    pub fn incomplete(&self) -> bool {
        self.incomplete
    }
    pub(crate) fn invalidate(&mut self) {
        self.incomplete = true;
    }
    pub(crate) fn trashed(&mut self, original: PathBuf, stamp: Stamp) {
        self.steps.push(Step::Restore {
            original,
            id: stamp.id,
        });
    }
    pub(crate) fn removed_dir(&mut self, path: PathBuf, mode: u32) {
        self.steps.push(Step::Recreate(path, mode));
    }
    pub(crate) fn transferred(
        &mut self,
        destination: &Path,
        source: Option<PathBuf>,
        cancel: &CancelFlag,
    ) {
        if self.incomplete {
            return;
        }
        let Ok(stamps) = snapshot(destination, MAX_STAMPS.saturating_sub(self.entries), cancel)
        else {
            self.invalidate();
            return;
        };
        self.entries += stamps.len();
        self.steps.push(Step::Transfer {
            destination: destination.to_owned(),
            source,
            stamps,
        });
    }

    pub fn affected(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for step in &self.steps {
            match step {
                Step::Inline(edit) => paths.push(&edit.path),
                Step::Mode(entry, _) => paths.push(&entry.path),
                Step::Restore { original, .. } | Step::Recreate(original, _) => {
                    paths.push(original)
                }
                Step::Transfer {
                    destination,
                    source,
                    ..
                } => {
                    paths.push(destination);
                    paths.extend(source);
                }
            }
        }
        paths
            .into_iter()
            .filter_map(|p| p.parent().map(Path::to_owned))
            .collect()
    }

    pub fn execute(&mut self, cancel: &CancelFlag) -> Result<(), FsError> {
        if !self.available() {
            return Err(FsError::InvalidName("no complete operation to undo"));
        }
        let trash = if self.steps.iter().any(|s| matches!(s, Step::Restore { .. })) {
            records()?
        } else {
            Vec::new()
        };
        // Never retire the replacement if its previous version has since
        // been removed from Trash. Index once, even for large selections.
        let mut records = std::collections::HashMap::new();
        for entry in &trash {
            let key = (entry.original.as_path(), entry.stamp.id);
            records
                .entry(key)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(entry));
        }
        let restore_entry = |original: &Path, id: (u64, u64)| {
            records
                .get(&(original, id))
                .copied()
                .flatten()
                .ok_or_else(|| {
                    FsError::Trash(format!(
                        "Cannot identify {} in Trash. Open Trash to restore it.",
                        original.display()
                    ))
                })
        };
        for step in &self.steps {
            if cancel.load(Ordering::Relaxed) {
                return Err(FsError::Cancelled);
            }
            if let Step::Restore { original, id } = step {
                restore_entry(original, *id)?.verify()?;
            }
        }
        while let Some(step) = self.steps.last() {
            if cancel.load(Ordering::Relaxed) {
                return Err(FsError::Cancelled);
            }
            match step {
                Step::Inline(edit) => {
                    if edit.previous.is_none()
                        && edit.path.symlink_metadata()?.is_dir()
                        && fs::read_dir(&edit.path)?.next().is_some()
                    {
                        return Err(io::Error::other(format!(
                            "Cannot undo. {} is no longer empty.",
                            edit.path.display()
                        ))
                        .into());
                    }
                    undo_entry(
                        &edit.path,
                        edit.stamp,
                        edit.previous.as_deref(),
                        None,
                        cancel,
                    )?;
                }
                Step::Mode(entry, mode) => entry.set(*mode)?,
                Step::Restore { original, id } => {
                    let entry = restore_entry(original, *id)?;
                    entry.restore_payload()?;
                    // Publication committed. A metadata error must not replay the move.
                    self.steps.pop();
                    entry.finish_restore()?;
                    continue;
                }
                Step::Recreate(path, mode) => {
                    use std::os::unix::fs::DirBuilderExt as _;
                    fs::DirBuilder::new().mode(mode & 0o777).create(path)?;
                }
                Step::Transfer {
                    destination,
                    source,
                    stamps,
                } => {
                    let stamp = *stamps
                        .get(Path::new(""))
                        .ok_or(FsError::InvalidName("missing undo identity"))?;
                    undo_entry(destination, stamp, source.as_deref(), Some(stamps), cancel)?;
                }
            }
            self.steps.pop();
        }
        Ok(())
    }
}
