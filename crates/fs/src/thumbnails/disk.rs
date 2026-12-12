//! Direct-mapped slots avoid a cache-wide scan and bound the whole cache to
//! 128 MiB. A collision, a short write or a changed source just forces a decode.
use super::*;
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::os::unix::fs::MetadataExt;

const SLOT_CAP: u64 = 256 * 1024;
const SLOTS: u16 = 512;
const HEADER: usize = 32 + 32 + 8;

pub(super) struct Slot {
    key: [u8; 32],
    path: PathBuf,
    max_edge: u32,
}

impl Slot {
    pub fn new(
        cache: &Path,
        source: &fs::Metadata,
        max_edge: u32,
        limits: &ThumbnailLimits,
    ) -> Self {
        let mut digest = Sha256::new();
        digest.update(b"thumbnail-v1");
        for value in [
            source.dev(),
            source.ino(),
            source.len(),
            source.ctime() as u64,
            source.ctime_nsec() as u64,
            source.mtime() as u64,
            source.mtime_nsec() as u64,
            u64::from(max_edge),
            limits.max_source_pixels,
        ] {
            digest.update(value.to_le_bytes());
        }
        let key: [u8; 32] = digest.finalize().into();
        let id = u16::from_le_bytes([key[0], key[1]]) % SLOTS;
        Self {
            key,
            path: cache.join("thumbnails").join(format!("{id:03x}.tile")),
            max_edge,
        }
    }

    pub fn load(&self) -> io::Result<ThumbnailImage> {
        let invalid = || io::Error::other("stale thumbnail");
        let file = crate::inspector::open_regular(&self.path)?;
        if file.metadata()?.len() > SLOT_CAP {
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

    pub fn store(&self, image: &ThumbnailImage) -> io::Result<()> {
        if image.width.max(image.height) > 1024 {
            return Ok(());
        }
        let mut encoded = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoded.write_all(&image.bgra_pixels)?;
        let bytes = encoded.finish()?;
        if HEADER + bytes.len() > SLOT_CAP as usize {
            return Ok(());
        }
        let parent = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("missing cache parent"))?;
        crate::cache::prepare(parent)?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        staged.write_all(&self.key)?;
        staged.write_all(&Sha256::digest(&image.bgra_pixels))?;
        staged.write_all(&image.width.to_le_bytes())?;
        staged.write_all(&image.height.to_le_bytes())?;
        staged.write_all(&bytes)?;
        staged.persist(&self.path).map_err(|e| e.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_pixels_and_source_before_reusing_a_slot() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path();
        let file = cache.join("source.png");
        let write = |edge| image::RgbaImage::new(edge, edge).save(&file).unwrap();
        let limits = ThumbnailLimits::new(1_000_000, 256 * 256);
        let load = || {
            generate_cached_thumbnail(Some(cache), &file, 200, &limits, &CancelFlag::default())
                .unwrap()
                .unwrap()
        };
        write(60);
        let image = load();
        let slot = Slot::new(cache, &file.metadata().unwrap(), 200, &limits);
        assert_eq!(image, slot.load().unwrap());
        fs::write(&slot.path, b"incomplete").unwrap();
        assert_eq!(load(), image);
        assert_eq!(slot.load().unwrap(), image);
        write(81);
        assert_eq!(load().width, 81);
        let mut wrong = Slot::new(cache, &file.metadata().unwrap(), 200, &limits);
        wrong.key[2] ^= 1;
        assert!(wrong.load().is_err());
    }
}
