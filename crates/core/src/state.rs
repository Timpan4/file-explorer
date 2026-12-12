use crate::menu::PinnedActions;
use crate::view_mode::{GridDensity, ViewMode};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub path: PathBuf,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SavedViewMode {
    Details,
    Grid { tile_px: u16 },
}

impl From<ViewMode> for SavedViewMode {
    fn from(mode: ViewMode) -> Self {
        match mode {
            ViewMode::Details => Self::Details,
            ViewMode::Grid(density) => Self::Grid {
                tile_px: density.tile_px(),
            },
        }
    }
}

impl From<SavedViewMode> for ViewMode {
    /// Clamps a stored tile size into the supported density range.
    fn from(mode: SavedViewMode) -> Self {
        match mode {
            SavedViewMode::Details => Self::Details,
            SavedViewMode::Grid { tile_px } => Self::Grid(GridDensity::from_tile_px(tile_px)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountHint {
    pub root: PathBuf,
    pub uuid: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabSnapshot {
    pub mount: Option<MountHint>,
    /// Top projected entry, independent of list or grid density.
    pub first_visible: usize,
    pub locked: bool,
    pub dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelSnapshot {
    pub tabs: Vec<TabSnapshot>,
    pub active_tab: usize,
    pub view_mode: SavedViewMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailColumn {
    Modified,
    Type,
    Size,
}

impl DetailColumn {
    pub const fn default_width(self) -> u16 {
        match self {
            Self::Modified => 140,
            Self::Type => 120,
            Self::Size => 90,
        }
    }

    pub const fn min_width(self) -> u16 {
        match self {
            Self::Modified => 80,
            Self::Type => 60,
            Self::Size => 56,
        }
    }

    fn clamp_width(self, width: i64) -> u16 {
        // The bounds fit u16 and leave room for the header label and sort arrow.
        width.clamp(i64::from(self.min_width()), 480) as u16
    }
}

/// Workspace-wide Details widths in whole logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColumnWidths {
    modified: u16,
    kind: u16,
    size: u16,
}

impl Default for ColumnWidths {
    fn default() -> Self {
        Self {
            modified: DetailColumn::Modified.default_width(),
            kind: DetailColumn::Type.default_width(),
            size: DetailColumn::Size.default_width(),
        }
    }
}

impl ColumnWidths {
    pub fn new(modified: i64, kind: i64, size: i64) -> Self {
        Self {
            modified: DetailColumn::Modified.clamp_width(modified),
            kind: DetailColumn::Type.clamp_width(kind),
            size: DetailColumn::Size.clamp_width(size),
        }
    }

    pub fn width(self, column: DetailColumn) -> u16 {
        match column {
            DetailColumn::Modified => self.modified,
            DetailColumn::Type => self.kind,
            DetailColumn::Size => self.size,
        }
    }

    pub fn with_width(mut self, column: DetailColumn, width: i64) -> Self {
        let slot = match column {
            DetailColumn::Modified => &mut self.modified,
            DetailColumn::Type => &mut self.kind,
            DetailColumn::Size => &mut self.size,
        };
        *slot = column.clamp_width(width);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub layout: crate::layout::PanelLayout,
    pub panels: Vec<PanelSnapshot>,
    pub active_panel: usize,
    pub sidebar_collapsed: bool,
    pub inspector_open: bool,
    pub column_widths: ColumnWidths,
    pub folder_sizes: bool,
    pub pinned_menu_actions: PinnedActions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderView {
    pub path: PathBuf,
    pub mode: SavedViewMode,
    pub sort: crate::SortSpec,
    pub hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub restore_session: bool,
    pub remember_views: bool,
    pub git: bool,
    pub media: bool,
    pub disk_thumbnails: bool,
    pub shortcuts: std::collections::BTreeMap<String, String>,
    pub layouts: std::collections::BTreeMap<String, SessionSnapshot>,
    pub folders: Vec<FolderView>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            restore_session: true,
            remember_views: true,
            git: true,
            media: true,
            disk_thumbnails: true,
            shortcuts: Default::default(),
            layouts: Default::default(),
            folders: Vec::new(),
        }
    }
}

impl Preferences {
    pub fn folder(&self, path: &Path) -> Option<&FolderView> {
        if !self.remember_views {
            return None;
        }
        self.folders.iter().rev().find(|f| f.path == path)
    }

    pub fn remember(&mut self, view: FolderView) {
        if !self.remember_views {
            return;
        }
        self.folders.retain(|prev| prev.path != view.path);
        self.folders.push(view);
        self.folders.drain(..self.folders.len().saturating_sub(256));
    }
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

    #[test]
    fn details_widths_clamp_at_construction_and_when_resized() {
        use DetailColumn::{Modified, Size, Type};
        let columns = ColumnWidths::new(i64::MAX, -1, 0);
        assert_eq!(
            [Modified, Type, Size].map(|column| columns.width(column)),
            [480, 60, 56]
        );
        let columns = columns.with_width(Modified, 79).with_width(Size, 481);
        assert_eq!(
            [Modified, Type, Size].map(|column| columns.width(column)),
            [80, 60, 480]
        );
    }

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
