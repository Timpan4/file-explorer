use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub path: PathBuf,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SavedViewMode {
    Details,
    Grid { tile_px: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabSnapshot {
    pub dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelSnapshot {
    pub tabs: Vec<TabSnapshot>,
    pub active_tab: usize,
    pub view_mode: SavedViewMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub panels: Vec<PanelSnapshot>,
    pub active_panel: usize,
    pub sidebar_collapsed: bool,
    pub inspector_open: bool,
}

/// Appends a bookmark unless its exact path is already present.
pub fn add_bookmark(bookmarks: &mut Vec<Bookmark>, bookmark: Bookmark) -> bool {
    if bookmarks
        .iter()
        .any(|existing| existing.path.as_os_str() == bookmark.path.as_os_str())
    {
        return false;
    }
    bookmarks.push(bookmark);
    true
}

/// Removes the bookmark with the exact path and reports whether it existed.
pub fn remove_bookmark(bookmarks: &mut Vec<Bookmark>, path: &Path) -> bool {
    let Some(index) = bookmarks
        .iter()
        .position(|bookmark| bookmark.path.as_os_str() == path.as_os_str())
    else {
        return false;
    };
    bookmarks.remove(index);
    true
}

/// Moves a bookmark to its final index, preserving the other bookmarks' order.
/// Returns false when either index is out of bounds or the order stays the same.
pub fn move_bookmark(bookmarks: &mut [Bookmark], from: usize, to: usize) -> bool {
    if from == to || from.max(to) >= bookmarks.len() {
        return false;
    }
    if from < to {
        bookmarks[from..=to].rotate_left(1);
    } else {
        bookmarks[to..=from].rotate_right(1);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bookmark(path: &str, label: &str) -> Bookmark {
        Bookmark {
            path: path.into(),
            label: label.into(),
        }
    }

    #[test]
    fn membership_uses_exact_path_and_keeps_the_first_label() {
        let first = bookmark("/data/photos", "Photos");
        let alias = bookmark("/data//photos", "Alias");
        let mut bookmarks = vec![first.clone()];
        assert!(!add_bookmark(
            &mut bookmarks,
            bookmark("/data/photos", "Duplicate")
        ));
        assert!(add_bookmark(&mut bookmarks, alias.clone()));
        assert_eq!(bookmarks, [first.clone(), alias.clone()]);
        assert!(!remove_bookmark(
            &mut bookmarks,
            Path::new("/data/./photos")
        ));
        assert!(remove_bookmark(&mut bookmarks, &first.path));
        assert_eq!(bookmarks, [alias]);
    }

    #[test]
    fn moves_in_both_directions_and_ignores_invalid_moves() {
        let a = bookmark("/a", "a");
        let b = bookmark("/b", "b");
        let c = bookmark("/c", "c");
        let mut bookmarks = vec![a.clone(), b.clone(), c.clone()];
        assert!(move_bookmark(&mut bookmarks, 0, 2));
        assert_eq!(bookmarks, [b.clone(), c.clone(), a.clone()]);
        assert!(move_bookmark(&mut bookmarks, 2, 0));
        assert!(!move_bookmark(&mut bookmarks, 1, 1));
        assert!(!move_bookmark(&mut bookmarks, 3, 0));
        assert!(!move_bookmark(&mut bookmarks, 0, 3));
        assert_eq!(bookmarks, [a, b, c]);
    }
}
