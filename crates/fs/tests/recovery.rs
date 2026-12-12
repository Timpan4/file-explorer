#![cfg(target_os = "linux")]
mod support;
use file_explorer_core::{ConflictChoice, ItemOutcome, TransferKind, TransferRequest};
use file_explorer_fs::{CancelFlag, recovery::trash_entries, transfer::execute_recoverable};
use std::fs;
use support as fixture;

#[test]
fn merge_keeps_unrelated_files_and_undo_refuses_edited_copies() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left/tree");
    let right = dir.path().join("right/tree");
    for path in [&left, &right] {
        fs::create_dir_all(path.join("nested")).unwrap();
    }
    fs::write(left.join("nested/a"), "source").unwrap();
    fs::write(right.join("untouched"), "destination").unwrap();
    let request = TransferRequest {
        id: 1,
        kind: TransferKind::Copy,
        sources: vec![left.clone()],
        destination: right.parent().map(Into::into),
    };
    let cancel = CancelFlag::default();
    let mut merges = 0;
    let (reports, mut undo) = execute_recoverable(
        &request,
        &cancel,
        |_| {},
        |_, _, extra| {
            merges += 1;
            assert_eq!(extra, Some(ConflictChoice::Merge));
            ConflictChoice::Merge
        },
    );
    assert_eq!(merges, 2);
    assert!(matches!(reports[0].outcome, ItemOutcome::Completed { .. }));
    assert_eq!(fs::read(right.join("nested/a")).unwrap(), b"source");
    fs::write(right.join("nested/a"), "modified").unwrap();
    assert!(undo.execute(&cancel).is_err());
    assert_eq!(fs::read(right.join("nested/a")).unwrap(), b"modified");
    assert_eq!(fs::read(right.join("untouched")).unwrap(), b"destination");
}

#[test]
fn restore_refuses_overwrite_and_empty_checks_the_snapshot() {
    const TEST: &str = "restore_refuses_overwrite_and_empty_checks_the_snapshot";
    if let Some(root) = fixture::child(TEST) {
        let dir = root;
        let path = dir.join("item");
        fs::write(&path, "old").unwrap();
        trash::delete(&path).unwrap();
        let entry = trash_entries()
            .unwrap()
            .into_iter()
            .find(|e| e.original() == path)
            .unwrap();
        fs::write(&path, "new").unwrap();
        assert!(entry.restore().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"new");
        fs::write(dir.join("Trash/files/item"), "different").unwrap();
        assert!(entry.purge().is_err());
        let new_entry = trash_entries()
            .unwrap()
            .into_iter()
            .find(|e| e.original() == path)
            .unwrap();
        new_entry.purge().unwrap();
        let tree = dir.join("tree");
        fs::create_dir_all(tree.join("nested")).unwrap();
        fs::write(tree.join("nested/child"), "first").unwrap();
        trash::delete(&tree).unwrap();
        let listed = || {
            trash_entries()
                .unwrap()
                .into_iter()
                .find(|e| e.original() == tree)
                .unwrap()
        };
        let saved = listed();
        let nested = dir.join("Trash/files/tree/nested/child");
        fs::write(&nested, "updated contents").unwrap();
        assert!(saved.purge().is_err());
        assert_eq!(fs::read(&nested).unwrap(), b"updated contents");
        listed().purge().unwrap();
        assert!(!nested.exists());

        fs::create_dir(&tree).unwrap();
        fs::write(tree.join("one"), "data").unwrap();
        fs::hard_link(tree.join("one"), tree.join("two")).unwrap();
        fs::hard_link(tree.join("one"), dir.join("external")).unwrap();
        trash::delete(&tree).unwrap();
        let aliases = listed();
        assert_eq!(aliases.purge_blocker(), None);
        aliases.purge().unwrap();
        assert!(!dir.join("Trash/files/tree").exists());
        assert_eq!(fs::read(dir.join("external")).unwrap(), b"data");

        if !rustix::process::geteuid().is_root() {
            use std::os::unix::fs::PermissionsExt;
            fs::create_dir_all(tree.join("a")).unwrap();
            fs::write(tree.join("a/read-only"), "leave").unwrap();
            fs::write(tree.join("z"), "also leave").unwrap();
            fs::set_permissions(tree.join("a"), fs::Permissions::from_mode(0o555)).unwrap();
            trash::delete(&tree).unwrap();
            let blocked = listed();
            assert!(
                blocked
                    .purge_blocker()
                    .is_some_and(|s| s.contains("not writable"))
            );
            assert!(blocked.purge().is_err());
            let payload = dir.join("Trash/files/tree");
            assert_eq!(fs::read(payload.join("z")).unwrap(), b"also leave");
            assert_eq!(fs::read(payload.join("a/read-only")).unwrap(), b"leave");
            fs::set_permissions(payload.join("a"), fs::Permissions::from_mode(0o755)).unwrap();
            listed().purge().unwrap();
        }

        // The original parent can change without altering the payload in Trash.
        let original = dir.join("original");
        fs::create_dir(&original).unwrap();
        let restore_file = original.join("restore-me");
        fs::write(&restore_file, "contents").unwrap();
        trash::delete(&restore_file).unwrap();
        let entry = trash_entries()
            .unwrap()
            .into_iter()
            .find(|e| e.original() == restore_file)
            .unwrap();
        fs::rename(&original, dir.join("moved-parent")).unwrap();
        fs::create_dir(&original).unwrap();
        assert!(entry.restore().is_err());
        assert!(!restore_file.exists());
        assert_eq!(
            fs::read(dir.join("Trash/files/restore-me")).unwrap(),
            b"contents"
        );

        // A post-publication metadata error must retire the completed Undo step.
        if !rustix::process::geteuid().is_root() {
            use std::os::unix::fs::PermissionsExt;
            let file = dir.join("cleanup");
            fs::write(&file, b"sample").unwrap();
            let request = TransferRequest {
                id: 1,
                kind: TransferKind::Trash,
                sources: vec![file.clone()],
                destination: None,
            };
            let cancel = CancelFlag::default();
            let (_, mut undo) = execute_recoverable(
                &request,
                &cancel,
                |_| {},
                |_, _, _| -> ConflictChoice { unreachable!() },
            );
            assert!(undo.available());
            let info = dir.join("Trash/info");
            let previous = fs::metadata(&info).unwrap().permissions();
            fs::set_permissions(&info, fs::Permissions::from_mode(0o500)).unwrap();
            let error = undo.execute(&cancel).unwrap_err();
            fs::set_permissions(&info, previous).unwrap();
            assert!(
                matches!(error, file_explorer_fs::FsError::TrashCleanup(_)),
                "{error}"
            );
            assert_eq!(fs::read(&file).unwrap(), b"sample");
            assert!(!undo.available());
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fixture::run(&mut fixture::command(TEST, dir.path()));
    assert_eq!(fs::read(dir.path().join("item")).unwrap(), b"new");
    assert!(!dir.path().join("Trash/files/item").exists());
    assert!(!dir.path().join("Trash/info/item.trashinfo").exists());
}

#[test]
fn replacing_a_merge_parent_while_answering_a_child_conflict_aborts() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source/tree");
    let dest = temp.path().join("dest/tree");
    let moved = temp.path().join("moved");
    let other = temp.path().join("elsewhere");
    for folder in [&source, &dest, &other] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("file"), "untouched").unwrap();
    }
    let request = TransferRequest {
        id: 1,
        kind: TransferKind::Move,
        sources: vec![source.clone()],
        destination: dest.parent().map(Into::into),
    };
    let (reports, _) = execute_recoverable(
        &request,
        &CancelFlag::default(),
        |_| {},
        |_, _, choice| {
            if choice == Some(ConflictChoice::Merge) {
                return ConflictChoice::Merge;
            }
            fs::rename(&dest, &moved).unwrap();
            std::os::unix::fs::symlink(&other, &dest).unwrap();
            ConflictChoice::KeepBoth
        },
    );
    assert!(matches!(reports[0].outcome, ItemOutcome::Failed { .. }));
    assert!(source.join("file").exists());
    assert_eq!(other.read_dir().unwrap().count(), 1);
    assert_eq!(moved.read_dir().unwrap().count(), 1);
}

#[test]
fn undo_replace_keeps_the_current_file_if_the_old_copy_was_purged() {
    const TEST: &str = "undo_replace_keeps_the_current_file_if_the_old_copy_was_purged";
    if let Some(root) = fixture::child(TEST) {
        let dir = root;
        let source = dir.join("from");
        let target = dir.join("to");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(source.join("a"), "next").unwrap();
        fs::write(target.join("a"), "old").unwrap();
        let request = TransferRequest {
            id: 1,
            kind: TransferKind::Copy,
            sources: vec![source.join("a")],
            destination: Some(target.clone()),
        };
        let cancel = CancelFlag::default();
        let (reports, mut undo) =
            execute_recoverable(&request, &cancel, |_| {}, |_, _, _| ConflictChoice::Replace);
        assert!(matches!(reports[0].outcome, ItemOutcome::Completed { .. }));
        let old = trash_entries()
            .unwrap()
            .into_iter()
            .find(|item| item.original() == target.join("a"))
            .unwrap();
        old.purge().unwrap();
        assert!(undo.execute(&cancel).is_err());
        assert_eq!(fs::read(target.join("a")).unwrap(), b"next");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    fixture::run(&mut fixture::command(TEST, temp.path()));
    assert_eq!(fs::read(temp.path().join("to/a")).unwrap(), b"next");
}

#[test]
fn partial_merge_reports_nested_changes_and_prompts_at_canonical_paths() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from/tree");
    let to = dir.path().join("to/tree");
    for folder in [&from, &to] {
        fs::create_dir_all(folder.join("nested")).unwrap();
        fs::write(folder.join("nested/clash"), b"conflict").unwrap();
    }
    fs::write(from.join("nested/new"), b"copied").unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(to.parent().unwrap(), &alias).unwrap();
    let request = TransferRequest {
        id: 1,
        kind: TransferKind::Copy,
        sources: vec![from],
        destination: Some(alias.clone()),
    };
    let (reports, _) = execute_recoverable(
        &request,
        &CancelFlag::default(),
        |_| {},
        |_, dest, extra| {
            assert!(dest.starts_with(&to));
            if extra == Some(ConflictChoice::Merge) {
                ConflictChoice::Merge
            } else {
                ConflictChoice::Skip
            }
        },
    );
    assert!(matches!(
        reports[0].outcome,
        ItemOutcome::PartialMerge { .. }
    ));
    assert!(
        reports[0]
            .changed_directories
            .contains(&alias.join("tree/nested"))
    );
    assert_eq!(fs::read(to.join("nested/new")).unwrap(), b"copied");
}

#[test]
#[ignore = "uses Bubblewrap to give both Trash locations their own disposable filesystems"]
fn cross_device_replace_and_undo() {
    const BIN: &str = "/tmp/replace-test/test-bin";
    if std::env::current_exe().unwrap() != std::path::Path::new(BIN) {
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let run = std::process::Command::new("/usr/bin/bwrap")
            .args([
                "--unshare-all",
                "--die-with-parent",
                "--ro-bind",
                "/",
                "/",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
                "--dir",
                "/tmp/replace-test",
                "--tmpfs",
                "/tmp/volume",
                "--bind",
                first.path().to_str().unwrap(),
                "/tmp/mount-one",
                "--bind",
                second.path().to_str().unwrap(),
                "/tmp/mount-two",
                "--ro-bind",
            ])
            .arg(std::env::current_exe().unwrap())
            .args([
                BIN,
                "--setenv",
                "XDG_DATA_HOME",
                "/tmp/replace-test",
                "--setenv",
                "HOME",
                "/tmp/replace-test",
                "--",
            ])
            .arg(BIN)
            .args([
                "--ignored",
                "--exact",
                "cross_device_replace_and_undo",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(String::from_utf8_lossy(&run.stdout).contains("1 passed"));
        return;
    }
    use std::{os::unix::fs::MetadataExt, path::Path};
    let root = Path::new("/tmp/replace-test");
    let volume = Path::new("/tmp/volume");
    assert_eq!(
        std::env::var("XDG_DATA_HOME").unwrap(),
        root.to_str().unwrap()
    );
    assert_ne!(
        root.metadata().unwrap().dev(),
        volume.metadata().unwrap().dev()
    );
    let first = Path::new("/tmp/mount-one");
    let second = Path::new("/tmp/mount-two");
    assert_eq!(
        first.metadata().unwrap().dev(),
        second.metadata().unwrap().dev()
    );
    for (from, to, name) in [
        (root, volume, "to volume"),
        (volume, root, "from volume"),
        (first, second, "bind mounts"),
    ] {
        let source = from.join(name);
        let dest = to.join(name);
        fs::write(&source, b"new").unwrap();
        fs::write(&dest, b"old").unwrap();
        let request = TransferRequest {
            id: 1,
            kind: TransferKind::Move,
            sources: vec![source.clone()],
            destination: Some(to.into()),
        };
        let cancel = CancelFlag::default();
        let (reports, mut undo) = execute_recoverable(
            &request,
            &cancel,
            |_| {},
            |_, _, extra| {
                assert_eq!(extra, Some(ConflictChoice::Replace));
                ConflictChoice::Replace
            },
        );
        assert!(
            matches!(reports[0].outcome, ItemOutcome::Completed { .. }),
            "{reports:?}"
        );
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        assert!(!source.exists());
        assert!(undo.available());
        undo.execute(&cancel).unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"new");
        assert_eq!(fs::read(&dest).unwrap(), b"old");
        assert!(!undo.available());

        let regular = from.join(format!("{name}-move"));
        let moved = to.join(format!("{name}-move"));
        fs::write(&regular, b"ordinary move").unwrap();
        let request = TransferRequest {
            sources: vec![regular.clone()],
            ..request
        };
        let (reports, mut undo) =
            execute_recoverable(&request, &cancel, |_| {}, |_, _, _| ConflictChoice::Skip);
        assert!(
            matches!(reports[0].outcome, ItemOutcome::Completed { .. }),
            "{reports:?}"
        );
        assert!(!regular.exists());
        assert_eq!(fs::read(&moved).unwrap(), b"ordinary move");
        undo.execute(&cancel).unwrap();
        assert_eq!(fs::read(&regular).unwrap(), b"ordinary move");
        assert!(!moved.exists());
    }
}

#[test]
fn replace_refuses_an_arrival_while_the_new_payload_is_being_staged() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("item");
    let dest = dir.path().join("to/item");
    let saved = dir.path().join("saved");
    fs::create_dir(dir.path().join("to")).unwrap();
    fs::write(&source, b"next").unwrap();
    fs::write(&dest, b"approved").unwrap();
    let request = TransferRequest {
        id: 1,
        kind: TransferKind::Copy,
        sources: vec![source.clone()],
        destination: dest.parent().map(Into::into),
    };
    let mut swapped = false;
    let (reports, undo) = execute_recoverable(
        &request,
        &CancelFlag::default(),
        |progress| {
            if progress.bytes_copied > 0 && !swapped {
                swapped = true;
                fs::rename(&dest, &saved).unwrap();
                fs::write(&dest, b"arrival").unwrap();
            }
        },
        |_, _, _| ConflictChoice::Replace,
    );
    assert!(swapped);
    assert!(matches!(reports[0].outcome, ItemOutcome::Failed { .. }));
    assert!(!undo.available());
    assert_eq!(fs::read(&saved).unwrap(), b"approved");
    assert_eq!(fs::read(&dest).unwrap(), b"arrival");
    assert_eq!(fs::read(&source).unwrap(), b"next");
}

#[test]
fn linked_trash_entries_undo_and_purge_as_a_batch() {
    use std::os::unix::fs::{MetadataExt, symlink};
    const TEST: &str = "linked_trash_entries_undo_and_purge_as_a_batch";
    let Some(base) = fixture::child(TEST) else {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        fs::create_dir(&data).unwrap();
        let alias = temp.path().join("alias");
        symlink(&data, &alias).unwrap();
        fixture::run(fixture::command(TEST, temp.path()).env("XDG_DATA_HOME", alias));
        return;
    };
    let first = base.join("first");
    let second = base.join("second");
    let external = base.join("external");
    fs::write(&first, "original").unwrap();
    fs::hard_link(&first, &second).unwrap();
    fs::hard_link(&first, &external).unwrap();
    let cancel = CancelFlag::default();
    let trash = |sources| {
        let request = TransferRequest {
            id: 1,
            kind: TransferKind::Trash,
            sources,
            destination: None,
        };
        let (reports, undo) = execute_recoverable(
            &request,
            &cancel,
            |_| {},
            |_, _, _| -> ConflictChoice { panic!() },
        );
        assert_eq!(reports.len(), request.sources.len());
        assert!(
            reports
                .iter()
                .all(|r| matches!(r.outcome, ItemOutcome::Completed { .. })),
            "{reports:?}"
        );
        undo
    };
    let mut undo = trash(vec![first.clone(), second.clone()]);
    assert!(!first.exists() && !second.exists());
    undo.execute(&cancel).unwrap();
    assert_eq!(
        fs::metadata(&first).unwrap().ino(),
        fs::metadata(&second).unwrap().ino()
    );
    let left = base.join("left");
    let right = base.join("right");
    for folder in [&left, &right] {
        fs::create_dir(folder).unwrap();
        fs::hard_link(&first, folder.join("inside")).unwrap();
    }
    trash(vec![first, second, left, right]);
    let entries = trash_entries()
        .unwrap()
        .into_iter()
        .filter(|item| item.original().starts_with(&base))
        .collect::<Vec<_>>();
    assert_eq!(entries.len(), 4);
    let mut removed = 0;
    file_explorer_fs::recovery::purge_entries(&entries, &cancel, || removed += 1).unwrap();
    assert_eq!(removed, 6);
    assert_eq!(fs::read(&external).unwrap(), b"original");
    assert_eq!(fs::metadata(&external).unwrap().nlink(), 1);
}

#[test]
fn moves_recheck_parents_and_follow_hard_links_through_undo() {
    const TEST: &str = "moves_recheck_parents_and_follow_hard_links_through_undo";
    let Some(base) = fixture::child(TEST) else {
        let temp = tempfile::tempdir().unwrap();
        fixture::run(&mut fixture::command(TEST, temp.path()));
        return;
    };
    fs::create_dir("from").unwrap();
    fs::create_dir("to").unwrap();
    fs::write("from/one", "original").unwrap();
    fs::hard_link("from/one", "from/two").unwrap();
    let cancel = CancelFlag::default();
    let request = TransferRequest {
        id: 1,
        kind: TransferKind::Move,
        sources: vec!["from/one".into(), "from/two".into()],
        destination: Some(base.join("to")),
    };
    let (reports, mut undo) =
        execute_recoverable(&request, &cancel, |_| {}, |_, _, _| ConflictChoice::Skip);
    assert!(
        reports
            .iter()
            .all(|r| matches!(r.outcome, ItemOutcome::Completed { .. })),
        "{reports:?}"
    );
    fs::rename("from", "renamed").unwrap();
    fs::create_dir("from").unwrap();
    let failure = undo.execute(&cancel).unwrap_err();
    assert!(failure.to_string().contains("folder changed"), "{failure}");
    assert_eq!(fs::read_dir("from").unwrap().count(), 0);
    fs::remove_dir("from").unwrap();
    fs::rename("renamed", "from").unwrap();
    undo.execute(&cancel).unwrap();
    for path in &request.sources {
        assert_eq!(fs::read(path).unwrap(), b"original");
    }
    assert_eq!(fs::read_dir("to").unwrap().count(), 0);
}

#[test]
fn trash_undo_refuses_edited_payloads_and_rewritten_records() {
    const TEST: &str = "trash_undo_refuses_edited_payloads_and_rewritten_records";
    let Some(base) = fixture::child(TEST) else {
        let temp = tempfile::tempdir().unwrap();
        fixture::run(&mut fixture::command(TEST, temp.path()));
        return;
    };
    for name in ["payload", "record"] {
        let source = base.join(name);
        fs::write(&source, b"before").unwrap();
        let cancel = CancelFlag::default();
        let request = TransferRequest {
            id: 1,
            kind: TransferKind::Trash,
            sources: vec![source.clone()],
            destination: None,
        };
        let (_, mut undo) =
            execute_recoverable(&request, &cancel, |_| {}, |_, _, _| ConflictChoice::Skip);
        assert!(undo.available());
        let target = base.join("Trash/files").join(name);
        if name == "payload" {
            fs::write(&target, b"after").unwrap();
        } else {
            let record = base.join("Trash/info/record.trashinfo");
            fs::rename(&record, base.join("old-record")).unwrap();
            fs::copy(base.join("old-record"), record).unwrap();
        }
        assert!(undo.execute(&cancel).is_err());
        assert!(!source.exists());
        assert!(target.exists());
    }
}

#[test]
fn cancelled_merge_keeps_undo_for_the_published_child() {
    const TEST: &str = "cancelled_merge_keeps_undo_for_the_published_child";
    let Some(base) = fixture::child(TEST) else {
        let temp = tempfile::tempdir().unwrap();
        fixture::run(&mut fixture::command(TEST, temp.path()));
        return;
    };
    let from = base.join("from/tree");
    let to = base.join("to/tree");
    for folder in [&from, &to] {
        fs::create_dir_all(folder).unwrap();
        for name in ["a", "b"] {
            fs::write(folder.join(name), name).unwrap();
        }
    }
    let cancel = CancelFlag::default();
    let mut first = None;
    let request = TransferRequest {
        id: 1,
        kind: TransferKind::Copy,
        sources: vec![from],
        destination: Some(base.join("to")),
    };
    let (reports, mut undo) = execute_recoverable(
        &request,
        &cancel,
        |_| {},
        |_, dest, extra| {
            if extra == Some(ConflictChoice::Merge) {
                return ConflictChoice::Merge;
            }
            if first.is_none() {
                first = Some(to.join(format!(
                    "{} (2)",
                    dest.file_name().unwrap().to_string_lossy()
                )));
                return ConflictChoice::KeepBoth;
            }
            cancel.store(true, std::sync::atomic::Ordering::Release);
            ConflictChoice::KeepBoth
        },
    );
    let published = first.unwrap();
    assert!(published.exists());
    assert!(matches!(
        reports[0].outcome,
        ItemOutcome::PartialMerge { .. }
    ));
    assert!(reports[0].changed_directories.contains(&to));
    assert!(undo.available());
    undo.execute(&CancelFlag::default()).unwrap();
    assert!(!published.exists());
    assert_eq!(fs::read_dir(to).unwrap().count(), 2);
}

#[test]
fn creation_undo_rejects_replacements_of_the_same_kind() {
    use file_explorer_fs::recovery::{EntryEdit, Undo};
    const TEST: &str = "creation_undo_rejects_replacements_of_the_same_kind";
    let Some(base) = fixture::child(TEST) else {
        let temp = tempfile::tempdir().unwrap();
        fixture::run(&mut fixture::command(TEST, temp.path()));
        return;
    };
    for create in [EntryEdit::create_file, EntryEdit::create_folder] {
        let (name, edit) = create(&base).unwrap();
        Undo::inline(edit.unwrap())
            .execute(&CancelFlag::default())
            .unwrap();
        assert!(!base.join(name).exists());
        let (name, edit) = create(&base).unwrap();
        fs::rename(base.join(&name), base.join(format!("kept-{name}"))).unwrap();
        let (arrival, _) = create(&base).unwrap();
        assert_eq!(arrival, name);
        assert!(
            Undo::inline(edit.unwrap())
                .execute(&CancelFlag::default())
                .is_err()
        );
        assert!(base.join(arrival).exists());
    }
}
