use super::*;
use file_explorer_core::batch_rename::{Row, Status};
use std::time::{Duration, UNIX_EPOCH};

fn listed_identities(dir: &Path) -> HashMap<OsString, Identity> {
    let cancel = CancelFlag::default();
    let mut entries = crate::list_directory(dir, &cancel).unwrap();
    crate::listing::populate_metadata(dir, &mut entries, &cancel).unwrap();
    entries
        .into_iter()
        .map(|entry| (entry.raw_name, entry.identity.unwrap()))
        .collect()
}

fn setup(pairs: &[(&str, &str)]) -> (tempfile::TempDir, Snapshot, Plan) {
    let dir = tempfile::tempdir().unwrap();
    let rows: Vec<_> = pairs
        .iter()
        .map(|&(old, new)| {
            fs::write(dir.path().join(old), old).unwrap();
            Row {
                old: old.into(),
                new: Some(new.into()),
                status: Status::Renamed,
            }
        })
        .collect();
    let snapshot = Snapshot::capture(dir.path(), &listed_identities(dir.path())).unwrap();
    (dir, snapshot, Plan::from_preview(&rows).unwrap())
}

fn assert_names(dir: &Path, expected: &[(&str, &str)]) {
    let actual: HashMap<_, _> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), fs::read_to_string(entry.path()).unwrap())
        })
        .collect();
    assert_eq!(
        actual,
        expected
            .iter()
            .map(|&(name, contents)| (OsString::from(name), contents.to_string()))
            .collect()
    );
}

#[test]
fn swap_three_cycle_and_chain_undo_without_residue() {
    for pairs in [
        &[("a", "b"), ("b", "a")][..],
        &[("a", "b"), ("b", "c"), ("c", "a")],
        &[("a", "b"), ("b", "c")],
    ] {
        let (dir, snapshot, plan) = setup(pairs);
        let undo = snapshot.apply(&plan, &CancelFlag::default()).unwrap();
        assert_names(
            dir.path(),
            &pairs
                .iter()
                .map(|&(old, new)| (new, old))
                .collect::<Vec<_>>(),
        );
        undo.execute(&CancelFlag::default()).unwrap();
        assert_names(
            dir.path(),
            &pairs.iter().map(|&(old, _)| (old, old)).collect::<Vec<_>>(),
        );
    }
}

#[test]
fn a_changed_source_or_new_sibling_refuses_the_whole_plan() {
    let (dir, snapshot, plan) = setup(&[("a", "x"), ("b", "y")]);
    fs::rename(dir.path().join("b"), dir.path().join("aside")).unwrap();
    fs::write(dir.path().join("b"), "replacement").unwrap();
    fs::write(dir.path().join("y"), "outside").unwrap();
    let error = snapshot
        .apply(&plan, &CancelFlag::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains("/b changed"));
    assert!(error.contains("/y already exists"));
    assert!(
        snapshot
            .observe()
            .unwrap()
            .changed
            .contains(OsStr::new("b"))
    );
    assert_names(
        dir.path(),
        &[
            ("a", "a"),
            ("b", "replacement"),
            ("aside", "b"),
            ("y", "outside"),
        ],
    );
}

#[test]
fn a_mid_batch_collision_restores_successful_steps_without_overwriting() {
    let (dir, snapshot, plan) = setup(&[("a", "x"), ("b", "y")]);
    let error = execute(
        &snapshot.root,
        &snapshot.identities,
        &plan,
        &CancelFlag::default(),
        &mut |phase, _, to| {
            if phase == RenamePhase::Before && to.ends_with("y") {
                fs::write(to, "outside").unwrap();
            }
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("/y"));
    assert!(error.rollback.is_empty());
    assert!(!error.left_changes());
    assert_names(dir.path(), &[("a", "a"), ("b", "b"), ("y", "outside")]);
}

#[test]
fn cancellation_rolls_back_a_temporary_step() {
    let (dir, snapshot, plan) = setup(&[("a", "b"), ("b", "a")]);
    let cancel = CancelFlag::default();
    let error = execute(
        &snapshot.root,
        &snapshot.identities,
        &plan,
        &cancel,
        &mut |_, _, _| cancel.store(true, Relaxed),
    )
    .unwrap_err();
    assert!(error.cancelled);
    assert!(error.rollback.is_empty());
    assert_names(dir.path(), &[("a", "a"), ("b", "b")]);
}

#[test]
fn undo_refuses_if_a_renamed_entry_has_changed() {
    let (dir, snapshot, plan) = setup(&[("a", "x"), ("b", "y")]);
    let undo = snapshot.apply(&plan, &CancelFlag::default()).unwrap();
    fs::rename(dir.path().join("y"), dir.path().join("aside")).unwrap();
    fs::write(dir.path().join("y"), "replacement").unwrap();
    assert!(
        undo.execute(&CancelFlag::default())
            .unwrap_err()
            .to_string()
            .contains("/y changed")
    );
    assert_names(
        dir.path(),
        &[("x", "a"), ("y", "replacement"), ("aside", "b")],
    );
}

#[test]
fn forward_validates_unchanged_sources_and_undo_omits_them() {
    let (dir, snapshot, plan) = setup(&[("a", "x"), ("keep", "keep")]);
    let keep = dir.path().join("keep");
    let aside = dir.path().join("aside");
    fs::rename(&keep, &aside).unwrap();
    assert!(snapshot.apply(&plan, &CancelFlag::default()).is_err());
    fs::rename(aside, &keep).unwrap();

    let undo = snapshot.apply(&plan, &CancelFlag::default()).unwrap();
    assert_eq!(undo.plan().renames().len(), 1);
    assert_eq!(undo.identities.len(), 1);
    fs::remove_file(keep).unwrap();
    undo.execute(&CancelFlag::default()).unwrap();
    assert_names(dir.path(), &[("a", "a")]);
}

#[test]
fn a_source_swapped_between_check_and_rename_is_left_at_the_new_name() {
    let (dir, snapshot, plan) = setup(&[("a", "x"), ("b", "y")]);
    let error = execute(
        &snapshot.root,
        &snapshot.identities,
        &plan,
        &CancelFlag::default(),
        &mut |phase, from, _| {
            if phase == RenamePhase::Before && from.ends_with("b") {
                fs::rename(from, from.with_file_name("aside")).unwrap();
                fs::write(from, "replacement").unwrap();
            }
        },
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "{} → {}: Move completed. Destination verification failed, so this move was left in place without rollback",
            dir.path().join("b").display(),
            dir.path().join("y").display(),
        )
    );
    assert!(error.rollback.is_empty());
    assert!(error.left_moved && error.left_changes());
    assert_names(
        dir.path(),
        &[("a", "a"), ("y", "replacement"), ("aside", "b")],
    );
}

#[test]
fn a_destination_replaced_after_rename_stays_put_during_apply_and_undo() {
    for undoing in [false, true] {
        let (dir, snapshot, forward) = setup(&[("a", "x"), ("b", "y")]);
        let undo = undoing.then(|| snapshot.apply(&forward, &CancelFlag::default()).unwrap());
        let (root, identities, plan, from, to) = match &undo {
            Some(undo) => (&undo.root, &undo.identities, &undo.plan, "y", "b"),
            None => (&snapshot.root, &snapshot.identities, &forward, "b", "y"),
        };
        let error = execute(
            root,
            identities,
            plan,
            &CancelFlag::default(),
            &mut |phase, _, dest| {
                if phase == RenamePhase::After && dest.ends_with(to) {
                    fs::rename(dest, dest.with_file_name("aside")).unwrap();
                    fs::write(dest, "outside").unwrap();
                }
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains(&format!("/{from} → ")));
        assert!(
            error
                .to_string()
                .contains(&format!("/{to}: Move completed. Destination verification failed, so this move was left in place without rollback"))
        );
        assert!(error.rollback.is_empty());
        let earlier = if undoing { "x" } else { "a" };
        assert_names(
            dir.path(),
            &[(earlier, "a"), (to, "outside"), ("aside", "b")],
        );
    }
}

#[test]
fn a_destination_replaced_during_rollback_stays_put() {
    let (dir, snapshot, plan) = setup(&[("a", "x"), ("b", "y")]);
    let error = execute(
        &snapshot.root,
        &snapshot.identities,
        &plan,
        &CancelFlag::default(),
        &mut |phase, _, to| match phase {
            RenamePhase::Before if to.ends_with("y") => fs::write(to, "outside").unwrap(),
            RenamePhase::After if to.ends_with("a") => {
                fs::rename(to, to.with_file_name("aside")).unwrap();
                fs::write(to, "replacement").unwrap();
            }
            _ => {}
        },
    )
    .unwrap_err();
    assert_eq!(error.rollback.len(), 1);
    assert!(error.rollback[0].contains("/x → "));
    assert!(error.rollback[0].contains(
        "/a: Move completed. Destination verification failed, so this move was left in place without rollback"
    ));
    assert_names(
        dir.path(),
        &[
            ("a", "replacement"),
            ("b", "b"),
            ("y", "outside"),
            ("aside", "a"),
        ],
    );
}

#[test]
fn statx_identity_requires_the_inode_field_even_when_birth_time_is_reported() {
    use rustix::fs::{AtFlags, StatxFlags, statx};

    let file = tempfile::tempfile().unwrap();
    let mut stat = statx(
        &file,
        "",
        AtFlags::EMPTY_PATH,
        StatxFlags::INO | StatxFlags::BTIME,
    )
    .unwrap();
    stat.stx_mask = StatxFlags::BTIME.bits();
    assert_eq!(identity_from_statx(stat), None);

    stat.stx_mask = StatxFlags::INO.bits();
    assert_eq!(
        identity_from_statx(stat),
        Some(Identity {
            birth: None,
            ..identity_from_metadata(&file.metadata().unwrap())
        })
    );
}

#[test]
fn a_statx_birth_time_before_the_epoch_uses_nanoseconds() {
    assert_eq!(
        statx_time(-1, 123),
        Some(UNIX_EPOCH - Duration::from_nanos(999_999_877)),
    );
}

#[test]
fn capture_keeps_birth_time_when_the_listing_has_none() {
    let dir = tempfile::tempdir().unwrap();
    let name = OsStr::new("a");
    fs::write(dir.path().join(name), "a").unwrap();
    let actual = Folder::open(dir.path())
        .unwrap()
        .entry_identity(name)
        .unwrap();
    if actual.birth.is_none() {
        // Birth time is optional on Linux and depends on the fixture's filesystem.
        return;
    }
    let mut listed = listed_identities(dir.path());
    listed.get_mut(name).unwrap().birth = None;

    let snapshot = Snapshot::capture(dir.path(), &listed).unwrap();
    assert_eq!(snapshot.identities[name], actual);
}

#[test]
fn undo_refuses_a_matching_inode_with_a_different_birth_time() {
    let (dir, snapshot, plan) = setup(&[("a", "x"), ("b", "y")]);
    let mut undo = snapshot.apply(&plan, &CancelFlag::default()).unwrap();
    let identity = undo.identities.get_mut(OsStr::new("y")).unwrap();
    identity.birth = Some(identity.birth.unwrap_or(UNIX_EPOCH) + Duration::from_nanos(1));

    let error = undo.execute(&CancelFlag::default()).unwrap_err();
    assert!(error.to_string().contains("/y changed"));
    assert_names(dir.path(), &[("x", "a"), ("y", "b")]);
}

#[test]
fn renames_symlinks_without_following_them() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("target"), "target").unwrap();
    std::os::unix::fs::symlink("target", dir.path().join("link")).unwrap();
    std::os::unix::fs::symlink("missing", dir.path().join("broken")).unwrap();
    let mut expected = listed_identities(dir.path());
    let target = expected.remove(OsStr::new("target")).unwrap();
    assert_ne!(expected[OsStr::new("link")].ino, target.ino);
    let snapshot = Snapshot::capture(dir.path(), &expected).unwrap();
    let rows = [("link", "new-link"), ("broken", "new-broken")].map(|(old, new)| Row {
        old: old.into(),
        new: Some(new.into()),
        status: Status::Renamed,
    });
    let plan = Plan::from_preview(&rows).unwrap();
    snapshot.apply(&plan, &CancelFlag::default()).unwrap();
    assert_eq!(
        fs::read_link(dir.path().join("new-link")).unwrap(),
        Path::new("target")
    );
    assert_eq!(
        fs::read_link(dir.path().join("new-broken")).unwrap(),
        Path::new("missing")
    );
}

#[test]
fn rollback_reports_both_names_if_an_outside_file_blocks_restoration() {
    let (dir, snapshot, plan) = setup(&[("a", "x"), ("b", "y")]);
    let error = execute(
        &snapshot.root,
        &snapshot.identities,
        &plan,
        &CancelFlag::default(),
        &mut |phase, _, to| {
            if phase == RenamePhase::Before && to.ends_with("y") {
                fs::write(to, "outside target").unwrap();
                fs::write(to.with_file_name("a"), "outside source").unwrap();
            }
        },
    )
    .unwrap_err();
    assert_eq!(error.rollback.len(), 1);
    assert!(error.rollback[0].contains("/x → "));
    assert!(error.rollback[0].contains("/a:"));
    assert_names(
        dir.path(),
        &[
            ("a", "outside source"),
            ("b", "b"),
            ("x", "a"),
            ("y", "outside target"),
        ],
    );
}

#[test]
fn undo_refuses_if_an_outside_file_claimed_an_old_name() {
    let (dir, snapshot, plan) = setup(&[("a", "x"), ("b", "y")]);
    let undo = snapshot.apply(&plan, &CancelFlag::default()).unwrap();
    fs::write(dir.path().join("b"), "outside").unwrap();
    let error = undo
        .execute(&CancelFlag::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains("/b already exists"));
    assert_names(dir.path(), &[("b", "outside"), ("x", "a"), ("y", "b")]);
}
