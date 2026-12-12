use super::*;
use std::os::unix::fs::symlink;

#[test]
fn raw_names_hidden_ignored_and_links_are_respected() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("tree");
    fs::create_dir_all(dir.join(".private")).unwrap();
    fs::create_dir_all(dir.join("target")).unwrap();
    let raw = dir.join(path_from_row(b"alpha-\xff.txt".to_vec()));
    fs::write(&raw, "contents").unwrap();
    fs::write(dir.join(".private/ALPHA"), "").unwrap();
    fs::write(dir.join("target/alpha"), "").unwrap();
    fs::write(dir.join("the alpha \"test\""), "").unwrap();
    symlink(&dir, dir.join("loop")).unwrap();
    let db = Index::new(&temp.path().join("cache"));
    let info = db.rebuild(&dir, Arc::default(), |_| {}).unwrap();
    assert_eq!(info.count, 7);
    let query = |text| {
        db.query(text, Default::default(), Arc::default())
            .unwrap()
            .hits
    };
    assert_eq!(query("al")[0].candidate.raw_path, raw);
    assert_eq!(query("ALPHA").len(), 2);
    assert_eq!(query("\"test\"").len(), 1);
    let result = db
        .query(
            "alpha",
            SearchOptions {
                include_hidden: true,
                include_ignored: true,
                max_results: None,
            },
            Arc::default(),
        )
        .unwrap();
    assert_eq!(result.hits.len(), 4);
    assert_eq!(result.hits[0].candidate.file_name.to_lowercase(), "alpha");
    db.forget(&dir).unwrap();
    assert!(query("alpha").is_empty());
}

#[test]
fn concurrent_snapshots_keep_the_previous_generation_until_commit() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("root");
    fs::create_dir(&dir).unwrap();
    let index = Index::new(&temp.path().join("cache"));
    fs::write(dir.join("original"), "").unwrap();
    index.rebuild(&dir, Arc::default(), |_| {}).unwrap();
    fs::remove_file(dir.join("original")).unwrap();
    fs::write(dir.join("replacement"), "").unwrap();
    assert!(matches!(
        index.rebuild(&dir, Arc::new(CancelFlag::new(true)), |_| {}),
        Err(FsError::Cancelled)
    ));
    let old = reader(&index.path(&dir)).unwrap();
    // A freshly opened reader must see only the last committed generation.
    for i in 0..5000 {
        File::create(dir.join(i.to_string())).unwrap();
    }
    let cancel = Arc::<CancelFlag>::default();
    let result = index.rebuild(&dir, cancel.clone(), |_| {
        let live = index
            .query("original", Default::default(), Arc::default())
            .unwrap();
        assert_eq!(live.hits.len(), 1);
        assert_eq!(live.roots[0].count, 1);
        cancel.store(true, Ordering::Release);
    });
    assert!(matches!(result, Err(FsError::Cancelled)));
    assert!(cancel.load(Ordering::Acquire));
    assert_eq!(
        index
            .query("original", Default::default(), Arc::default())
            .unwrap()
            .hits
            .len(),
        1
    );
    index.rebuild(&dir, Arc::default(), |_| {}).unwrap();
    assert_eq!(
        lookup(
            &old,
            &dir,
            "original",
            Default::default(),
            20,
            &CancelFlag::default()
        )
        .unwrap()
        .finish()
        .0
        .len(),
        1
    );
    let query = |text| {
        index
            .query(text, Default::default(), Arc::default())
            .unwrap()
            .hits
    };
    assert!(query("original").is_empty());
    assert_eq!(query("place").len(), 1);
}

#[test]
fn the_limit_follows_ranking_even_when_the_best_prefix_sorts_last() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("tree");
    fs::create_dir(&dir).unwrap();
    for name in [
        "abaaaa",
        "abbbbb",
        "abz",
        "report xyz long.txt",
        "ZZxyz",
        "a xyz",
    ] {
        fs::write(dir.join(name), "").unwrap();
    }
    let db = Index::new(&temp.path().join("cache"));
    db.rebuild(&dir, Arc::default(), |_| {}).unwrap();
    for needle in ["ab", "xyz"] {
        let all = db
            .query(needle, Default::default(), Arc::default())
            .unwrap();
        assert_eq!(all.hits.len(), 3);
        let one = db
            .query(
                needle,
                SearchOptions {
                    max_results: Some(1),
                    ..Default::default()
                },
                Arc::default(),
            )
            .unwrap();
        assert!(one.limited);
        assert_eq!(one.hits, all.hits[..1]);
        if needle == "ab" {
            assert_eq!(one.hits[0].candidate.file_name, "abz");
        }
    }
    let reader = reader(&db.path(&dir)).unwrap();
    assert!(matches!(
        lookup(
            &reader,
            &dir,
            "ab",
            Default::default(),
            1,
            &CancelFlag::new(true)
        ),
        Err(FsError::Cancelled)
    ));
}

#[test]
fn prefix_covers_the_last_unicode_scalar_and_unbounded_ranges() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("tree");
    fs::create_dir(&dir).unwrap();
    let queries = ["ab", "xyz", "x\u{10ffff}", "\u{d7ff}", "\u{10ffff}"];
    for needle in queries {
        fs::write(dir.join(format!("{needle}\u{10ffff}rest")), "").unwrap();
    }
    let db = Index::new(&temp.path().join("cache"));
    db.rebuild(&dir, Arc::default(), |_| {}).unwrap();
    for needle in queries {
        let result = db
            .query(needle, Default::default(), Arc::default())
            .unwrap();
        assert_eq!(result.failed, 0);
        assert_eq!(result.hits.len(), 1);
        assert_eq!(
            result.hits[0].candidate.file_name,
            format!("{needle}\u{10ffff}rest")
        );
    }
    assert!(matches!(
        db.databases(&CancelFlag::new(true)),
        Err(FsError::Cancelled)
    ));
}

#[test]
fn unavailable_snapshot_cleanup_is_scoped_to_the_file_shown() {
    let dir = tempfile::tempdir().unwrap();
    let db = Index::new(dir.path());
    fs::create_dir(&db.directory).unwrap();
    let file = db.path(Path::new("/no-longer-mounted"));
    let other = db.directory.join("unrelated.sqlite");
    fs::write(&file, b"broken").unwrap();
    fs::write(&other, b"other").unwrap();
    let unavailable = || {
        db.query("", Default::default(), Arc::default())
            .unwrap()
            .unavailable
    };
    let first = unavailable();
    assert_eq!(first.len(), 1);
    fs::rename(&file, dir.path().join("old")).unwrap();
    fs::write(&file, b"newer").unwrap();
    assert!(db.forget_unavailable(&first[0]).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"newer");
    db.forget_unavailable(&unavailable()[0]).unwrap();
    assert!(!file.exists());
    assert_eq!(fs::read(&other).unwrap(), b"other");
}

#[test]
fn forget_uses_the_same_folder_key_as_rebuild_and_survives_unmount() {
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    fs::create_dir(&real).unwrap();
    let alias = temp.path().join("alias");
    symlink(&real, &alias).unwrap();
    let index = Index::new(temp.path());
    let info = index.rebuild(&alias, Arc::default(), |_| {}).unwrap();
    index.forget(&alias).unwrap();
    assert!(!index.path(&info.root).exists());
    index.rebuild(&alias, Arc::default(), |_| {}).unwrap();
    fs::remove_dir(&real).unwrap();
    index.forget(&info.root).unwrap();
    assert!(!index.path(&info.root).exists());
}

#[test]
fn a_replaced_cache_does_not_receive_a_locked_build() {
    let temp = tempfile::tempdir().unwrap();
    let index = Index::new(temp.path());
    let dir = temp.path().join("tree");
    fs::create_dir(&dir).unwrap();
    for i in 0..5000 {
        File::create(dir.join(i.to_string())).unwrap();
    }
    let mut replaced = false;
    let result = index.rebuild(&dir, Arc::default(), |_| {
        if std::mem::replace(&mut replaced, true) {
            return;
        }
        fs::rename(&index.directory, temp.path().join("old")).unwrap();
        fs::create_dir(&index.directory).unwrap();
    });
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("index directory changed")
    );
    assert!(replaced);
    assert!(fs::read_dir(index.directory).unwrap().next().is_none());
}

#[test]
fn temporarily_unreadable_snapshot_is_retryable() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let index = Index::new(temp.path());
    let dir = temp.path().join("tree");
    fs::create_dir(&dir).unwrap();
    index.rebuild(&dir, Arc::default(), |_| {}).unwrap();
    let path = index.path(&dir);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let result = index.query("", Default::default(), Arc::default()).unwrap();
    assert_eq!(result.failed, 1);
    assert!(result.errors[0].contains("Retry later"));
    assert!(result.unavailable.is_empty());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        index
            .query("", Default::default(), Arc::default())
            .unwrap()
            .roots
            .len(),
        1
    );
}

#[test]
fn readable_non_index_is_reported_as_an_invalid_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let index = Index::new(temp.path());
    fs::create_dir(&index.directory).unwrap();
    let db = Connection::open(index.path(Path::new("/offline"))).unwrap();
    for sql in ["CREATE TABLE something(x)", "CREATE TABLE info(root BLOB)"] {
        db.execute_batch(sql).unwrap();
        let report = index.query("", Default::default(), Arc::default()).unwrap();
        assert_eq!(report.unavailable.len(), 1);
    }
}
