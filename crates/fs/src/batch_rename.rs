//! Identity-checked, no-overwrite execution of a batch rename plan.

use crate::{CancelFlag, transfer::publish::rename_noreplace};
use file_explorer_core::batch_rename::{Name, Plan, Step};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static NEXT_BATCH: AtomicU64 = AtomicU64::new(0);

type Identity = (u64, u64);

#[derive(Debug)]
pub struct Snapshot {
    root: Root,
    identities: HashMap<OsString, Identity>,
    pub listing: Listing,
}

#[derive(Debug)]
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
    problems: Vec<String>,
}

impl Error {
    fn problem(problem: impl Into<String>) -> Self {
        Self {
            cancelled: false,
            rollback: Vec::new(),
            problems: vec![problem.into()],
        }
    }

    fn cancelled() -> Self {
        Self {
            cancelled: true,
            rollback: Vec::new(),
            problems: vec!["Cancelled".into()],
        }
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
    pub fn capture(dir: &Path, sources: &[OsString]) -> Result<Self, Error> {
        let folder = Folder::open(dir)?;
        let root = Root {
            path: dir.to_owned(),
            identity: folder.identity,
        };
        let mut identities = HashMap::with_capacity(sources.len());
        let mut changed = HashSet::new();
        for source in sources {
            // File names are single components, including raw non-UTF-8 names.
            if Path::new(source).file_name() != Some(source.as_os_str()) {
                changed.insert(source.clone());
                continue;
            }
            match folder.entry_identity(source) {
                Ok(identity) => {
                    identities.insert(source.clone(), identity);
                }
                Err(_) => {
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
                    folder.entry_identity(name).ok().as_ref() != Some(*expected)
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
            &mut |_, _| {},
        )?;
        let identities = plan
            .renames()
            .iter()
            .map(|rename| (rename.new.clone(), self.identities[&rename.old]))
            .collect();
        Ok(Undo {
            root: self.root.clone(),
            identities,
            plan: plan.inverse(),
        })
    }
}

impl Undo {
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
            &mut |_, _| {},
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
        let identity = identity(&dir.metadata().map_err(error_at)?);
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
        fs::symlink_metadata(self.access.join(name)).map(|metadata| identity(&metadata))
    }

    fn show(&self, name: &OsStr) -> String {
        self.path.join(name).display().to_string()
    }
}

fn identity(metadata: &Metadata) -> Identity {
    (metadata.dev(), metadata.ino())
}

struct Move<'a> {
    from: &'a OsStr,
    to: &'a OsStr,
    identity: Identity,
}

impl<'a> Move<'a> {
    fn inverse(&self, identity: Identity) -> Self {
        Self {
            from: self.to,
            to: self.from,
            identity,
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
        #[cfg(test)] before_rename: &mut dyn FnMut(&Path, &Path),
    ) -> Result<(), StepError> {
        let from = folder.access.join(self.from);
        let to = folder.access.join(self.to);
        match folder.entry_identity(self.from) {
            Ok(actual) if actual == self.identity => {}
            Ok(_) => return Err(StepError::Before("source changed".into())),
            Err(error) => return Err(StepError::Before(format!("cannot check source: {error}"))),
        }
        #[cfg(test)]
        before_rename(&from, &to);
        rename_noreplace(&from, &to).map_err(|error| StepError::Before(error.to_string()))?;
        match folder.entry_identity(self.to) {
            Ok(actual) if actual == self.identity => Ok(()),
            Ok(actual) => Err(StepError::After(
                Some(actual),
                "entry changed during rename".into(),
            )),
            Err(error) => Err(StepError::After(
                None,
                format!("cannot verify renamed entry: {error}"),
            )),
        }
    }

    fn reverse(&self, folder: &Folder, identity: Identity, errors: &mut Vec<String>) {
        let reverse = self.inverse(identity);
        match reverse.run(
            folder,
            #[cfg(test)]
            &mut |_, _| {},
        ) {
            Ok(()) => {}
            Err(StepError::Before(reason) | StepError::After(None, reason)) => {
                errors.push(reverse.show(folder, reason))
            }
            Err(StepError::After(Some(actual), reason)) => {
                errors.push(reverse.show(folder, reason));
                // A rollback can race too. Put the unexpected entry back once,
                // checking both ends, and report any failure of that recovery.
                if let Err(failure) = reverse.inverse(actual).run(
                    folder,
                    #[cfg(test)]
                    &mut |_, _| {},
                ) {
                    errors.push(self.show(folder, failure.reason()));
                }
            }
        }
    }
}

enum StepError {
    Before(String),
    After(Option<Identity>, String),
}

impl StepError {
    fn reason(&self) -> &str {
        match self {
            Self::Before(reason) | Self::After(_, reason) => reason,
        }
    }
}

fn execute(
    root: &Root,
    identities: &HashMap<OsString, Identity>,
    plan: &Plan,
    cancel: &CancelFlag,
    #[cfg(test)] before_rename: &mut dyn FnMut(&Path, &Path),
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
            match movement.run(
                &folder,
                #[cfg(test)]
                before_rename,
            ) {
                Ok(()) => done.push(movement),
                Err(failure) => {
                    let mut error = Error::problem(movement.show(&folder, failure.reason()));
                    if let StepError::After(actual, _) = failure {
                        if let Some(actual) = actual {
                            movement.reverse(&folder, actual, &mut error.rollback);
                        } else {
                            error.rollback.push(
                                movement
                                    .inverse(movement.identity)
                                    .show(&folder, "cannot identify the entry to restore"),
                            );
                        }
                    }
                    return Err(error);
                }
            }
        }
        if cancel.load(Relaxed) {
            Err(Error::cancelled())
        } else {
            Ok(())
        }
    })();
    result.map_err(|mut error| {
        for movement in done.iter().rev() {
            movement.reverse(&folder, movement.identity, &mut error.rollback);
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
            Ok(actual) if identities.get(&rename.old) == Some(&actual) => {}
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
