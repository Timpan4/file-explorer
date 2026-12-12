#![cfg(target_os = "linux")]
use file_explorer_core::{ConflictChoice, ItemOutcome, TransferKind, TransferRequest};
use file_explorer_fs::{CancelFlag, recovery::trash_entries, transfer::execute_recoverable};
use std::fs;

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
    const TEST: &str = "EXPLORER_TEST_RESTORE";
    if let Some(root) = std::env::var_os(TEST) {
        let dir = std::path::PathBuf::from(root);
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
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "restore_refuses_overwrite_and_empty_checks_the_snapshot",
            "--nocapture",
        ])
        .env(TEST, dir.path())
        .env("HOME", dir.path())
        .env("XDG_DATA_HOME", dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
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
    const FIXTURE: &str = "EXPLORER_TEST_PRIOR_MISSING";
    if let Some(root) = std::env::var_os(FIXTURE) {
        let dir = std::path::PathBuf::from(root);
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
    let run = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "undo_replace_keeps_the_current_file_if_the_old_copy_was_purged",
            "--nocapture",
        ])
        .env(FIXTURE, temp.path())
        .env("HOME", temp.path())
        .env("XDG_DATA_HOME", temp.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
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
