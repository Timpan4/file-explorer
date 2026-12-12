//! Bounded image thumbnails for the grid view.

#[cfg(target_os = "linux")]
mod disk;
use crate::{CancelFlag, FsError};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::SystemTime;

/// Input bounds chosen by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbnailLimits {
    pub max_file_bytes: u64,
    pub max_source_pixels: u64,
}

impl ThumbnailLimits {
    pub fn new(max_file_bytes: u64, max_source_pixels: u64) -> Self {
        Self {
            max_file_bytes,
            max_source_pixels,
        }
    }
}

/// The source file's identity as seen in the listing, plus the requested output size.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ThumbnailKey {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    pub size: u64,
    pub max_edge: u32,
}

/// Row-major pixels in straight-alpha `[b, g, r, a]` order with EXIF orientation applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThumbnailImage {
    pub width: u32,
    pub height: u32,
    pub bgra_pixels: Vec<u8>,
}

/// Decodes a PNG, JPEG, GIF, or WebP to fit within `max_edge`, without upscaling.
/// Returns `Ok(None)` for unsupported paths or formats, exceeded input bounds,
/// or a zero output edge. Cancellation and IO or decoding failures return `Err`.
pub fn generate_thumbnail(
    path: &Path,
    max_edge: u32,
    limits: &ThumbnailLimits,
    cancel: &CancelFlag,
) -> Result<Option<ThumbnailImage>, FsError> {
    generate_cached_thumbnail(None, path, max_edge, limits, cancel)
}

/// Shared across background decoders for one enabled cache generation.
#[derive(Clone)]
pub struct ThumbnailStore {
    directory: PathBuf,
    permit: crate::WritePermit,
    retry_after: std::sync::Arc<std::sync::Mutex<Option<std::time::Instant>>>,
    write_failed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ThumbnailStore {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            permit: Default::default(),
            retry_after: Default::default(),
            write_failed: Default::default(),
        }
    }

    pub fn available(&self) -> bool {
        !self.write_failed.load(Ordering::Relaxed) && self.retry().is_none()
    }

    fn retry(&self) -> std::sync::MutexGuard<'_, Option<std::time::Instant>> {
        self.retry_after
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(target_os = "linux")]
    fn directory_status(&self, ok: bool) {
        *self.retry() =
            (!ok).then(|| std::time::Instant::now() + std::time::Duration::from_secs(5));
    }

    /// Stop new writes immediately. Drain the last admitted rename off the UI thread.
    #[must_use]
    pub fn reset(&mut self) -> crate::WritePermit {
        self.permit.stop();
        let fresh = Self::new(self.directory.clone());
        std::mem::replace(self, fresh).permit
    }

    #[cfg(target_os = "linux")]
    pub fn probe(&self) {
        if self.permit.active() {
            let result = crate::cache::private_directory(&self.directory.join("thumbnails"))
                .and_then(|dir| {
                    use std::io::Write;
                    use std::os::fd::AsRawFd;
                    match dir.try_lock() {
                        Ok(()) => {}
                        Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
                        Err(std::fs::TryLockError::Error(error)) => return Err(error),
                    }
                    let path = format!("/proc/self/fd/{}", dir.as_raw_fd());
                    tempfile::tempfile_in(path)?.write_all(b"probe")
                });
            self.directory_status(result.is_ok());
        }
    }
}

pub fn generate_cached_thumbnail(
    cache: Option<&ThumbnailStore>,
    path: &Path,
    max_edge: u32,
    limits: &ThumbnailLimits,
    cancel: &CancelFlag,
) -> Result<Option<ThumbnailImage>, FsError> {
    check(cancel)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file()
        || metadata.len() > limits.max_file_bytes
        || max_edge == 0
        || path
            .extension()
            .and_then(ImageFormat::from_extension)
            .filter(supported_format)
            .is_none()
    {
        return Ok(None);
    }

    let file = open_file(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || opened.len() > limits.max_file_bytes {
        return Ok(None);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cache;
    #[cfg(target_os = "linux")]
    let slot = cache
        .filter(|store| {
            store.permit.active()
                && store
                    .retry()
                    .is_none_or(|at| std::time::Instant::now() >= at)
        })
        .and_then(
            |store| match disk::Slot::new(&store.directory, &opened, max_edge, limits) {
                Ok(slot) => {
                    store.directory_status(true);
                    Some((slot, store))
                }
                Err(_) => {
                    store.directory_status(false);
                    None
                }
            },
        );
    #[cfg(target_os = "linux")]
    if let Some((slot, store)) = &slot
        && store.permit.active()
        && let Ok(image) = slot.load()
        && slot.current(&file)
    {
        check(cancel)?;
        return Ok(Some(image));
    }
    let Some(bytes) = read_bounded(&file, limits.max_file_bytes, cancel)? else {
        return Ok(None);
    };
    let Some(format) = image::guess_format(&bytes).ok().filter(supported_format) else {
        return Ok(None);
    };
    let image = decode(bytes, format, max_edge, limits.max_source_pixels, cancel)?;
    #[cfg(target_os = "linux")]
    if let (Some((slot, store)), Some(image)) = (slot, &image)
        && store.permit.active()
        && slot.current(&file)
    {
        check(cancel)?;
        // Cache failures must never hide a successfully decoded thumbnail.
        match slot.store(image, &file, &store.permit) {
            Ok(false) => {} // Skipped stores say nothing about write health.
            Ok(true) => store.write_failed.store(false, Ordering::Relaxed),
            Err(_) => store.write_failed.store(true, Ordering::Relaxed),
        }
    }
    Ok(image)
}

fn supported_format(format: &ImageFormat) -> bool {
    matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
    )
}

#[cfg(unix)]
fn open_file(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags};

    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Ok(File::from(fd))
}

#[cfg(not(unix))]
fn open_file(path: &Path) -> io::Result<File> {
    File::open(path)
}

fn read_bounded(
    reader: impl Read,
    max_bytes: u64,
    cancel: &CancelFlag,
) -> Result<Option<Vec<u8>>, FsError> {
    // Read one extra byte to detect growth since the descriptor's metadata check.
    let mut reader = BufReader::new(reader.take(max_bytes.saturating_add(1)));
    let mut bytes = Vec::new();
    loop {
        check(cancel)?;
        let chunk = match reader.fill_buf() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        check(cancel)?;
        if chunk.is_empty() {
            return Ok(Some(bytes));
        }
        if chunk.len() as u64 > max_bytes - bytes.len() as u64 {
            return Ok(None);
        }
        bytes.try_reserve(chunk.len()).map_err(io::Error::other)?;
        bytes.extend_from_slice(chunk);
        let read = chunk.len();
        reader.consume(read);
    }
}

fn decode(
    bytes: Vec<u8>,
    format: ImageFormat,
    max_edge: u32,
    max_source_pixels: u64,
    cancel: &CancelFlag,
) -> Result<Option<ThumbnailImage>, FsError> {
    check(cancel)?;
    let reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut decoder = reader.into_decoder().map_err(decode_error)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > max_source_pixels {
        return Ok(None);
    }

    if format == ImageFormat::Gif {
        // A GIF frame can exceed the canvas dimensions reported by the decoder.
        let mut decoder_limits = Limits::default();
        let max_frame_bytes =
            max_source_pixels.saturating_mul(u64::from(image::ColorType::Rgba8.bytes_per_pixel()));
        decoder_limits.max_alloc = decoder_limits.max_alloc.map(|cap| cap.min(max_frame_bytes));
        decoder.set_limits(decoder_limits).map_err(decode_error)?;
    }
    let orientation = decoder.orientation().ok();
    check(cancel)?;
    let mut image = match DynamicImage::from_decoder(decoder) {
        Ok(image) => image,
        Err(image::ImageError::Limits(_)) => return Ok(None),
        Err(error) => return Err(decode_error(error).into()),
    };
    check(cancel)?;
    if width.max(height) > max_edge {
        image = image.thumbnail(max_edge, max_edge);
    }
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    let mut bgra_pixels = rgba.into_raw();
    for pixel in bgra_pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    check(cancel)?;
    Ok(Some(ThumbnailImage {
        width,
        height,
        bgra_pixels,
    }))
}

fn decode_error(error: image::ImageError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

fn check(cancel: &CancelFlag) -> Result<(), FsError> {
    if cancel.load(Ordering::Relaxed) {
        Err(FsError::Cancelled)
    } else {
        Ok(())
    }
}

/// Entry-bounded LRU cache for an owner that serializes access. Lookups scan the
/// cached keys and borrow the image without copying its pixels.
#[derive(Debug)]
pub struct ThumbnailCache {
    max_entries: usize,
    entries: VecDeque<(ThumbnailKey, ThumbnailImage)>,
}

impl ThumbnailCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            entries: VecDeque::new(),
        }
    }

    /// Marks a hit as most recently used and returns the cached image.
    pub fn get(&mut self, key: &ThumbnailKey) -> Option<&ThumbnailImage> {
        let index = self.entries.iter().rposition(|(cached, _)| cached == key)?;
        let entry = self.entries.remove(index)?;
        self.entries.push_back(entry);
        self.entries.back().map(|(_, image)| image)
    }

    /// Replaces the image for `key` or evicts the least recently used entry when full.
    /// A zero-capacity cache discards insertions.
    pub fn insert(&mut self, key: ThumbnailKey, image: ThumbnailImage) {
        if self.max_entries == 0 {
            return;
        }
        if let Some(index) = self.entries.iter().rposition(|(cached, _)| *cached == key) {
            self.entries.remove(index);
        } else if self.entries.len() == self.max_entries {
            self.entries.pop_front();
        }
        self.entries.push_back((key, image));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ExtendedColorType, ImageEncoder, Rgba, RgbaImage};

    const LIMITS: ThumbnailLimits = ThumbnailLimits {
        max_file_bytes: 4096,
        max_source_pixels: 1024,
    };

    fn write_image(path: &Path, width: u32, height: u32, format: ImageFormat) {
        RgbaImage::from_pixel(width, height, Rgba([10, 20, 30, 200]))
            .save_with_format(path, format)
            .unwrap();
    }

    fn run(path: &Path, max_edge: u32, limits: &ThumbnailLimits) -> Option<ThumbnailImage> {
        generate_thumbnail(path, max_edge, limits, &CancelFlag::new(false)).unwrap()
    }

    #[test]
    fn png_downscales_to_the_requested_edge_preserving_aspect_ratio() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.PNG");
        write_image(&path, 24, 12, ImageFormat::Png);
        let thumbnail = run(&path, 8, &LIMITS).unwrap();
        assert_eq!((thumbnail.width, thumbnail.height), (8, 4));
        assert_eq!(thumbnail.bgra_pixels.len(), 8 * 4 * 4);
        assert!(run(&path, 0, &LIMITS).is_none());
    }

    #[test]
    fn small_png_keeps_its_size_and_straight_alpha_bgra_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("small.png");
        write_image(&path, 2, 1, ImageFormat::Png);
        let thumbnail = run(&path, 128, &LIMITS).unwrap();
        assert_eq!((thumbnail.width, thumbnail.height), (2, 1));
        assert_eq!(thumbnail.bgra_pixels, [30, 20, 10, 200, 30, 20, 10, 200]);
    }

    #[test]
    fn jpeg_orientation_is_applied_to_the_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oriented.jpeg");
        let mut jpeg = image::codecs::jpeg::JpegEncoder::new(File::create(&path).unwrap());
        jpeg.set_exif_metadata(vec![
            b'I', b'I', 42, 0, 8, 0, 0, 0, // Little-endian TIFF header and IFD offset.
            1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, // Orientation 6: rotate 90°.
            0, 0, 0, 0, // No next IFD.
        ])
        .unwrap();
        jpeg.write_image(&[80; 8 * 4 * 3], 8, 4, ExtendedColorType::Rgb8)
            .unwrap();

        let thumbnail = run(&path, 4, &LIMITS).unwrap();
        assert_eq!((thumbnail.width, thumbnail.height), (2, 4));
    }

    #[test]
    fn gif_and_webp_decode() {
        let dir = tempfile::tempdir().unwrap();
        for (extension, format) in [("gif", ImageFormat::Gif), ("webp", ImageFormat::WebP)] {
            let path = dir.path().join(extension).with_extension(extension);
            write_image(&path, 2, 1, format);
            let thumbnail = run(&path, 8, &LIMITS).unwrap();
            assert_eq!((thumbnail.width, thumbnail.height), (2, 1));
            assert_eq!(thumbnail.bgra_pixels.len(), 8);
        }
    }

    #[test]
    fn non_image_extensions_contents_and_directories_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let unsupported = dir.path().join("image.txt");
        write_image(&unsupported, 2, 1, ImageFormat::Png);
        assert!(run(&unsupported, 8, &LIMITS).is_none());

        let text = dir.path().join("notes.png");
        fs::write(&text, "a text file").unwrap();
        assert!(run(&text, 8, &LIMITS).is_none());

        let folder = dir.path().join("folder.png");
        fs::create_dir(&folder).unwrap();
        assert!(run(&folder, 8, &LIMITS).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_and_fifos_with_image_extensions_are_skipped() {
        use rustix::fs::{CWD, FileType, Mode, mknodat};
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.png");
        write_image(&real, 2, 1, ImageFormat::Png);
        let link = dir.path().join("link.png");
        symlink(&real, &link).unwrap();
        assert!(run(&link, 8, &LIMITS).is_none());

        let fifo = dir.path().join("pipe.png");
        mknodat(CWD, &fifo, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
        assert!(run(&fifo, 8, &LIMITS).is_none());
    }

    #[test]
    fn file_and_pixel_limits_include_the_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("limited.png");
        write_image(&path, 10, 8, ImageFormat::Png);
        let size = fs::metadata(&path).unwrap().len();
        assert!(run(&path, 8, &ThumbnailLimits::new(size, 80)).is_some());
        assert!(run(&path, 8, &ThumbnailLimits::new(size - 1, 80)).is_none());
        assert!(run(&path, 8, &ThumbnailLimits::new(size, 79)).is_none());
    }

    #[test]
    fn bounded_read_rejects_growth_past_the_file_limit() {
        let data = b"too large";
        assert!(
            read_bounded(data.as_slice(), 3, &CancelFlag::new(false))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn cancellation_is_reported_before_path_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let result = generate_thumbnail(
            &dir.path().join("missing.png"),
            8,
            &LIMITS,
            &CancelFlag::new(true),
        );
        assert!(matches!(result, Err(FsError::Cancelled)));
    }

    #[test]
    fn cancellation_during_read_aborts_the_buffer() {
        struct CancellingReader<'a>(&'a CancelFlag);

        impl Read for CancellingReader<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.0.store(true, Ordering::Relaxed);
                buffer[0] = 0;
                Ok(1)
            }
        }

        let cancel = CancelFlag::new(false);
        let result = read_bounded(CancellingReader(&cancel), LIMITS.max_file_bytes, &cancel);
        assert!(matches!(result, Err(FsError::Cancelled)));
    }

    fn key(max_edge: u32) -> ThumbnailKey {
        ThumbnailKey {
            path: "test.png".into(),
            modified: None,
            size: 40,
            max_edge,
        }
    }

    fn thumbnail(blue: u8) -> ThumbnailImage {
        ThumbnailImage {
            width: 1,
            height: 1,
            bgra_pixels: vec![blue, 0, 0, 255],
        }
    }

    #[test]
    fn cache_hits_and_replacements_refresh_recency() {
        let mut cache = ThumbnailCache::new(2);
        let a = key(8);
        let b = key(16);
        let c = key(32);
        cache.insert(a.clone(), thumbnail(10));
        cache.insert(b.clone(), thumbnail(20));
        assert_eq!(cache.get(&a), Some(&thumbnail(10)));
        cache.insert(c.clone(), thumbnail(30));
        assert_eq!(cache.get(&b), None);

        cache.insert(a.clone(), thumbnail(40));
        cache.insert(b.clone(), thumbnail(20));
        assert_eq!(cache.get(&c), None);
        assert_eq!(cache.get(&a), Some(&thumbnail(40)));
        assert_eq!(cache.get(&b), Some(&thumbnail(20)));
    }

    #[test]
    fn zero_capacity_never_retains_an_image() {
        let mut cache = ThumbnailCache::new(0);
        cache.insert(key(8), thumbnail(10));
        assert_eq!(cache.get(&key(8)), None);
    }
}
