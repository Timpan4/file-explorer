use super::*;
use file_explorer_core::EntryKind;
use std::io::{Cursor, Read as _, Write as _};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, UNIX_EPOCH};

const BODY: &[u8] = b"hello";
const DATE: u64 = 1_700_000_000;

fn write_zip() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::from_date_and_time(2023, 11, 14, 22, 13, 20).unwrap());
    for name in [
        "dir/./inner//file.txt",
        "../escape",
        "/absolute",
        "C:\\outside",
        "nul\0name",
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(BODY).unwrap();
    }
    zip.add_symlink("link", "dir", options).unwrap();
    zip.start_file("link/unreachable", options).unwrap();
    zip.write_all(BODY).unwrap();
    zip.finish().unwrap().into_inner()
}

fn write_tar() -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(BODY.len() as u64);
    header.set_mtime(DATE);
    header.set_entry_type(tar::EntryType::Regular);
    tar.append_data(&mut header, "dir/inner/file.txt", BODY)
        .unwrap();

    // append_data rejects traversal paths before writing. Set the header bytes
    // directly to simulate what an archive from an untrusted source can contain.
    let bytes = header.as_mut_bytes();
    bytes[..100].fill(0);
    bytes[..9].copy_from_slice(b"../escape");
    header.set_cksum();
    tar.append(&header, BODY).unwrap();

    header.set_size(0);
    header.set_entry_type(tar::EntryType::Symlink);
    tar.append_link(&mut header, "link", "dir").unwrap();
    header.set_entry_type(tar::EntryType::Link);
    tar.append_link(&mut header, "hardlink", "dir/inner/file.txt")
        .unwrap();
    header.set_entry_type(tar::EntryType::Fifo);
    tar.append_data(&mut header, "fifo", &[][..]).unwrap();
    header.set_entry_type(tar::EntryType::Char);
    header.set_device_major(1).unwrap();
    header.set_device_minor(3).unwrap();
    tar.append_data(&mut header, "device", &[][..]).unwrap();
    tar.into_inner().unwrap()
}

fn gzip(tar: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(tar).unwrap();
    encoder.finish().unwrap()
}

fn xz(tar: &[u8]) -> Vec<u8> {
    let mut encoder =
        lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::default()).unwrap();
    encoder.write_all(tar).unwrap();
    encoder.finish().unwrap()
}

fn zstd(tar: &[u8]) -> Vec<u8> {
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};
    // An ordinary tar stream can span multiple zstd frames.
    let mut compressed = compress_to_vec(&tar[..717], CompressionLevel::Fastest);
    compressed.extend(compress_to_vec(&tar[717..], CompressionLevel::Fastest));
    compressed
}

#[test]
fn lists_supported_formats_and_aliases_in_two_passes() {
    let temp = tempfile::tempdir().unwrap();
    let tar = write_tar();
    let gz = gzip(&tar);
    let xz = xz(&tar);
    let zst = zstd(&tar);
    let cancel = AtomicBool::new(false);
    for (name, bytes) in [
        ("fixture.ZIP", write_zip().as_slice()),
        ("fixture.tar", tar.as_slice()),
        ("fixture.tar.gz", gz.as_slice()),
        ("fixture.tgz", gz.as_slice()),
        ("fixture.tar.xz", xz.as_slice()),
        ("fixture.txz", xz.as_slice()),
        ("fixture.tar.zst", zst.as_slice()),
        ("fixture.tzst", zst.as_slice()),
    ] {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        let (root, source) = list_location(&path, &cancel).unwrap();
        assert_eq!(source.archive_path(), Some(path.as_path()));
        assert_eq!(
            root.iter().find(|e| e.name == "dir").unwrap().kind,
            EntryKind::Directory
        );
        assert_eq!(
            root.iter().find(|e| e.name == "link").unwrap().kind,
            EntryKind::Symlink
        );
        assert_eq!(root.len(), if name.ends_with("ZIP") { 2 } else { 5 });
        if !name.ends_with("ZIP") {
            for name in ["device", "fifo", "hardlink"] {
                assert_eq!(
                    root.iter().find(|e| e.name == name).unwrap().kind,
                    EntryKind::File
                );
            }
        }
        assert!(matches!(
            list_location(&path.join("link"), &cancel),
            Err(FsError::Archive { .. })
        ));
        assert!(matches!(
            list_location(&path.join("dir/../dir"), &cancel),
            Err(FsError::Archive { .. })
        ));

        let (entries, source) = list_location(&path.join("dir/inner"), &cancel).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "file.txt");
        assert_eq!(entries[0].kind, EntryKind::File);
        assert!(entries[0].metadata.is_none());
        let metadata = source.read_metadata(&entries, &cancel).unwrap()[0].unwrap();
        assert_eq!(metadata.size, BODY.len() as u64);
        assert_eq!(
            metadata.modified,
            UNIX_EPOCH.checked_add(Duration::from_secs(DATE))
        );
    }
}

#[test]
fn reports_corrupt_archives_and_respects_cancellation() {
    let temp = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    for name in [
        "broken.zip",
        "broken.tar",
        "broken.tar.gz",
        "broken.tar.xz",
        "broken.tar.zst",
    ] {
        let path = temp.path().join(name);
        fs::write(&path, b"wrong format").unwrap();
        let Err(error) = list_location(&path, &cancel) else {
            panic!("opened {name}");
        };
        assert!(
            error
                .to_string()
                .starts_with(&format!("Could not open archive {}:", path.display()))
        );
    }

    let path = temp.path().join("archive.tar");
    fs::write(&path, write_tar()).unwrap();
    let (_, source) = list_location(&path, &cancel).unwrap();
    cancel.store(true, Ordering::Relaxed);
    assert!(matches!(
        list_location(&path, &cancel),
        Err(FsError::Cancelled)
    ));
    let entries = [Entry::new("dir", EntryKind::Directory)];
    assert!(matches!(
        source.read_metadata(&entries, &cancel),
        Err(FsError::Cancelled)
    ));
    assert!(readers::read(fs::File::open(&path).unwrap(), &path, Format::Tar, &cancel).is_err());
}

#[test]
fn finds_the_containing_archive_without_reading_it() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("broken.zip");
    fs::write(&archive, b"not a zip").unwrap();
    assert_eq!(
        containing_archive(&archive.join("missing/inner")),
        Some(archive.clone())
    );
    assert_eq!(containing_archive(&archive), Some(archive));
    assert_eq!(containing_archive(&dir.path().join("gone.zip/docs")), None);
    assert_eq!(containing_archive(dir.path()), None);
}

#[test]
fn archive_suffix_does_not_make_a_real_directory_virtual() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("photos.zip");
    fs::create_dir(&dir).unwrap();
    let (entries, source) = list_location(&dir, &AtomicBool::new(false)).unwrap();
    assert!(entries.is_empty());
    assert!(source.archive_path().is_none());
}

#[cfg(unix)]
#[test]
fn fifo_replacing_resolved_archive_is_refused_without_blocking() {
    use rustix::fs::{CWD, Mode, mkfifoat};
    use std::{sync::mpsc, thread};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("archive.tar");
    fs::write(&path, write_tar()).unwrap();
    let (key, format) = resolve(&path).unwrap();
    fs::rename(&path, temp.path().join("original.tar")).unwrap();
    mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR).unwrap();

    let (send, receive) = mpsc::channel();
    let worker = thread::spawn(move || {
        let cache = Cache(Mutex::new(VecDeque::new()));
        send.send(cache.index(&key, format, &CancelFlag::default()).err())
            .ok();
    });
    let result = receive
        .recv_timeout(Duration::from_secs(2))
        .expect("opening a replaced archive blocked on its FIFO");
    worker.join().unwrap();
    assert!(matches!(
        result,
        Some(FsError::Archive { path: rejected, reason, .. })
            if rejected == path && reason.to_string().contains("regular file")
    ));
}

#[test]
fn cancelled_empty_archive_index_requests_fail() {
    let index = Index::new(0);
    let folder = index.folder(Path::new("")).unwrap();
    let cancel = CancelFlag::new(true);
    let rows = index.list(folder, &cancel);
    let metadata = index.metadata(folder, &[], &cancel);
    assert!(matches!(
        (rows, metadata),
        (Err(FsError::Cancelled), Err(FsError::Cancelled))
    ));
}

#[test]
fn cancelling_while_a_tar_is_decoding_stops_the_read() {
    struct CancelAfter<'a> {
        inner: Cursor<Vec<u8>>,
        cancel: &'a CancelFlag,
        after: u64,
        late_reads: &'a std::cell::Cell<usize>,
    }
    impl std::io::Read for CancelAfter<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.cancel.load(Ordering::Relaxed) {
                self.late_reads.set(self.late_reads.get() + 1);
            }
            let position = self.inner.position();
            if position >= self.after {
                // Flip the flag and hand over one byte, so the read in progress
                // still has bytes left to decode.
                self.cancel.store(true, Ordering::Relaxed);
                let len = buf.len().min(1);
                return self.inner.read(&mut buf[..len]);
            }
            // Stop each read at the boundary, so the flag flips exactly there.
            let room = usize::try_from(self.after - position).unwrap_or(usize::MAX);
            let len = buf.len().min(room);
            self.inner.read(&mut buf[..len])
        }
    }

    let tar = tar_with(&["one.txt", "two.txt", "three.txt"]);
    let read = |after| {
        let cancel = CancelFlag::default();
        let late_reads = std::cell::Cell::new(0);
        let reader = CancelAfter {
            inner: Cursor::new(tar.clone()),
            cancel: &cancel,
            after,
            late_reads: &late_reads,
        };
        let limits = readers::Limits {
            entries: 10,
            decoded_bytes: u64::MAX,
        };
        let result = readers::read_compressed_tar(reader, Path::new("t.tar"), &cancel, limits);
        (
            result.map(|_| ()),
            cancel.load(Ordering::Relaxed),
            late_reads.get(),
        )
    };
    // Reading past the end only cancels once nothing is left to decode.
    assert!(matches!(read(u64::MAX), (Ok(()), false, 0)));
    // The flag flips partway through skipping the first member's body. The
    // skip stops there: nothing reads the archive again.
    let (result, cancelled, late_reads) = read(600);
    assert!(cancelled);
    assert_eq!(late_reads, 0);
    assert_eq!(result.unwrap_err().to_string(), "cancelled");
}

#[test]
fn archive_index_bounds_the_bytes_of_new_names() {
    let mut index = Index::new(10).with_name_bytes_limit(9);
    let mut add = |path: &[u8]| {
        index.add(
            path,
            index::Separators::Slash,
            EntryKind::File,
            Metadata::default(),
            Path::new("names.tar"),
        )
    };
    add(b"abcd/efgh").unwrap();
    // A refused name is not charged, and the shared folder name is stored once.
    let error = add(b"abcd/yy").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "name byte limit of 9 exceeded");
    add(b"abcd/x").unwrap();
    assert!(add(b"abcd/y").is_err());
}

#[cfg(unix)]
#[test]
fn opens_regular_archives_through_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let original = temp.path().join("original.tar");
    let link = temp.path().join("link.tar");
    fs::write(&original, tar_with(&["readme.txt"])).unwrap();
    std::os::unix::fs::symlink(original, &link).unwrap();
    let (entries, source) = list_location(&link, &CancelFlag::default()).unwrap();
    assert_eq!(source.archive_path(), Some(link.as_path()));
    assert_eq!(entries[0].name, "readme.txt");
}

#[test]
fn compressed_tar_readers_enforce_the_decoded_budget() {
    let temp = tempfile::tempdir().unwrap();
    let tar = tar_with(&["readme.txt"]);
    for (name, format, bytes) in [
        ("one.tar.gz", Format::Gzip, gzip(&tar)),
        ("one.tar.xz", Format::Xz, xz(&tar)),
        ("one.tar.zst", Format::Zstd, zstd(&tar)),
    ] {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        let read = |decoded_bytes| {
            readers::read_with_limits(
                fs::File::open(&path).unwrap(),
                &path,
                format,
                &CancelFlag::default(),
                readers::Limits {
                    entries: 1,
                    decoded_bytes,
                },
            )
        };
        assert!(read(tar.len() as u64).is_ok(), "{name}");
        for limit in [512, tar.len() as u64 - 1] {
            let Err(error) = read(limit) else {
                panic!("{name} exceeded {limit} decoded bytes");
            };
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert_eq!(
                error.to_string(),
                format!("decoded byte limit of {limit} bytes exceeded")
            );
        }
    }
}

#[test]
fn plain_tar_seeks_over_member_bodies() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("large.tar");
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(8 * 1024 * 1024);
    header.set_entry_type(tar::EntryType::Regular);
    tar.append_data(
        &mut header,
        "large.bin",
        std::io::repeat(0).take(8 * 1024 * 1024),
    )
    .unwrap();
    fs::write(&path, tar.into_inner().unwrap()).unwrap();
    let read = |file| {
        readers::read_with_limits(
            file,
            &path,
            Format::Tar,
            &CancelFlag::default(),
            readers::Limits {
                entries: 1,
                decoded_bytes: 4096,
            },
        )
    };
    let index = read(fs::File::open(&path).unwrap()).unwrap();
    let rows = index.list(0, &CancelFlag::default()).unwrap();
    assert_eq!(rows[0].name, "large.bin");

    // A body that runs past the end of the file is a truncated archive.
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(4096).unwrap();
    let Err(error) = read(fs::File::open(&path).unwrap()) else {
        panic!("accepted a truncated tar");
    };
    assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
}

#[test]
fn oversized_tar_extension_bodies_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("extension.tar");
    let limit = 1024 * 1024;
    // The parser buffers these bodies. It yields a global PAX header as an
    // ordinary member and seeks over its body.
    for kind in [
        tar::EntryType::GNULongName,
        tar::EntryType::GNULongLink,
        tar::EntryType::XHeader,
    ] {
        let archive = |size| {
            let mut tar = tar::Builder::new(Vec::new());
            let mut header = tar::Header::new_ustar();
            header.set_entry_type(kind);
            header.set_size(size as u64);
            header.set_cksum();
            tar.append(&header, std::io::repeat(b'a').take(size as u64))
                .unwrap();
            let mut bytes = tar.into_inner().unwrap();
            bytes.truncate(bytes.len() - 1024);
            bytes.extend(tar_with(&["readme.txt"]));
            bytes
        };
        fs::write(&path, archive(limit)).unwrap();
        assert!(
            list_location(&path, &CancelFlag::default()).is_ok(),
            "{kind:?}"
        );
        fs::write(&path, archive(limit + 1)).unwrap();
        let Err(FsError::Archive { reason, .. }) = list_location(&path, &CancelFlag::default())
        else {
            panic!("accepted an oversized {kind:?} extension");
        };
        assert_eq!(
            reason.to_string(),
            format!("TAR header record limit of {limit} bytes exceeded")
        );
    }
}

#[test]
fn zip_entry_budget_counts_duplicate_central_directory_records() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("duplicate.zip");
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("same.txt", options).unwrap();
    zip.write_all(BODY).unwrap();
    zip.start_file("next.txt", options).unwrap();
    zip.write_all(b"longer").unwrap();
    let mut bytes = zip.finish().unwrap().into_inner();
    // The writer rejects duplicate names. Rename the second record in both headers.
    let offsets: Vec<_> = bytes
        .windows(8)
        .enumerate()
        .filter_map(|(offset, name)| (name == b"next.txt").then_some(offset))
        .collect();
    assert_eq!(offsets.len(), 2);
    for offset in offsets {
        bytes[offset..offset + 8].copy_from_slice(b"same.txt");
    }
    fs::write(&path, bytes).unwrap();
    let read = |entries| {
        readers::read_with_limits(
            fs::File::open(&path).unwrap(),
            &path,
            Format::Zip,
            &CancelFlag::default(),
            readers::Limits {
                entries,
                decoded_bytes: u64::MAX,
            },
        )
    };
    assert_eq!(
        read(2).err().unwrap().to_string(),
        "duplicate archive member"
    );
    let Err(error) = read(1) else {
        panic!("accepted two central-directory records under a one-member limit");
    };
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "entry limit of 1 exceeded");
}

#[test]
fn duplicate_normalized_tar_files_are_not_browsable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("duplicate.tar");
    fs::write(&path, tar_with(&["name", "./name"])).unwrap();
    let result = readers::read(
        fs::File::open(&path).unwrap(),
        &path,
        Format::Tar,
        &CancelFlag::default(),
    );
    assert_eq!(
        result.err().unwrap().to_string(),
        "duplicate archive member"
    );
}

#[test]
fn archive_entry_budget_counts_members_and_implicit_directories() {
    let temp = tempfile::tempdir().unwrap();
    for (name, format, bytes, minimum) in [
        ("nested.tar", Format::Tar, tar_with(&["dir/file.txt"]), 2),
        ("unsafe.tar", Format::Tar, tar_with(&["../escape", "ok"]), 2),
        ("nested.zip", Format::Zip, write_zip(), 7),
    ] {
        let path = temp.path().join(name);
        fs::write(&path, bytes).unwrap();
        let read = |entries| {
            readers::read_with_limits(
                fs::File::open(&path).unwrap(),
                &path,
                format,
                &CancelFlag::default(),
                readers::Limits {
                    entries,
                    decoded_bytes: u64::MAX,
                },
            )
        };
        assert!(read(minimum).is_ok(), "{name}");
        let limit = minimum - 1;
        let Err(error) = read(limit) else {
            panic!("{name} exceeded {limit} archive entries");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            error.to_string(),
            format!("entry limit of {limit} exceeded")
        );
    }
}

#[test]
fn caches_across_folders_invalidates_changed_files_and_evicts_lru() {
    let temp = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let tar = write_tar();
    let path = temp.path().join("fixture.tar");
    let inner = path.join("dir/inner");
    fs::write(&path, &tar).unwrap();
    let cache = Cache(Mutex::new(VecDeque::new()));
    let (key, format) = resolve(&path).unwrap();
    let (inner_key, inner_format) = resolve(&inner).unwrap();
    let before = DISPATCHES.with(|n| n.get());
    let root_index = cache.index(&key, format, &cancel).unwrap();
    assert_eq!(DISPATCHES.with(|n| n.get()), before + 1);
    let inner_index = cache.index(&inner_key, inner_format, &cancel).unwrap();
    assert!(Arc::ptr_eq(&root_index, &inner_index));
    assert_eq!(DISPATCHES.with(|n| n.get()), before + 1);

    // The metadata pass still uses its first-pass snapshot after replacement.
    let (entries, nested) = list_location(&inner, &cancel).unwrap();
    fs::write(&path, b"replacement").unwrap();
    assert!(matches!(
        list_location(&path, &cancel),
        Err(FsError::Archive { .. })
    ));
    assert_eq!(
        nested.read_metadata(&entries, &cancel).unwrap()[0]
            .unwrap()
            .size,
        5
    );

    let mut keys = Vec::new();
    for number in 0..5 {
        let path = temp.path().join(format!("{number}.tar"));
        fs::write(&path, &tar).unwrap();
        let (key, format) = resolve(&path).unwrap();
        if number == 4 {
            assert!(cache.take_cached(&keys[0]).is_some());
        }
        cache.index(&key, format, &cancel).unwrap();
        keys.push(key);
    }
    assert!(cache.take_cached(&keys[0]).is_some());
    assert!(cache.take_cached(&keys[1]).is_none());
    assert!(cache.take_cached(&keys[4]).is_some());
}

fn tar_with(names: &[&str]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for name in names {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(BODY.len() as u64);
        header.set_mtime(DATE);
        header.set_entry_type(tar::EntryType::Regular);
        // Keep the stored spelling even on platforms where tar's builder normalizes it.
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.set_cksum();
        tar.append(&header, BODY).unwrap();
    }
    tar.into_inner().unwrap()
}

#[cfg(unix)]
#[test]
fn tar_names_keep_literal_backslashes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("names.tar");
    fs::write(
        &path,
        tar_with(&["literal\\name.txt", "\\notes.txt", "dir/file.txt"]),
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let (entries, _) = list_location(&path, &cancel).unwrap();
    let mut names: Vec<_> = entries
        .iter()
        .map(|entry| (entry.name.clone(), entry.kind))
        .collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        names,
        [
            ("\\notes.txt".to_string(), EntryKind::File),
            ("dir".to_string(), EntryKind::Directory),
            ("literal\\name.txt".to_string(), EntryKind::File),
        ]
    );
}

#[cfg(windows)]
#[test]
fn tar_skips_members_that_are_not_single_native_components() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("names.tar");
    fs::write(
        &path,
        tar_with(&[
            "literal\\name",
            "dir/C:drive",
            "\\notes.txt",
            "trailing\\",
            "ok",
        ]),
    )
    .unwrap();
    let (entries, _) = list_location(&path, &CancelFlag::default()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "ok");
}

#[test]
fn zip_names_split_on_backslashes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("windows.zip");
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("docs\\readme.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(BODY).unwrap();
    fs::write(&path, zip.finish().unwrap().into_inner()).unwrap();
    let cancel = AtomicBool::new(false);
    let (entries, _) = list_location(&path, &cancel).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "docs");
    assert_eq!(entries[0].kind, EntryKind::Directory);
}

#[cfg(unix)]
#[test]
fn replacement_with_the_same_size_and_time_is_read_again() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("swap.tar");
    let cancel = AtomicBool::new(false);
    let first = tar_with(&["first.txt"]);
    let other = tar_with(&["other.txt"]);
    assert_eq!(first.len(), other.len());
    fs::write(&path, &first).unwrap();
    let mtime = fs::metadata(&path).unwrap().modified().unwrap();
    let names = |path: &Path| -> Vec<String> {
        let (entries, _) = list_location(path, &cancel).unwrap();
        entries.into_iter().map(|entry| entry.name).collect()
    };
    assert_eq!(names(&path), ["first.txt"]);

    let staged = temp.path().join("staged.tar");
    fs::write(&staged, &other).unwrap();
    fs::File::options()
        .write(true)
        .open(&staged)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    fs::rename(&staged, &path).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), mtime);
    assert_eq!(names(&path), ["other.txt"]);
}

#[test]
fn gnu_sparse_extension_blocks_share_the_tar_record_budget() {
    use std::error::Error as _;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("sparse.tar");
    let archive = |count: usize| {
        let mut header = tar::Header::new_gnu();
        header.set_path("sparse").unwrap();
        header.set_size(0);
        header.set_mode(0o644);
        header.set_mtime(DATE);
        header.set_entry_type(tar::EntryType::GNUSparse);
        let gnu = header.as_gnu_mut().unwrap();
        gnu.set_real_size(0);
        gnu.set_is_extended(true);
        header.set_cksum();
        let mut bytes = header.as_bytes().to_vec();
        let mut ext = tar::GnuExtSparseHeader::new();
        for i in 0..count {
            ext.set_is_extended(i + 1 < count);
            bytes.extend_from_slice(ext.as_bytes());
        }
        bytes.extend([0; 1024]);
        bytes
    };
    fs::write(&path, archive(1)).unwrap();
    list_location(&path, &false.into()).expect("valid sparse record");
    fs::write(&path, archive(1024 * 1024 / 512 + 1)).unwrap();
    let Err(error) = list_location(&path, &false.into()) else {
        panic!("oversized sparse map accepted")
    };
    assert!(
        error.to_string().contains("TAR header record limit"),
        "{error}"
    );
    assert!(
        error
            .source()
            .is_some_and(|source| source.is::<std::io::Error>())
    );
}

#[test]
fn conflicting_file_and_directory_records_fail_in_either_order() {
    let dir = tempfile::tempdir().unwrap();
    for names in [["docs", "docs/inside"], ["docs/inside", "docs"]] {
        let path = dir.path().join("ambiguous.tar");
        fs::write(&path, tar_with(&names)).unwrap();
        let Err(error) = list_location(&path, &false.into()) else {
            panic!("ambiguous index")
        };
        assert!(error.to_string().contains("file and a folder"), "{error}");
    }
}
