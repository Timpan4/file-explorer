//! Identity-checked, no-overwrite execution of a batch rename plan.

use crate::{CancelFlag, listing::identity_from_metadata, transfer::publish::rename_noreplace};
use file_explorer_core::batch_rename::{EntryIdentity as Identity, Name, Plan, Step};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static NEXT_BATCH: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub struct Snapshot {
    root: Root,
    identities: HashMap<OsString, Identity>,
    pub listing: Listing,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Listing {
    pub names: HashSet<OsString>,
    pub changed: HashSet<OsString>,
}

#[derive(Debug)]
pub struct Undo {
    root: Root,
    identities: HashMap<OsString, Identity>,
    plan: Plan,
}

#[derive(Clone, Debug)]
struct Root {
    path: PathBuf,
    identity: Identity,
}

#[derive(Debug)]
pub struct Error {
    pub cancelled: bool,
    pub rollback: Vec<String>,
    /// A step moved an entry it could not verify afterwards, so that entry was
    /// left at its new name.
    pub left_moved: bool,
    problems: Vec<String>,
}

impl Error {
    fn problem(problem: impl Into<String>) -> Self {
        Self {
            cancelled: false,
            rollback: Vec::new(),
            left_moved: false,
            problems: vec![problem.into()],
        }
    }

    fn cancelled() -> Self {
        Self {
            cancelled: true,
            rollback: Vec::new(),
            left_moved: false,
            problems: vec!["Cancelled".into()],
        }
    }

    /// Any part of the folder this error leaves differently from before the run.
    pub fn left_changes(&self) -> bool {
        self.left_moved || !self.rollback.is_empty()
    }
}

struct StepError {
    moved: bool,
    reason: String,
}

impl From<String> for StepError {
    fn from(reason: String) -> Self {
        Self {
            moved: false,
            reason,
        }
    }
}

impl fmt::Display for StepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.problems.join("; "))?;
        if !self.rollback.is_empty() {
            write!(f, "; rollback failed: {}", self.rollback.join("; "))?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

impl Snapshot {
    pub fn directory_id(&self) -> (u64, u64) {
        (self.root.identity.dev, self.root.identity.ino)
    }

    pub fn capture(dir: &Path, sources: &HashMap<OsString, Identity>) -> Result<Self, Error> {
        let folder = Folder::open(dir)?;
        let root = Root {
            path: dir.to_owned(),
            identity: folder.identity,
        };
        let mut identities = HashMap::with_capacity(sources.len());
        let mut changed = HashSet::new();
        for (source, expected) in sources {
            // File names are single components, including raw non-UTF-8 names.
            if Path::new(source).file_name() != Some(source.as_os_str()) {
                changed.insert(source.clone());
                continue;
            }
            match folder.entry_identity(source) {
                Ok(actual) if matches_identity(*expected, actual) => {
                    identities.insert(source.clone(), actual);
                }
                _ => {
                    changed.insert(source.clone());
                }
            }
        }
        let listing = Listing {
            names: folder.names()?,
            changed,
        };
        Ok(Self {
            root,
            identities,
            listing,
        })
    }

    pub fn observe(&self) -> Result<Listing, Error> {
        let folder = self.root.open()?;
        let mut changed = self.listing.changed.clone();
        changed.extend(
            self.identities
                .iter()
                .filter(|(name, expected)| {
                    !folder
                        .entry_identity(name)
                        .is_ok_and(|actual| matches_identity(**expected, actual))
                })
                .map(|(name, _)| name.clone()),
        );
        Ok(Listing {
            names: folder.names()?,
            changed,
        })
    }

    pub fn apply(&self, plan: &Plan, cancel: &CancelFlag) -> Result<Undo, Error> {
        execute(
            &self.root,
            &self.identities,
            plan,
            cancel,
            #[cfg(test)]
            &mut |_, _, _| {},
        )?;
        let plan = plan.inverse();
        let identities = plan
            .renames()
            .iter()
            .map(|rename| (rename.old.clone(), self.identities[&rename.new]))
            .collect();
        Ok(Undo {
            root: self.root.clone(),
            identities,
            plan,
        })
    }
}

impl Undo {
    pub fn directory_id(&self) -> (u64, u64) {
        (self.root.identity.dev, self.root.identity.ino)
    }

    pub fn dir(&self) -> &Path {
        &self.root.path
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    pub fn execute(&self, cancel: &CancelFlag) -> Result<(), Error> {
        execute(
            &self.root,
            &self.identities,
            &self.plan,
            cancel,
            #[cfg(test)]
            &mut |_, _, _| {},
        )
    }
}

impl Root {
    fn open(&self) -> Result<Folder, Error> {
        let folder = Folder::open(&self.path)?;
        if folder.identity != self.identity {
            return Err(Error::problem(format!(
                "Folder {} changed",
                self.path.display()
            )));
        }
        Ok(folder)
    }
}

struct Folder {
    path: PathBuf,
    access: PathBuf,
    identity: Identity,
    _dir: File,
}

impl Folder {
    fn open(path: &Path) -> Result<Self, Error> {
        let error_at =
            |error| Error::problem(format!("Cannot read folder {}: {error}", path.display()));
        use rustix::fs::{Mode, OFlags, open};
        let dir = open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(|error| error_at(error.into()))?;
        #[cfg(target_os = "linux")]
        let identity = identity_at(
            &dir,
            OsStr::new(""),
            rustix::fs::AtFlags::EMPTY_PATH,
            || dir.metadata(),
        );
        #[cfg(not(target_os = "linux"))]
        let identity = dir
            .metadata()
            .map(|metadata| identity_from_metadata(&metadata));
        let identity = identity.map_err(error_at)?;
        #[cfg(target_os = "linux")]
        let access = {
            use std::os::fd::AsRawFd as _;
            PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
        };
        #[cfg(not(target_os = "linux"))]
        let access = path.to_owned();
        Ok(Self {
            path: path.to_owned(),
            access,
            identity,
            _dir: dir,
        })
    }

    fn names(&self) -> Result<HashSet<OsString>, Error> {
        let error_at =
            |error| Error::problem(format!("Cannot list {}: {error}", self.path.display()));
        fs::read_dir(&self.access)
            .map_err(error_at)?
            .map(|entry| entry.map(|entry| entry.file_name()).map_err(error_at))
            .collect()
    }

    fn entry_identity(&self, name: &OsStr) -> io::Result<Identity> {
        let metadata = || fs::symlink_metadata(self.access.join(name));
        #[cfg(target_os = "linux")]
        return identity_at(
            &self._dir,
            name,
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
            metadata,
        );
        #[cfg(not(target_os = "linux"))]
        metadata().map(|metadata| identity_from_metadata(&metadata))
    }

    fn show(&self, name: &OsStr) -> String {
        self.path.join(name).display().to_string()
    }
}

fn matches_identity(expected: Identity, actual: Identity) -> bool {
    expected.dev == actual.dev
        && expected.ino == actual.ino
        && expected
            .birth
            .is_none_or(|birth| actual.birth == Some(birth))
}

#[cfg(target_os = "linux")]
fn identity_at(
    dir: &File,
    name: &OsStr,
    flags: rustix::fs::AtFlags,
    metadata: impl FnOnce() -> io::Result<fs::Metadata>,
) -> io::Result<Identity> {
    use rustix::fs::{StatxFlags, statx};
    use rustix::io::Errno;

    let statx_identity = match statx(dir, name, flags, StatxFlags::INO | StatxFlags::BTIME) {
        Ok(stat) => identity_from_statx(stat),
        Err(Errno::NOSYS | Errno::OPNOTSUPP) => None,
        Err(error) => return Err(error.into()),
    };
    statx_identity.map_or_else(
        || metadata().map(|metadata| identity_from_metadata(&metadata)),
        Ok,
    )
}

#[cfg(target_os = "linux")]
fn identity_from_statx(stat: rustix::fs::Statx) -> Option<Identity> {
    use rustix::fs::{StatxFlags, makedev};

    let mask = StatxFlags::from_bits_retain(stat.stx_mask);
    if !mask.contains(StatxFlags::INO) {
        return None;
    }
    Some(Identity {
        dev: makedev(stat.stx_dev_major, stat.stx_dev_minor),
        ino: stat.stx_ino,
        birth: mask
            .contains(StatxFlags::BTIME)
            .then(|| statx_time(stat.stx_btime.tv_sec, stat.stx_btime.tv_nsec))
            .flatten(),
    })
}

#[cfg(target_os = "linux")]
fn statx_time(seconds: i64, nanos: u32) -> Option<std::time::SystemTime> {
    use std::time::{Duration, UNIX_EPOCH};

    let magnitude = Duration::from_secs(seconds.unsigned_abs());
    let whole = if seconds < 0 {
        UNIX_EPOCH.checked_sub(magnitude)
    } else {
        UNIX_EPOCH.checked_add(magnitude)
    }?;
    whole.checked_add(Duration::from_nanos(u64::from(nanos)))
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum RenamePhase {
    Before,
    After,
}

struct Move<'a> {
    from: &'a OsStr,
    to: &'a OsStr,
    identity: Identity,
}

impl<'a> Move<'a> {
    fn inverse(&self) -> Self {
        Self {
            from: self.to,
            to: self.from,
            identity: self.identity,
        }
    }

    fn show(&self, folder: &Folder, problem: impl fmt::Display) -> String {
        format!(
            "{} → {}: {problem}",
            folder.show(self.from),
            folder.show(self.to)
        )
    }

    fn run(
        &self,
        folder: &Folder,
        #[cfg(test)] on_rename: &mut dyn FnMut(RenamePhase, &Path, &Path),
    ) -> Result<(), StepError> {
        let from = folder.access.join(self.from);
        let to = folder.access.join(self.to);
        match folder.entry_identity(self.from) {
            Ok(actual) if matches_identity(self.identity, actual) => {}
            Ok(_) => return Err(String::from("source changed").into()),
            Err(error) => return Err(format!("cannot check source: {error}").into()),
        }
        #[cfg(test)]
        on_rename(RenamePhase::Before, &from, &to);
        rename_noreplace(&from, &to).map_err(|error| StepError::from(error.to_string()))?;
        #[cfg(test)]
        on_rename(RenamePhase::After, &from, &to);
        let unverified = "Move completed. Destination verification failed, so this move was left in place without rollback";
        let reason = match folder.entry_identity(self.to) {
            Ok(actual) if matches_identity(self.identity, actual) => return Ok(()),
            Ok(_) => unverified.into(),
            Err(error) => format!("{unverified}: {error}"),
        };
        Err(StepError {
            moved: true,
            reason,
        })
    }
}

fn execute(
    root: &Root,
    identities: &HashMap<OsString, Identity>,
    plan: &Plan,
    cancel: &CancelFlag,
    #[cfg(test)] on_rename: &mut dyn FnMut(RenamePhase, &Path, &Path),
) -> Result<(), Error> {
    if cancel.load(Relaxed) {
        return Err(Error::cancelled());
    }
    let folder = root.open()?;
    let mut names = folder.names()?;
    revalidate(&folder, &names, identities, plan)?;
    names.extend(plan.renames().iter().map(|rename| rename.new.clone()));
    let steps = plan.steps();
    let temporary = temporary_names(&steps, &names);
    let mut done = Vec::with_capacity(steps.len());
    let resolve = |name| match name {
        Name::Entry(name) => name,
        Name::Temporary(entry) => temporary[&entry].as_os_str(),
    };
    let result = (|| {
        for step in steps {
            if cancel.load(Relaxed) {
                return Err(Error::cancelled());
            }
            let rename = &plan.renames()[step.entry];
            let movement = Move {
                from: resolve(step.from),
                to: resolve(step.to),
                identity: identities[&rename.old],
            };
            movement
                .run(
                    &folder,
                    #[cfg(test)]
                    on_rename,
                )
                .map_err(|failure| Error {
                    left_moved: failure.moved,
                    ..Error::problem(movement.show(&folder, failure))
                })?;
            // Only a move verified at both names is eligible for rollback.
            done.push(movement);
        }
        if cancel.load(Relaxed) {
            Err(Error::cancelled())
        } else {
            Ok(())
        }
    })();
    result.map_err(|mut error| {
        for movement in done.iter().rev() {
            let reverse = movement.inverse();
            if let Err(reason) = reverse.run(
                &folder,
                #[cfg(test)]
                on_rename,
            ) {
                error.rollback.push(reverse.show(&folder, reason));
            }
        }
        error
    })
}

fn revalidate(
    folder: &Folder,
    names: &HashSet<OsString>,
    identities: &HashMap<OsString, Identity>,
    plan: &Plan,
) -> Result<(), Error> {
    let sources: HashSet<_> = plan.renames().iter().map(|rename| &rename.old).collect();
    let mut problems = Vec::new();
    for rename in plan.renames() {
        match folder.entry_identity(&rename.old) {
            Ok(actual)
                if identities
                    .get(&rename.old)
                    .is_some_and(|&expected| matches_identity(expected, actual)) => {}
            Ok(_) => problems.push(format!("{} changed", folder.show(&rename.old))),
            Err(error) => problems.push(format!(
                "Cannot verify {}: {error}",
                folder.show(&rename.old)
            )),
        }
        if names.contains(&rename.new) && !sources.contains(&rename.new) {
            problems.push(format!("{} already exists", folder.show(&rename.new)));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Error {
            cancelled: false,
            rollback: Vec::new(),
            left_moved: false,
            problems,
        })
    }
}

fn temporary_names(steps: &[Step<'_>], occupied: &HashSet<OsString>) -> HashMap<usize, OsString> {
    let entries: Vec<_> = steps
        .iter()
        .filter_map(|step| match step.to {
            Name::Temporary(entry) => Some(entry),
            Name::Entry(_) => None,
        })
        .collect();
    if entries.is_empty() {
        return HashMap::new();
    }
    loop {
        let process = std::process::id();
        let batch = NEXT_BATCH.fetch_add(1, Relaxed);
        let names: HashMap<_, _> = entries
            .iter()
            .map(|&entry| {
                (
                    entry,
                    format!(".file-explorer-rename-{process}-{batch}-{entry}").into(),
                )
            })
            .collect();
        if !names.values().any(|name| occupied.contains(name)) {
            return names;
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
