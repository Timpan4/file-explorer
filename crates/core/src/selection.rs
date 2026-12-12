use crate::Entry;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;

/// Selection over one listing, keyed by entry index so it survives re-sorting and
/// re-filtering. Operations take `rows`, the currently visible entry indices in
/// display order, because keyboard and range behavior follow what is on screen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    selected: HashSet<u32>,
    /// The focused entry. Arrow keys move it.
    cursor: Option<u32>,
    /// Where a shift-range starts.
    anchor: Option<u32>,
}

impl Selection {
    pub fn is_selected(&self, entry: u32) -> bool {
        self.selected.contains(&entry)
    }

    pub fn cursor(&self) -> Option<u32> {
        self.cursor
    }

    pub fn len(&self) -> usize {
        self.selected.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }

    /// Selected entries in display order.
    pub fn selected_in(&self, rows: &[u32]) -> Vec<u32> {
        rows.iter()
            .copied()
            .filter(|entry| self.selected.contains(entry))
            .collect()
    }

    /// Display position of the cursor, if it is visible.
    pub fn cursor_position(&self, rows: &[u32]) -> Option<usize> {
        let cursor = self.cursor?;
        rows.iter().position(|&entry| entry == cursor)
    }

    /// Recompute from the selection at mouse-down, so shrinking a rectangle
    /// restores anything that has left it, even with Ctrl held.
    pub fn rectangle(&self, entries: impl IntoIterator<Item = u32>, toggle: bool) -> Self {
        let mut next = self.clone();
        let mut first = None;
        for entry in entries {
            if toggle && self.selected.contains(&entry) {
                next.selected.remove(&entry);
                if next.cursor == Some(entry) {
                    next.cursor = None;
                }
                if next.anchor == Some(entry) {
                    next.anchor = None;
                }
            } else if next.selected.insert(entry) || !toggle {
                first.get_or_insert(entry);
                next.cursor = Some(entry);
            }
        }
        if first.is_some() {
            next.anchor = first;
        }
        next
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn select_all(&mut self, rows: &[u32]) {
        self.selected = rows.iter().copied().collect();
        self.anchor = rows.first().copied();
        // A cursor outside these rows would leave no visible focus.
        self.cursor = self
            .cursor
            .filter(|cursor| self.selected.contains(cursor))
            .or(self.anchor);
    }

    /// Selects only `entry` and moves the cursor there.
    pub fn select_only(&mut self, entry: u32) {
        self.selected.clear();
        self.selected.insert(entry);
        self.cursor = Some(entry);
        self.anchor = Some(entry);
    }

    /// Moves the cursor by `delta` rows. With no visible cursor, moving down starts at the
    /// first row and moving up at the last, so keyboard navigation works without a
    /// focused row. Returns the new display position.
    pub fn move_by(&mut self, rows: &[u32], delta: isize, extend: bool) -> Option<usize> {
        let last = rows.len().checked_sub(1)?;
        let target = match self.cursor_position(rows) {
            Some(position) => position.saturating_add_signed(delta).min(last),
            None if delta < 0 => last,
            None => 0,
        };
        self.move_to(rows, target, extend)
    }

    /// Moves the cursor to display position `target`, clamped to the rows.
    pub fn move_to(&mut self, rows: &[u32], target: usize, extend: bool) -> Option<usize> {
        let target = target.min(rows.len().checked_sub(1)?);
        let entry = rows[target];
        if extend {
            self.extend_to(rows, target);
        } else {
            self.select_only(entry);
        }
        Some(target)
    }

    /// Applies a mouse click at display position `position`.
    pub fn click(&mut self, rows: &[u32], position: usize, toggle: bool, extend: bool) {
        let Some(&entry) = rows.get(position) else {
            return;
        };
        if extend {
            self.extend_to(rows, position);
        } else if toggle {
            if !self.selected.remove(&entry) {
                self.selected.insert(entry);
            }
            self.cursor = Some(entry);
            self.anchor = Some(entry);
        } else {
            self.select_only(entry);
        }
    }

    fn extend_to(&mut self, rows: &[u32], position: usize) {
        let anchor_position = self
            .anchor
            .and_then(|anchor| rows.iter().position(|&entry| entry == anchor))
            .unwrap_or(position);
        let (start, end) = if anchor_position <= position {
            (anchor_position, position)
        } else {
            (position, anchor_position)
        };
        self.selected = rows[start..=end].iter().copied().collect();
        self.anchor = Some(rows[anchor_position]);
        self.cursor = Some(rows[position]);
    }

    /// Drops selected entries that are no longer visible.
    pub fn retain_visible(&mut self, rows: &[u32]) {
        if self.selected.is_empty() && self.cursor.is_none() && self.anchor.is_none() {
            return;
        }
        if self.selected.len() <= 2 {
            self.selected.retain(|entry| rows.contains(entry));
            self.cursor = self.cursor.filter(|entry| rows.contains(entry));
            if self.anchor.is_some_and(|entry| !rows.contains(&entry)) {
                self.anchor = self.cursor;
            }
            return;
        }
        let visible: HashSet<u32> = rows.iter().copied().collect();
        self.selected.retain(|entry| visible.contains(entry));
        if self.cursor.is_some_and(|cursor| !visible.contains(&cursor)) {
            self.cursor = None;
        }
        if self.anchor.is_some_and(|anchor| !visible.contains(&anchor)) {
            self.anchor = self.cursor;
        }
    }

    /// Carries the selection to a new listing of the same folder by raw entry name.
    pub fn remap(&self, old: &[Entry], new: &[Entry]) -> Self {
        self.remap_names(old, new, |name| name)
    }

    /// Remaps the selected names, cursor and anchor through a successful rename.
    pub fn remap_names<'a>(
        &self,
        old: &'a [Entry],
        new: &[Entry],
        renamed: impl Fn(&'a OsStr) -> &'a OsStr,
    ) -> Self {
        if self.selected.is_empty() && self.cursor.is_none() && self.anchor.is_none() {
            return Self::default();
        }
        // Map only the names this selection uses; folders can hold far more entries
        // than are selected, and this runs on every refresh.
        let mut by_name: HashMap<&OsStr, Option<u32>> = self
            .selected
            .iter()
            .chain(self.cursor.iter())
            .chain(self.anchor.iter())
            .filter_map(|&entry| old.get(entry as usize))
            .map(|entry| (renamed(&entry.raw_name), None))
            .collect();
        for (index, entry) in new.iter().enumerate() {
            if let Some(slot) = by_name.get_mut(entry.raw_name.as_os_str()) {
                *slot = Some(index as u32);
            }
        }
        let translate = |entry: u32| {
            old.get(entry as usize)
                .and_then(|entry| by_name.get(renamed(&entry.raw_name)).copied().flatten())
        };
        Self {
            selected: self.selected.iter().filter_map(|&e| translate(e)).collect(),
            cursor: self.cursor.and_then(translate),
            anchor: self.anchor.and_then(translate),
        }
    }

    /// Select the matching subset of names. Return false and leave the
    /// selection unchanged when none match.
    pub fn select_names(&mut self, entries: &[Entry], names: &[std::ffi::OsString]) -> bool {
        let wanted: HashSet<_> = names.iter().collect();
        let indices: Vec<_> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| wanted.contains(&entry.raw_name))
            .filter_map(|(i, _)| u32::try_from(i).ok())
            .collect();
        if indices.is_empty() {
            return false;
        }
        self.clear();
        self.select_all(&indices);
        true
    }

    /// Select the raw name after creating or renaming an entry.
    pub fn select_name(&mut self, entries: &[Entry], name: &OsStr) -> bool {
        match entries.iter().position(|entry| entry.raw_name == name) {
            Some(index) => {
                self.select_only(index as u32);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EntryKind;
    #[test]
    fn marquee_toggles_a_repeated_row_only_once() {
        let mut start = Selection::default();
        start.select_only(7);
        assert_eq!(
            start.rectangle([7, 7, 2, 3, 2], true),
            start.rectangle([7, 2, 3], true)
        );
    }

    const ROWS: [u32; 5] = [4, 2, 0, 1, 3];

    #[test]
    fn missing_reveals_preserve_the_current_selection() {
        let entries = [Entry::new("other", EntryKind::File)];
        let mut selection = Selection::default();
        selection.select_only(0);
        let before = selection.clone();
        assert!(!selection.select_names(&entries, &["missing".into()]));
        assert_eq!(selection, before);
    }

    #[test]
    fn arrow_keys_work_without_a_cursor() {
        let mut selection = Selection::default();
        assert_eq!(selection.move_by(&ROWS, 1, false), Some(0));
        assert!(selection.is_selected(4));

        let mut selection = Selection::default();
        assert_eq!(selection.move_by(&ROWS, -1, false), Some(4));
        assert!(selection.is_selected(3));
    }

    #[test]
    fn moving_clamps_at_the_ends() {
        let mut selection = Selection::default();
        selection.move_to(&ROWS, 4, false);
        assert_eq!(selection.move_by(&ROWS, 10, false), Some(4));
        assert_eq!(selection.move_by(&ROWS, -10, false), Some(0));
        assert_eq!(Selection::default().move_by(&[], 1, false), None);
    }

    #[test]
    fn shift_extends_a_range_from_the_anchor_in_display_order() {
        let mut selection = Selection::default();
        selection.click(&ROWS, 1, false, false);
        selection.move_by(&ROWS, 2, true);
        assert_eq!(selection.selected_in(&ROWS), vec![2, 0, 1]);

        // Extending back past the anchor flips the range.
        selection.move_to(&ROWS, 0, true);
        assert_eq!(selection.selected_in(&ROWS), vec![4, 2]);
    }

    #[test]
    fn ctrl_click_toggles_without_clearing() {
        let mut selection = Selection::default();
        selection.click(&ROWS, 0, false, false);
        selection.click(&ROWS, 2, true, false);
        assert_eq!(selection.selected_in(&ROWS), vec![4, 0]);
        selection.click(&ROWS, 0, true, false);
        assert_eq!(selection.selected_in(&ROWS), vec![0]);
    }

    #[test]
    fn select_all_keeps_the_cursor_only_when_visible() {
        let mut selection = Selection::default();
        selection.select_only(2);
        selection.select_all(&[4, 2]);
        assert_eq!(selection.cursor(), Some(2));
        selection.select_all(&[4, 0]);
        assert_eq!(selection.cursor(), Some(4));
        selection.select_all(&[]);
        assert_eq!(selection.cursor(), None);
    }

    #[test]
    fn filtering_drops_hidden_selection() {
        let mut selection = Selection::default();
        selection.select_all(&ROWS);
        selection.retain_visible(&[2, 3]);
        assert_eq!(selection.len(), 2);
    }

    #[test]
    fn remap_follows_names_across_refresh() {
        let old = vec![
            Entry::new("a", EntryKind::File),
            Entry::new("b", EntryKind::File),
        ];
        let new = vec![
            Entry::new("new", EntryKind::File),
            Entry::new("b", EntryKind::File),
        ];
        let mut selection = Selection::default();
        selection.select_only(1);
        let remapped = selection.remap(&old, &new);
        assert!(remapped.is_selected(1));
        assert_eq!(remapped.cursor(), Some(1));

        let mut gone = Selection::default();
        gone.select_only(0);
        assert!(gone.remap(&old, &new).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn remap_and_select_name_tell_apart_names_that_display_alike() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;
        let invalid_name = OsString::from_vec(b"bad\xff".to_vec());
        let invalid = || Entry::from_raw(invalid_name.clone(), EntryKind::File);
        let replacement = || Entry::new("bad\u{FFFD}", EntryKind::File);
        assert_eq!(invalid().name, replacement().name);

        let old = vec![invalid(), replacement()];
        let new = vec![replacement(), invalid()];
        for (selected, expected) in [(0, 1), (1, 0)] {
            let mut selection = Selection::default();
            selection.select_only(selected);
            let remapped = selection.remap(&old, &new);
            assert_eq!(remapped.selected_in(&[0, 1]), vec![expected]);
            assert_eq!(remapped.cursor(), Some(expected));
        }

        let mut selection = Selection::default();
        assert!(selection.select_name(&new, &invalid_name));
        assert_eq!(selection.cursor(), Some(1));
        assert!(selection.select_name(&new, OsStr::new("bad\u{FFFD}")));
        assert_eq!(selection.cursor(), Some(0));
    }
}
