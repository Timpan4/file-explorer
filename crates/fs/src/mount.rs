//! A drive observation is only valid for this mount in this session.
//! UUIDs belong in saved tabs, kernel identities never do.
use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountIdentity {
    mount: u64,
    inode: u64,
}

impl MountIdentity {
    pub fn observe(root: &Path, native: bool) -> io::Result<Self> {
        let id = Self::read(root)?;
        // Native GIO roots must actually be mounted. GVfs exposes several
        // remote roots as directories on one shared FUSE mount.
        if native
            && let Some(parent) = root.parent()
            && id.mount == Self::read(parent)?.mount
        {
            return Err(io::Error::other("the drive is no longer mounted"));
        }
        Ok(id)
    }

    fn read(path: &Path) -> io::Result<Self> {
        let mask = StatxFlags::MNT_ID | StatxFlags::INO;
        let info = statx(
            CWD,
            path,
            AtFlags::NO_AUTOMOUNT | AtFlags::STATX_DONT_SYNC,
            mask,
        )?;
        if !StatxFlags::from_bits_retain(info.stx_mask).contains(mask) {
            return Err(io::Error::other("cannot verify the drive's root"));
        }
        Ok(Self {
            mount: info.stx_mnt_id,
            inode: info.stx_ino,
        })
    }

    pub fn verify(&self, root: &Path) -> io::Result<()> {
        if Self::read(root)? != *self {
            return Err(io::Error::other("the drive changed"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opening_the_same_path_does_not_accept_a_different_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("drive");
        std::fs::create_dir(&root).unwrap();
        assert!(MountIdentity::observe(&root, true).is_err());
        let id = MountIdentity::observe(&root, false).unwrap();
        std::fs::rename(&root, dir.path().join("prior")).unwrap();
        std::fs::create_dir(&root).unwrap();
        assert!(id.verify(&root).is_err());
    }
}
