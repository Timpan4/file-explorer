use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const GNOME_FILES: &str = "x-special/gnome-copied-files";
pub const URI_LIST: &str = "text/uri-list";
pub const KDE_CUT_SELECTION: &str = "application/x-kde-cutselection";
pub const PLAIN_TEXT: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardMode {
    Copy,
    Cut,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardPayloads {
    pub gnome: Vec<u8>,
    pub uri_list: Vec<u8>,
    pub plain: Vec<u8>,
    pub kde_cut: Option<&'static [u8]>,
}

impl ClipboardPayloads {
    pub fn mime_types(&self) -> impl Iterator<Item = &'static str> {
        [GNOME_FILES, URI_LIST]
            .into_iter()
            .chain(PLAIN_TEXT)
            .chain(self.kde_cut.map(|_| KDE_CUT_SELECTION))
    }

    pub fn bytes_for(&self, mime: &str) -> Option<&[u8]> {
        match mime {
            GNOME_FILES => Some(&self.gnome),
            URI_LIST => Some(&self.uri_list),
            KDE_CUT_SELECTION => self.kde_cut,
            mime if PLAIN_TEXT.contains(&mime) => Some(&self.plain),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ClipboardFiles {
    pub mode: ClipboardMode,
    pub paths: Vec<PathBuf>,
    pub skipped: usize,
}

pub fn encode(mode: ClipboardMode, paths: &[PathBuf]) -> ClipboardPayloads {
    let mut gnome = match mode {
        ClipboardMode::Copy => b"copy".to_vec(),
        ClipboardMode::Cut => b"cut".to_vec(),
    };
    let mut uri_list = Vec::new();
    let mut plain = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        gnome.push(b'\n');
        let start = gnome.len();
        encode_uri(path, &mut gnome);
        if index != 0 {
            uri_list.extend_from_slice(b"\r\n");
            plain.push(b'\n');
        }
        uri_list.extend_from_slice(&gnome[start..]);
        plain.extend_from_slice(path.to_string_lossy().as_bytes());
    }
    ClipboardPayloads {
        gnome,
        uri_list,
        plain,
        kde_cut: (mode == ClipboardMode::Cut).then_some(b"1"),
    }
}

fn encode_uri(path: &Path, out: &mut Vec<u8>) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.extend_from_slice(b"file://");
    #[cfg(windows)]
    out.push(b'/');
    let bytes = path.as_os_str().as_encoded_bytes();
    #[cfg(windows)]
    let bytes = if matches!(bytes, [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]) {
        out.extend_from_slice(&bytes[..2]);
        &bytes[2..]
    } else {
        bytes
    };
    for &byte in bytes {
        #[cfg(windows)]
        let byte = if byte == b'\\' { b'/' } else { byte };
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(byte);
        } else {
            out.extend_from_slice(&[
                b'%',
                HEX[usize::from(byte >> 4)],
                HEX[usize::from(byte & 15)],
            ]);
        }
    }
}

pub fn parse_gnome(bytes: &[u8]) -> Option<ClipboardFiles> {
    let mut lines = lines(bytes);
    let mode = match lines.next()? {
        b"copy" => ClipboardMode::Copy,
        b"cut" => ClipboardMode::Cut,
        _ => return None,
    };
    Some(parse_uris(mode, lines))
}

pub fn parse_uri_list(bytes: &[u8]) -> ClipboardFiles {
    parse_uris(ClipboardMode::Copy, lines(bytes))
}

pub fn parse_kde_cut(bytes: &[u8]) -> bool {
    bytes == b"1"
}

fn lines(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|&byte| byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
}

fn parse_uris<'a>(mode: ClipboardMode, lines: impl Iterator<Item = &'a [u8]>) -> ClipboardFiles {
    let mut paths = Vec::new();
    let mut skipped = 0;
    for line in lines.filter(|line| !line.is_empty() && !line.starts_with(b"#")) {
        if let Some(path) = decode_uri(line) {
            paths.push(path);
        } else {
            skipped += 1;
        }
    }
    ClipboardFiles {
        mode,
        paths,
        skipped,
    }
}

/// Encodes an absolute local path, for desktop protocols. Unix names may be non-UTF-8.
pub fn file_uri(path: &Path) -> Result<String, &'static str> {
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err("Expected an absolute local path");
    }
    #[cfg(windows)]
    if path.to_str().is_none()
        || !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return Err("Expected a Unicode path on a local drive");
    }
    let mut bytes = Vec::new();
    encode_uri(path, &mut bytes);
    String::from_utf8(bytes).map_err(|_| "Cannot encode file URI")
}

#[test]
fn relative_paths_cannot_be_desktop_uris() {
    assert!(file_uri(Path::new("docs/a")).is_err());
}

/// Accept only local file URIs.
pub fn decode_uri(uri: &[u8]) -> Option<PathBuf> {
    let scheme = b"file://";
    if !uri.get(..scheme.len())?.eq_ignore_ascii_case(scheme) {
        return None;
    }
    let authority_and_path = &uri[scheme.len()..];
    let slash = authority_and_path.iter().position(|&byte| byte == b'/')?;
    let (host, mut path) = authority_and_path.split_at(slash);
    if !(host.is_empty() || host.eq_ignore_ascii_case(b"localhost")) {
        return None;
    }

    let mut decoded = Vec::with_capacity(path.len());
    while let Some((&byte, rest)) = path.split_first() {
        path = rest;
        let byte = match byte {
            b'%' => {
                let [high, low, rest @ ..] = path else {
                    return None;
                };
                path = rest;
                hex(*high)? * 16 + hex(*low)?
            }
            b'?' | b'#' | b' ' | 0..=31 | 127 => return None,
            byte => byte,
        };
        if byte == 0 {
            return None;
        }
        decoded.push(byte);
    }
    let path = path_from_bytes(decoded)?;
    path.is_absolute().then_some(path)
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(unix)]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;
    Some(OsString::from_vec(bytes).into())
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    #[cfg(windows)]
    if !matches!(
        bytes.as_slice(),
        [b'/', b'a'..=b'z' | b'A'..=b'Z', b':', b'/', ..]
    ) {
        return None;
    }
    let path = String::from_utf8(bytes).ok()?;
    #[cfg(windows)]
    let path = path.strip_prefix('/')?.replace('/', "\\");
    Some(OsString::from(path).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    const ROOT_URI: &str = "file:///tmp/";
    #[cfg(windows)]
    const ROOT_URI: &str = "file:///C:/tmp/";

    fn temp_path(name: &str) -> PathBuf {
        #[cfg(not(windows))]
        let root = Path::new("/tmp");
        #[cfg(windows)]
        let root = Path::new(r"C:\tmp");
        root.join(name)
    }

    #[test]
    #[cfg(windows)]
    fn only_windows_drive_paths_can_round_trip() {
        for path in [
            r"\\server\share\a",
            r"\\?\C:\a",
            r"\\?\UNC\server\share\a",
            r"\\.\pipe\name",
        ] {
            assert!(file_uri(Path::new(path)).is_err(), "{path}");
        }
        assert_eq!(file_uri(Path::new(r"C:\a b")).unwrap(), "file:///C:/a%20b");
        assert_eq!(decode_uri(b"file:///C%3A/tmp/a"), Some(temp_path("a")));
        let drive = temp_path("å.txt");
        assert_eq!(
            decode_uri(file_uri(&drive).unwrap().as_bytes()),
            Some(drive)
        );
    }

    #[test]
    fn encodes_all_three_payloads_and_escaped_filenames() {
        let paths = [temp_path("space % # ?.txt"), temp_path("second.txt")];
        let plain = [
            paths[0].as_os_str().as_encoded_bytes(),
            b"\n",
            paths[1].as_os_str().as_encoded_bytes(),
        ]
        .concat();
        let first = format!("{ROOT_URI}space%20%25%20%23%20%3F.txt");
        let second = format!("{ROOT_URI}second.txt");
        let encoded = encode(ClipboardMode::Cut, &paths);
        assert_eq!(
            encoded.gnome,
            format!("cut\n{first}\n{second}").into_bytes()
        );
        assert_eq!(
            encoded.uri_list,
            format!("{first}\r\n{second}").into_bytes()
        );
        assert_eq!(encoded.plain, plain);
        assert_eq!(
            parse_gnome(&encoded.gnome),
            Some(ClipboardFiles {
                mode: ClipboardMode::Cut,
                paths: paths.to_vec(),
                skipped: 0,
            })
        );
        assert_eq!(
            parse_uri_list(&encoded.uri_list),
            ClipboardFiles {
                mode: ClipboardMode::Copy,
                paths: paths.to_vec(),
                skipped: 0,
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_round_trip_in_uris_and_are_lossy_in_text() {
        use std::os::unix::ffi::OsStringExt as _;
        let paths = [PathBuf::from(OsString::from_vec(
            b"/tmp/raw-\xff.txt".to_vec(),
        ))];
        let payloads = encode(ClipboardMode::Copy, &paths);
        assert_eq!(payloads.gnome, b"copy\nfile:///tmp/raw-%FF.txt");
        assert_eq!(payloads.uri_list, b"file:///tmp/raw-%FF.txt");
        for mime in PLAIN_TEXT {
            assert_eq!(payloads.bytes_for(mime), Some("/tmp/raw-�.txt".as_bytes()));
        }
        assert_eq!(parse_uri_list(&payloads.uri_list).paths, paths);
        assert_eq!(parse_gnome(&payloads.gnome).unwrap().paths, paths);
    }

    #[test]
    fn accepts_localhost_and_line_endings_with_optional_final_newline() {
        let localhost_uri = ROOT_URI.replacen("file://", "file://LOCALHOST", 1);
        let paths = [temp_path("a"), temp_path("b")];
        for separator in ["\r\n", "\n"] {
            for trailing in ["", separator] {
                let list =
                    format!("# comment{separator}{ROOT_URI}a{separator}{localhost_uri}b{trailing}");
                assert_eq!(
                    parse_uri_list(list.as_bytes()),
                    ClipboardFiles {
                        mode: ClipboardMode::Copy,
                        paths: paths.to_vec(),
                        skipped: 0,
                    }
                );
                let gnome = format!("copy{separator}{list}");
                assert_eq!(
                    parse_gnome(gnome.as_bytes()),
                    Some(parse_uri_list(list.as_bytes()))
                );
            }
        }
    }

    #[test]
    fn skips_remote_and_malformed_uris() {
        let list = format!(
            "https://example.test/a\nfile://remote/tmp/a\nfile://localhost\n{ROOT_URI}%zz\n{ROOT_URI}%00\n{ROOT_URI}a?b\n{ROOT_URI}good"
        );
        assert_eq!(
            parse_uri_list(list.as_bytes()),
            ClipboardFiles {
                mode: ClipboardMode::Copy,
                paths: vec![temp_path("good")],
                skipped: 6,
            }
        );
    }

    #[test]
    fn handles_empty_and_unrecognised_payloads() {
        let empty = parse_uri_list(b"");
        assert_eq!(
            empty,
            ClipboardFiles {
                mode: ClipboardMode::Copy,
                paths: Vec::new(),
                skipped: 0
            }
        );
        assert_eq!(parse_gnome(b"copy"), Some(empty));
        assert!(parse_gnome(b"").is_none());
        assert!(parse_gnome(b"move\nfile:///tmp/a").is_none());
    }

    #[test]
    fn kde_marker_is_offered_only_for_cut_and_requires_exactly_one() {
        let paths = [temp_path("one.txt")];
        let cut = encode(ClipboardMode::Cut, &paths);
        assert!(cut.mime_types().any(|mime| mime == KDE_CUT_SELECTION));
        assert_eq!(cut.bytes_for(KDE_CUT_SELECTION), Some(b"1".as_slice()));
        let copy = encode(ClipboardMode::Copy, &paths);
        assert!(!copy.mime_types().any(|mime| mime == KDE_CUT_SELECTION));
        assert_eq!(copy.bytes_for(KDE_CUT_SELECTION), None);
        assert!(parse_kde_cut(b"1"));
        for marker in [b"".as_slice(), b"0", b"1\n", b"10", b"cut"] {
            assert!(!parse_kde_cut(marker));
        }
    }
}
