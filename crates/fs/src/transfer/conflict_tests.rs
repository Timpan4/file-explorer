use super::*;

#[test]
fn a_merge_child_never_uses_a_replacement_parent() {
    for replacing_source in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("from");
        let target = temp.path().join("to");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(source.join("item"), "selected").unwrap();
        let from = fs::File::open(&source).unwrap();
        let to = fs::File::open(&target).unwrap();
        let moved = temp.path().join("moved");
        let replaced = if replacing_source { &source } else { &target };
        fs::rename(replaced, &moved).unwrap();
        fs::create_dir(replaced).unwrap();
        if replacing_source {
            fs::write(source.join("item"), "other").unwrap();
        }
        let mut undo = Undo::default();
        let mut job = Job {
            kind: TransferKind::Move,
            cancel: &CancelFlag::default(),
            copied: &mut |_| {},
            conflict: &mut |_, _, _| unreachable!(),
            undo: &mut undo,
            changed: &mut Default::default(),
            merged_children: &mut false,
        };
        let result = job.run_at(&source.join("item"), Some(&target), 1, Some((&from, &to)));
        assert!(result.is_err());
        assert!(!undo.available());
        assert!(!target.join("item").exists());
        if replacing_source {
            assert_eq!(fs::read(moved.join("item")).unwrap(), b"selected");
            assert_eq!(fs::read(source.join("item")).unwrap(), b"other");
        } else {
            assert_eq!(fs::read(source.join("item")).unwrap(), b"selected");
            assert!(!moved.join("item").exists());
        }
    }
}

#[test]
fn a_blocked_rollback_keeps_the_restore_step_and_reports_the_changed_parent() {
    const TEST: &str = "EXPLORER_ROLLBACK_TEST";
    let Some(path) = std::env::var_os(TEST) else {
        let dir = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "transfer::conflicts::tests::a_blocked_rollback_keeps_the_restore_step_and_reports_the_changed_parent", "--nocapture"])
            .env(TEST, dir.path()).env("HOME", dir.path()).env("XDG_DATA_HOME", dir.path()).output().unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        assert_eq!(fs::read(dir.path().join("target")).unwrap(), b"old");
        return;
    };
    let folder = Path::new(&path);
    let target = folder.join("target");
    fs::write(&target, b"old").unwrap();
    let old = Stamp::read(&target).unwrap();
    let bin = Bin::for_entry(&target, old).unwrap();
    guarded::take(&target, old, |slot| bin.store(slot)).unwrap();
    fs::write(&target, b"unrelated arrival").unwrap();
    let mut undo = Undo::default();
    let mut changed = Default::default();
    let mut merged_children = false;
    let cancel = CancelFlag::default();
    let mut job = Job {
        kind: TransferKind::Copy,
        cancel: &cancel,
        copied: &mut |_| {},
        conflict: &mut |_, _, _| unreachable!(),
        undo: &mut undo,
        changed: &mut changed,
        merged_children: &mut merged_children,
    };
    let error = job.rollback_replacement(
        &target,
        folder,
        Stamp::read(folder).unwrap().id,
        old,
        io::Error::other("publication failed").into(),
    );
    assert!(error.to_string().contains("Prior version in Trash"));
    assert!(changed.contains(folder));
    assert!(!merged_children);
    assert!(undo.available());
    assert!(undo.execute(&cancel).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"unrelated arrival");
    fs::remove_file(&target).unwrap();
    undo.execute(&cancel).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"old");
    assert!(!undo.available());

    // An empty replacement of the *parent* must not accept restoration, even
    // when the original filename happens to be free in that directory.
    let parent = folder.join("original-parent");
    let away = folder.join("renamed");
    fs::create_dir(&parent).unwrap();
    let original = parent.join("old-file");
    fs::write(&original, b"prior").unwrap();
    let prior = Stamp::read(&original).unwrap();
    let approved = Stamp::read(&parent).unwrap().id;
    let bin = Bin::for_entry(&original, prior).unwrap();
    guarded::take(&original, prior, |slot| bin.store(slot)).unwrap();
    fs::rename(&parent, &away).unwrap();
    fs::create_dir(&parent).unwrap();
    let mut job = Job {
        kind: TransferKind::Copy,
        cancel: &cancel,
        copied: &mut |_| {},
        conflict: &mut |_, _, _| unreachable!(),
        undo: &mut undo,
        changed: &mut changed,
        merged_children: &mut merged_children,
    };
    let error = job.rollback_replacement(
        &original,
        &parent,
        approved,
        prior,
        io::Error::other("folder moved").into(),
    );
    assert!(
        error.to_string().contains("Prior version in Trash"),
        "{error}"
    );
    assert!(!original.exists());
    assert!(undo.execute(&cancel).is_err());
    assert!(undo.available());
    assert!(!original.exists());
    fs::remove_dir(&parent).unwrap();
    fs::rename(&away, &parent).unwrap();
    undo.execute(&cancel).unwrap();
    assert_eq!(fs::read(original).unwrap(), b"prior");
}
