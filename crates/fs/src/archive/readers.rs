#[cfg(target_os = "linux")]
mod export;
use super::index::{Separators, safe_member_path, skip_member};
use super::{Format, Index};
use crate::CancelFlag;
#[cfg(target_os = "linux")]
pub(super) use export::unpack;
use file_explorer_core::{EntryKind, Metadata};
use flate2::read::MultiGzDecoder;
use lzma_rust2::XzReader;
use ruzstd::decoding::{FrameDecoder, StreamingDecoder};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, UNIX_EPOCH};

const READ_CHUNK: usize = 1024 * 1024;
#[cfg(target_os = "linux")]
pub(super) const PATH_BYTES_LIMIT: usize = 4096;
#[cfg(target_os = "linux")]
pub(super) const DEPTH_LIMIT: usize = 128;
pub(super) const ENTRY_LIMIT: usize = 1_000_000;
// A streaming decoder must visit every TAR body to find the next header. Allow
// multi-gigabyte backups while bounding the work one browse can do.
pub(super) const DECODED_LIMIT: u64 = 16 * 1024 * 1024 * 1024;

pub(super) struct Limits {
    pub entries: usize,
    pub decoded_bytes: u64,
}

pub(super) fn read(
    file: File,
    path: &Path,
    format: Format,
    cancel: &CancelFlag,
) -> io::Result<Index> {
    read_with_limits(
        file,
        path,
        format,
        cancel,
        Limits {
            entries: ENTRY_LIMIT,
            decoded_bytes: DECODED_LIMIT,
        },
    )
}

pub(super) fn read_with_limits(
    file: File,
    path: &Path,
    format: Format,
    cancel: &CancelFlag,
    limits: Limits,
) -> io::Result<Index> {
    let file = CancelReader {
        inner: BufReader::new(file),
        cancel,
    };
    match format {
        Format::Zip => read_zip(file, path, limits.entries),
        Format::Tar => read_plain_tar(file, path, cancel, limits),
        Format::Gzip => read_compressed_tar(MultiGzDecoder::new(file), path, cancel, limits),
        Format::Xz => read_compressed_tar(
            XzReader::new_mem_limit(file, true, 256 * 1024),
            path,
            cancel,
            limits,
        ),
        Format::Zstd => {
            let frame = StreamingDecoder::new(BufReader::new(file)).map_err(io::Error::other)?;
            read_compressed_tar(ZstdReader(Some(frame)), path, cancel, limits)
        }
    }
}

fn read_zip<R: Read + Seek>(
    file: CancelReader<'_, R>,
    path: &Path,
    entry_limit: usize,
) -> io::Result<Index> {
    let cancel = file.cancel;
    // The iterable reader parses one central-directory record at a time and
    // keeps duplicate names, so the cap counts every record before parsing any.
    let mut archive = zip::unstable::read::ZipIterable::try_new(file, Default::default())?;
    let mut index = Index::new(entry_limit);
    index.check_entry_count(archive.len())?;
    for member in archive.files()? {
        cancellation_error(cancel)?;
        let member = member?;
        let kind = if member.is_symlink() {
            EntryKind::Symlink
        } else if member.is_dir() {
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        let modified = member
            .last_modified()
            .and_then(|date| time::PrimitiveDateTime::try_from(date).ok())
            .map(|date| date.assume_utc().into());
        // The extra Unicode name must not hide an unsafe raw name.
        if !safe_member_path(member.name_raw(), Separators::SlashOrBackslash) {
            skip_member(member.name_raw(), path);
            continue;
        }
        let name = member.name()?;
        index.add(
            name.as_bytes(),
            Separators::SlashOrBackslash,
            kind,
            Metadata {
                size: member.size(),
                modified,
            },
            path,
        )?;
    }
    Ok(index)
}

fn read_plain_tar(
    file: CancelReader<'_, BufReader<File>>,
    path: &Path,
    cancel: &CancelFlag,
    limits: Limits,
) -> io::Result<Index> {
    let end = file.inner.get_ref().metadata()?.len();
    let stream = TarStream::new(
        decoded(file, cancel, limits.decoded_bytes),
        cancel,
        seek_forward,
    )
    .with_end(end);
    let (index, _) = read_tar(stream, path, cancel, limits.entries)?;
    Ok(index)
}

pub(super) fn read_compressed_tar(
    decoder: impl Read,
    path: &Path,
    cancel: &CancelFlag,
    limits: Limits,
) -> io::Result<Index> {
    let stream = TarStream::new(
        decoded(decoder, cancel, limits.decoded_bytes),
        cancel,
        read_forward,
    );
    let (index, mut rest) = read_tar(stream, path, cancel, limits.entries)?;
    // The tar iterator stops at the terminator. Finish reading to validate the
    // compression stream's trailer, including checksums.
    io::copy(&mut rest, &mut io::sink())?;
    Ok(index)
}

fn read_tar<R: Read>(
    stream: TarStream<'_, R>,
    path: &Path,
    cancel: &CancelFlag,
    entry_limit: usize,
) -> io::Result<(Index, R)> {
    let mut archive = tar::Archive::new(stream);
    let mut index = Index::new(entry_limit);
    for member in archive.entries_with_seek()? {
        cancellation_error(cancel)?;
        let member = member?;
        let header = member.header();
        let kind = if header.entry_type().is_dir() {
            EntryKind::Directory
        } else if header.entry_type().is_symlink() {
            EntryKind::Symlink
        } else {
            EntryKind::File
        };
        let modified = header
            .mtime()
            .ok()
            .and_then(|seconds| UNIX_EPOCH.checked_add(Duration::from_secs(seconds)));
        index.add(
            &member.path_bytes(),
            Separators::Slash,
            kind,
            Metadata {
                size: member.size(),
                modified,
            },
            path,
        )?;
    }
    let stream = archive.into_inner();
    // A tar stream needs at least one header or end-of-archive block.
    if stream.position < BLOCK {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "failed to fill whole buffer",
        ));
    }
    Ok((index, stream.inner))
}

fn decoded<R: Read>(inner: R, cancel: &CancelFlag, limit: u64) -> DecodedReader<'_, R> {
    DecodedReader {
        inner,
        cancel,
        limit,
        remaining: limit,
    }
}

const BLOCK: u64 = 512;
// The parser holds header records in memory: GNU long names and links, PAX
// records, and GNU sparse maps. Real ones are a few kilobytes. A sparse map
// past this limit (tens of thousands of regions in one file) is refused too.
const RECORD_LIMIT: u64 = 1024 * 1024;

/// Feeds the tar parser through `entries_with_seek`, which skips every member
/// body with a forward seek before it reads the next header. Every read
/// between two seeks is therefore a header record that the parser holds, and
/// a bound on those reads bounds its memory.
struct TarStream<'a, R> {
    inner: R,
    cancel: &'a CancelFlag,
    forward: fn(&mut R, u64) -> io::Result<()>,
    position: u64,
    end: Option<u64>,
    since_seek: u64,
    record_limit: u64,
    body: Option<&'a std::cell::Cell<u64>>,
}

impl<'a, R: Read> TarStream<'a, R> {
    fn new(inner: R, cancel: &'a CancelFlag, forward: fn(&mut R, u64) -> io::Result<()>) -> Self {
        Self {
            inner,
            cancel,
            forward,
            position: 0,
            end: None,
            since_seek: 0,
            record_limit: RECORD_LIMIT,
            body: None,
        }
    }

    fn with_end(self, end: u64) -> Self {
        Self {
            end: Some(end),
            ..self
        }
    }
}

impl<R: Read> Read for TarStream<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        cancellation_error(self.cancel)?;
        // Only the export path reads member bodies. It grants the exact
        // declared byte count after the parser returns a validated header.
        if let Some(body) = self.body
            && body.get() > 0
        {
            let max = usize::try_from(body.get())
                .unwrap_or(usize::MAX)
                .min(buf.len());
            let n = self.inner.read(&mut buf[..max])?;
            body.set(body.get() - n as u64);
            if body.get() == 0 {
                self.since_seek = 0;
            }
            self.position += n as u64;
            return Ok(n);
        }
        // One header block plus one record, and one byte to detect an overrun.
        let allowed = (BLOCK + self.record_limit).saturating_sub(self.since_seek) + 1;
        let request = buf
            .len()
            .min(usize::try_from(allowed).unwrap_or(usize::MAX));
        let count = self.inner.read(&mut buf[..request])?;
        self.since_seek += count as u64;
        if self.since_seek > BLOCK + self.record_limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "TAR header record limit of {} bytes exceeded",
                    self.record_limit
                ),
            ));
        }
        self.position += count as u64;
        Ok(count)
    }
}

impl<R: Read> Seek for TarStream<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        cancellation_error(self.cancel)?;
        let SeekFrom::Current(amount) = pos else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "tar streams only seek forward",
            ));
        };
        let amount = u64::try_from(amount).map_err(|_| {
            io::Error::new(io::ErrorKind::Unsupported, "tar streams only seek forward")
        })?;
        let target = self
            .position
            .checked_add(amount)
            .filter(|target| self.end.is_none_or(|end| *target <= end))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "unexpected EOF during skip")
            })?;
        (self.forward)(&mut self.inner, amount)?;
        self.position = target;
        self.since_seek = 0;
        Ok(target)
    }
}

fn seek_forward<R: Read + Seek>(
    reader: &mut DecodedReader<'_, CancelReader<'_, BufReader<R>>>,
    amount: u64,
) -> io::Result<()> {
    let amount = i64::try_from(amount)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "seek position out of bounds"))?;
    reader.inner.inner.seek_relative(amount)
}

fn read_forward<R: Read>(reader: &mut R, amount: u64) -> io::Result<()> {
    let skipped = io::copy(&mut reader.take(amount), &mut io::sink())?;
    if skipped < amount {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "unexpected EOF during skip",
        ));
    }
    Ok(())
}

struct DecodedReader<'a, R> {
    inner: R,
    cancel: &'a CancelFlag,
    limit: u64,
    remaining: u64,
}

impl<R: Read> Read for DecodedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        cancellation_error(self.cancel)?;
        // Probe one byte past the budget to allow a stream ending exactly at it.
        let probe = self.remaining.saturating_add(1);
        let request = buf
            .len()
            .min(READ_CHUNK)
            .min(usize::try_from(probe).unwrap_or(usize::MAX));
        let count = self.inner.read(&mut buf[..request])?;
        if count as u64 > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("decoded byte limit of {} bytes exceeded", self.limit),
            ));
        }
        self.remaining -= count as u64;
        Ok(count)
    }
}

struct ZstdReader<R: BufRead>(Option<StreamingDecoder<R, FrameDecoder>>);

impl<R: BufRead> Read for ZstdReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while let Some(frame) = &mut self.0 {
            let count = frame.read(buf)?;
            if count != 0 {
                return Ok(count);
            }
            if let Some(expected) = frame.decoder.get_checksum_from_data()
                && frame.decoder.get_calculated_checksum() != Some(expected)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "zstd checksum mismatch",
                ));
            }
            if let Some(frame) = self.0.take() {
                let (mut reader, decoder) = frame.into_parts();
                if !reader.fill_buf()?.is_empty() {
                    self.0 = Some(
                        StreamingDecoder::new_with_decoder(reader, decoder)
                            .map_err(io::Error::other)?,
                    );
                }
            }
        }
        Ok(0)
    }
}

struct CancelReader<'a, R> {
    inner: R,
    cancel: &'a CancelFlag,
}

impl<R: Read> Read for CancelReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        cancellation_error(self.cancel)?;
        self.inner.read(buf)
    }
}

impl<R: Seek> Seek for CancelReader<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        cancellation_error(self.cancel)?;
        self.inner.seek(pos)
    }
}

fn cancellation_error(cancel: &CancelFlag) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::other("cancelled"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoded_reads_check_cancellation_between_bounded_chunks() {
        struct FirstReadCancels<'a>(&'a CancelFlag);

        impl Read for FirstReadCancels<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                assert!(buf.len() <= READ_CHUNK);
                assert!(!self.0.swap(true, Ordering::Relaxed));
                buf.fill(0);
                Ok(buf.len())
            }
        }

        let cancel = CancelFlag::default();
        let mut reader = DecodedReader {
            inner: FirstReadCancels(&cancel),
            cancel: &cancel,
            limit: DECODED_LIMIT,
            remaining: DECODED_LIMIT,
        };
        let mut buf = vec![0; READ_CHUNK + 1];
        assert_eq!(reader.read(&mut buf).unwrap(), READ_CHUNK);
        assert_eq!(reader.read(&mut buf).unwrap_err().to_string(), "cancelled");
    }
}
