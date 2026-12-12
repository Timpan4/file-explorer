#[cfg(target_os = "linux")]
use crate::CancelFlag;
use crate::FsError;
use file_explorer_core::ItemOutcome;
use std::path::Path;

pub(super) fn trash_item(source: &Path) -> Result<ItemOutcome, FsError> {
    ::trash::delete(source).map_err(|error| FsError::Trash(error.to_string()))?;
    Ok(ItemOutcome::Completed { dest: None })
}

#[cfg(target_os = "linux")]
pub(super) fn retire(source: &Path, cancel: &CancelFlag) -> Result<(), FsError> {
    super::check_cancel(cancel)?;
    require_rename_to_trash(source).map_err(|error| FsError::Trash(error.to_string()))?;
    super::check_cancel(cancel)?;
    trash_item(source)?;
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn retire_checked(
    anchored: &Path,
    original: &Path,
    stamp: crate::recovery::Stamp,
    cancel: &CancelFlag,
) -> Result<(), FsError> {
    use crate::recovery::{Bin, guarded};
    super::check_cancel(cancel)?;
    require_rename_to_trash(original).map_err(|error| FsError::Trash(error.to_string()))?;
    let bin = Bin::for_entry(original, stamp)?;
    guarded::take(anchored, stamp, |slot| {
        super::check_cancel(cancel)?;
        bin.store(slot)
    })
}

#[cfg(target_os = "linux")]
fn require_rename_to_trash(source: &Path) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
    use std::{env, io, path};

    fn mount_id(path: &Path, flags: AtFlags) -> io::Result<u64> {
        let info = statx(CWD, path, flags, StatxFlags::MNT_ID)?;
        if !StatxFlags::from_bits_retain(info.stx_mask).contains(StatxFlags::MNT_ID) {
            return Err(io::Error::other("filesystem mount identity is unavailable"));
        }
        Ok(info.stx_mnt_id)
    }

    fn enclosing_mount(mut path: &Path) -> io::Result<u64> {
        loop {
            match mount_id(path, AtFlags::empty()) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    path = path.parent().ok_or(error)?;
                }
                result => return result,
            }
        }
    }

    let data_home = env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(path::PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| path::PathBuf::from(home).join(".local/share"))
        })
        .ok_or_else(|| io::Error::other("could not locate the home Trash"))?;
    let home_trash = path::absolute(data_home.join("Trash"))?;
    let source_mount = mount_id(source, AtFlags::SYMLINK_NOFOLLOW)?;
    // The trash crate can fall back from per-volume Trash to copy-and-remove
    // into the home Trash. A failed tree removal can leave a partial source.
    if source_mount != enclosing_mount(&home_trash)?
        || source_mount != enclosing_mount(&home_trash.join("files"))?
    {
        return Err(io::Error::other(
            "cannot guarantee a same-mount rename to Trash",
        ));
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use crate::{CancelFlag, execute_transfer};
    use file_explorer_core::{ConflictChoice, ItemOutcome, TransferKind, TransferRequest};
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    #[test]
    fn xdg_trash_and_cross_device_move_use_isolated_trash() {
        const FIXTURE: &str = "FILE_EXPLORER_TEST_TRASH_FIXTURE";
        const SECOND_MOUNT: &str = "FILE_EXPLORER_TEST_TRASH_SECOND_MOUNT";
        if let Some(root) = std::env::var_os(FIXTURE) {
            let root = PathBuf::from(root);
            check_explicit_trash(&root);
            if let Some(mount) = std::env::var_os(SECOND_MOUNT) {
                check_cross_device_move(&root, &PathBuf::from(mount));
            }
            return;
        }

        // Change XDG_DATA_HOME only in a dedicated subprocess, before the crate reads it.
        let root = tempfile::tempdir().unwrap();
        let other_mount = tempfile::tempdir_in("/dev/shm").ok().filter(|dir| {
            root.path().metadata().unwrap().dev() != dir.path().metadata().unwrap().dev()
        });
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "transfer::trash::tests::xdg_trash_and_cross_device_move_use_isolated_trash",
            ])
            .env(FIXTURE, root.path())
            .env("XDG_DATA_HOME", root.path())
            .env("HOME", root.path())
            .env_remove(SECOND_MOUNT);
        if let Some(dir) = &other_mount {
            child.env(SECOND_MOUNT, dir.path());
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "isolated Trash test failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        if other_mount.is_some() {
            assert!(root.path().join("cross-device-verified").exists());
        }
    }

    fn no_conflict(_: &Path, _: &Path) -> ConflictChoice {
        panic!("unexpected conflict");
    }

    fn check_explicit_trash(root: &Path) {
        let source_folder = root.join("sources");
        fs::create_dir(&source_folder).unwrap();
        let first = source_folder.join("first");
        let missing = source_folder.join("missing");
        let last = source_folder.join("last");
        fs::write(&first, "first contents").unwrap();
        std::os::unix::fs::symlink("missing-target", &last).unwrap();
        let request = TransferRequest {
            id: 1,
            kind: TransferKind::Trash,
            sources: vec![first.clone(), missing.clone(), last.clone()],
            destination: None,
        };
        let reports = execute_transfer(&request, &CancelFlag::default(), |_| {}, no_conflict);
        assert_eq!(reports.len(), 3);
        assert_eq!(reports[0].outcome, ItemOutcome::Completed { dest: None });
        assert!(
            matches!(&reports[1].outcome, ItemOutcome::Failed { message } if message.contains(&missing.to_string_lossy()[..]))
        );
        assert_eq!(reports[2].outcome, ItemOutcome::Completed { dest: None });
        assert!(first.symlink_metadata().is_err());
        assert!(last.symlink_metadata().is_err());
        assert_eq!(
            fs::read(root.join("Trash/files/first")).unwrap(),
            b"first contents"
        );
        assert_eq!(
            fs::read_link(root.join("Trash/files/last")).unwrap(),
            Path::new("missing-target")
        );
        for name in ["first", "last"] {
            let info =
                fs::read_to_string(root.join(format!("Trash/info/{name}.trashinfo"))).unwrap();
            assert!(info.starts_with("[Trash Info]\nPath="));
            assert!(info.contains(&format!("/sources/{name}\n")));
        }
    }

    fn check_cross_device_move(root: &Path, dest: &Path) {
        let source = root.join("move-tree");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("payload"), "data").unwrap();
        std::os::unix::fs::symlink("missing", source.join("link")).unwrap();
        let request = TransferRequest {
            id: 2,
            kind: TransferKind::Move,
            sources: vec![source.clone()],
            destination: Some(dest.to_path_buf()),
        };
        let published = dest.join("move-tree");
        let reports = execute_transfer(&request, &CancelFlag::default(), |_| {}, no_conflict);
        assert_eq!(
            reports[0].outcome,
            ItemOutcome::Completed {
                dest: Some(published.clone())
            }
        );
        assert!(!source.exists());
        assert_eq!(fs::read(published.join("payload")).unwrap(), b"data");
        assert_eq!(
            fs::read_link(published.join("link")).unwrap(),
            Path::new("missing")
        );
        assert_eq!(
            fs::read(root.join("Trash/files/move-tree/payload")).unwrap(),
            b"data"
        );
        assert!(root.join("Trash/info/move-tree.trashinfo").exists());

        let source = root.join("changed");
        fs::write(&source, "before").unwrap();
        let request = TransferRequest {
            sources: vec![source.clone()],
            ..request
        };
        let mut inserted = false;
        let reports = execute_transfer(
            &request,
            &CancelFlag::default(),
            |progress| {
                if progress.bytes_copied > 0 && !inserted {
                    inserted = true;
                    fs::write(dest.join("changed"), "competing publication").unwrap();
                }
            },
            |_, _| {
                fs::write(&source, "after").unwrap();
                ConflictChoice::KeepBoth
            },
        );
        assert!(inserted);
        let published = dest.join("changed (2)");
        assert!(
            matches!(&reports[0].outcome, ItemOutcome::CopiedSourceRetained { source: old, dest, reason } if *old == source && *dest == published && reason.contains("Source changed"))
        );
        assert_eq!(fs::read(&source).unwrap(), b"after");
        assert_eq!(fs::read(&published).unwrap(), b"before");
        assert_eq!(
            fs::read(dest.join("changed")).unwrap(),
            b"competing publication"
        );

        let source = root.join("preexisting");
        fs::write(&source, "initial").unwrap();
        fs::write(dest.join("preexisting"), "competing").unwrap();
        let preflight = TransferRequest {
            sources: vec![source.clone()],
            ..request.clone()
        };
        let mut bytes = 0;
        let reports = execute_transfer(
            &preflight,
            &CancelFlag::default(),
            |p| bytes = p.bytes_copied,
            |_, target| {
                assert_eq!(target, dest.canonicalize().unwrap().join("preexisting"));
                fs::write(&source, "changed before staging").unwrap();
                ConflictChoice::KeepBoth
            },
        );
        assert!(matches!(reports[0].outcome, ItemOutcome::Failed { .. }));
        assert_eq!(bytes, 0);
        assert_eq!(fs::read(&source).unwrap(), b"changed before staging");
        assert_eq!(fs::read(dest.join("preexisting")).unwrap(), b"competing");
        assert!(!dest.join("preexisting (2)").exists());

        let source = root.join("trash-blocked");
        fs::write(&source, "payload").unwrap();
        fs::rename(root.join("Trash"), root.join("saved-trash")).unwrap();
        fs::write(root.join("Trash"), "blocks the Trash directory").unwrap();
        let request = TransferRequest {
            sources: vec![source.clone()],
            ..request
        };
        let reports = execute_transfer(&request, &CancelFlag::default(), |_| {}, no_conflict);
        let published = dest.join("trash-blocked");
        assert!(
            matches!(&reports[0].outcome, ItemOutcome::CopiedSourceRetained { source: retained, dest, reason } if *retained == source && *dest == published && reason.contains("trash"))
        );
        assert_eq!(fs::read(&source).unwrap(), b"payload");
        assert_eq!(fs::read(&published).unwrap(), b"payload");

        fs::remove_file(root.join("Trash")).unwrap();
        fs::create_dir(root.join("Trash")).unwrap();
        let alternate = dest.join("alternate-trash");
        fs::create_dir(&alternate).unwrap();
        std::os::unix::fs::symlink(&alternate, root.join("Trash/files")).unwrap();
        let source = root.join("other-mount-trash");
        fs::write(&source, "retain this").unwrap();
        let request = TransferRequest {
            sources: vec![source.clone()],
            ..request
        };
        let reports = execute_transfer(&request, &CancelFlag::default(), |_| {}, no_conflict);
        let published = dest.join("other-mount-trash");
        assert!(matches!(
            &reports[0].outcome,
            ItemOutcome::CopiedSourceRetained { source: retained, dest, reason }
            if *retained == source && *dest == published && reason.contains("same-mount rename"),
        ));
        assert_eq!(fs::read(&source).unwrap(), b"retain this");
        assert_eq!(fs::read(published).unwrap(), b"retain this");
        assert!(fs::read_dir(alternate).unwrap().next().is_none());
        fs::write(root.join("cross-device-verified"), "").unwrap();
    }
}
