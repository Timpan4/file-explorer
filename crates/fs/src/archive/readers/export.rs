use super::*;
use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

pub(in crate::archive) fn unpack(
    file: &File,
    format: Format,
    dir: &Path,
    only: Option<&Path>,
    cancel: &CancelFlag,
) -> io::Result<()> {
    let file = CancelReader {
        inner: BufReader::new(file),
        cancel,
    };
    let mut output = Output {
        dir,
        only,
        seen: HashSet::new(),
        name_bytes: 0,
        total: 0,
        cancel,
    };
    match format {
        Format::Zip => output.zip(file)?,
        Format::Tar => output.tar(file)?,
        Format::Gzip => output.tar(MultiGzDecoder::new(file))?,
        Format::Xz => output.tar(XzReader::new_mem_limit(file, true, 256 * 1024))?,
        Format::Zstd => {
            let frame = StreamingDecoder::new(BufReader::new(file)).map_err(io::Error::other)?;
            output.tar(ZstdReader(Some(frame)))?;
        }
    }
    if let Some(name) = only
        && !dir.join(name).is_file()
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "archive member not found",
        ));
    }
    Ok(())
}

struct Output<'a> {
    dir: &'a Path,
    only: Option<&'a Path>,
    seen: HashSet<PathBuf>,
    name_bytes: usize,
    total: u64,
    cancel: &'a CancelFlag,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

impl Output<'_> {
    fn zip(&mut self, file: impl Read + Seek) -> io::Result<()> {
        let mut archive = zip::unstable::read::ZipIterable::try_new(file, Default::default())?
            .enforce_header_consistency(true);
        if archive.len() > ENTRY_LIMIT {
            return Err(invalid("too many ZIP records"));
        }
        let files = archive.files()?;
        while let Some(member) = files.next() {
            cancellation_error(self.cancel)?;
            let member = member?;
            let separators = Separators::SlashOrBackslash;
            let name = member.name()?.replace('\\', "/");
            let path = Path::new(&name);
            let dir = member.is_dir() && !member.is_symlink();
            if !self.relevant(path, dir)? {
                continue;
            }
            if !safe_member_path(member.name_raw(), separators)
                || member.is_symlink()
                || member
                    .unix_mode()
                    .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000 | 0o040000))
            {
                return Err(invalid("unsafe ZIP entry or unsupported link"));
            }
            let size = member.size();
            if self.prepare(path, dir, size)? {
                let mut reader = member.with_reader(files.reader_mut(), Default::default())?;
                self.write(path, size, &mut reader)?;
            }
        }
        Ok(())
    }

    fn tar(&mut self, file: impl Read) -> io::Result<()> {
        let body = Cell::new(0);
        let mut stream = TarStream::new(
            decoded(file, self.cancel, DECODED_LIMIT),
            self.cancel,
            read_forward,
        );
        stream.body = Some(&body);
        let mut archive = tar::Archive::new(stream);
        for (i, member) in archive.entries_with_seek()?.enumerate() {
            cancellation_error(self.cancel)?;
            if i >= ENTRY_LIMIT {
                return Err(invalid("too many TAR records"));
            }
            let mut member = member?;
            let ty = member.header().entry_type();
            let path = member.path()?.into_owned();
            if !self.relevant(&path, ty.is_dir())? {
                continue;
            }
            if !(ty.is_file() || ty.is_dir()) {
                return Err(invalid("unsupported TAR link or special file"));
            }
            let size = member.size();
            if self.prepare(&path, ty.is_dir(), size)? {
                body.set(size);
                self.write(&path, size, &mut member)?;
                if body.get() != 0 {
                    return Err(invalid("truncated TAR member"));
                }
            }
        }
        let mut rest = archive.into_inner();
        if rest.position < BLOCK {
            return Err(invalid("missing TAR header"));
        }
        io::copy(&mut rest.inner, &mut io::sink())?;
        Ok(())
    }

    fn relevant(&self, path: &Path, directory: bool) -> io::Result<bool> {
        let Some(wanted) = self.only else {
            return Ok(true);
        };
        let path: PathBuf = path
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .collect();
        if path == wanted {
            return if directory {
                Err(invalid("expected a regular archive member"))
            } else {
                Ok(true)
            };
        }
        // Neither another file at a parent component nor children under the
        // selected file can be reconciled with the requested regular member.
        if path.starts_with(wanted) || (!directory && wanted.starts_with(&path)) {
            return Err(invalid("conflicting archive member"));
        }
        Ok(false)
    }

    fn prepare(&mut self, path: &Path, dir: bool, size: u64) -> io::Result<bool> {
        let raw = path.as_os_str().as_bytes();
        if !safe_member_path(raw, Separators::Slash)
            || raw.len() > PATH_BYTES_LIMIT
            || path.components().count() > DEPTH_LIMIT
        {
            return Err(invalid("unsafe archive member path"));
        }
        if path.file_name().is_none() {
            return if dir {
                Ok(false)
            } else {
                Err(invalid("invalid archive member name"))
            };
        }
        self.name_bytes += raw.len();
        if self.name_bytes > crate::archive::index::NAME_BYTES_LIMIT {
            return Err(invalid("archive names exceed 64 MiB"));
        }
        let normalized: PathBuf = path
            .components()
            .filter(|c| matches!(c, std::path::Component::Normal(_)))
            .collect();
        if !self.seen.insert(normalized) {
            return Err(invalid("duplicate archive member"));
        }
        let target = self.dir.join(path);
        if dir {
            fs::create_dir_all(target)?;
            return Ok(false);
        }
        let limit = if self.only.is_some() {
            512 * 1024 * 1024
        } else {
            DECODED_LIMIT
        };
        self.total = self
            .total
            .checked_add(size)
            .filter(|n| *n <= limit)
            .ok_or_else(|| invalid("archive exceeds extraction limit"))?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(true)
    }

    fn write(&self, path: &Path, size: u64, reader: &mut impl Read) -> io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.dir.join(path))?;
        let mut stream = decoded(reader, self.cancel, size);
        if io::copy(&mut stream, &mut out)? != size {
            return Err(invalid("incomplete archive member"));
        }
        out.sync_all()
    }
}
