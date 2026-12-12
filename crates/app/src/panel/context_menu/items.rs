use crate::actions::*;
use crate::desktop_actions::OpenWithApp;
use file_explorer_core::EntryKind;
use file_explorer_core::menu::{Group, ItemSpec, is_pinnable_action_id};
use gpui_kit::{Action, SharedString};

use super::{RowTarget, Target};

#[derive(Clone)]
pub(super) enum MenuAction {
    Open,
    OpenInNewTab,
    OpenInOtherPanel,
    ToggleBookmark,
    OpenWith(OpenWithApp),
    Properties,
    Copy,
    Cut,
    Paste,
    Duplicate,
    Compress,
    Extract,
    CopyPath,
    Rename,
    BatchRename,
    Trash,
    NewFile,
    NewFolder,
    OpenInTerminal,
}

pub(super) struct Item {
    id: SharedString,
    pub label: SharedString,
    pub group: Group,
    pub action: Option<MenuAction>,
    pub hint: Option<Box<dyn Action>>,
    app_label: Option<SharedString>,
}

impl Item {
    fn new(id: &'static str, label: &'static str, group: u8, action: MenuAction) -> Self {
        // Pins persist by id; an id missing from the list is dropped on restore.
        debug_assert!(
            is_pinnable_action_id(id),
            "{id} is missing from BUILTIN_ACTION_IDS"
        );
        Self {
            id: id.into(),
            label: label.into(),
            group: Group::Main(group),
            action: Some(action),
            hint: None,
            app_label: None,
        }
    }

    fn hint(mut self, action: impl Action) -> Self {
        self.hint = Some(Box::new(action));
        self
    }

    pub fn spec(&self) -> ItemSpec<'_> {
        ItemSpec {
            id: &self.id,
            label: &self.label,
            group: self.group,
            enabled: true,
        }
    }

    pub fn id(&self) -> &SharedString {
        &self.id
    }

    pub fn submenu_label(&self) -> SharedString {
        self.app_label.clone().unwrap_or_else(|| self.label.clone())
    }
}

pub(super) fn menu_items(target: &Target, apps: Vec<OpenWithApp>) -> Vec<Item> {
    use MenuAction as Run;

    let item = Item::new;
    let single_folder = target.row.as_ref().is_some_and(RowTarget::is_single_folder);
    let mut items = Vec::new();
    if target.row.is_some() {
        items.push(item("open", "Open", 0, Run::Open).hint(OpenSelected));
        if single_folder {
            items.extend([
                item("open-new-tab", "Open in new tab", 0, Run::OpenInNewTab),
                item(
                    "open-other-panel",
                    "Open in other panel",
                    0,
                    Run::OpenInOtherPanel,
                ),
            ]);
        }
        if !apps.is_empty() {
            items.push(Item {
                id: "open-with".into(),
                label: "Open with".into(),
                group: Group::SubmenuTrigger(0),
                action: None,
                hint: None,
                app_label: None,
            });
            items.extend(apps.into_iter().map(|app| Item {
                id: format!("open-with:{}", app.id()).into(),
                label: format!("Open with › {}", app.name()).into(),
                group: Group::Submenu,
                hint: None,
                app_label: Some(app.name().to_owned().into()),
                action: Some(Run::OpenWith(app)),
            }));
        }
        items.extend([
            item("cut", "Cut", 1, Run::Cut).hint(CutSelection),
            item("copy", "Copy", 1, Run::Copy).hint(CopySelection),
            item("paste", "Paste", 1, Run::Paste).hint(PasteSelection),
            item("duplicate", "Duplicate", 1, Run::Duplicate).hint(DuplicateSelection),
            item("copy-path", "Copy path", 2, Run::CopyPath).hint(CopyPath),
        ]);
        // F2 opens batch rename once two or more rows are selected, so the hint follows it.
        if target
            .row
            .as_ref()
            .is_some_and(|row| row.selection.len() >= 2)
        {
            items.extend([
                item("rename", "Rename", 2, Run::Rename),
                item("batch-rename", "Batch rename", 2, Run::BatchRename).hint(Rename),
            ]);
        } else {
            items.push(item("rename", "Rename", 2, Run::Rename).hint(Rename));
        }
        if !target.inside_archive {
            if target.row.as_ref().is_some_and(|row| {
                row.selection.len() == 1
                    && matches!(row.kind, EntryKind::File | EntryKind::Symlink)
                    && file_explorer_fs::archive::is_archive_name(&row.name)
            }) {
                items.push(
                    item("extract", "Extract to folder", 2, Run::Extract).hint(ExtractArchive),
                );
            }
            if target.row.as_ref().is_some_and(|row| {
                row.selection.len() > 1
                    || matches!(row.kind, EntryKind::File | EntryKind::Directory)
            }) {
                items.push(
                    item("compress", "Create ZIP archive", 2, Run::Compress).hint(CompressZip),
                );
            }
        }
        items.push(item("trash", "Move to trash", 2, Run::Trash).hint(TrashSelected));
    }
    items.extend([
        item("new-file", "New file", 3, Run::NewFile).hint(NewFile),
        item("new-folder", "New folder", 3, Run::NewFolder).hint(NewFolder),
    ]);
    if target.row.is_some() {
        if single_folder {
            items.push(item(
                "toggle-bookmark",
                "Toggle bookmark",
                4,
                Run::ToggleBookmark,
            ));
        }
        items.push(item("properties", "Properties", 4, Run::Properties).hint(ShowInspector));
    } else {
        items.extend([
            item("paste", "Paste", 4, Run::Paste).hint(PasteSelection),
            item("open-terminal", "Open in terminal", 5, Run::OpenInTerminal).hint(OpenInTerminal),
            item("copy-path", "Copy path", 5, Run::CopyPath).hint(CopyPath),
            item("toggle-bookmark", "Toggle bookmark", 5, Run::ToggleBookmark).hint(ToggleBookmark),
        ]);
    }
    if target.inside_archive {
        items.retain(|item| {
            matches!(
                item.action,
                Some(
                    Run::Open
                        | Run::OpenInNewTab
                        | Run::OpenInOtherPanel
                        | Run::Properties
                        | Run::CopyPath
                )
            )
        });
    }
    items
}
