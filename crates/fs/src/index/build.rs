use super::*;
use crate::search::IGNORED_DIRS;
use std::os::fd::AsRawFd;
use std::time::{SystemTime, UNIX_EPOCH};

const CREATE: &str = "
    PRAGMA journal_mode=OFF;
    PRAGMA synchronous=OFF;
    PRAGMA cache_size=-16384;
    PRAGMA temp_store=FILE;
    CREATE TABLE info(version INTEGER, root BLOB, count INTEGER, skipped INTEGER, updated INTEGER);
    CREATE TABLE entries(id INTEGER PRIMARY KEY, raw BLOB NOT NULL, name TEXT NOT NULL, directory INTEGER, hidden INTEGER, ignored INTEGER);
    CREATE VIRTUAL TABLE paths USING fts5(path, content='', tokenize='trigram case_sensitive 1');
";

impl Index {
    pub fn rebuild(
        &self,
        root: &Path,
        cancel: Arc<CancelFlag>,
        mut progress: impl FnMut(usize),
    ) -> Result<Summary, FsError> {
        check(&cancel)?;
        let root = root.canonicalize()?;
        if !root.is_dir() {
            return Err(io::Error::other("select a directory to index").into());
        }
        let _lock = self.exclusive()?;
        let temp = tempfile::NamedTempFile::new_in(&self.directory)?;
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let mut db = Connection::open_with_flags(temp.path(), flags).map_err(sql)?;
        let stop = cancel.clone();
        db.progress_handler(4000, Some(move || stop.load(Ordering::Relaxed)))
            .map_err(sql)?;
        db.execute_batch(CREATE).map_err(sql)?;
        let transaction = db.transaction().map_err(sql)?;
        let (count, skipped) = self.populate(&transaction, &root, &cancel, &mut progress)?;
        check(&cancel)?;
        transaction
            .execute_batch("CREATE INDEX names ON entries(name);")
            .map_err(sql)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        transaction
            .execute(
                "INSERT INTO info VALUES(1,?1,?2,?3,?4)",
                params![
                    root.as_os_str().as_bytes(),
                    count as i64,
                    skipped as i64,
                    now
                ],
            )
            .map_err(sql)?;
        transaction.commit().map_err(sql)?;
        db.close().map_err(|(_, err)| sql(err))?;
        temp.as_file().sync_all()?;
        check(&cancel)?;
        temp.persist(self.path(&root))
            .map_err(|error| error.error)?;
        Ok(Summary {
            root,
            count,
            skipped,
            updated: now,
        })
    }

    fn populate(
        &self,
        db: &Connection,
        root: &Path,
        cancel: &CancelFlag,
        progress: &mut impl FnMut(usize),
    ) -> Result<(usize, usize), FsError> {
        let anchor = File::open(root)?;
        let mut insert = db
            .prepare("INSERT INTO entries VALUES(?1,?2,?3,?4,?5,?6)")
            .map_err(sql)?;
        let mut path = db
            .prepare("INSERT INTO paths(rowid,path) VALUES(?1,?2)")
            .map_err(sql)?;
        let mut pending = vec![(PathBuf::new(), false, false)];
        let mut count = 0usize;
        let mut skipped = 0usize;
        let cache = self.directory.parent().and_then(|d| d.canonicalize().ok());
        while let Some((relative, hidden, ignored)) = pending.pop() {
            check(cancel)?;
            let (handle, entries) = match read_folder(&anchor, &relative) {
                Ok(result) => result,
                Err(error) if relative.as_os_str().is_empty() => return Err(error.into()),
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            for entry in entries {
                check(cancel)?;
                let Ok(entry) = entry else {
                    skipped += 1;
                    continue;
                };
                let Ok(kind) = entry.file_type() else {
                    skipped += 1;
                    continue;
                };
                let raw = entry.file_name();
                let child = relative.join(&raw);
                if cache.as_ref().is_some_and(|c| root.join(&child) == *c) {
                    continue;
                }
                let name = raw.to_string_lossy();
                let is_hidden = hidden || name.starts_with('.');
                let is_ignored =
                    ignored || (kind.is_dir() && IGNORED_DIRS.contains(&name.as_ref()));
                count += 1;
                insert
                    .execute(params![
                        count as i64,
                        child.as_os_str().as_bytes(),
                        name.to_lowercase(),
                        kind.is_dir(),
                        is_hidden,
                        is_ignored
                    ])
                    .map_err(sql)?;
                path.execute(params![
                    count as i64,
                    child.to_string_lossy().to_lowercase()
                ])
                .map_err(sql)?;
                if count.is_multiple_of(5000) {
                    progress(count);
                }
                if kind.is_dir() {
                    pending.push((child, is_hidden, is_ignored));
                }
            }
            drop(handle);
        }
        Ok((count, skipped))
    }
}

/// All path components are resolved beneath one open root. Linux refuses
/// symlinks, bind mounts and filesystem boundaries even if the tree changes.
#[cfg(target_os = "linux")]
fn read_folder(root: &File, relative: &Path) -> io::Result<(File, fs::ReadDir)> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    // Probe the same operation on "." before accepting any entries. If
    // openat2 is unavailable the old snapshot must survive a failed rebuild.
    let relative = if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    };
    let handle = File::from(openat2(
        root,
        relative,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?);
    let entries = fs::read_dir(format!("/proc/self/fd/{}", handle.as_raw_fd()))?;
    Ok((handle, entries))
}

#[cfg(not(target_os = "linux"))]
fn read_folder(_root: &File, _relative: &Path) -> io::Result<(File, fs::ReadDir)> {
    Err(io::Error::unsupported("filesystem indexing requires Linux"))
}
