//! Snapshots of XDG Trash records and in-memory undo for file operations.
mod bin;
pub(crate) mod guarded;
mod inline;
mod purge;
mod replacement;
use crate::transfer::publish::{fd_path, rename_noreplace};
use crate::{CancelFlag, FsError};
pub(crate) use bin::{Bin, mount_id};
pub use purge::{purge_entries, trash_entries};
use replacement::Replacement;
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
    links: u64,
}

impl Stamp {
    pub(crate) fn from(meta: &fs::Metadata) -> Self {
        Self {
            id: (meta.dev(), meta.ino()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            len: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            mode: meta.mode(),
            links: meta.nlink(),
        }
    }

    // The holding rename itself changes ctime. All other fields must match.
    pub(crate) fn same_after_move(self, before: Self) -> bool {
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
    purge_blocked: Option<String>,
    original_parent: Option<(u64, u64)>,
}

// A confirmed batch may name the same inode more than once. Only advance
// stamps for aliases that matched the same initial snapshot.
#[derive(Default)]
struct LinkUpdates(std::collections::HashMap<(u64, u64), (Stamp, Stamp)>);

impl LinkUpdates {
    fn current(&self, stamp: Stamp) -> Stamp {
        self.0
            .get(&stamp.id)
            .filter(|(before, _)| *before == stamp)
            .map_or(stamp, |(_, after)| *after)
    }

    fn record(&mut self, before: Stamp, after: Stamp) {
        self.0.entry(before.id).or_insert((before, before)).1 = after;
    }

    fn finish(
        &mut self,
        pin: Option<fs::File>,
        mut expected: Stamp,
        unlinked: bool,
    ) -> io::Result<()> {
        let Some(pin) = pin else { return Ok(()) };
        let now = Stamp::from(&pin.metadata()?);
        let before = expected;
        if unlinked {
            expected.links -= 1;
        }
        if !now.same_after_move(expected) {
            return Err(io::Error::other("a linked file changed in Trash"));
        }
        self.record(before, now);
        Ok(())
    }
}

impl TrashEntry {
    fn with_links(&self, updates: &LinkUpdates) -> Self {
        let mut entry = self.clone();
        entry.stamp = updates.current(self.stamp);
        if !updates.0.is_empty()
            && let Some(tree) = &mut entry.tree
        {
            for stamp in Arc::make_mut(tree).values_mut() {
                *stamp = updates.current(*stamp);
            }
        }
        entry
    }

    fn pin_link(&self) -> io::Result<Option<fs::File>> {
        use rustix::fs::{Mode, OFlags, open};
        if self.stamp.links <= 1 {
            return Ok(None);
        }
        let file = fs::File::from(open(
            &self.file,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let meta = file.metadata()?;
        if Stamp::from(&meta) != self.stamp {
            return Err(io::Error::other("Trash item changed"));
        }
        Ok((!meta.is_dir()).then_some(file))
    }

    fn from_item(item: trash::TrashItem, home: Option<&(PathBuf, PathBuf)>) -> Option<Self> {
        let mut info = PathBuf::from(&item.id);
        if let Some((configured, resolved)) = home
            && let Ok(relative) = info.strip_prefix(configured)
        {
            info = resolved.join(relative);
        }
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
            purge_blocked: None,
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
        self.restore_to(&parent, &target)
    }

    fn restore_to(&self, parent: &fs::File, target: &Path) -> Result<(), FsError> {
        self.verify()?;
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
            rename_noreplace(slot, target)?;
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
}

fn records() -> Result<Vec<TrashEntry>, FsError> {
    let items = trash::os_limited::list().map_err(|e| FsError::Trash(e.to_string()))?;
    let home = bin::resolve_data_home().ok();
    let mut entries: Vec<_> = items
        .into_iter()
        .filter_map(|item| TrashEntry::from_item(item, home.as_ref()))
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

#[derive(Debug)]
enum Step {
    Inline(EntryEdit),
    Replace(Box<Replacement>),
    Mode(crate::properties::Permissions, u32),
    Restore {
        original: PathBuf,
        id: (u64, u64),
        parent_id: Option<(u64, u64)>,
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

/// Evidence for the exact entry about to be published. Capture descendants
/// while the output is private. A rename may change only the root ctime.
#[derive(Debug)]
pub(crate) struct OutputProof {
    file: fs::File,
    root: Stamp,
    tree: Option<BTreeMap<PathBuf, Stamp>>,
}

impl OutputProof {
    pub(crate) fn prepare(file: fs::File, cancel: &CancelFlag) -> Result<Self, FsError> {
        let root = Stamp::from(&file.metadata()?);
        let tree = snapshot_pinned(&file, MAX_STAMPS, cancel).ok();
        if cancel.load(Ordering::Relaxed) {
            return Err(FsError::Cancelled);
        }
        Ok(Self { file, root, tree })
    }

    pub(crate) fn published(mut self, dest: &Path) -> Result<Self, FsError> {
        let changed = || FsError::PublishedElsewhere(dest.to_owned());
        let current = Stamp::from(&self.file.metadata().map_err(|_| changed())?);
        if !current.same_after_move(self.root) || current.check(dest).is_err() {
            return Err(changed());
        }
        if let Some(tree) = self.tree.as_mut() {
            if tree.get(Path::new("")) != Some(&self.root) {
                return Err(changed());
            }
            tree.insert(PathBuf::new(), current);
        }
        self.root = current;
        Ok(self)
    }

    pub(crate) fn verify(&self, dest: &Path) -> Result<(), FsError> {
        self.root
            .check(dest)
            .map_err(|_| FsError::PublishedElsewhere(dest.to_owned()))
    }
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
    stamp: &mut Stamp,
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
        Some(Bin::for_entry(path, *stamp)?)
    } else {
        None
    };
    guarded::take_retryable(path, stamp, |slot| {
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

    pub fn archive_output(output: crate::archive::Published) -> Result<Self, FsError> {
        let mut undo = Self::default();
        undo.published(output.path().to_owned(), None, output.proof)?;
        Ok(undo)
    }

    pub(crate) fn published(
        &mut self,
        destination: PathBuf,
        source: Option<PathBuf>,
        proof: OutputProof,
    ) -> Result<(), FsError> {
        if let Err(error) = proof.verify(&destination) {
            self.invalidate();
            return Err(error);
        }
        let Some(stamps) = proof.tree else {
            self.invalidate();
            return Ok(());
        };
        if stamps.len() > MAX_STAMPS.saturating_sub(self.entries) {
            self.invalidate();
        } else if !self.incomplete {
            self.entries += stamps.len();
            self.steps.push(Step::Transfer {
                destination,
                source,
                stamps,
            });
        }
        Ok(())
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
        self.trashed_in(original, stamp, None);
    }
    pub(crate) fn trashed_in(
        &mut self,
        original: PathBuf,
        stamp: Stamp,
        parent_id: Option<(u64, u64)>,
    ) {
        self.steps.push(Step::Restore {
            original,
            parent_id,
            id: stamp.id,
        });
    }
    pub(crate) fn removed_dir(&mut self, path: PathBuf, mode: u32) {
        self.steps.push(Step::Recreate(path, mode));
    }
    pub fn affected(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for step in &self.steps {
            match step {
                Step::Inline(edit) => paths.push(&edit.path),
                Step::Replace(replacement) => {
                    paths.push(&replacement.destination);
                    paths.extend(&replacement.back);
                }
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
        let trash = if self
            .steps
            .iter()
            .any(|s| matches!(s, Step::Restore { .. } | Step::Replace(_)))
        {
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
            match step {
                Step::Restore { original, id, .. } => restore_entry(original, *id)?.verify()?,
                Step::Replace(replacement) => {
                    let prior = restore_entry(&replacement.destination, replacement.previous.id)?;
                    prior.verify()?;
                    if !prior.stamp.same_after_move(replacement.previous) {
                        return Err(
                            io::Error::other("the previous version changed in Trash").into()
                        );
                    }
                }
                _ => {}
            }
        }
        let mut links = LinkUpdates::default();
        while let Some(step) = self.steps.last_mut() {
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
                        &mut edit.stamp,
                        edit.previous.as_deref(),
                        None,
                        cancel,
                    )?;
                }
                Step::Mode(entry, mode) => entry.set(*mode)?,
                Step::Replace(replacement) => {
                    let prior = restore_entry(&replacement.destination, replacement.previous.id)?
                        .with_links(&links);
                    let pin = prior.pin_link()?;
                    let retained = replacement.undo(&prior, cancel)?;
                    self.steps.pop();
                    let cleanup = prior.finish_restore();
                    if let Some(message) = retained {
                        return Err(FsError::TrashCleanup(match cleanup {
                            Ok(()) => message,
                            Err(error) => format!("{message}. {error}"),
                        }));
                    }
                    cleanup?;
                    links.finish(pin, prior.stamp, false)?;
                    continue;
                }
                Step::Restore {
                    original,
                    id,
                    parent_id,
                } => {
                    let entry = restore_entry(original, *id)?.with_links(&links);
                    let pin = entry.pin_link()?;
                    if let Some(expected) = *parent_id {
                        let (parent, target) = guarded::target(original, false)?;
                        if Stamp::from(&parent.metadata()?).id != expected {
                            return Err(
                                io::Error::other("original destination directory changed").into()
                            );
                        }
                        entry.restore_to(&parent, &target)?;
                    } else {
                        entry.restore_payload()?;
                    }
                    // Publication committed. A metadata error must not replay the move.
                    self.steps.pop();
                    entry.finish_restore()?;
                    links.finish(pin, entry.stamp, false)?;
                    continue;
                }
                Step::Recreate(path, mode) => guarded::recreate(path, *mode)?,
                Step::Transfer {
                    destination,
                    source,
                    stamps,
                } => {
                    let mut stamp = *stamps
                        .get(Path::new(""))
                        .ok_or(FsError::InvalidName("missing undo identity"))?;
                    if let Err(error) = undo_entry(
                        destination,
                        &mut stamp,
                        source.as_deref(),
                        Some(stamps),
                        cancel,
                    ) {
                        stamps.insert(PathBuf::new(), stamp);
                        return Err(error);
                    }
                }
            }
            self.steps.pop();
        }
        Ok(())
    }
}
