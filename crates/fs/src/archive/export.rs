//! New archives and extracted trees are published under unused names only.
use super::{Stamp, check_cancel, open_archive, readers, resolve};
use crate::{CancelFlag, FsError, transfer::publish::rename_noreplace};
use file_explorer_core::keep_both_name;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use tempfile::{Builder, TempDir};
use zip::{ZipWriter, write::SimpleFileOptions};

fn publish(
    staged: &Path,
    folder: &Path,
    name: OsString,
    is_dir: bool,
    cancel: &CancelFlag,
) -> Result<PathBuf, FsError> {
    for i in 1..=10_000 {
        check_cancel(cancel)?;
        let output = if i == 1 {
            folder.join(&name)
        } else {
            folder.join(keep_both_name(&name, is_dir, i))
        };
        match rename_noreplace(staged, &output) {
            Ok(()) => return Ok(output),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(FsError::AlreadyExists(name.to_string_lossy().into_owned()))
}

pub fn extract(path: &Path, cancel: &CancelFlag) -> Result<PathBuf, FsError> {
    check_cancel(cancel)?;
    let (key, format) = resolve(path)
        .filter(|(k, _)| k.path == path)
        .ok_or(FsError::InvalidName("select a ZIP or TAR archive"))?;
    let folder = path
        .parent()
        .ok_or(FsError::InvalidName("missing parent"))?;
    let temp = Builder::new()
        .prefix(".file-explorer-extract-")
        .tempdir_in(folder)?;
    let staged = temp.path().join("tree");
    fs::create_dir(&staged)?;
    let file = open_archive(path)?;
    if !file.metadata()?.is_file() {
        return Err(key.error("expected a regular file"));
    }
    let result = readers::unpack(file, format, &staged, None, cancel);
    check_cancel(cancel)?;
    result.map_err(|e| key.error(e))?;
    if Stamp::of(&path.metadata()?) != key.stamp {
        return Err(key.error("archive changed during extraction"));
    }
    let mut name = path.file_stem().unwrap_or_default();
    if let Some(stem) = Path::new(name).file_stem()
        && Path::new(name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("tar"))
    {
        name = stem;
    }
    let name = if Path::new(name).file_name() != Some(name) {
        OsString::from("Extracted")
    } else {
        name.to_owned()
    };
    publish(&staged, folder, name, true, cancel)
}

pub struct OpenCopy {
    _dir: TempDir,
    version: super::Key,
    copy_stamp: Stamp,
    pub source: PathBuf,
    pub path: PathBuf,
}

impl OpenCopy {
    /// The archive can be rewritten or the temporary file replaced while the
    /// tab stays open. Check both versions before launching an earlier copy.
    pub fn current(&self) -> bool {
        resolve(&self.source).is_some_and(|(key, _)| key == self.version)
            && self
                .path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && Stamp::of(&m) == self.copy_stamp)
    }
}

pub fn open_member(path: &Path, cancel: &CancelFlag) -> Result<OpenCopy, FsError> {
    check_cancel(cancel)?;
    let (key, format) = resolve(path).ok_or(FsError::InvalidName("archive not found"))?;
    let member = path
        .strip_prefix(&key.path)
        .map_err(|_| FsError::InvalidName("invalid member"))?;
    if member.as_os_str().is_empty()
        || member
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(FsError::InvalidName("invalid member"));
    }
    let dir = Builder::new().prefix("file-explorer-view-").tempdir()?;
    let file = open_archive(&key.path)?;
    if !file.metadata()?.is_file() {
        return Err(key.error("expected a regular file"));
    }
    let result = readers::unpack(file, format, dir.path(), Some(member), cancel);
    check_cancel(cancel)?;
    result.map_err(|e| key.error(e))?;
    if Stamp::of(&key.path.metadata()?) != key.stamp {
        return Err(key.error("archive changed while opening"));
    }
    let source = path.to_owned();
    let path = dir.path().join(member);
    let mut permissions = path.metadata()?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions)?;
    Ok(OpenCopy {
        _dir: dir,
        version: key,
        copy_stamp: Stamp::of(&path.symlink_metadata()?),
        path,
        source,
    })
}

pub fn compress(sources: &[PathBuf], cancel: &CancelFlag) -> Result<PathBuf, FsError> {
    check_cancel(cancel)?;
    let first = sources
        .first()
        .ok_or(FsError::InvalidName("select files to compress"))?;
    let folder = first
        .parent()
        .ok_or(FsError::InvalidName("missing parent folder"))?;
    if sources
        .iter()
        .any(|p| p.parent() != Some(folder) || p.file_name().is_none())
    {
        return Err(FsError::InvalidName("select items in one folder"));
    }
    let temp = Builder::new()
        .prefix(".file-explorer-zip-")
        .tempfile_in(folder)?;
    let mut zip = ZipWriter::new(BufWriter::new(temp.as_file()));
    let mut stack = sources.to_vec();
    let mut count = 0;
    while let Some(path) = stack.pop() {
        check_cancel(cancel)?;
        let relative = path
            .strip_prefix(folder)
            .map_err(|_| FsError::InvalidName("item outside source"))?;
        let name = relative
            .to_str()
            .filter(|s| {
                !s.contains('\\')
                    && super::index::safe_member_path(
                        s.as_bytes(),
                        super::index::Separators::SlashOrBackslash,
                    )
            })
            .ok_or(FsError::InvalidName(
                "ZIP needs unambiguous UTF-8 filenames",
            ))?;
        count += 1;
        if count > 1_000_000 || relative.components().count() > 128 {
            return Err(FsError::InvalidName("too many archived entries"));
        }
        let metadata = path.symlink_metadata()?;
        let options = SimpleFileOptions::default().unix_permissions(metadata.mode() & 0o777);
        if metadata.is_dir() {
            zip.add_directory(name, options).map_err(io::Error::other)?;
            for entry in fs::read_dir(&path)? {
                if stack.len() + count >= 1_000_000 {
                    return Err(FsError::InvalidName("too many archived entries"));
                }
                stack.push(entry?.path());
            }
        } else if metadata.is_file() {
            zip.start_file(
                name,
                options.large_file(metadata.len() >= u64::from(u32::MAX)),
            )
            .map_err(io::Error::other)?;
            let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(flags.bits() as i32)
                .open(&path)?;
            let mut reader = BufReader::new(file);
            if Stamp::of(&reader.get_ref().metadata()?) != Stamp::of(&metadata) {
                return Err(FsError::InvalidName("input changed"));
            }
            let mut buffer = [0; 65536];
            let mut remaining = metadata.len();
            loop {
                check_cancel(cancel)?;
                let n = reader.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                remaining = remaining
                    .checked_sub(n as u64)
                    .ok_or(FsError::InvalidName("file grew during compression"))?;
                zip.write_all(&buffer[..n])?;
            }
            if remaining != 0 || Stamp::of(&reader.get_ref().metadata()?) != Stamp::of(&metadata) {
                return Err(FsError::InvalidName("input changed during compression"));
            }
        } else {
            return Err(FsError::InvalidName(
                "ZIP creation skips no items. Deselect links or special files",
            ));
        }
    }
    zip.finish().map_err(io::Error::other)?.flush()?;
    temp.as_file().sync_all()?;
    let mut name = if sources.len() == 1 {
        first.file_name().unwrap_or_default().to_owned()
    } else {
        OsString::from("Archive")
    };
    name.push(".zip");
    publish(temp.path(), folder, name, false, cancel)
}
