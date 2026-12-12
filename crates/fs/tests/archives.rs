#![cfg(target_os = "linux")]
use file_explorer_fs::{
    CancelFlag,
    archive::{compress, extract, open_member},
};
use std::{fs, io::Write as _, sync::atomic::Ordering};
use zip::{ZipWriter, write::SimpleFileOptions};

#[test]
fn round_trip_and_publish_only_under_a_free_name() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("notes");
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::write(source.join("a"), b"example").unwrap();
    let cancel = CancelFlag::default();
    let zip = compress(std::slice::from_ref(&source), &cancel).unwrap();
    let out = extract(&zip, &cancel).unwrap();
    assert_eq!(out.file_name().unwrap(), "notes (2)");
    assert!(out.join("notes/empty").is_dir());
    assert_eq!(fs::read(out.join("notes/a")).unwrap(), b"example");
    let member = open_member(&zip.join("notes/a"), &cancel).unwrap();
    assert_eq!(fs::read(&member.path).unwrap(), b"example");
    let path = member.path.clone();
    drop(member);
    assert!(!path.exists());
    cancel.store(true, Ordering::Relaxed);
    assert!(extract(&zip, &cancel).is_err());
    assert!(compress(&[source], &cancel).is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[test]
fn rejects_unsafe_or_ambiguous_names_without_publishing_a_partial_tree() {
    for name in [
        "../escape",
        "a/../outside",
        "/absolute",
        "C:\\bad",
        "safe/./item",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.zip");
        let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
        for file in ["safe/item", name] {
            zip.start_file(file, SimpleFileOptions::default()).unwrap();
            zip.write_all(b"payload").unwrap();
        }
        zip.finish().unwrap();
        let error = extract(&path, &CancelFlag::default()).unwrap_err();
        assert!(
            matches!(&error, file_explorer_fs::FsError::Archive {reason,..} if reason.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind()==std::io::ErrorKind::InvalidData)),
            "{name}: {error}"
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn single_member_ignores_unrelated_links_but_refuses_a_conflicting_member() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancelFlag::default();
    for second in ["other-link", "folder", "folder/./file"] {
        let zip_path = dir.path().join("links.zip");
        let mut zip = ZipWriter::new(fs::File::create(&zip_path).unwrap());
        let options = SimpleFileOptions::default();
        zip.start_file("folder/file", options).unwrap();
        zip.write_all(b"selected").unwrap();
        zip.add_symlink(second, "folder/file", options).unwrap();
        zip.finish().unwrap();
        assert!(extract(&zip_path, &cancel).is_err());
        let outcome = open_member(&zip_path.join("folder/file"), &cancel);
        if second == "other-link" {
            let member = outcome.unwrap();
            assert_eq!(fs::read(&member.path).unwrap(), b"selected");
        } else {
            assert!(outcome.is_err());
        }
    }

    let tar_path = dir.path().join("links.tar");
    let mut tar = tar::Builder::new(fs::File::create(&tar_path).unwrap());
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_size(0);
    tar.append_link(&mut link, "ignored", "a").unwrap();
    for (name, body) in [("a", "selected"), ("unrelated", "1"), ("./unrelated", "2")] {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        tar.append_data(&mut h, name, body.as_bytes()).unwrap();
    }
    tar.finish().unwrap();
    drop(tar);
    assert!(extract(&tar_path, &cancel).is_err());
    let member = open_member(&tar_path.join("a"), &cancel).unwrap();
    assert_eq!(fs::read(&member.path).unwrap(), b"selected");
    assert!(open_member(&tar_path.join("unrelated"), &cancel).is_err());
}

#[test]
fn streaming_tar_reads_a_large_unaligned_body_and_can_skip_it_for_preview() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.tar.gz");
    let writer = flate2::write::GzEncoder::new(
        fs::File::create(&path).unwrap(),
        flate2::Compression::fast(),
    );
    let mut tar = tar::Builder::new(writer);
    let large = vec![b'x'; 1024 * 1024 + 19];
    for (name, body) in [("large", large.as_slice()), ("next", &b"after padding"[..])] {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        tar.append_data(&mut header, name, body).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    let cancel = CancelFlag::default();
    let out = extract(&path, &cancel).unwrap();
    assert_eq!(fs::read(out.join("large")).unwrap(), large);
    assert_eq!(fs::read(out.join("next")).unwrap(), b"after padding");
    let next = open_member(&path.join("next"), &cancel).unwrap();
    assert_eq!(fs::read(&next.path).unwrap(), b"after padding");
}

#[test]
fn plain_tar_seeks_beyond_the_decode_budget_and_refuses_a_truncated_skip() {
    use std::io::{Seek, SeekFrom};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sparse.tar");
    let mut file = fs::File::create(&path).unwrap();
    let mut huge = tar::Header::new_gnu();
    huge.set_path("huge").unwrap();
    let end = 17_u64 << 30;
    huge.set_size(end);
    huge.set_cksum();
    file.write_all(huge.as_bytes()).unwrap();
    file.seek(SeekFrom::Start(end + 512)).unwrap();
    let mut tar = tar::Builder::new(file);
    let mut header = tar::Header::new_gnu();
    header.set_size(4);
    tar.append_data(&mut header, "next", &b"tiny"[..]).unwrap();
    let file = tar.into_inner().unwrap();
    let cancel = CancelFlag::default();
    let next = open_member(&path.join("next"), &cancel).unwrap();
    assert_eq!(fs::read(&next.path).unwrap(), b"tiny");
    file.set_len(512).unwrap();
    let result = open_member(&path.join("next"), &cancel);
    assert!(
        matches!(result, Err(file_explorer_fs::FsError::Archive {reason,..}) if reason.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind()==std::io::ErrorKind::UnexpectedEof))
    );
}

#[test]
fn undo_is_bound_to_the_published_archive_and_extracted_tree() {
    use file_explorer_fs::{
        FsError,
        archive::{compress_tracked, extract_tracked},
        recovery::Undo,
    };
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("folder");
    let moved = dir.path().join("moved");
    fs::create_dir(&folder).unwrap();
    let source = folder.join("note");
    fs::write(&source, "selected").unwrap();
    let cancel = CancelFlag::default();
    let archive = compress_tracked(&[source], &cancel).unwrap();
    let tree = extract_tracked(archive.path(), &cancel).unwrap();
    fs::rename(&folder, &moved).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::create_dir(tree.path()).unwrap();
    fs::write(archive.path(), "other").unwrap();
    assert_eq!(fs::read(archive.path()).unwrap(), b"other");
    for output in [archive, tree] {
        let expected = output.path().to_owned();
        assert!(
            matches!(Undo::archive_output(output), Err(FsError::PublishedElsewhere(path)) if path == expected)
        );
    }
}

#[test]
fn archive_undo_preserves_changes_made_before_registration() {
    use file_explorer_fs::{
        archive::{compress_tracked, extract_tracked},
        recovery::Undo,
    };
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("note");
    fs::write(&source, "selected").unwrap();
    let cancel = CancelFlag::default();
    let archive = compress_tracked(&[source], &cancel).unwrap();
    let tree = extract_tracked(archive.path(), &cancel).unwrap();
    let changed = tree.path().join("note");
    fs::write(&changed, "edited after extraction").unwrap();
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let path = archive.path().to_owned();
    let mut undo = Undo::archive_output(archive).unwrap();
    assert!(undo.available());
    fs::rename(&path, root.path().join("saved")).unwrap();
    fs::write(&path, b"unrelated").unwrap();
    assert!(undo.execute(&CancelFlag::default()).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"unrelated");
    let mut undo = Undo::archive_output(tree).unwrap();
    assert!(undo.available());
    assert!(undo.execute(&CancelFlag::default()).is_err());
    assert_eq!(fs::read(&changed).unwrap(), b"edited after extraction");
}

#[test]
fn repeated_tar_directory_headers_do_not_conflict_with_each_other() {
    let dir = tempfile::tempdir().unwrap();
    for conflict in [false, true] {
        let path = dir.path().join(format!("tree-{conflict}.tar"));
        let mut tar = tar::Builder::new(fs::File::create(&path).unwrap());
        for name in ["tree", "./tree/"] {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Directory);
            h.set_size(0);
            tar.append_data(&mut h, name, std::io::empty()).unwrap();
        }
        let mut h = tar::Header::new_gnu();
        h.set_size(4);
        tar.append_data(
            &mut h,
            if conflict { "tree" } else { "tree/leaf" },
            &b"data"[..],
        )
        .unwrap();
        tar.finish().unwrap();
        let result = file_explorer_fs::archive::extract(&path, &CancelFlag::default());
        if conflict {
            assert!(result.is_err());
        } else {
            assert_eq!(
                fs::read(result.unwrap().join("tree/leaf")).unwrap(),
                b"data"
            );
        }
    }
}
