//! Ordering and search for the actions available in a context menu.

use crate::fuzzy_rank;

/// Ids of the built-in context-menu actions. Pins store them in the session file,
/// so an id here must never be renamed.
pub const BUILTIN_ACTION_IDS: &[&str] = &[
    "open",
    "open-new-tab",
    "open-other-panel",
    "open-with",
    "cut",
    "copy",
    "paste",
    "duplicate",
    "compress",
    "extract",
    "copy-path",
    "rename",
    "batch-rename",
    "trash",
    "new-file",
    "new-folder",
    "toggle-bookmark",
    "properties",
    "open-terminal",
];

/// Prefix of the Open With pins; the rest is the application's desktop id.
pub const OPEN_WITH_PREFIX: &str = "open-with:";

/// Whether `id` names a built-in action or an Open With application.
pub fn is_pinnable_action_id(id: &str) -> bool {
    BUILTIN_ACTION_IDS.contains(&id)
        || id
            .strip_prefix(OPEN_WITH_PREFIX)
            .is_some_and(|app| !app.is_empty())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PinnedActions(Vec<String>);

impl PinnedActions {
    pub fn from_ids(ids: impl IntoIterator<Item = String>) -> Self {
        let mut pins = Self::default();
        for id in ids {
            if !pins.contains(&id) {
                pins.0.push(id);
            }
        }
        pins
    }

    pub fn ids(&self) -> &[String] {
        &self.0
    }

    pub fn contains(&self, id: &str) -> bool {
        self.0.iter().any(|pin| pin == id)
    }

    pub fn toggle(&mut self, id: &str) {
        if let Some(position) = self.0.iter().position(|pin| pin == id) {
            self.0.remove(position);
        } else {
            self.0.push(id.to_owned());
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Main(u8),
    SubmenuTrigger(u8),
    Submenu,
}

pub struct ItemSpec<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub group: Group,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Pinned,
    Separator,
    Item(usize),
    Empty,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Rows {
    pub main: Vec<Row>,
    pub submenu: Vec<Row>,
}

pub fn project(items: &[ItemSpec<'_>], query: &str, pins: &PinnedActions) -> Rows {
    if !query.trim().is_empty() {
        let searchable: Vec<_> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| !matches!(item.group, Group::SubmenuTrigger(_)))
            .collect();
        let mut main: Vec<_> = fuzzy_rank(query, searchable.iter().map(|(_, item)| item.label))
            .into_iter()
            .map(|index| Row::Item(searchable[index].0))
            .collect();
        if main.is_empty() {
            main.push(Row::Empty);
        }
        return Rows {
            main,
            submenu: Vec::new(),
        };
    }

    let mut rows = Rows::default();
    for pin in &pins.0 {
        if let Some(index) = items.iter().position(|item| item.id == pin) {
            rows.main.push(Row::Item(index));
        }
    }
    if !rows.main.is_empty() {
        rows.main.insert(0, Row::Pinned);
    }
    let mut previous_group = None;
    for (index, item) in items.iter().enumerate() {
        let group = match item.group {
            Group::Submenu => {
                rows.submenu.push(Row::Item(index));
                continue;
            }
            Group::Main(group) | Group::SubmenuTrigger(group) => group,
        };
        if pins.contains(item.id) {
            continue;
        }
        if !rows.main.is_empty() && previous_group != Some(group) {
            rows.main.push(Row::Separator);
        }
        rows.main.push(Row::Item(index));
        previous_group = Some(group);
    }
    rows
}

impl Row {
    pub fn selectable(self, items: &[ItemSpec<'_>]) -> Option<usize> {
        match self {
            Self::Item(index) if items.get(index).is_some_and(|item| item.enabled) => Some(index),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Group::*, ItemSpec, PinnedActions, Row::*, Rows, project};

    fn items() -> [ItemSpec<'static>; 7] {
        [
            ("open", "Open", Main(0), true),
            ("open-with", "Open with", SubmenuTrigger(0), true),
            (
                "open-with:editor.desktop",
                "Open with › Editor",
                Submenu,
                true,
            ),
            ("copy", "Copy", Main(1), true),
            ("copy-path", "Copy path", Main(2), true),
            ("rename", "Rename", Main(2), true),
            ("unavailable", "Unavailable", Main(2), false),
        ]
        .map(|(id, label, group, enabled)| ItemSpec {
            id,
            label,
            group,
            enabled,
        })
    }

    #[test]
    fn unfiltered_rows_keep_group_order_and_separate_submenu() {
        assert_eq!(
            project(&items(), "", &PinnedActions::default()),
            Rows {
                main: vec![
                    Item(0),
                    Item(1),
                    Separator,
                    Item(3),
                    Separator,
                    Item(4),
                    Item(5),
                    Item(6)
                ],
                submenu: vec![Item(2)],
            }
        );
    }

    #[test]
    fn pins_move_actions_in_insertion_order_and_skip_missing_ids() {
        let mut pins = PinnedActions::default();
        for id in ["missing", "rename", "open-with:editor.desktop", "copy"] {
            pins.toggle(id);
        }
        assert_eq!(
            project(&items(), "  ", &pins),
            Rows {
                main: vec![
                    Pinned,
                    Item(5),
                    Item(2),
                    Item(3),
                    Separator,
                    Item(0),
                    Item(1),
                    Separator,
                    Item(4),
                    Item(6)
                ],
                submenu: vec![Item(2)],
            }
        );
        pins.toggle("rename");
        assert!(!pins.contains("rename"));
        let projection = project(&items(), "", &pins);
        assert!(projection.main.ends_with(&[Item(4), Item(5), Item(6)]));
        assert_eq!(project(&items()[3..4], "", &pins).main, [Pinned, Item(0)]);
        assert!(project(&[], "", &pins).main.is_empty());
    }

    #[test]
    fn search_ranks_labels_including_pins_and_flattened_apps() {
        let mut pins = PinnedActions::default();
        pins.toggle("copy-path");
        assert_eq!(project(&items(), "COP", &pins).main, [Item(3), Item(4)]);
        assert_eq!(
            project(&items(), "open editor", &pins),
            Rows {
                main: vec![Item(2)],
                submenu: Vec::new()
            }
        );
        assert_eq!(project(&items(), "xyz", &pins).main, [Empty]);
    }

    #[test]
    fn restoring_pins_deduplicates_ids_without_reordering_them() {
        let pins = PinnedActions::from_ids(["rename", "copy", "rename"].map(str::to_owned));
        assert_eq!(pins.ids(), ["rename", "copy"]);
    }

    #[test]
    fn only_enabled_items_can_take_the_highlight() {
        let items = items();
        assert_eq!(Item(0).selectable(&items), Some(0));
        for row in [Pinned, Separator, Empty, Item(6)] {
            assert_eq!(row.selectable(&items), None);
        }
    }
}
