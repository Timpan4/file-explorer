use chrono::{DateTime, Local};
use file_explorer_core::{EntryKind, describe_entry_type};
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

pub fn modified(time: SystemTime) -> String {
    DateTime::<Local>::from(time)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes_use_decimal_units() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_000), "1.0 kB");
        assert_eq!(size(1_450_000), "1.4 MB");
        assert_eq!(size(u64::MAX), "18446.7 PB");
    }
}
