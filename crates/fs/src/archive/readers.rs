use super::index::Separators;
use super::{Format, Index};
use crate::CancelFlag;
use file_explorer_core::{EntryKind, Metadata};
use flate2::read::MultiGzDecoder;
use lzma_rust2::XzReader;
use ruzstd::decoding::{FrameDecoder, StreamingDecoder};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, UNIX_EPOCH};

pub(super) fn read(
    file: File,
    path: &Path,
    format: Format,
    cancel: &CancelFlag,
) -> io::Result<Index> {
    let file = CancelReader {
        inner: BufReader::new(file),
        cancel,
    };
    match format {
        Format::Zip => read_zip(file, path),
        Format::Tar => read_tar(file, path, cancel),
        Format::Gzip => read_tar(MultiGzDecoder::new(file), path, cancel),
        Format::Xz => read_tar(
            XzReader::new_mem_limit(file, true, 256 * 1024),
            path,
            cancel,
        ),
        Format::Zstd => {
            let frame = StreamingDecoder::new(BufReader::new(file)).map_err(io::Error::other)?;
            read_tar(ZstdReader(Some(frame)), path, cancel)
        }
    }
}

fn read_zip<R: Read + Seek>(file: CancelReader<'_, R>, path: &Path) -> io::Result<Index> {
    let cancel = file.cancel;
    let archive = zip::ZipArchive::new(file)?;
    let mut index = Index::new();
    for number in 0..archive.len() {
        cancellation_error(cancel)?;
        let member = archive.by_index_data(number)?;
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
        if !super::index::safe_member_path(member.name_raw(), path) {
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
        );
    }
    Ok(index)
}

fn read_tar(reader: impl Read, path: &Path, cancel: &CancelFlag) -> io::Result<Index> {
    let mut reader = CancelReader {
        inner: reader,
        cancel,
    };
    // A tar stream needs at least one header or end-of-archive block.
    let mut first = [0; 512];
    reader.read_exact(&mut first)?;
    let mut archive = tar::Archive::new(first.as_slice().chain(reader));
    let mut index = Index::new();
    for member in archive.entries()? {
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
        );
    }
    // The tar iterator stops at the terminator. Finish reading to validate the
    // compression stream's trailer, including checksums.
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    Ok(index)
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
