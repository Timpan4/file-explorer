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
        assert!(extract(&path, &CancelFlag::default()).is_err(), "{name}");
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
