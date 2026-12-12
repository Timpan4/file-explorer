//! Metadata and bounded preview for one path, for the inspector panel.

mod document;
#[cfg(target_os = "linux")]
mod media;

use crate::{CancelFlag, FsError};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::SystemTime;

/// Preview bounds. The caller chooses every value; there is no default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InspectLimits {
    /// Most bytes of a text file to read and show.
    pub max_text_bytes: usize,
    /// Largest image file, in bytes, to read for decoding. Every file's first 16
    /// bytes are read to detect its type, even when this or `max_text_bytes` is
    /// smaller.
    pub max_image_bytes: u64,
    /// Largest decoded image, in pixels (width times height).
    pub max_image_pixels: u64,
}

impl InspectLimits {
    pub fn new(max_text_bytes: usize, max_image_bytes: u64, max_image_pixels: u64) -> Self {
        Self {
            max_text_bytes,
            max_image_bytes,
            max_image_pixels,
        }
    }
}

/// What the path itself is, without following a symlink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InspectKind {
    File,
    Directory,
    Symlink,
    Fifo,
    Socket,
    BlockDevice,
    CharDevice,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewContent {
    /// `text` is cut at a UTF-8 boundary when `truncated`. Invalid UTF-8 without a NUL
    /// byte is shown with replacement characters.
    Text {
        text: String,
        truncated: bool,
        line_count: usize,
    },
    /// Straight-alpha pixels in `[b, g, r, a]` order, ready for a GPUI `RenderImage`
    /// frame. EXIF orientation is already applied.
    Image {
        width: u32,
        height: u32,
        bgra_pixels: Vec<u8>,
    },
    Directory,
    Symlink,
    /// A NUL byte in the previewed prefix. `byte_len` is the file size.
    Binary {
        byte_len: u64,
    },
    /// Special files, or an image over the pixel limit; the message says which.
    Unsupported(String),
    /// An image file over `max_image_bytes`.
    TooLarge {
        size: u64,
    },
    /// Metadata was read but the preview failed; the message names the step.
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileInspection {
    #[cfg(target_os = "linux")]
    pub identity: crate::properties::Identity,
    pub path: PathBuf,
    pub kind: InspectKind,
    /// Size from `lstat`: a symlink reports the link, not its target.
    pub size: u64,
    /// Permission bits (`st_mode & 0o7777`) on Unix.
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub created: Option<SystemTime>,
    /// The raw link text, unresolved. `None` for anything but a symlink.
    pub symlink_target: Option<OsString>,
    pub preview: PreviewContent,
}

/// Reads metadata for `path` without following a symlink, plus a bounded preview for
/// regular files. Symlinks, directories and special files are never opened, so a FIFO
/// cannot block. Folders get no recursive size.
///
/// Returns `Err` only when `lstat` fails or `cancel` is set. Failures after that keep
/// the metadata and report them in `preview`.
pub fn inspect(
    path: &Path,
    limits: &InspectLimits,
    cancel: &CancelFlag,
) -> Result<FileInspection, FsError> {
    inspect_with_media(path, limits, cancel, true)
}

pub fn inspect_with_media(
    path: &Path,
    limits: &InspectLimits,
    cancel: &CancelFlag,
    media: bool,
) -> Result<FileInspection, FsError> {
    check(cancel)?;
    let metadata = fs::symlink_metadata(path)?;
    let kind = kind_of(&metadata.file_type());
    let (mode, uid, gid) = ownership(&metadata);
    let mut inspection = FileInspection {
        #[cfg(target_os = "linux")]
        identity: crate::properties::Identity::from_metadata(&metadata),
        path: path.to_path_buf(),
        kind,
        size: metadata.len(),
        mode,
        uid,
        gid,
        modified: metadata.modified().ok(),
        accessed: metadata.accessed().ok(),
        created: metadata.created().ok(),
        symlink_target: None,
        preview: PreviewContent::Directory,
    };
    inspection.preview = match kind {
        InspectKind::Directory => PreviewContent::Directory,
        InspectKind::Symlink => match fs::read_link(path) {
            Ok(target) => {
                inspection.symlink_target = Some(target.into_os_string());
                PreviewContent::Symlink
            }
            Err(error) => PreviewContent::Error(format!("could not read link: {error}")),
        },
        InspectKind::File => preview_file(path, limits, cancel, media)?,
        special => PreviewContent::Unsupported(special_label(special).to_owned()),
    };
    Ok(inspection)
}

fn kind_of(file_type: &fs::FileType) -> InspectKind {
    if file_type.is_symlink() {
        return InspectKind::Symlink;
    }
    if file_type.is_dir() {
        return InspectKind::Directory;
    }
    if file_type.is_file() {
        return InspectKind::File;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if file_type.is_fifo() {
            return InspectKind::Fifo;
        }
        if file_type.is_socket() {
            return InspectKind::Socket;
        }
        if file_type.is_block_device() {
            return InspectKind::BlockDevice;
        }
        if file_type.is_char_device() {
            return InspectKind::CharDevice;
        }
    }
    InspectKind::Other
}

fn special_label(kind: InspectKind) -> &'static str {
    match kind {
        InspectKind::Fifo => "named pipe",
        InspectKind::Socket => "socket",
        InspectKind::BlockDevice => "block device",
        InspectKind::CharDevice => "character device",
        _ => "special file",
    }
}

#[cfg(unix)]
fn ownership(metadata: &fs::Metadata) -> (Option<u32>, Option<u32>, Option<u32>) {
    use std::os::unix::fs::MetadataExt;
    (
        Some(metadata.mode() & 0o7777),
        Some(metadata.uid()),
        Some(metadata.gid()),
    )
}

#[cfg(not(unix))]
fn ownership(_metadata: &fs::Metadata) -> (Option<u32>, Option<u32>, Option<u32>) {
    (None, None, None)
}

/// Opens without following a symlink and without blocking on a FIFO, then checks the
/// open descriptor is still a regular file. Guards a swap between `lstat` and open.
#[cfg(unix)]
pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags};
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("no longer a regular file"));
    }
    Ok(file)
}

#[cfg(not(unix))]
pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("no longer a regular file"));
    }
    Ok(file)
}

/// Bytes `image` itself reads to guess a format (`ImageReader::with_guessed_format`).
const SNIFF_LEN: usize = 16;
/// Matches std's default `BufReader` capacity; a cancel check runs between chunks.
const CHUNK_LEN: usize = 8 * 1024;

fn preview_file(
    path: &Path,
    limits: &InspectLimits,
    cancel: &CancelFlag,
    media: bool,
) -> Result<PreviewContent, FsError> {
    let mut file = match open_regular(path) {
        Ok(file) => file,
        Err(error) => return Ok(PreviewContent::Error(format!("could not open: {error}"))),
    };
    // st_size is not trusted for how much to read: /proc and /sys files report 0.
    // Only the signature is read before the type picks which budget applies.
    let mut buffer = Vec::new();
    if let Err(error) = read_bounded(&mut file, &mut buffer, SNIFF_LEN, cancel) {
        return read_failure(error);
    }

    if let Some(format) = image_format(&buffer) {
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        if size > limits.max_image_bytes {
            return Ok(PreviewContent::TooLarge { size });
        }
        let image_cap = usize::try_from(limits.max_image_bytes)
            .unwrap_or(usize::MAX)
            .saturating_add(1);
        if let Err(error) = read_bounded(&mut file, &mut buffer, image_cap, cancel) {
            return read_failure(error);
        }
        if buffer.len() as u64 > limits.max_image_bytes {
            return Ok(PreviewContent::TooLarge {
                size: buffer.len() as u64,
            });
        }
        return decode_image(buffer, format, limits.max_image_pixels, cancel);
    }

    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    #[cfg(not(target_os = "linux"))]
    let _ = media;
    #[cfg(target_os = "linux")]
    if let Some(kind) = media::Kind::detect(&ext, &buffer) {
        if !media {
            return Ok(PreviewContent::Unsupported(
                "media previews are off in Settings".into(),
            ));
        }
        return media::render(kind, file, limits, cancel).or_else(read_failure);
    }
    if buffer.starts_with(b"PK")
        && let Some(part) = document::part(&ext)
    {
        return document::preview(file, part, limits, cancel).or_else(read_failure);
    }

    let text_cap = limits.max_text_bytes.saturating_add(1);
    if let Err(error) = read_bounded(&mut file, &mut buffer, text_cap, cancel) {
        return read_failure(error);
    }
    let truncated = buffer.len() > limits.max_text_bytes;
    buffer.truncate(limits.max_text_bytes);
    if buffer.contains(&0) {
        let byte_len = file
            .metadata()
            .map(|m| m.len())
            .unwrap_or(buffer.len() as u64);
        return Ok(PreviewContent::Binary { byte_len });
    }
    Ok(text_preview(buffer, truncated))
}

fn read_failure(error: FsError) -> Result<PreviewContent, FsError> {
    match error {
        FsError::Cancelled => Err(FsError::Cancelled),
        other => Ok(PreviewContent::Error(format!("could not read: {other}"))),
    }
}

/// Appends to `buffer` until it holds `cap` bytes or the reader hits EOF.
fn read_bounded(
    reader: &mut impl Read,
    buffer: &mut Vec<u8>,
    cap: usize,
    cancel: &CancelFlag,
) -> Result<(), FsError> {
    let mut chunk = [0u8; CHUNK_LEN];
    while buffer.len() < cap {
        check(cancel)?;
        let want = (cap - buffer.len()).min(CHUNK_LEN);
        match reader.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn text_preview(buffer: Vec<u8>, truncated: bool) -> PreviewContent {
    let text = match String::from_utf8(buffer) {
        Ok(text) => text,
        Err(error) => {
            let mut bytes = error.into_bytes();
            if truncated {
                // Drop a final character the limit cut, even after earlier bad bytes.
                let cut = bytes.utf8_chunks().last().map_or(0, |chunk| {
                    let tail = chunk.invalid();
                    match std::str::from_utf8(tail) {
                        Err(error) if error.error_len().is_none() => tail.len(),
                        _ => 0,
                    }
                });
                bytes.truncate(bytes.len() - cut);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };
    let line_count = text.lines().count();
    PreviewContent::Text {
        text,
        truncated,
        line_count,
    }
}

fn image_format(prefix: &[u8]) -> Option<image::ImageFormat> {
    use image::ImageFormat;
    let format = image::guess_format(&prefix[..prefix.len().min(SNIFF_LEN)]).ok()?;
    matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
    )
    .then_some(format)
}

/// Checks `cancel` between stages; the decode call itself cannot be interrupted.
fn decode_image(
    bytes: Vec<u8>,
    format: image::ImageFormat,
    max_pixels: u64,
    cancel: &CancelFlag,
) -> Result<PreviewContent, FsError> {
    use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
    let failure = || {
        Ok(PreviewContent::Error(format!(
            "could not decode {format:?} image"
        )))
    };
    check(cancel)?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    // max_alloc is non-strict in `image`; the dimension check below is the real bound.
    reader.limits(Limits::default());
    let Ok(mut decoder) = reader.into_decoder() else {
        return failure();
    };
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > max_pixels {
        return Ok(PreviewContent::Unsupported(format!(
            "image is {width}x{height}, over the {max_pixels} pixel limit"
        )));
    }
    let orientation = decoder.orientation().ok();
    check(cancel)?;
    let Ok(mut image) = DynamicImage::from_decoder(decoder) else {
        return failure();
    };
    check(cancel)?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    check(cancel)?;
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    let mut bgra_pixels = rgba.into_raw();
    for pixel in bgra_pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    check(cancel)?;
    Ok(PreviewContent::Image {
        width,
        height,
        bgra_pixels,
    })
}

fn check(cancel: &CancelFlag) -> Result<(), FsError> {
    if cancel.load(Ordering::Relaxed) {
        Err(FsError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    const LIMITS: InspectLimits = InspectLimits {
        max_text_bytes: 1024,
        max_image_bytes: 1024 * 1024,
        max_image_pixels: 1024 * 1024,
    };

    fn run(path: &Path, limits: &InspectLimits) -> FileInspection {
        inspect(path, limits, &AtomicBool::new(false)).unwrap()
    }

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut image = image::RgbaImage::new(width, height);
        for pixel in image.pixels_mut() {
            *pixel = image::Rgba([10, 20, 30, 200]);
        }
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn text_preview_reports_lines_and_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let inspection = run(&path, &LIMITS);
        assert_eq!(inspection.kind, InspectKind::File);
        assert_eq!(inspection.size, 14);
        assert!(inspection.modified.is_some());
        assert_eq!(inspection.symlink_target, None);
        #[cfg(unix)]
        {
            assert!(inspection.mode.is_some_and(|mode| mode <= 0o7777));
            assert!(inspection.uid.is_some() && inspection.gid.is_some());
        }
        assert_eq!(
            inspection.preview,
            PreviewContent::Text {
                text: "one\ntwo\nthree\n".into(),
                truncated: false,
                line_count: 3,
            }
        );
    }

    #[test]
    fn empty_file_is_empty_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty");
        fs::write(&path, "").unwrap();
        assert_eq!(
            run(&path, &LIMITS).preview,
            PreviewContent::Text {
                text: String::new(),
                truncated: false,
                line_count: 0,
            }
        );
    }

    #[test]
    fn truncation_keeps_a_utf8_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accents.txt");
        // "aé" is 3 bytes; a 2-byte limit cuts "é" in half.
        fs::write(&path, "aébc").unwrap();
        let limits = InspectLimits {
            max_text_bytes: 2,
            ..LIMITS
        };
        assert_eq!(
            run(&path, &limits).preview,
            PreviewContent::Text {
                text: "a".into(),
                truncated: true,
                line_count: 1,
            }
        );
        let limits = InspectLimits {
            max_text_bytes: 3,
            ..LIMITS
        };
        assert!(matches!(
            run(&path, &limits).preview,
            PreviewContent::Text { text, truncated: true, .. } if text == "aé"
        ));
        let limits = InspectLimits {
            max_text_bytes: 5,
            ..LIMITS
        };
        assert!(matches!(
            run(&path, &limits).preview,
            PreviewContent::Text { text, truncated: false, .. } if text == "aébc"
        ));
    }

    #[test]
    fn truncation_drops_a_cut_tail_after_earlier_invalid_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.txt");
        // A stray Latin-1 byte, then "é" cut in half by a 6-byte limit.
        fs::write(&path, b"caf\xe9 \xc3\xa9!").unwrap();
        let limits = InspectLimits {
            max_text_bytes: 6,
            ..LIMITS
        };
        assert!(matches!(
            run(&path, &limits).preview,
            PreviewContent::Text { text, truncated: true, .. } if text == "caf\u{fffd} "
        ));
        // A trailing invalid byte that the limit did not cut stays visible.
        fs::write(&path, b"ab\xff\xff").unwrap();
        let limits = InspectLimits {
            max_text_bytes: 3,
            ..LIMITS
        };
        assert!(matches!(
            run(&path, &limits).preview,
            PreviewContent::Text { text, truncated: true, .. } if text == "ab\u{fffd}"
        ));
    }

    #[test]
    fn invalid_utf8_without_nul_is_lossy_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("latin1.txt");
        fs::write(&path, b"caf\xe9 au lait").unwrap();
        assert!(matches!(
            run(&path, &LIMITS).preview,
            PreviewContent::Text { text, truncated: false, .. } if text == "caf\u{fffd} au lait"
        ));
    }

    #[test]
    fn nul_byte_marks_binary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blob.bin");
        fs::write(&path, b"ELF\0\x01\x02rest").unwrap();
        assert_eq!(
            run(&path, &LIMITS).preview,
            PreviewContent::Binary { byte_len: 10 }
        );
    }

    #[test]
    fn directory_is_metadata_only() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("child"), "x").unwrap();
        let inspection = run(dir.path(), &LIMITS);
        assert_eq!(inspection.kind, InspectKind::Directory);
        assert_eq!(inspection.preview, PreviewContent::Directory);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_report_the_raw_target_including_broken_ones() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("real.txt"), "hello").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink("real.txt", &link).unwrap();
        let broken = dir.path().join("broken");
        std::os::unix::fs::symlink("../missing/target", &broken).unwrap();

        let inspection = run(&link, &LIMITS);
        assert_eq!(inspection.kind, InspectKind::Symlink);
        assert_eq!(inspection.preview, PreviewContent::Symlink);
        assert_eq!(inspection.symlink_target, Some("real.txt".into()));
        assert_eq!(inspection.size, "real.txt".len() as u64);

        let inspection = run(&broken, &LIMITS);
        assert_eq!(inspection.kind, InspectKind::Symlink);
        assert_eq!(inspection.symlink_target, Some("../missing/target".into()));
    }

    #[cfg(unix)]
    #[test]
    fn special_files_are_never_opened() {
        use rustix::fs::{CWD, FileType, Mode, mknodat};
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe");
        mknodat(CWD, &fifo, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
        // No writer exists, so a blocking open would hang this test.
        let inspection = run(&fifo, &LIMITS);
        assert_eq!(inspection.kind, InspectKind::Fifo);
        assert_eq!(
            inspection.preview,
            PreviewContent::Unsupported("named pipe".into())
        );
        // The open path itself must not block on a FIFO and must refuse it.
        let error = open_regular(&fifo).unwrap_err();
        assert_eq!(error.to_string(), "no longer a regular file");

        let socket = dir.path().join("sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert_eq!(run(&socket, &LIMITS).kind, InspectKind::Socket);
    }

    #[cfg(unix)]
    #[test]
    fn open_refuses_a_symlink_swapped_in_after_lstat() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("real.txt"), "hello").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink("real.txt", &link).unwrap();
        assert!(open_regular(&link).is_err());
    }

    #[test]
    fn png_decodes_to_bgra() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pixel.png");
        fs::write(&path, png_bytes(2, 1)).unwrap();
        assert_eq!(
            run(&path, &LIMITS).preview,
            PreviewContent::Image {
                width: 2,
                height: 1,
                bgra_pixels: vec![30, 20, 10, 200, 30, 20, 10, 200],
            }
        );
    }

    #[test]
    fn images_over_the_limits_are_not_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.png");
        let bytes = png_bytes(4, 4);
        let size = bytes.len() as u64;
        fs::write(&path, bytes).unwrap();

        let limits = InspectLimits {
            max_image_bytes: size - 1,
            ..LIMITS
        };
        assert_eq!(
            run(&path, &limits).preview,
            PreviewContent::TooLarge { size }
        );

        let limits = InspectLimits {
            max_image_pixels: 15,
            ..LIMITS
        };
        assert_eq!(
            run(&path, &limits).preview,
            PreviewContent::Unsupported("image is 4x4, over the 15 pixel limit".into())
        );
    }

    #[test]
    fn corrupt_image_reports_a_decode_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.png");
        let mut bytes = png_bytes(4, 4);
        bytes.truncate(40);
        fs::write(&path, bytes).unwrap();
        assert_eq!(
            run(&path, &LIMITS).preview,
            PreviewContent::Error("could not decode Png image".into())
        );
    }

    #[test]
    fn cancel_before_decoding_skips_the_decode() {
        let result = decode_image(
            png_bytes(2, 1),
            image::ImageFormat::Png,
            1024,
            &AtomicBool::new(true),
        );
        assert!(matches!(result, Err(FsError::Cancelled)));
    }

    #[test]
    fn cancel_before_start_returns_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        fs::write(&path, "hello").unwrap();
        let result = inspect(&path, &LIMITS, &AtomicBool::new(true));
        assert!(matches!(result, Err(FsError::Cancelled)));
    }

    #[test]
    fn cancel_between_chunks_stops_the_read() {
        struct CancelAfterFirst<'a> {
            cancel: &'a AtomicBool,
            reads: usize,
        }
        impl Read for CancelAfterFirst<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.reads += 1;
                self.cancel.store(true, Ordering::Relaxed);
                buf.fill(b'a');
                Ok(buf.len())
            }
        }
        let cancel = AtomicBool::new(false);
        let mut reader = CancelAfterFirst {
            cancel: &cancel,
            reads: 0,
        };
        let mut buffer = Vec::new();
        let result = read_bounded(&mut reader, &mut buffer, CHUNK_LEN * 4, &cancel);
        assert!(matches!(result, Err(FsError::Cancelled)));
        assert_eq!(reader.reads, 1);
        assert_eq!(buffer.len(), CHUNK_LEN);
    }
}
