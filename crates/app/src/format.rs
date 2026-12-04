use chrono::{DateTime, Local};
use file_explorer_core::{Entry, EntryKind, describe_entry_type};
use gpui_kit::SharedString;
use std::borrow::Cow;
use std::time::SystemTime;

/// Descriptive type label ("Folder", "Rust source", "PNG image") for the Type
/// column and other views that name an entry's kind. Known types do not allocate.
pub fn entry_type(kind: EntryKind, name: &str) -> SharedString {
    match describe_entry_type(kind, name) {
        Cow::Borrowed(label) => SharedString::new_static(label),
        Cow::Owned(label) => label.into(),
    }
}

/// Decimal units, matching how desktop file managers on Linux report sizes.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "kB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// A lower bound rounds down, so the shown value never exceeds what was counted.
fn size_at_least(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "kB", "MB", "GB", "TB", "PB"];
    let mut unit = 0;
    let mut divisor = 1u64;
    while bytes / divisor >= 1000 && unit < UNITS.len() - 1 {
        divisor *= 1000;
        unit += 1;
    }
    if unit == 0 {
        return format!("≥ {bytes} B");
    }
    let tenths = u128::from(bytes) * 10 / u128::from(divisor);
    format!("≥ {}.{} {}", tenths / 10, tenths % 10, UNITS[unit])
}

pub fn details_size(entry: &Entry, show_folder_sizes: bool) -> (String, bool) {
    match entry.kind {
        EntryKind::Directory if show_folder_sizes => match entry.dir_size {
            Some(result) if result.partial => (size_at_least(result.bytes), false),
            Some(result) => (size(result.bytes), false),
            None => ("…".into(), true),
        },
        EntryKind::Directory | EntryKind::SymlinkToDirectory => (String::new(), false),
        _ => (
            entry
                .metadata
                .map(|metadata| size(metadata.size))
                .unwrap_or_default(),
            false,
        ),
    }
}

/// The second line of a grid tile: the type of a folder, or the size of anything
/// else. Empty until the second listing pass has read the size.
pub fn tile_subtitle(kind: EntryKind, name: &str, bytes: Option<u64>) -> SharedString {
    if kind.is_navigable() {
        entry_type(kind, name)
    } else {
        bytes.map(size).unwrap_or_default().into()
    }
}

pub fn modified(time: SystemTime) -> String {
    DateTime::<Local>::from(time)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::{details_size, size, tile_subtitle};
    use file_explorer_core::{DirSize, Entry, EntryKind};

    #[test]
    fn details_folder_sizes_share_the_file_units_and_mark_lower_bounds() {
        let mut entry = Entry::new("dir", EntryKind::Directory);
        assert_eq!(details_size(&entry, true), ("…".into(), true));
        entry.dir_size = Some(DirSize {
            bytes: 1_234,
            partial: true,
        });
        assert_eq!(details_size(&entry, true), ("≥ 1.2 kB".into(), false));
        assert_eq!(details_size(&entry, false), (String::new(), false));
        for (bytes, shown) in [
            (999, "≥ 999 B"),
            (1_299, "≥ 1.2 kB"),
            (1_300, "≥ 1.3 kB"),
            (999_999, "≥ 999.9 kB"),
            (u64::MAX, "≥ 18446.7 PB"),
        ] {
            entry.dir_size = Some(DirSize {
                bytes,
                partial: true,
            });
            assert_eq!(details_size(&entry, true).0, shown, "{bytes}");
        }
    }

    #[test]
    fn tile_subtitles_name_folders_and_size_everything_else() {
        assert_eq!(
            tile_subtitle(EntryKind::Directory, "src", Some(4096)),
            "Folder"
        );
        assert_eq!(
            tile_subtitle(EntryKind::SymlinkToDirectory, "link", None),
            "Folder link"
        );
        assert_eq!(
            tile_subtitle(EntryKind::File, "shot.png", Some(25_100)),
            "25.1 kB"
        );
        assert_eq!(tile_subtitle(EntryKind::Symlink, "link", Some(12)), "12 B");
        assert_eq!(tile_subtitle(EntryKind::File, "shot.png", None), "");
    }

    #[test]
    fn sizes_use_decimal_units() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_000), "1.0 kB");
        assert_eq!(size(1_450_000), "1.4 MB");
        assert_eq!(size(u64::MAX), "18446.7 PB");
    }
}
