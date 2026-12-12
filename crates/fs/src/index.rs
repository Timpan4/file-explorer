//! Explicit filesystem snapshots. Each root has one atomically published SQLite
//! database. Readers keep using the previous snapshot throughout a rebuild.
mod build;
#[cfg(test)]
mod tests;

use crate::{CancelFlag, FsError, SearchOptions, cache, properties::hex};
use file_explorer_core::{SearchCandidate, SearchHit, search::TopHits};
use rusqlite::{Connection, OpenFlags, params};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, atomic::Ordering};

#[derive(Clone, Debug)]
pub struct Index {
    directory: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub root: PathBuf,
    pub count: usize,
    pub skipped: usize,
    pub updated: i64,
}

#[derive(Clone, Debug)]
pub struct UnavailableIndex {
    id: String,
    stamp: crate::recovery::Stamp,
}

impl UnavailableIndex {
    fn capture(path: &Path) -> Option<Self> {
        let id = path.file_stem()?.to_str()?;
        if id.len() != 64 || !id.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')) {
            return None;
        }
        let meta = path.symlink_metadata().ok()?;
        meta.is_file().then(|| Self {
            id: id.to_owned(),
            stamp: crate::recovery::Stamp::from(&meta),
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}

#[derive(Default, Debug)]
pub struct Results {
    pub hits: Vec<SearchHit>,
    pub roots: Vec<Summary>,
    pub failed: usize,
    pub errors: Vec<String>,
    pub unavailable: Vec<UnavailableIndex>,
    pub limited: bool,
}

fn sql(error: rusqlite::Error) -> FsError {
    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) {
        return FsError::Cancelled;
    }
    io::Error::other(error).into()
}

fn invalid_snapshot(error: &FsError) -> bool {
    let FsError::Io(error) = error else {
        return false;
    };
    if error.kind() == io::ErrorKind::InvalidData {
        return true;
    }
    let Some(sql) = error
        .get_ref()
        .and_then(|e| e.downcast_ref::<rusqlite::Error>())
    else {
        return false;
    };
    matches!(
        sql,
        rusqlite::Error::QueryReturnedNoRows | rusqlite::Error::InvalidColumnType(..)
    ) || matches!(
        sql.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

fn check(cancel: &CancelFlag) -> Result<(), FsError> {
    if cancel.load(Ordering::Relaxed) {
        Err(FsError::Cancelled)
    } else {
        Ok(())
    }
}

fn path_from_row(bytes: Vec<u8>) -> PathBuf {
    std::ffi::OsString::from_vec(bytes).into()
}

fn summary(db: &Connection) -> Result<Summary, FsError> {
    let columns:i64=db.query_row("SELECT count(*) FROM pragma_table_info('info') WHERE name IN ('version','root','count','skipped','updated')",[],|row|row.get(0)).map_err(sql)?;
    if columns != 5 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing or incompatible index metadata",
        )
        .into());
    }
    db.query_row(
        "SELECT root, count, skipped, updated FROM info WHERE version=1",
        [],
        |row| {
            Ok(Summary {
                root: path_from_row(row.get(0)?),
                count: row.get::<_, u32>(1)? as usize,
                skipped: row.get::<_, u32>(2)? as usize,
                updated: row.get(3)?,
            })
        },
    )
    .map_err(sql)
}

fn reader(path: &Path) -> Result<Connection, FsError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(path, flags).map_err(sql)?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
        .map_err(sql)?;
    Ok(db)
}

impl Index {
    pub fn new(cache: &Path) -> Self {
        Self {
            directory: cache.join("indexes"),
        }
    }

    fn filename(root: &Path) -> String {
        let hash = hex(&Sha256::digest(root.as_os_str().as_bytes()));
        format!("{hash}.sqlite")
    }

    fn path(&self, root: &Path) -> PathBuf {
        self.directory.join(Self::filename(root))
    }

    fn check_directory(&self, locked: &File) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let expected = locked.metadata()?;
        let current = self.directory.symlink_metadata()?;
        if expected.dev() != current.dev() || expected.ino() != current.ino() {
            return Err(io::Error::other("the index directory changed"));
        }
        Ok(())
    }

    fn exclusive(&self) -> Result<File, FsError> {
        cache::prepare(&self.directory)?;
        use std::os::unix::fs::OpenOptionsExt;
        let dir = File::options()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::DIRECTORY).bits() as i32,
            )
            .open(&self.directory)?;
        dir.try_lock().map_err(|error| match error {
            fs::TryLockError::WouldBlock => io::Error::other("an index update is already running"),
            fs::TryLockError::Error(error) => error,
        })?;
        Ok(dir)
    }

    fn databases(&self, cancel: &CancelFlag) -> Result<Vec<PathBuf>, FsError> {
        check(cancel)?;
        let dir = match fs::read_dir(&self.directory) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut files = Vec::new();
        for entry in dir {
            check(cancel)?;
            let item = entry?;
            let path = item.path();
            if path.extension().is_some_and(|ext| ext == "sqlite") && item.file_type()?.is_file() {
                files.push(path);
            }
        }
        // Root summaries and hits are ranked after the scan.
        Ok(files)
    }

    pub fn forget(&self, root: &Path) -> Result<(), FsError> {
        let locked = self.exclusive()?;
        let folder = crate::transfer::publish::fd_path(&locked);
        // Prefer the catalog key, which works even after an unmount.
        let key = if root.is_absolute() && folder.join(Self::filename(root)).try_exists()? {
            root.to_owned()
        } else {
            root.canonicalize()?
        };
        self.check_directory(&locked)?;
        fs::remove_file(folder.join(Self::filename(&key)))?;
        Ok(())
    }

    pub fn forget_unavailable(&self, snapshot: &UnavailableIndex) -> Result<(), FsError> {
        let dir = self.exclusive()?;
        let path = crate::transfer::publish::fd_path(&dir).join(format!("{}.sqlite", snapshot.id));
        crate::recovery::guarded::take(&path, snapshot.stamp, |slot| {
            fs::remove_file(slot)?;
            Ok(())
        })
    }

    /// Prefix search for one or two characters, then substring search over
    /// normalized paths. The original Unix bytes remain the identity.
    pub fn query(
        &self,
        text: &str,
        options: SearchOptions,
        cancel: Arc<CancelFlag>,
    ) -> Result<Results, FsError> {
        let mut results = Results::default();
        let needle = text.trim().to_lowercase();
        let limit = options.max_results.unwrap_or(500).clamp(1, 5000);
        let mut ranked = TopHits::new(&needle, limit);
        for path in self.databases(&cancel)? {
            check(&cancel)?;
            let snapshot = if needle.is_empty() {
                UnavailableIndex::capture(&path)
            } else {
                None
            };
            let result = (|| {
                let mut db = reader(&path)?;
                check(&cancel)?;
                let stop = cancel.clone();
                db.progress_handler(2000, Some(move || stop.load(Ordering::Relaxed)))
                    .map_err(sql)?;
                let info = summary(&db)?;
                check(&cancel)?;
                if !info.root.is_absolute() || self.path(&info.root) != path {
                    return Err(
                        io::Error::new(io::ErrorKind::InvalidData, "invalid index root").into(),
                    );
                }

                let rows = lookup(&db, &info.root, &needle, options, limit, &cancel)?;
                Ok::<_, FsError>((info, rows))
            })();
            check(&cancel)?;
            let (info, rows) = match result {
                Ok(data) => data,
                Err(error) => {
                    results.failed += 1;
                    let invalid = invalid_snapshot(&error);
                    let advice = if invalid {
                        "Invalid snapshot"
                    } else {
                        "Retry later"
                    };
                    let label = path.file_stem().unwrap_or_default().to_string_lossy();
                    results
                        .errors
                        .push(format!("{advice} · {:.12} · {error}", label));
                    if invalid {
                        results.unavailable.extend(snapshot);
                    }
                    continue;
                }
            };
            results.roots.push(info);
            ranked.merge(rows).map_err(FsError::InvalidName)?;
        }
        results.unavailable.sort_by(|a, b| a.id.cmp(&b.id));
        results.roots.sort_by(|a, b| a.root.cmp(&b.root));
        check(&cancel)?;
        (results.hits, results.limited) = ranked.finish();
        check(&cancel)?;
        Ok(results)
    }
}

// SQLite BINARY compares UTF-8 bytes in scalar order. Carry across a
// trailing maximum scalar and skip the surrogate range.
fn prefix_end(needle: &str) -> Option<String> {
    let mut end = needle.to_owned();
    while let Some(last) = end.pop() {
        if last != char::MAX {
            end.push(char::from_u32(last as u32 + 1).unwrap_or('\u{e000}'));
            return Some(end);
        }
    }
    None
}

fn lookup(
    db: &Connection,
    root: &Path,
    needle: &str,
    options: SearchOptions,
    limit: usize,
    cancel: &CancelFlag,
) -> Result<TopHits, FsError> {
    let mut found = TopHits::new(needle, limit);
    if needle.is_empty() {
        return Ok(found);
    }
    let upper = prefix_end(needle);
    // Keep the ordinary range fully indexable, even for one-letter queries.
    let prefix = if upper.is_some() {
        "SELECT raw, directory FROM entries WHERE name>=?1 AND name<?2
         AND (?3 OR NOT hidden) AND (?4 OR NOT ignored)"
    } else {
        "SELECT raw, directory FROM entries WHERE name>=?1 AND ?2 IS NULL
         AND (?3 OR NOT hidden) AND (?4 OR NOT ignored)"
    };
    let substring = "SELECT raw, directory FROM paths JOIN entries ON entries.id=paths.rowid
        WHERE paths MATCH ?1 AND instr(name,?2)!=1 AND (?3 OR NOT hidden) AND (?4 OR NOT ignored)";
    let phrase = format!("\"{}\"", needle.replace('"', "\"\""));
    for (statement, a, b) in [
        (prefix, needle, upper.as_deref()),
        (substring, phrase.as_str(), Some(needle)),
    ] {
        if statement == substring && needle.chars().count() < 3 {
            break;
        }
        let mut stmt = db.prepare(statement).map_err(sql)?;
        let mut rows = stmt
            .query(params![
                a,
                b,
                options.include_hidden,
                options.include_ignored
            ])
            .map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            check(cancel)?;
            let relative = path_from_row(row.get(0).map_err(sql)?);
            if relative
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            {
                continue;
            }
            let Some(name) = relative.file_name() else {
                continue;
            };
            let raw_path = root.join(&relative);
            found.consider(SearchCandidate {
                file_name: name.to_string_lossy().into_owned(),
                rel_path: relative.to_string_lossy().into_owned(),
                parent_rel: raw_path.parent().unwrap_or(root).display().to_string(),
                raw_path,
                is_dir: row.get(1).map_err(sql)?,
            });
        }
    }
    Ok(found)
}
