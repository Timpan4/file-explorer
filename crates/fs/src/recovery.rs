//! Snapshots of XDG Trash records and in-memory undo for file operations.
mod bin;
pub(crate) mod guarded;
mod inline;
mod purge;
mod replacement;
use crate::transfer::publish::{fd_path, rename_noreplace};
use crate::{CancelFlag, FsError};
pub(crate) use bin::{Bin, Stored, mount_id};
pub use purge::{purge_entries, purge_entries_tracked, trash_entries};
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

// The listing library parsed this record earlier. Re-read the first Path
// from the descriptor we stamp, including relative paths on drive Trash.
fn record_stamp(info: &Path, original: &Path, top: &Path) -> Option<Stamp> {
    use rustix::fs::{Mode, OFlags, open};
    use std::io::Read;
    let mut record = fs::File::from(
        open(
            info,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?,
    );
    let meta = record.metadata().ok()?;
    let stamp = Stamp::from(&meta);
    const LIMIT: u64 = 64 * 1024;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut contents = String::new();
    record
        .by_ref()
        .take(LIMIT + 1)
        .read_to_string(&mut contents)
        .ok()?;
    if contents.len() as u64 > LIMIT {
        return None;
    }
    let mut lines = contents.lines();
    if lines.next()?.trim() != "[Trash Info]" {
        return None;
    }
    let encoded = lines
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim() == "Path")?
        .1
        .trim();
    let value = encoded
        .replace(' ', "%20")
        .replace('#', "%23")
        .replace('?', "%3F");
    let absolute = value.starts_with('/');
    let uri = if absolute {
        format!("file://{value}")
    } else {
        format!("file:///{value}")
    };
    let path = file_explorer_core::clipboard_formats::decode_uri(uri.as_bytes())?;
    let decoded = if absolute {
        path
    } else {
        top.join(path.strip_prefix("/").ok()?)
    };
    if decoded != original || stamp != Stamp::from(&record.metadata().ok()?) {
        return None;
    }
    stamp.check(info).ok()?;
    Some(stamp)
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
        let parent = root.parent()?;
        let top = if parent.file_name().is_some_and(|p| p == ".Trash") {
            parent.parent()?
        } else {
            parent
        };
        let info_stamp = record_stamp(&info, &original, top)?;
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
        if exists(target)? {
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

type Id = (u64, u64);
#[derive(Debug, Clone)]
pub(crate) struct ReturnPath {
    pub(crate) path: PathBuf,
    pub(crate) parent: Id,
}

impl ReturnPath {
    pub(crate) fn new(dir: &fs::File, name: &std::ffi::OsStr) -> io::Result<Self> {
        let parent = Stamp::from(&dir.metadata()?).id;
        let folder = fs::read_link(fd_path(dir))?;
        if Stamp::from(&folder.metadata()?).id != parent {
            return Err(io::Error::other("original folder changed"));
        }
        Ok(Self {
            path: folder.join(name),
            parent,
        })
    }
    fn target(&self) -> io::Result<(fs::File, PathBuf)> {
        let (dir, path) = guarded::target(&self.path, false)?;
        if Stamp::from(&dir.metadata()?).id != self.parent {
            return Err(io::Error::other("original folder changed"));
        }
        Ok((dir, path))
    }
}

#[derive(Debug)]
enum Step {
    Inline(EntryEdit),
    Replace(Box<Replacement>),
    Mode(crate::properties::Permissions, u32),
    Restore(Box<TrashEntry>),
    Transfer {
        destination: PathBuf,
        source: Option<ReturnPath>,
        stamps: BTreeMap<PathBuf, Stamp>,
    },
    Recreate(PathBuf, u32, Id),
}

#[derive(Debug, Default)]
pub struct Undo {
    steps: Vec<Step>,
    entries: usize,
    incomplete: bool,
    unavailable: Option<String>,
    // Only verified moves within this job can advance an alias's ctime.
    aliases: std::collections::HashMap<Id, Stamp>,
    recreated: std::collections::HashMap<Id, Id>,
}

fn tracked(stamp: Stamp) -> bool {
    stamp.links > 1 && stamp.mode & 0o170000 != 0o040000
}

fn alias_pin(path: &Path, stamp: Stamp) -> io::Result<Option<fs::File>> {
    use rustix::fs::{Mode, OFlags, open};
    if !tracked(stamp) {
        return Ok(None);
    }
    let file = fs::File::from(open(
        path,
        OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?);
    if Stamp::from(&file.metadata()?) != stamp {
        return Err(io::Error::other("a linked file changed"));
    }
    Ok(Some(file))
}

fn advance(
    aliases: &mut std::collections::HashMap<Id, Stamp>,
    before: Stamp,
    pin: Option<fs::File>,
) -> io::Result<()> {
    if let Some(file) = pin {
        let stamp = Stamp::from(&file.metadata()?);
        if !stamp.same_after_move(before) {
            return Err(io::Error::other("a linked file changed"));
        }
        aliases.insert(stamp.id, stamp);
    }
    Ok(())
}

// Bound retained metadata for a job. Refuse an incomplete undo rather than
// trashing a tree that might now include other people's work.
const MAX_STAMPS: usize = 100_000;

fn snapshot(
    root: &Path,
    mut budget: usize,
    cancel: &CancelFlag,
) -> io::Result<BTreeMap<PathBuf, Stamp>> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let pinned =
        fs::File::from(rustix::fs::open(root, flags, Mode::empty()).map_err(io::Error::from)?);
    snapshot_pinned(&pinned, &mut budget, cancel)
}

fn snapshot_pinned(
    pinned: &fs::File,
    remaining: &mut usize,
    cancel: &CancelFlag,
) -> io::Result<BTreeMap<PathBuf, Stamp>> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    // Charge names when discovered, including the prefix of a failed walk.
    let mut reserve = || -> io::Result<()> {
        *remaining = remaining
            .checked_sub(1)
            .ok_or_else(|| io::Error::other("too many entries to verify"))?;
        Ok(())
    };
    reserve()?;
    let mut pending = vec![PathBuf::new()];
    let mut stamps = BTreeMap::new();
    while let Some(relative) = pending.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cannot verify the entire operation"));
        }
        let entry = if relative.as_os_str().is_empty() {
            pinned.try_clone()?
        } else {
            fs::File::from(
                openat2(
                    pinned,
                    &relative,
                    flags,
                    Mode::empty(),
                    ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
                )
                .map_err(crate::openat2_error)?,
            )
        };
        let stat = entry.metadata()?;
        if stat.is_dir() {
            for child in fs::read_dir(fd_path(&entry))? {
                if cancel.load(Ordering::Relaxed) {
                    return Err(io::Error::other("snapshot cancelled"));
                }
                reserve()?;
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
    tree: Result<BTreeMap<PathBuf, Stamp>, io::Error>,
    initial: Stamp,
}

impl OutputProof {
    pub(crate) fn prepare(file: fs::File, cancel: &CancelFlag) -> Result<Self, FsError> {
        Self::for_transfer(file, cancel, true)
    }

    pub(crate) fn for_transfer(
        file: fs::File,
        cancel: &CancelFlag,
        track: bool,
    ) -> Result<Self, FsError> {
        let root = Stamp::from(&file.metadata()?);
        let mut remaining = MAX_STAMPS;
        let tree = if track {
            snapshot_pinned(&file, &mut remaining, cancel)
        } else {
            Ok(BTreeMap::from([(PathBuf::new(), root)]))
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(FsError::Cancelled);
        }
        Ok(Self {
            file,
            root,
            initial: root,
            tree,
        })
    }

    pub(crate) fn published(mut self, dest: &Path) -> Result<Self, FsError> {
        let changed = || FsError::PublishedElsewhere(dest.to_owned());
        let current = Stamp::from(&self.file.metadata().map_err(|_| changed())?);
        if !current.same_after_move(self.root) || current.check(dest).is_err() {
            return Err(changed());
        }
        if let Ok(tree) = self.tree.as_mut() {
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

fn exists(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn undo_entry(
    path: &Path,
    stamp: &mut Stamp,
    back: Option<(&Path, Option<Id>)>,
    tree: Option<&BTreeMap<PathBuf, Stamp>>,
    cancel: &CancelFlag,
) -> Result<(), FsError> {
    stamp.check(path)?;
    if let Some(tree) = tree {
        verify_tree(path, tree, false, cancel)?;
    }
    let to = back
        .map(|(path, expected)| match expected {
            Some(parent) => ReturnPath {
                path: path.to_owned(),
                parent,
            }
            .target(),
            None => guarded::target(path, false),
        })
        .transpose()?;
    if let Some((_, target)) = &to
        && exists(target)?
    {
        return Err(FsError::AlreadyExists(
            back.map_or(target.as_path(), |(path, _)| path)
                .display()
                .to_string(),
        ));
    }
    let bin = if to.is_none() {
        Some(Bin::for_entry(path, *stamp)?)
    } else {
        None
    };
    let warning = guarded::take_retryable(path, stamp, |slot| {
        if let Some(tree) = tree {
            verify_tree(slot, tree, true, cancel)?;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(FsError::Cancelled);
        }
        if let Some((_, target)) = &to {
            rename_noreplace(slot, target)?;
        } else if let Some(bin) = bin {
            return Ok(bin.store(slot)?.warning);
        }
        Ok(None)
    })?;
    if let Some(warning) = warning {
        return Err(FsError::TrashCleanup(warning));
    }
    Ok(())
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
        source: Option<ReturnPath>,
        proof: OutputProof,
    ) -> Result<(), FsError> {
        proof
            .verify(&destination)
            .inspect_err(|_| self.invalidate())?;
        self.record_verified(destination, source, proof);
        Ok(())
    }

    pub(crate) fn record_verified(
        &mut self,
        destination: PathBuf,
        source: Option<ReturnPath>,
        proof: OutputProof,
    ) {
        let stamps = match proof.tree {
            Ok(stamps) => stamps,
            Err(error) => {
                self.unavailable = Some(format!(
                    "Undo unavailable for {}. {error}",
                    destination.display()
                ));
                self.invalidate();
                return;
            }
        };
        if source.is_some() {
            self.note_move(proof.initial, proof.root);
        }
        if stamps.len() > MAX_STAMPS.saturating_sub(self.entries) {
            self.unavailable = Some("Undo unavailable for more than 100,000 entries.".into());
            self.invalidate();
        } else if !self.incomplete {
            self.entries += stamps.len();
            self.steps.push(Step::Transfer {
                destination,
                source,
                stamps,
            });
        }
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
    pub fn warning(&self) -> Option<&str> {
        self.unavailable.as_deref()
    }

    pub fn depends_on_trash(&self, changed: &std::collections::HashSet<PathBuf>) -> bool {
        self.steps.iter().any(|step| match step {
            Step::Restore(entry) => changed.contains(entry.id()),
            Step::Replace(step) => changed.contains(step.previous.id()),
            _ => false,
        })
    }

    fn note_move(&mut self, before: Stamp, after: Stamp) {
        if tracked(before)
            && (!after.same_after_move(before)
                || self
                    .aliases
                    .insert(after.id, after)
                    .is_some_and(|last| last != before))
        {
            self.unavailable =
                Some("Undo unavailable because a linked file changed during the operation.".into());
            self.invalidate();
        }
    }

    pub(crate) fn trashed(&mut self, entry: Box<TrashEntry>, before: Stamp) {
        self.note_move(before, entry.stamp);
        self.steps.push(Step::Restore(entry));
    }

    pub(crate) fn removed_dir(&mut self, path: PathBuf, mode: u32, id: Id) {
        self.steps.push(Step::Recreate(path, mode, id));
    }

    pub fn affected(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for step in &self.steps {
            match step {
                Step::Inline(edit) => paths.push(&edit.path),
                Step::Replace(replacement) => {
                    paths.push(&replacement.destination);
                    paths.extend(replacement.back.iter().map(|b| &b.path));
                }
                Step::Mode(entry, _) => paths.push(&entry.path),
                Step::Restore(entry) => paths.push(&entry.original),
                Step::Recreate(original, _, _) => paths.push(original),
                Step::Transfer {
                    destination,
                    source,
                    ..
                } => {
                    paths.push(destination);
                    paths.extend(source.iter().map(|s| &s.path));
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
        // Check all stored records before taking any destination, directly
        // against the identities recorded by this job at publication.
        for step in &self.steps {
            if cancel.load(Ordering::Relaxed) {
                return Err(FsError::Cancelled);
            }
            let entry = match step {
                Step::Restore(entry) => entry.as_ref(),
                Step::Replace(replacement) => &replacement.previous,
                _ => continue,
            };
            entry.info_stamp.check(&entry.info)?;
            self.aliases
                .get(&entry.stamp.id)
                .unwrap_or(&entry.stamp)
                .check(&entry.file)?;
        }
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
                    let result = undo_entry(
                        &edit.path,
                        &mut edit.stamp,
                        edit.previous.as_deref().map(|path| (path, None)),
                        None,
                        cancel,
                    );
                    if matches!(result, Err(FsError::TrashCleanup(_))) {
                        self.steps.pop();
                    }
                    result?;
                }
                Step::Mode(entry, mode) => entry.set(*mode)?,
                Step::Replace(replacement) => {
                    let mut prior = replacement.previous.clone();
                    if let Some(stamp) = self.aliases.get(&prior.stamp.id) {
                        prior.stamp = *stamp;
                    }
                    if let Some(back) = &mut replacement.back
                        && let Some(id) = self.recreated.get(&back.parent)
                    {
                        back.parent = *id;
                    }
                    let pin = prior.pin_link()?;
                    let retained = replacement.undo(&prior, cancel)?;
                    self.steps.pop();
                    let cleanup = prior.finish_restore();
                    advance(&mut self.aliases, prior.stamp, pin)?;
                    if let Some(message) = retained {
                        return Err(FsError::TrashCleanup(match cleanup {
                            Ok(()) => message,
                            Err(error) => format!("{message}. {error}"),
                        }));
                    }
                    cleanup?;
                    continue;
                }
                Step::Restore(entry) => {
                    if let Some(stamp) = self.aliases.get(&entry.stamp.id) {
                        entry.stamp = *stamp;
                    }
                    if let Some(before) = entry.original_parent
                        && let Some(id) = self.recreated.get(&before)
                    {
                        entry.original_parent = Some(*id);
                    }
                    let pin = entry.pin_link()?;
                    entry.restore_payload()?;
                    let stamp = entry.stamp;
                    let cleanup = entry.finish_restore();
                    self.steps.pop();
                    advance(&mut self.aliases, stamp, pin)?;
                    cleanup?;
                    continue;
                }
                Step::Recreate(path, mode, before) => {
                    let now = guarded::recreate(path, *mode)?;
                    self.recreated.insert(*before, now);
                }
                Step::Transfer {
                    destination,
                    source,
                    stamps,
                } => {
                    let mut stamp = *stamps
                        .get(Path::new(""))
                        .ok_or(FsError::InvalidName("missing undo identity"))?;
                    if let Some(current) = self.aliases.get(&stamp.id) {
                        stamp = *current;
                        stamps.insert(PathBuf::new(), stamp);
                    }
                    let pin = alias_pin(destination, stamp)?;
                    let back = source.as_ref().map(|s| {
                        let parent = self.recreated.get(&s.parent).copied().unwrap_or(s.parent);
                        (s.path.as_path(), Some(parent))
                    });
                    if let Err(error) =
                        undo_entry(destination, &mut stamp, back, Some(stamps), cancel)
                    {
                        stamps.insert(PathBuf::new(), stamp);
                        if matches!(error, FsError::TrashCleanup(_)) {
                            self.steps.pop();
                        } else if pin.is_some() {
                            self.aliases.insert(stamp.id, stamp);
                        }
                        return Err(error);
                    }
                    self.steps.pop();
                    advance(&mut self.aliases, stamp, pin)?;
                    continue;
                }
            }
            self.steps.pop();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_path_must_match_the_record_we_stamp() {
        let folder = tempfile::tempdir().unwrap();
        let top = folder.path();
        let record = top.join("x.trashinfo");
        let a = top.join("a b");
        let b = top.join("b");
        fs::write(&record, "[Trash Info]\nPath=a%20b\nPath=b\n").unwrap();
        let stamp = record_stamp(&record, &a, top).unwrap();
        assert!(record_stamp(&record, &b, top).is_none());
        fs::write(&record, "[Trash Info]\nPath=b\n").unwrap();
        assert!(stamp.check(&record).is_err());
        assert!(record_stamp(&record, &a, top).is_none());
        assert!(record_stamp(&record, &b, top).is_some());
    }
}
