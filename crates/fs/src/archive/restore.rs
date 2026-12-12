//! Restore only missing local paths. Never replace an unavailable volume with
//! a parent on another filesystem, or hide an access or parser failure.
use super::{CACHE, check_cancel, resolve};
use crate::{CancelFlag, FsError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Conventional removable-drive, GVfs and administrator mount roots. GIO
/// provides a stronger binding for volumes mounted elsewhere.
pub fn mount_path(path: &Path) -> bool {
    ["/media", "/run/media", "/mnt"]
        .iter()
        .any(|root| path.starts_with(root))
        || path.strip_prefix("/run/user").is_ok_and(|suffix| {
            suffix
                .components()
                .nth(1)
                .is_some_and(|c| c.as_os_str() == "gvfs")
        })
}

pub fn restored_folder(
    path: &Path,
    mounted: bool,
    cancel: &CancelFlag,
) -> Result<PathBuf, FsError> {
    check_cancel(cancel)?;
    if let Some((key, format)) = resolve(path) {
        let index = CACHE.index(&key, format, cancel)?;
        for ancestor in path.ancestors() {
            check_cancel(cancel)?;
            if let Ok(inner) = ancestor.strip_prefix(&key.path)
                && index.folder(inner).is_some()
            {
                return Ok(ancestor.to_owned());
            }
        }
        return Ok(key.path);
    }
    if mounted || mount_path(path) {
        return Ok(path.to_owned());
    }
    for ancestor in path.ancestors() {
        check_cancel(cancel)?;
        match std::fs::metadata(ancestor) {
            Ok(stat) if stat.is_dir() => return Ok(ancestor.to_owned()),
            Ok(_) => {}
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unavailable_mounts_never_fall_back_to_the_host_filesystem() {
        for name in [
            "/mnt/missing/photos",
            "/media/user/missing",
            "/run/media/user/drive",
            "/run/user/1000/gvfs/smb-share:server=nas,share=docs/path",
        ] {
            let path = Path::new(name);
            assert!(mount_path(path));
            assert_eq!(restored_folder(path, false, &false.into()).unwrap(), path);
        }
        assert!(!mount_path(Path::new("/mnt2/nas")));
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("unmounted/dir");
        assert_eq!(
            restored_folder(&missing, true, &false.into()).unwrap(),
            missing
        );
        assert_eq!(
            restored_folder(&missing, false, &false.into()).unwrap(),
            temp.path()
        );
        assert!(matches!(
            restored_folder(&missing, false, &true.into()),
            Err(FsError::Cancelled)
        ));
    }
}
