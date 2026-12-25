use super::*;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;

pub(super) fn request(
    kind: TransferKind,
    sources: Vec<PathBuf>,
    destination: Option<&Path>,
) -> TransferRequest {
    TransferRequest {
        id: 1,
        kind,
        sources,
        destination: destination.map(Path::to_path_buf),
    }
}

fn never_conflicts(_source: &Path, dest: &Path) -> ConflictChoice {
    panic!("unexpected conflict at {}", dest.display());
}

pub(super) fn assert_only_entries(dir: &Path, names: &[&str]) {
    let mut actual: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    actual.sort();
    assert_eq!(actual, names);
}

#[test]
fn copy_checks_existing_conflicts_and_remembers_skip() {
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    let sources = ["one", "two"].map(|name| {
        let source = from.path().join(name);
        fs::write(&source, "source").unwrap();
        symlink("missing", to.path().join(name)).unwrap();
        source
    });
    let mut prompts = 0;
    let reports = execute_transfer(
        &request(TransferKind::Copy, sources.to_vec(), Some(to.path())),
        &CancelFlag::default(),
        |_| {},
        |source, dest| {
            prompts += 1;
            assert_eq!(source, sources[0]);
            assert_eq!(dest, to.path().canonicalize().unwrap().join("one"));
            ConflictResolution {
                choice: ConflictChoice::Skip,
                apply_to_remaining: true,
            }
        },
    );
    assert_eq!(prompts, 1);
    assert_eq!(reports.len(), sources.len());
    for report in reports {
        assert_eq!(report.outcome, ItemOutcome::Skipped);
        assert_eq!(
            fs::read_link(to.path().join(report.source.file_name().unwrap())).unwrap(),
            Path::new("missing")
        );
    }
    assert_only_entries(to.path(), &["one", "two"]);
}

#[test]
fn duplicate_uses_the_source_parent_and_first_available_sibling() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("report.tar.gz");
    fs::write(&source, "archive").unwrap();
    fs::write(root.path().join("report.tar (2).gz"), "untouched").unwrap();
    let reports = execute_transfer(
        &request(TransferKind::Duplicate, vec![source.clone()], None),
        &CancelFlag::default(),
        |_| {},
        never_conflicts,
    );
    let dest = root
        .path()
        .canonicalize()
        .unwrap()
        .join("report.tar (3).gz");
    assert_eq!(
        reports[0].outcome,
        ItemOutcome::Completed {
            dest: Some(dest.clone())
        }
    );
    assert_eq!(fs::read(&source).unwrap(), fs::read(dest).unwrap());
    assert_eq!(
        fs::read(root.path().join("report.tar (2).gz")).unwrap(),
        b"untouched"
    );
}

#[test]
fn copy_directory_preserves_contents_modes_times_and_links() {
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    let source = from.path().join("tree");
    fs::create_dir_all(source.join("child")).unwrap();
    fs::write(source.join("child/file"), "payload").unwrap();
    symlink("child/file", source.join("good-link")).unwrap();
    symlink("missing", source.join("broken-link")).unwrap();
    symlink(".", source.join("self-link")).unwrap();
    for (path, mode) in [("child/file", 0o640), ("child", 0o750), ("", 0o755)] {
        let entry = if path.is_empty() {
            source.clone()
        } else {
            source.join(path)
        };
        fs::set_permissions(&entry, fs::Permissions::from_mode(mode)).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(123_456);
        fs::File::open(entry)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(time))
            .unwrap();
    }
    let reports = execute_transfer(
        &request(TransferKind::Copy, vec![source.clone()], Some(to.path())),
        &CancelFlag::default(),
        |_| {},
        never_conflicts,
    );
    let dest = to.path().canonicalize().unwrap().join("tree");
    assert_eq!(
        reports[0].outcome,
        ItemOutcome::Completed {
            dest: Some(dest.clone())
        }
    );
    assert_eq!(fs::read(dest.join("child/file")).unwrap(), b"payload");
    for path in [
        "",
        "child",
        "child/file",
        "good-link",
        "broken-link",
        "self-link",
    ] {
        let before = source.join(path).symlink_metadata().unwrap();
        let after = dest.join(path).symlink_metadata().unwrap();
        assert_eq!(before.mode(), after.mode(), "{path}");
        assert_eq!(
            before.modified().unwrap(),
            after.modified().unwrap(),
            "{path}"
        );
        if before.is_symlink() {
            assert!(after.is_symlink());
            assert_eq!(
                fs::read_link(source.join(path)).unwrap(),
                fs::read_link(dest.join(path)).unwrap()
            );
        }
    }
    assert_only_entries(to.path(), &["tree"]);
}

#[test]
fn copy_and_move_reject_self_and_descendants_including_symlink_aliases() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("tree");
    let child = source.join("child");
    let alias = root.path().join("alias");
    fs::create_dir_all(&child).unwrap();
    symlink(&child, &alias).unwrap();
    for kind in [TransferKind::Copy, TransferKind::Move] {
        for dest in [&source, &child, &alias] {
            let reports = execute_transfer(
                &request(kind, vec![source.clone()], Some(dest)),
                &CancelFlag::default(),
                |_| {},
                never_conflicts,
            );
            assert!(
                matches!(&reports[0].outcome, ItemOutcome::Failed { message } if message.contains("descendants"))
            );
            assert_only_entries(&source, &["child"]);
            assert_only_entries(&child, &[]);
        }
    }
}

#[test]
fn same_folder_move_is_skipped_and_other_same_mount_move_keeps_the_inode() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file");
    let alias = root.path().join("alias");
    fs::write(&source, "source").unwrap();
    symlink(root.path(), &alias).unwrap();
    let before = source.metadata().unwrap();
    let cancel = CancelFlag::default();
    let reports = execute_transfer(
        &request(TransferKind::Move, vec![source.clone()], Some(&alias)),
        &cancel,
        |_| {},
        never_conflicts,
    );
    assert_eq!(reports[0].outcome, ItemOutcome::Skipped);
    assert_eq!(source.metadata().unwrap().ctime_nsec(), before.ctime_nsec());

    let target_folder = root.path().join("destination");
    fs::create_dir(&target_folder).unwrap();
    let reports = execute_transfer(
        &request(
            TransferKind::Move,
            vec![source.clone()],
            Some(&target_folder),
        ),
        &cancel,
        |progress| assert_eq!(progress.bytes_copied, 0),
        never_conflicts,
    );
    let dest = target_folder.canonicalize().unwrap().join("file");
    assert_eq!(
        reports[0].outcome,
        ItemOutcome::Completed {
            dest: Some(dest.clone())
        }
    );
    assert_eq!(dest.metadata().unwrap().ino(), before.ino());
    assert!(!source.exists());
}

#[test]
fn same_mount_move_refuses_a_source_replaced_during_the_prompt() {
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    let source = from.path().join("a");
    fs::write(&source, "original").unwrap();
    fs::write(to.path().join("a"), "existing").unwrap();
    let reports = execute_transfer(
        &request(TransferKind::Move, vec![source.clone()], Some(to.path())),
        &CancelFlag::default(),
        |_| {},
        |_, _| {
            // Create first, then swap in, so the new file cannot reuse the inode.
            let replacement = from.path().join("a.new");
            fs::write(&replacement, "replacement").unwrap();
            fs::rename(&replacement, &source).unwrap();
            ConflictChoice::KeepBoth
        },
    );
    assert!(
        matches!(&reports[0].outcome, ItemOutcome::Failed { message } if message.contains("source changed")),
        "{:?}",
        reports[0].outcome
    );
    assert_eq!(fs::read(&source).unwrap(), b"replacement");
    assert_only_entries(to.path(), &["a"]);
}

#[test]
fn cancellation_cleans_only_current_stage_and_preserves_completed_items() {
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    let sources = ["first", "second", "third"].map(|name| {
        let source = from.path().join(name);
        fs::File::create(&source)
            .unwrap()
            .set_len(64 * 1024)
            .unwrap();
        source
    });
    fs::create_dir(to.path().join(".file-explorer-stage-unrelated")).unwrap();
    let cancel = CancelFlag::default();
    let mut final_progress = None;
    let reports = execute_transfer(
        &request(TransferKind::Copy, sources.to_vec(), Some(to.path())),
        &cancel,
        |progress| {
            if progress.current_item.as_ref() == Some(&sources[1])
                && progress.bytes_copied > 64 * 1024
            {
                cancel.store(true, Ordering::Relaxed);
            }
            final_progress = Some(progress.clone());
        },
        never_conflicts,
    );
    let first = to.path().canonicalize().unwrap().join("first");
    assert_eq!(
        reports[0].outcome,
        ItemOutcome::Completed {
            dest: Some(first.clone())
        }
    );
    assert_eq!(first.metadata().unwrap().len(), 64 * 1024);
    assert_eq!(reports[1].outcome, ItemOutcome::Cancelled);
    assert_eq!(reports[2].outcome, ItemOutcome::Cancelled);
    assert_only_entries(to.path(), &[".file-explorer-stage-unrelated", "first"]);
    let final_progress = final_progress.unwrap();
    assert!(final_progress.current_item.is_none());
    assert_eq!(final_progress.completed_items, sources.len());
}

#[test]
fn special_file_fails_without_leaving_partial_directory() {
    let from = tempfile::tempdir().unwrap();
    let to = tempfile::tempdir().unwrap();
    let tree = from.path().join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("regular"), "data").unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        tree.join("pipe"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR,
        0,
    )
    .unwrap();
    let reports = execute_transfer(
        &request(TransferKind::Copy, vec![tree], Some(to.path())),
        &CancelFlag::default(),
        |_| {},
        never_conflicts,
    );
    assert!(
        matches!(&reports[0].outcome, ItemOutcome::Failed { message } if message.contains("tree/pipe") && message.contains("special file"))
    );
    assert_only_entries(to.path(), &[]);
}

#[test]
fn archive_member_sources_and_destinations_are_read_only_but_archives_are_files() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("locked.zip");
    fs::write(&archive, b"content").unwrap();
    let member = archive.join("file");
    let dest = tempfile::tempdir().unwrap();
    for (from, to) in [(&member, dest.path()), (&archive, member.as_path())] {
        let reports = execute_transfer(
            &request(TransferKind::Copy, vec![from.to_owned()], Some(to)),
            &CancelFlag::default(),
            |_| {},
            never_conflicts,
        );
        assert!(
            matches!(&reports[0].outcome,ItemOutcome::Failed {message} if message.contains("read-only"))
        );
    }
    let report = execute_transfer(
        &request(TransferKind::Copy, vec![archive.clone()], Some(dest.path())),
        &CancelFlag::default(),
        |_| {},
        never_conflicts,
    );
    assert!(matches!(report[0].outcome, ItemOutcome::Completed { .. }));
    assert_eq!(
        fs::read(dest.path().join("locked.zip")).unwrap(),
        b"content"
    );
}

#[test]
fn a_new_arrival_before_undo_registration_is_never_this_transfers_output() {
    for kind in [TransferKind::Copy, TransferKind::Move] {
        let home = tempfile::tempdir().unwrap();
        let source = home.path().join("entry");
        let target = home.path().join("to");
        fs::create_dir(&target).unwrap();
        fs::write(&source, "selected").unwrap();
        let original = crate::recovery::Stamp::read(&source).unwrap();
        let result = transfer_item(
            kind,
            (&source, original, true),
            Some(&target),
            None,
            &CancelFlag::default(),
            &mut |_| {},
            &mut |_| panic!("no collision"),
        )
        .unwrap();
        let published = target.join("entry");
        let saved = target.join("moved");
        fs::rename(&published, &saved).unwrap();
        fs::write(&published, "arrival").unwrap();
        let mut undo = Undo::default();
        assert!(
            matches!(result.expect("published transfer").record(&source, &mut undo), Err(FsError::PublishedElsewhere(path)) if path == published)
        );
        assert!(!undo.available());
        assert_eq!(fs::read(&published).unwrap(), b"arrival");
        assert_eq!(fs::read(&saved).unwrap(), b"selected");
    }
}

#[test]
fn conflict_lookup_errors_name_the_destination_that_failed() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("a");
    let file = dir.path().join("file");
    fs::write(&source, "data").unwrap();
    fs::write(&file, "existing").unwrap();
    let request = request(TransferKind::Copy, vec![source], Some(&file));
    let reports = execute_transfer(&request, &CancelFlag::default(), |_| {}, never_conflicts);
    let ItemOutcome::Failed { message } = &reports[0].outcome else {
        panic!("{reports:?}")
    };
    assert!(
        message.contains(&file.join("a").display().to_string()),
        "{message}"
    );
    assert_eq!(fs::read(&file).unwrap(), b"existing");
}

#[test]
fn same_mount_move_preserves_a_file_edited_during_the_final_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("entry");
    let target = dir.path().join("destination");
    fs::create_dir(&target).unwrap();
    fs::write(&source, "selected").unwrap();
    fs::write(target.join("entry"), "prior").unwrap();
    let original = crate::recovery::Stamp::read(&source).unwrap();
    let result = transfer_item(
        TransferKind::Move,
        (&source, original, true),
        Some(&target),
        None,
        &CancelFlag::default(),
        &mut |_| {},
        &mut |_| {
            fs::write(&source, "edited").unwrap();
            ConflictChoice::KeepBoth
        },
    );
    assert!(
        matches!(result, Err(ref error) if error.to_string().contains("source changed while waiting; it was not moved"))
    );
    assert_eq!(fs::read(&source).unwrap(), b"edited");
    assert_only_entries(&target, &["entry"]);
}

#[test]
fn publication_refuses_an_arrival_before_the_first_verification() {
    use crate::recovery::OutputProof;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("entry");
    fs::write(&path, "selected").unwrap();
    let proof = OutputProof::prepare(fs::File::open(&path).unwrap(), &Default::default()).unwrap();
    fs::rename(&path, root.path().join("saved")).unwrap();
    fs::write(&path, "arrival").unwrap();
    assert!(matches!(
        proof.published(&path),
        Err(FsError::PublishedElsewhere(_))
    ));
    assert_eq!(fs::read(path).unwrap(), b"arrival");
}

#[test]
fn a_failed_clone_leaves_an_empty_file_for_the_byte_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("staged");
    std::fs::write(&path, b"shared before the failure").unwrap();
    let output = std::fs::File::options().write(true).open(&path).unwrap();
    // A folder can never be cloned into a file.
    let input = std::fs::File::open(dir.path()).unwrap();
    assert!(!super::linux::share_extents(&input, &output).unwrap());
    assert_eq!(output.metadata().unwrap().len(), 0);
}
