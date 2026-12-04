use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceKind {
    Home,
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
    Root,
    Mount,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub label: String,
    pub path: PathBuf,
    pub kind: PlaceKind,
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Sidebar places: home, the XDG user folders that exist, the filesystem root, and
/// removable or extra mounts.
pub fn places() -> Vec<Place> {
    let home = home_dir();
    let mounts = std::fs::read("/proc/self/mounts").unwrap_or_default();

    let mut places = vec![Place {
        label: "Home".into(),
        path: home.clone(),
        kind: PlaceKind::Home,
    }];
    for (kind, path) in user_directories(&home, &config_home(&home)) {
        if path.is_dir() {
            places.push(Place {
                label: label_of(&path),
                path,
                kind,
            });
        }
    }
    places.push(Place {
        label: "File system".into(),
        path: PathBuf::from("/"),
        kind: PlaceKind::Root,
    });
    places.extend(user_mounts(&mounts).into_iter().map(|path| Place {
        label: label_of(&path),
        path,
        kind: PlaceKind::Mount,
    }));
    places
}

pub(crate) fn config_home(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
}

pub(crate) fn user_directories(home: &Path, config: &Path) -> Vec<(PlaceKind, PathBuf)> {
    let user_dirs = std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    [
        ("XDG_DESKTOP_DIR", PlaceKind::Desktop, "Desktop"),
        ("XDG_DOCUMENTS_DIR", PlaceKind::Documents, "Documents"),
        ("XDG_DOWNLOAD_DIR", PlaceKind::Downloads, "Downloads"),
        ("XDG_MUSIC_DIR", PlaceKind::Music, "Music"),
        ("XDG_PICTURES_DIR", PlaceKind::Pictures, "Pictures"),
        ("XDG_VIDEOS_DIR", PlaceKind::Videos, "Videos"),
    ]
    .into_iter()
    .filter_map(|(key, kind, fallback)| {
        let path = user_dir(&user_dirs, key, home).unwrap_or_else(|| home.join(fallback));
        // XDG points disabled folders at $HOME.
        (path != home).then_some((kind, path))
    })
    .collect()
}

fn label_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Parses one `XDG_*_DIR="$HOME/..."` line from `user-dirs.dirs`. The value is
/// shell-quoted: `\` escapes the next character, and only a leading `$HOME` that
/// ends the value or precedes `/` expands.
fn user_dir(contents: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let line = contents.lines().map(str::trim).find(|line| {
        line.strip_prefix(key)
            .is_some_and(|rest| rest.starts_with('='))
    })?;
    let value = line.split_once('=')?.1.trim();
    let value = value
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(value);
    match value.strip_prefix("$HOME") {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            Some(home.join(unescape(rest).trim_start_matches('/')))
        }
        Some(_) => None,
        None => {
            let path = unescape(value);
            path.starts_with('/').then(|| PathBuf::from(path))
        }
    }
}

fn unescape(value: &str) -> String {
    let mut unescaped = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        unescaped.push(match c {
            '\\' => chars.next().unwrap_or('\\'),
            c => c,
        });
    }
    unescaped
}

/// Mount points a user browses: removable media and `/mnt`. Escapes in
/// `/proc/self/mounts` (`\040` for space) are decoded. The table is read as bytes so
/// one non-UTF-8 mount path cannot hide the others. Fields are split on single
/// spaces only: the kernel escapes space, tab, newline and backslash, and leaves
/// other whitespace bytes in names.
fn user_mounts(mounts: &[u8]) -> Vec<PathBuf> {
    mounts
        .split(|&byte| byte == b'\n')
        .filter_map(|line| line.split(|&byte| byte == b' ').nth(1))
        .map(decode_mount_path)
        .filter(|path| {
            [&b"/run/media/"[..], b"/media/", b"/mnt/"]
                .iter()
                .any(|prefix| path.starts_with(prefix))
        })
        .filter_map(path_from_bytes)
        .collect()
}

fn decode_mount_path(raw: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        let escape = raw
            .get(index + 1..index + 4)
            .filter(|_| raw[index] == b'\\')
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        match escape {
            Some(byte) => {
                decoded.push(byte);
                index += 4;
            }
            None => {
                decoded.push(raw[index]);
                index += 1;
            }
        }
    }
    decoded
}

#[cfg(unix)]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

/// Capacity of the filesystem holding a path, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub total: u64,
    /// Space available to unprivileged users, which excludes root-reserved blocks.
    pub free: u64,
}

impl Usage {
    pub fn used_fraction(&self) -> f32 {
        (self.total.saturating_sub(self.free) as f64 / self.total as f64) as f32
    }
}

/// Reads filesystem capacity with `statvfs`. Blocks on unresponsive network
/// mounts, so call it off the UI thread. Pseudo filesystems report no blocks and
/// return `None`.
#[cfg(unix)]
pub fn usage(path: &Path) -> Option<Usage> {
    let stat = rustix::fs::statvfs(path).ok()?;
    let total = stat.f_blocks.saturating_mul(stat.f_frsize);
    (total > 0).then(|| Usage {
        total,
        free: stat.f_bavail.saturating_mul(stat.f_frsize).min(total),
    })
}

#[cfg(not(unix))]
pub fn usage(_path: &Path) -> Option<Usage> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn usage_reports_capacity_of_a_real_folder() {
        let dir = tempfile::tempdir().unwrap();
        let usage = usage(dir.path()).expect("a temp folder lives on a real filesystem");
        assert!(usage.total > 0 && usage.free <= usage.total);
        assert!((0.0..=1.0).contains(&usage.used_fraction()));
        assert_eq!(super::usage(Path::new("/proc")), None);
    }

    #[test]
    fn parses_user_dirs_relative_to_home() {
        let contents = "# comment\nXDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\nXDG_MUSIC_DIR=\"/data/music\"\nXDG_DESKTOP_DIR=\"$HOME/\"\n";
        let home = Path::new("/home/me");
        assert_eq!(
            user_dir(contents, "XDG_DOWNLOAD_DIR", home),
            Some(PathBuf::from("/home/me/Downloads"))
        );
        assert_eq!(
            user_dir(contents, "XDG_MUSIC_DIR", home),
            Some(PathBuf::from("/data/music"))
        );
        assert_eq!(
            user_dir(contents, "XDG_DESKTOP_DIR", home),
            Some(PathBuf::from("/home/me/"))
        );
        assert_eq!(user_dir(contents, "XDG_VIDEOS_DIR", home), None);
    }

    #[test]
    fn user_dirs_decode_escapes_and_expand_only_a_whole_home() {
        let contents = r#"XDG_MUSIC_DIR="$HOME/My \"Tunes\" \\ \$HOME"
XDG_VIDEOS_DIR="$HOMEvideos"
XDG_PICTURES_DIR="/data/\$pics"
"#;
        let home = Path::new("/home/me");
        assert_eq!(
            user_dir(contents, "XDG_MUSIC_DIR", home),
            Some(PathBuf::from(r#"/home/me/My "Tunes" \ $HOME"#))
        );
        assert_eq!(user_dir(contents, "XDG_VIDEOS_DIR", home), None);
        assert_eq!(
            user_dir(contents, "XDG_PICTURES_DIR", home),
            Some(PathBuf::from("/data/$pics"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_mount_does_not_hide_the_others() {
        use std::os::unix::ffi::OsStrExt;
        let mounts = b"/dev/sda1 /media/caf\xe9 vfat rw 0 0\n/dev/sdb1 /mnt/data xfs rw 0 0\n";
        assert_eq!(
            user_mounts(mounts),
            vec![
                PathBuf::from(std::ffi::OsStr::from_bytes(b"/media/caf\xe9")),
                PathBuf::from("/mnt/data")
            ]
        );
    }

    #[test]
    fn mount_fields_split_only_on_spaces() {
        // The kernel escapes space, tab, newline and backslash, but not other bytes.
        let mounts = b"/dev/sda1 /media/a\rb vfat rw 0 0\nsrc\x0cdev /mnt/c\x0cd xfs rw 0 0\n";
        assert_eq!(
            user_mounts(mounts),
            vec![PathBuf::from("/media/a\rb"), PathBuf::from("/mnt/c\x0cd")]
        );
    }

    #[test]
    fn keeps_only_user_mounts_and_decodes_spaces() {
        let mounts = b"/dev/nvme0n1p2 / btrfs rw 0 0\nproc /proc proc rw 0 0\n/dev/sda1 /run/media/me/My\\040Drive ext4 rw 0 0\n/dev/sdb1 /mnt/data xfs rw 0 0\n";
        assert_eq!(
            user_mounts(mounts),
            vec![
                PathBuf::from("/run/media/me/My Drive"),
                PathBuf::from("/mnt/data")
            ]
        );
    }
}
