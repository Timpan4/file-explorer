//! Direct-mapped slots avoid a cache-wide scan and bound the whole cache to
//! 128 MiB. A collision, a short write or a changed source just forces a decode.
use super::*;
use crate::WritePermit;
use flate2::{
    Compression,
    read::{ZlibDecoder, ZlibEncoder},
};
use rustix::fs::{AtFlags, Mode, OFlags, openat, renameat, unlinkat};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::os::unix::fs::MetadataExt;

const SLOT_CAP: u64 = 256 * 1024;
// Reserve the last 256 KiB slot for staging. The writer lock lets
// the next writer reclaim this one name even after an abrupt exit.
const SLOTS: u16 = 511;
const STAGING: &str = "1ff.tile";
const HEADER: usize = 32 + 32 + 8;

const LOCK: &str = ".writer.lock";

pub(super) fn writer_lock(directory: &File) -> io::Result<Option<File>> {
    let file = File::from(openat(
        directory,
        LOCK,
        OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    )?);
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & 0o077 != 0
    {
        return Err(io::Error::other("invalid thumbnail writer lock"));
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

pub(super) struct Slot {
    key: [u8; 32],
    directory: File,
    name: String,
    revision: [u64; 7],
    max_edge: u32,
}

fn revision(source: &fs::Metadata) -> [u64; 7] {
    [
        source.dev(),
        source.ino(),
        source.len(),
        source.ctime() as u64,
        source.ctime_nsec() as u64,
        source.mtime() as u64,
        source.mtime_nsec() as u64,
    ]
}

impl Slot {
    pub fn new(
        cache: &Path,
        source: &fs::Metadata,
        max_edge: u32,
        limits: &ThumbnailLimits,
    ) -> io::Result<Self> {
        let mut digest = Sha256::new();
        digest.update(b"thumbnail-v1");
        let revision = revision(source);
        for value in revision
            .into_iter()
            .chain([u64::from(max_edge), limits.max_source_pixels])
        {
            digest.update(value.to_le_bytes());
        }
        let key: [u8; 32] = digest.finalize().into();
        let id = u16::from_le_bytes([key[0], key[1]]) % SLOTS;
        let directory = crate::cache::private_directory(&cache.join("thumbnails"))?;
        Ok(Self {
            key,
            directory,
            revision,
            name: format!("{id:03x}.tile"),
            max_edge,
        })
    }

    pub fn current(&self, source: &File) -> bool {
        source
            .metadata()
            .is_ok_and(|meta| revision(&meta) == self.revision)
    }

    pub fn load(&self) -> io::Result<ThumbnailImage> {
        let invalid = || io::Error::other("stale thumbnail");
        let file = File::from(openat(
            &self.directory,
            self.name.as_str(),
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.uid() != rustix::process::geteuid().as_raw()
            || meta.nlink() != 1
            || meta.len() > SLOT_CAP
        {
            return Err(invalid());
        }
        let mut reader = BufReader::new(file.take(SLOT_CAP));
        let mut header = [0; HEADER];
        reader.read_exact(&mut header)?;
        if header[..32] != self.key {
            return Err(invalid());
        }
        let width = u32::from_le_bytes(header[64..68].try_into().map_err(|_| invalid())?);
        let height = u32::from_le_bytes(header[68..].try_into().map_err(|_| invalid())?);
        if width == 0 || height == 0 || width.max(height) > self.max_edge.min(1024) {
            return Err(invalid());
        }
        let expected = (width * height * 4) as usize;
        let mut bgra_pixels = Vec::with_capacity(expected);
        ZlibDecoder::new(reader)
            .take((expected + 1) as u64)
            .read_to_end(&mut bgra_pixels)?;
        if bgra_pixels.len() != expected || Sha256::digest(&bgra_pixels)[..] != header[32..64] {
            return Err(invalid());
        }
        Ok(ThumbnailImage {
            width,
            height,
            bgra_pixels,
        })
    }

    pub fn store(
        &self,
        image: &ThumbnailImage,
        source: &File,
        permit: &WritePermit,
    ) -> io::Result<bool> {
        if !permit.active() || image.width.max(image.height) > 1024 || !self.current(source) {
            return Ok(false);
        }
        // Stop incompressible tiles as soon as the slot cannot hold them.
        let encoded = ZlibEncoder::new(image.bgra_pixels.as_slice(), Compression::fast());
        let mut bytes = Vec::new();
        encoded
            .take(SLOT_CAP - HEADER as u64 + 1)
            .read_to_end(&mut bytes)?;
        if HEADER + bytes.len() > SLOT_CAP as usize {
            return Ok(false);
        }
        if !permit.active() {
            return Ok(false);
        }
        let Some(lock) = writer_lock(&self.directory)? else {
            return Ok(false);
        };
        let result = self.publish(image, &bytes, source, permit);
        let _ = lock.unlock();
        result
    }

    fn publish(
        &self,
        image: &ThumbnailImage,
        bytes: &[u8],
        source: &File,
        permit: &WritePermit,
    ) -> io::Result<bool> {
        let dir = &self.directory;
        match unlinkat(dir, STAGING, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        let mut staged = File::from(openat(
            dir,
            STAGING,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )?);
        let result = (|| {
            staged.write_all(&self.key)?;
            staged.write_all(&Sha256::digest(&image.bgra_pixels))?;
            staged.write_all(&image.width.to_le_bytes())?;
            staged.write_all(&image.height.to_le_bytes())?;
            staged.write_all(bytes)?;
            if !self.current(source) {
                return Ok(false);
            }
            permit.publish(|| {
                renameat(dir, STAGING, dir, self.name.as_str())?;
                Ok(())
            })
        })();
        if !matches!(result, Ok(true)) {
            let _ = unlinkat(dir, STAGING, AtFlags::empty());
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revoked_or_changed_sources_do_not_publish_and_replaced_parents_are_not_followed() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path();
        let file = cache.join("source");
        fs::write(&file, b"old").unwrap();
        let source = File::open(&file).unwrap();
        let limits = ThumbnailLimits::new(1_000_000, 256 * 256);
        let fresh = || Slot::new(cache, &source.metadata().unwrap(), 200, &limits);
        let tile = ThumbnailImage {
            width: 1,
            height: 1,
            bgra_pixels: vec![0, 0, 0, 255],
        };
        let permit = WritePermit::default();
        let slot = fresh().unwrap();
        let pending = permit.clone();
        permit.revoke();
        slot.store(&tile, &source, &pending).unwrap();
        assert!(slot.load().is_err());
        let next = WritePermit::default();
        fs::write(&file, b"rewritten").unwrap();
        assert!(!slot.current(&source));
        slot.store(&tile, &source, &next).unwrap();
        assert!(slot.load().is_err());

        let slot = fresh().unwrap();
        let directory = cache.join("thumbnails");
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
        let moved = cache.join("moved");
        let target = cache.join("other");
        fs::create_dir(&target).unwrap();
        fs::rename(&directory, &moved).unwrap();
        symlink(&target, &directory).unwrap();
        assert!(fresh().is_err());
        slot.store(&tile, &source, &next).unwrap();
        assert_eq!(slot.load().unwrap(), tile);
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&moved).unwrap().count(), 2);
        assert!(moved.join(LOCK).is_file());
        fs::remove_file(&directory).unwrap();
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(fresh().is_err());
    }

    #[test]
    fn publication_preserves_old_slot_on_failure_and_reclaims_the_staging_slot() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("source");
        fs::write(&file, "data").unwrap();
        let source = File::open(file).unwrap();
        let limits = ThumbnailLimits::new(1_000_000, 256 * 256);
        let slot = Slot::new(temp.path(), &source.metadata().unwrap(), 200, &limits).unwrap();
        let first = ThumbnailImage {
            width: 1,
            height: 1,
            bgra_pixels: vec![0; 4],
        };
        let second = ThumbnailImage {
            width: 1,
            height: 1,
            bgra_pixels: vec![1; 4],
        };
        let permit = WritePermit::default();
        slot.store(&first, &source, &permit).unwrap();
        let stage = temp.path().join("thumbnails").join(STAGING);
        fs::create_dir(&stage).unwrap();
        assert!(slot.store(&second, &source, &permit).is_err());
        assert_eq!(slot.load().unwrap(), first);
        fs::remove_dir(&stage).unwrap();
        fs::write(&stage, "stale").unwrap();
        let lock = writer_lock(&File::open(stage.parent().unwrap()).unwrap())
            .unwrap()
            .unwrap();
        slot.store(&second, &source, &permit).unwrap();
        assert_eq!(fs::read(&stage).unwrap(), b"stale");
        assert_eq!(slot.load().unwrap(), first);
        // Parallel tests may fork between locking and close, momentarily
        // retaining the open file description in a child before exec.
        lock.unlock().unwrap();
        slot.store(&second, &source, &permit).unwrap();
        assert_eq!(slot.load().unwrap(), second);
        assert!(!stage.exists());
    }

    #[test]
    fn disable_does_not_wait_for_an_admitted_write() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = ThumbnailStore::new(temp.path().to_owned());
        let old = store.clone();
        let (entered, wait) = std::sync::mpsc::channel();
        let (resume, gate) = std::sync::mpsc::channel();
        let active = old.clone();
        let thread = std::thread::spawn(move || {
            active
                .permit
                .publish(|| {
                    entered.send(()).unwrap();
                    gate.recv_timeout(std::time::Duration::from_secs(3))
                        .unwrap();
                    Ok(())
                })
                .unwrap()
        });
        wait.recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
        let retiring = store.reset();
        assert!(!old.permit.active() && store.permit.active());
        resume.send(()).unwrap();
        retiring.revoke();
        assert!(thread.join().unwrap());
        assert!(!old.permit.publish(|| panic!("revoked")).unwrap());
    }

    #[test]
    fn probe_detects_a_read_only_directory_before_the_first_tile() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("thumbnails");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
        let store = ThumbnailStore::new(temp.path().into());
        store.probe();
        assert!(!store.available());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        store.probe();
        assert!(store.available());
        assert!(dir.join(LOCK).is_file());
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn unavailable_cache_keeps_memory_thumbnails_and_recovers() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("sample.png");
        image::RgbaImage::new(20, 20).save(&file).unwrap();
        let cache = temp.path().join("cache");
        std::os::unix::fs::symlink(temp.path(), &cache).unwrap();
        let store = ThumbnailStore::new(cache.clone());
        let worker = store.clone();
        let load = || {
            generate_cached_thumbnail(
                Some(&worker),
                &file,
                200,
                &ThumbnailLimits::new(1_000_000, 256 * 256),
                &CancelFlag::default(),
            )
            .unwrap()
            .unwrap()
        };
        assert_eq!(load().width, 20);
        assert!(!store.available());
        assert!(!temp.path().join("thumbnails").exists());
        fs::remove_file(&cache).unwrap();
        assert_eq!(load().width, 20);
        assert!(!cache.exists(), "retrying every tile during backoff");
        assert!(!store.available());
        *store.retry() = Some(std::time::Instant::now());
        assert_eq!(load().width, 20);
        assert!(store.available());
    }

    #[test]
    fn only_a_successful_write_clears_a_write_failure() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("source.png");
        image::RgbaImage::new(40, 40).save(&file).unwrap();
        let store = ThumbnailStore::new(temp.path().to_owned());
        let load = |edge| {
            generate_cached_thumbnail(
                Some(&store),
                &file,
                edge,
                &ThumbnailLimits::new(1_000_000, 256 * 256),
                &CancelFlag::default(),
            )
            .unwrap()
            .unwrap()
        };
        assert_eq!(load(20).width, 20);
        let stage = temp.path().join("thumbnails").join(STAGING);
        fs::create_dir(&stage).unwrap();
        assert_eq!(load(30).width, 30);
        assert!(!store.available());
        fs::remove_dir(&stage).unwrap();
        store.probe();
        assert_eq!(load(20).width, 20);
        assert!(
            !store.available(),
            "probe or cache hit hid the failed write"
        );
        let lock = writer_lock(&File::open(stage.parent().unwrap()).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(load(30).width, 30);
        assert!(!store.available(), "skipped write hid the failure");
        lock.unlock().unwrap();
        assert_eq!(load(30).width, 30);
        assert!(store.available());
    }

    #[test]
    fn validates_pixels_and_source_before_reusing_a_slot() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path();
        let file = cache.join("source.png");
        let write = |edge| image::RgbaImage::new(edge, edge).save(&file).unwrap();
        let limits = ThumbnailLimits::new(1_000_000, 256 * 256);
        let store = ThumbnailStore::new(cache.to_owned());
        let load = || {
            generate_cached_thumbnail(Some(&store), &file, 200, &limits, &CancelFlag::default())
                .unwrap()
                .unwrap()
        };
        write(60);
        let image = load();
        let slot = Slot::new(cache, &file.metadata().unwrap(), 200, &limits).unwrap();
        assert_eq!(image, slot.load().unwrap());
        assert!(store.available());
        fs::write(cache.join("thumbnails").join(&slot.name), b"incomplete").unwrap();
        assert_eq!(load(), image);
        assert_eq!(slot.load().unwrap(), image);
        write(81);
        assert_eq!(load().width, 81);
        let mut wrong = Slot::new(cache, &file.metadata().unwrap(), 200, &limits).unwrap();
        wrong.key[2] ^= 1;
        assert!(wrong.load().is_err());
    }
}
