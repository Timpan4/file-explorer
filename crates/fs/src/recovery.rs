//! Snapshots of XDG Trash records and in-memory undo for file operations.
use crate::transfer::publish::rename_noreplace;
use crate::{CancelFlag, FsError};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) id: (u64, u64),
    changed: (i64, i64),
    len: u64,
}

impl Stamp {
    pub(crate) fn from(meta: &fs::Metadata) -> Self {
        Self {
            id: (meta.dev(), meta.ino()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            len: meta.len(),
        }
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
        Some(Self {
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
        self.verify()?;
        if let Some(parent) = self.original.parent() {
            fs::create_dir_all(parent)?;
        }
        self.verify()?;
        rename_noreplace(&self.file, &self.original)?;
        self.remove_info()
    }

    fn remove_info(&self) -> Result<(), FsError> {
        self.info_stamp.check(&self.info)?;
        fs::remove_file(&self.info)?;
        Ok(())
    }

    /// The caller confirms the displayed snapshot before invoking this.
    pub fn purge(&self) -> Result<(), FsError> {
        self.verify()?;
        if self.file.symlink_metadata()?.is_dir() {
            fs::remove_dir_all(&self.file)?;
        } else {
            fs::remove_file(&self.file)?;
        }
        self.remove_info()
    }
}

pub fn trash_entries() -> Result<Vec<TrashEntry>, FsError> {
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
    let mut pending = vec![root.to_owned()];
    let mut stamps = BTreeMap::new();
    while let Some(path) = pending.pop() {
        if cancel.load(Ordering::Relaxed) || stamps.len() >= budget {
            return Err(io::Error::other("cannot verify the entire operation"));
        }
        let meta = path.symlink_metadata()?;
        stamps.insert(path.clone(), Stamp::from(&meta));
        if meta.is_dir() {
            for entry in fs::read_dir(path)? {
                if pending.len() + stamps.len() >= budget {
                    return Err(io::Error::other("too many entries for undo"));
                }
                pending.push(entry?.path());
            }
        }
    }
    Ok(stamps)
}

impl Undo {
    pub fn inline(edit: EntryEdit) -> Self {
        Self {
            steps: vec![Step::Inline(edit)],
            ..Default::default()
        }
    }

    pub fn archive_output(path: &Path, cancel: &CancelFlag) -> Self {
        let mut undo = Self::default();
        undo.transferred(path, None, cancel);
        undo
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
            trash_entries()?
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
                    edit.stamp.check(&edit.path)?;
                    if let Some(original) = &edit.previous {
                        rename_noreplace(&edit.path, original)?;
                    } else {
                        if edit.path.symlink_metadata()?.is_dir()
                            && fs::read_dir(&edit.path)?.next().is_some()
                        {
                            return Err(io::Error::other(format!(
                                "Cannot undo. {} is no longer empty.",
                                edit.path.display()
                            ))
                            .into());
                        }
                        trash::delete(&edit.path).map_err(|e| FsError::Trash(e.to_string()))?;
                    }
                }
                Step::Mode(entry, mode) => entry.set(*mode)?,
                Step::Restore { original, id } => {
                    restore_entry(original, *id)?.restore().map_err(|e| {
                        FsError::Trash(format!("Cannot restore {}. {e}", original.display()))
                    })?;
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
                    if snapshot(destination, stamps.len(), cancel)? != *stamps {
                        return Err(io::Error::other(format!(
                            "Cannot undo. {} has changed.",
                            destination.display()
                        ))
                        .into());
                    }
                    if let Some(source) = source {
                        rename_noreplace(destination, source).map_err(|e| {
                            io::Error::new(
                                e.kind(),
                                format!(
                                    "Cannot move {} back to {}. {e}",
                                    destination.display(),
                                    source.display()
                                ),
                            )
                        })?;
                    } else {
                        trash::delete(destination).map_err(|e| FsError::Trash(e.to_string()))?;
                    }
                }
            }
            self.steps.pop();
        }
        Ok(())
    }
}
