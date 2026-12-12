use gpui_kit::{Action, App, Global, KeyBinding, KeyBindingContextPredicate, Keystroke, actions};
use std::collections::BTreeMap;

/// Key context of a focused file list.
pub const FILE_LIST: &str = "FileList";
/// Key context of the whole window; bindings here work from any focused element.
pub const WORKSPACE: &str = "Workspace";
/// Key context of one panel (tabs, toolbar, list, bottom bar).
pub const PANEL: &str = "Panel";
/// Where list bindings apply. A text input inside the list (inline rename) passes
/// on keys it does not use, such as Enter, Escape, and Backspace at the start;
/// `!Input` checks the whole focus path, so list commands stay off while one is
/// focused.
const LIST: &str = "FileList && !Input";

actions!(
    file_list,
    [
        SelectPrevious,
        SelectNext,
        ExtendPrevious,
        ExtendNext,
        SelectLeft,
        SelectRight,
        ExtendLeft,
        ExtendRight,
        SelectPageUp,
        SelectPageDown,
        SelectFirst,
        SelectLast,
        ExtendFirst,
        ExtendLast,
        SelectAll,
        ClearSelection,
        OpenSelected,
        Rename,
        OpenBatchRename,
        UndoBatchRename,
        UndoLast,
        ShowTrash,
        Devices,
        ConnectServer,
        CompressZip,
        ExtractArchive,
        TrashSelected,
        CopyPath,
        CopySelection,
        CutSelection,
        PasteSelection,
        DuplicateSelection,
        OpenContextMenu,
    ]
);

actions!(
    workspace,
    [
        GoBack,
        GoForward,
        GoUp,
        Refresh,
        ToggleHidden,
        ToggleFolderSizes,
        NewFile,
        NewFolder,
        OpenInTerminal,
        NewTab,
        NewWindow,
        QuitExplorer,
        DetachTab,
        SendTab,
        TabLeft,
        TabRight,
        CloseTab,
        ToggleTabLock,
        DuplicateTab,
        CloseOtherTabs,
        NextTab,
        PreviousTab,
        FocusAddress,
        FocusFilter,
        FocusList,
        FocusFileOperations,
        OpenCommandPalette,
        Settings,
        Layouts,
        GoToFolder,
        OpenSearch,
        SearchIndex,
        ManageIndex,
        ToggleSplit,
        SplitRight,
        SplitBelow,
        GrowPanel,
        ShrinkPanel,
        FocusOtherPanel,
        ToggleInspector,
        ShowInspector,
        ChangePermissions,
        ToggleExecutable,
        Checksum,
        ToggleBookmark,
        ViewDetails,
        ViewGrid,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ResetColumnWidths,
    ]
);

/// One user-facing command: what the palette shows and the keys that run it.
pub struct CommandSpec {
    pub id: &'static str,
    custom_scope: &'static str,
    pub name: &'static str,
    /// `(key context, keystroke)` pairs, in display order.
    pub keys: &'static [(&'static str, &'static str)],
    pub action: fn() -> Box<dyn Action>,
}

/// Commands shared by the palette and the keymap.
macro_rules! commands {
    ($($name:literal => $action:ident @ $scope:ident [$($context:ident: $key:literal),* $(,)?]),* $(,)?) => {
        pub const COMMANDS: &[CommandSpec] = &[
            $(CommandSpec {
                id:stringify!($action),
                custom_scope: $scope,
                name: $name,
                keys: &[$(($context, $key)),*],
                action: || Box::new($action),
            }),*
        ];

    };
}

commands! {
    "Settings" => Settings @ WORKSPACE [WORKSPACE: "ctrl-,"],
    "Saved workspace layouts" => Layouts @ WORKSPACE [WORKSPACE: "ctrl-alt-l"],
    "Command palette" => OpenCommandPalette @ WORKSPACE [WORKSPACE: "ctrl-shift-p"],
    "Go to folder" => GoToFolder @ WORKSPACE [WORKSPACE: "ctrl-p", WORKSPACE: "ctrl-g"],
    "Search in folder" => OpenSearch @ WORKSPACE [WORKSPACE: "ctrl-shift-f"],
    "Search indexed folders" => SearchIndex @ WORKSPACE [WORKSPACE: "ctrl-alt-f"],
    "Manage search indexes" => ManageIndex @ WORKSPACE [WORKSPACE: "ctrl-alt-i"],
    "Open" => OpenSelected @ LIST [LIST: "enter"],
    "Go back" => GoBack @ WORKSPACE [WORKSPACE: "alt-left"],
    "Go forward" => GoForward @ WORKSPACE [WORKSPACE: "alt-right"],
    "Go up" => GoUp @ WORKSPACE [WORKSPACE: "alt-up", LIST: "backspace"],
    "Refresh" => Refresh @ WORKSPACE [WORKSPACE: "f5", WORKSPACE: "ctrl-r"],
    "Toggle hidden files" => ToggleHidden @ WORKSPACE [WORKSPACE: "ctrl-h"],
    "Show folder sizes" => ToggleFolderSizes @ WORKSPACE [WORKSPACE: "ctrl-shift-s"],
    "New file" => NewFile @ PANEL [PANEL: "ctrl-alt-n"],
    "New folder" => NewFolder @ WORKSPACE [WORKSPACE: "ctrl-shift-n"],
    "Open in terminal" => OpenInTerminal @ PANEL [PANEL: "ctrl-shift-t"],
    "Open context menu" => OpenContextMenu @ LIST [LIST: "shift-f10", LIST: "menu"],
    "Rename" => Rename @ LIST [LIST: "f2"],
    "Batch rename" => OpenBatchRename @ LIST [],
    "Undo batch rename" => UndoBatchRename @ WORKSPACE [],
    "Undo last operation" => UndoLast @ LIST [LIST: "ctrl-z"],
    "Manage drives" => Devices @ WORKSPACE [WORKSPACE: "ctrl-shift-m"],
    "Connect to server" => ConnectServer @ WORKSPACE [WORKSPACE: "ctrl-k"],
    "Open Trash" => ShowTrash @ WORKSPACE [WORKSPACE: "ctrl-shift-delete"],
    "Compress to ZIP" => CompressZip @ LIST [LIST: "ctrl-alt-z"],
    "Extract archive to folder" => ExtractArchive @ LIST [LIST: "ctrl-alt-e"],
    "Move to trash" => TrashSelected @ LIST [LIST: "delete"],
    "Copy" => CopySelection @ LIST [LIST: "ctrl-c"],
    "Cut" => CutSelection @ LIST [LIST: "ctrl-x"],
    "Paste" => PasteSelection @ LIST [LIST: "ctrl-v"],
    "Duplicate" => DuplicateSelection @ LIST [LIST: "ctrl-d"],
    "Copy path" => CopyPath @ LIST [LIST: "ctrl-shift-c"],
    "Toggle split view" => ToggleSplit @ WORKSPACE [WORKSPACE: "ctrl-\\"],
    "Split panel to the right" => SplitRight @ WORKSPACE [WORKSPACE: "ctrl-alt-right"],
    "Split panel below" => SplitBelow @ WORKSPACE [WORKSPACE: "ctrl-alt-down"],
    "Enlarge panel" => GrowPanel @ WORKSPACE [WORKSPACE: "ctrl-alt-="],
    "Shrink panel" => ShrinkPanel @ WORKSPACE [WORKSPACE: "ctrl-alt--"],
    "Focus other panel" => FocusOtherPanel @ LIST [LIST: "tab"],
    "Toggle inspector" => ToggleInspector @ WORKSPACE [WORKSPACE: "ctrl-i", LIST: "space"],
    "Show inspector" => ShowInspector @ WORKSPACE [],
    "Edit permissions" => ChangePermissions @ LIST [LIST: "ctrl-alt-p"],
    "Toggle owner execute permission" => ToggleExecutable @ LIST [LIST: "ctrl-alt-x"],
    "SHA-256 checksum" => Checksum @ LIST [LIST: "ctrl-alt-h"],
    "Toggle bookmark for current folder" => ToggleBookmark @ WORKSPACE [WORKSPACE: "ctrl-b"],
    "Details view" => ViewDetails @ PANEL [PANEL: "ctrl-1"],
    "Grid view" => ViewGrid @ PANEL [PANEL: "ctrl-2"],
    "Larger grid tiles" => ZoomIn @ PANEL [PANEL: "ctrl-="],
    "Smaller grid tiles" => ZoomOut @ PANEL [PANEL: "ctrl--"],
    "Reset grid tile size" => ZoomReset @ PANEL [PANEL: "ctrl-0"],
    "Reset column widths" => ResetColumnWidths @ WORKSPACE [],
    "New window" => NewWindow @ WORKSPACE [WORKSPACE: "ctrl-n"],
    "Quit File Explorer" => QuitExplorer @ WORKSPACE [WORKSPACE: "ctrl-shift-q"],
    "Move tab to new window" => DetachTab @ WORKSPACE [WORKSPACE: "ctrl-alt-w"],
    "Move tab to next panel" => SendTab @ WORKSPACE [WORKSPACE: "ctrl-alt-t"],
    "Move tab left" => TabLeft @ PANEL [PANEL: "ctrl-shift-pageup"],
    "Move tab right" => TabRight @ PANEL [PANEL: "ctrl-shift-pagedown"],
    "New tab" => NewTab @ WORKSPACE [WORKSPACE: "ctrl-t"],
    "Close tab" => CloseTab @ WORKSPACE [WORKSPACE: "ctrl-w"],
    "Lock or unlock tab" => ToggleTabLock @ PANEL [PANEL: "ctrl-shift-l"],
    "Duplicate tab" => DuplicateTab @ PANEL [PANEL: "ctrl-shift-d"],
    "Close other tabs" => CloseOtherTabs @ PANEL [],
    "Next tab" => NextTab @ WORKSPACE [WORKSPACE: "ctrl-tab"],
    "Previous tab" => PreviousTab @ WORKSPACE [WORKSPACE: "ctrl-shift-tab"],
    "Focus address bar" => FocusAddress @ WORKSPACE [WORKSPACE: "ctrl-l"],
    "Focus filter" => FocusFilter @ WORKSPACE [WORKSPACE: "ctrl-f"],
    "Focus file list" => FocusList @ WORKSPACE [],
    "Focus file operations" => FocusFileOperations @ WORKSPACE [WORKSPACE: "f6"],
    "Select all" => SelectAll @ LIST [LIST: "ctrl-a"],
    "Clear selection" => ClearSelection @ LIST [LIST: "escape"],
    "Select previous" => SelectPrevious @ LIST [LIST: "up"],
    "Select next" => SelectNext @ LIST [LIST: "down"],
    "Extend selection up" => ExtendPrevious @ LIST [LIST: "shift-up"],
    "Extend selection down" => ExtendNext @ LIST [LIST: "shift-down"],
    "Select left" => SelectLeft @ LIST [LIST: "left"],
    "Select right" => SelectRight @ LIST [LIST: "right"],
    "Extend selection left" => ExtendLeft @ LIST [LIST: "shift-left"],
    "Extend selection right" => ExtendRight @ LIST [LIST: "shift-right"],
    "Page up" => SelectPageUp @ LIST [LIST: "pageup"],
    "Page down" => SelectPageDown @ LIST [LIST: "pagedown"],
    "Select first" => SelectFirst @ LIST [LIST: "home"],
    "Select last" => SelectLast @ LIST [LIST: "end"],
    "Extend selection to first" => ExtendFirst @ LIST [LIST: "shift-home"],
    "Extend selection to last" => ExtendLast @ LIST [LIST: "shift-end"],
}

struct BaseKeys {
    bindings: Vec<KeyBinding>,
    fixed: Vec<KeyBinding>,
}

#[derive(Default)]
struct EffectiveKeys {
    custom: BTreeMap<&'static str, String>,
    hints: BTreeMap<&'static str, Vec<Keystroke>>,
}

impl Global for EffectiveKeys {}

impl Global for BaseKeys {}

pub(crate) fn remember_base(cx: &mut App) {
    let keys = cx.key_bindings().borrow().bindings().cloned().collect();
    cx.set_global(BaseKeys {
        bindings: keys,
        fixed: fixed_bindings(),
    });
}

pub(crate) fn rebind(cx: &mut App) {
    let Some(base) = cx
        .try_global::<BaseKeys>()
        .map(|base| base.bindings.clone())
    else {
        return;
    };
    cx.clear_key_bindings();
    cx.bind_keys(base);
    bind_keys(cx);
}

pub fn bind_keys(cx: &mut App) {
    let custom = crate::preferences::current(cx).map(|p| &p.shortcuts);
    let mut bindings = Vec::new();
    let overrides = custom
        .map(|keys| active_overrides(keys, cx))
        .unwrap_or_default();
    let mut effective = EffectiveKeys::default();
    for spec in COMMANDS {
        let start = bindings.len();
        if let Some(keys) = custom
            && let Some(key) = keys.get(spec.id)
            && overrides.contains_key(spec.id)
            && let Some(binding) = binding(spec, key, cx)
        {
            bindings.push(binding);
            effective.custom.insert(spec.id, key.clone());
        } else {
            bindings.extend(spec.keys.iter().filter_map(|(context, key)| {
                match load_binding(spec, context, key, cx) {
                    Ok(binding) => Some(binding),
                    Err(error) => {
                        eprintln!("Cannot bind {} to {key} in {context}. {error}", spec.id);
                        None
                    }
                }
            }));
        }
        let hints = bindings[start..]
            .iter()
            .filter_map(|binding| {
                let [stroke] = binding.keystrokes() else {
                    return None;
                };
                Some(stroke.inner().clone())
            })
            .collect();
        effective.hints.insert(spec.id, hints);
    }
    if let Some(base) = cx.try_global::<BaseKeys>() {
        bindings.extend(base.fixed.iter().cloned());
    } else {
        bindings.extend(fixed_bindings());
    }
    cx.set_global(effective);
    cx.bind_keys(bindings);
    bind_context_menu_keys(cx);
}

fn load_binding(
    spec: &CommandSpec,
    context: &str,
    key: &str,
    cx: &App,
) -> Result<KeyBinding, String> {
    let context = if context == WORKSPACE {
        "Workspace && !ContextMenu"
    } else {
        context
    };
    let context = KeyBindingContextPredicate::parse(context).map_err(|error| error.to_string())?;
    KeyBinding::load(key, (spec.action)(), Some(context.into()), false, None, cx)
        .map_err(|error| error.to_string())
}

fn binding(spec: &CommandSpec, key: &str, cx: &App) -> Option<KeyBinding> {
    load_binding(spec, spec.custom_scope, key, cx).ok()
}

fn custom_key(spec: &CommandSpec, key: &str, cx: &App) -> Result<Keystroke, String> {
    let Some(parsed) = binding(spec, key, cx) else {
        return Err("Invalid shortcut".into());
    };
    let [press] = parsed.keystrokes() else {
        return Err("Enter a single keystroke".into());
    };
    let keystroke = press.inner();
    if keystroke.is_modifier_key()
        || (!keystroke.modifiers.modified() && keystroke.key.chars().count() == 1)
    {
        return Err("Add a modifier like Ctrl or Alt".into());
    }
    // Search, conflicts and dialogs nest under Workspace. Their fixed
    // bindings must stay reachable when the focused child changes.
    if spec.custom_scope == WORKSPACE
        && cx.try_global::<BaseKeys>().is_some_and(|base| {
            base.fixed.iter().any(
                |binding| matches!(binding.keystrokes(), [fixed] if fixed.inner() == keystroke),
            )
        })
    {
        return Err("Already assigned in a search, dialog or file operation".into());
    }
    Ok(keystroke.clone())
}

// Each invalid override puts its defaults back into use. Repeat until
// falling back no longer displaces another shortcut.
fn active_overrides(
    keys: &BTreeMap<String, String>,
    cx: &App,
) -> BTreeMap<&'static str, Keystroke> {
    let mut active = COMMANDS
        .iter()
        .filter_map(|spec| Some((spec.id, custom_key(spec, keys.get(spec.id)?, cx).ok()?)))
        .collect::<BTreeMap<_, _>>();
    loop {
        let conflicts = active
            .iter()
            .filter_map(|(&id, key)| {
                COMMANDS
                    .iter()
                    .any(|other| {
                        if other.id == id {
                            return false;
                        }
                        if let Some(assigned) = active.get(other.id) {
                            return assigned == key;
                        }
                        other.keys.iter().any(|(_, default)| {
                            Keystroke::parse_with_os(default, cx.platform_info().os)
                                .as_ref()
                                .is_ok_and(|value| value == key)
                        })
                    })
                    .then_some(id)
            })
            .collect::<Vec<_>>();
        if conflicts.is_empty() {
            return active;
        }
        for id in conflicts {
            active.remove(id);
        }
    }
}

pub(crate) fn valid_shortcut(
    spec: &CommandSpec,
    key: &str,
    keys: &BTreeMap<String, String>,
    cx: &App,
) -> Result<(), String> {
    let stroke = custom_key(spec, key, cx)?;
    let mut proposed = keys.clone();
    proposed.insert(spec.id.into(), key.into());
    if !active_overrides(&proposed, cx).contains_key(spec.id) {
        let occupied = COMMANDS.iter().find(|other| {
            other.id != spec.id
                && (keys.get(other.id).is_some_and(|assigned| {
                    custom_key(other, assigned, cx).is_ok_and(|s| s == stroke)
                }) || other.keys.iter().any(|(_, default)| {
                    Keystroke::parse_with_os(default, cx.platform_info().os)
                        .is_ok_and(|s| s == stroke)
                }))
        });
        return Err(occupied.map_or_else(
            || "Shortcut unavailable".into(),
            |other| format!("Already assigned to {}", other.name),
        ));
    }
    Ok(())
}

pub(crate) fn shortcut<'a>(spec: &CommandSpec, cx: &'a App) -> Option<&'a str> {
    cx.try_global::<EffectiveKeys>()?
        .custom
        .get(spec.id)
        .map(String::as_str)
}

pub(crate) fn hints<'a>(spec: &CommandSpec, cx: &'a App) -> &'a [Keystroke] {
    cx.try_global::<EffectiveKeys>()
        .and_then(|keys| keys.hints.get(spec.id))
        .map_or(&[], Vec::as_slice)
}

/// Key context of the recursive search overlay.
pub const SEARCH: &str = "Search";

actions!(
    search,
    [ToggleSearchIgnored, ToggleSearchHidden, RefreshSearchIndex]
);

/// Use one set of bindings for registration and conflict checks.
fn fixed_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("alt-r", RefreshSearchIndex, Some(SEARCH)),
        KeyBinding::new("alt-i", ToggleSearchIgnored, Some(SEARCH)),
        KeyBinding::new("alt-h", ToggleSearchHidden, Some(SEARCH)),
        KeyBinding::new("escape", FocusList, Some(FILE_OPS)),
        KeyBinding::new("alt-k", KeepBoth, Some(CONFLICT)),
        KeyBinding::new("alt-s", SkipConflict, Some(CONFLICT)),
        KeyBinding::new("alt-m", MergeFolders, Some(CONFLICT)),
        KeyBinding::new("alt-r", ReplaceFile, Some(CONFLICT)),
        KeyBinding::new("alt-a", ApplyRemaining, Some(CONFLICT)),
        KeyBinding::new("up", ChoiceUp, Some(SHEET)),
        KeyBinding::new("down", ChoiceDown, Some(SHEET)),
        KeyBinding::new("enter", ChoiceApply, Some(SHEET)),
        KeyBinding::new("escape", ChoiceCancel, Some(SHEET)),
        KeyBinding::new("up", TrashUp, Some(TRASH)),
        KeyBinding::new("down", TrashDown, Some(TRASH)),
        KeyBinding::new("enter", RestoreTrash, Some(TRASH)),
        KeyBinding::new("ctrl-e", EmptyTrash, Some(TRASH)),
        KeyBinding::new("ctrl-enter", ConfirmEmpty, Some(TRASH)),
        KeyBinding::new("escape", CloseTrash, Some(TRASH)),
        KeyBinding::new("tab", BatchNextField, Some(BATCH_RENAME)),
        KeyBinding::new("shift-tab", BatchPreviousField, Some(BATCH_RENAME)),
        KeyBinding::new("escape", BatchCancel, Some(BATCH_RENAME)),
        KeyBinding::new("enter", BatchApply, Some(BATCH_RENAME)),
        KeyBinding::new("up", BatchPreviewUp, Some(BATCH_RENAME_PREVIEW)),
        KeyBinding::new("down", BatchPreviewDown, Some(BATCH_RENAME_PREVIEW)),
    ]
}

pub(crate) const FILE_OPS: &str = "FileOperations";
pub(crate) const CONFLICT: &str = "FileConflict";
actions!(
    file_conflict,
    [
        KeepBoth,
        SkipConflict,
        MergeFolders,
        ReplaceFile,
        ApplyRemaining
    ]
);

pub const SHEET: &str = "ExplorerChoice";
actions!(sheet, [ChoiceUp, ChoiceDown, ChoiceApply, ChoiceCancel]);

pub const TRASH: &str = "TrashBrowser";
actions!(
    trash,
    [
        TrashUp,
        TrashDown,
        RestoreTrash,
        EmptyTrash,
        ConfirmEmpty,
        CloseTrash
    ]
);

pub const CONTEXT_MENU: &str = "ContextMenu";
pub const PIN_MENU_ACTION_KEY: &str = "alt-p";

actions!(context_menu, [ToggleMenuPin]);

fn bind_context_menu_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        PIN_MENU_ACTION_KEY,
        ToggleMenuPin,
        Some(CONTEXT_MENU),
    )]);
}

/// Key context of the batch rename dialog.
pub const BATCH_RENAME: &str = "BatchRenameDialog";
/// Key context of the focusable preview inside the batch rename dialog.
pub const BATCH_RENAME_PREVIEW: &str = "BatchRenamePreview";

actions!(
    batch_rename,
    [
        BatchNextField,
        BatchPreviousField,
        BatchCancel,
        BatchApply,
        BatchPreviewUp,
        BatchPreviewDown
    ]
);

pub(crate) const PICKER: &str = "ExplorerFilePicker";
actions!(
    picker,
    [
        PickNext,
        PickPrevious,
        PickExtendNext,
        PickExtendPrevious,
        PickUp,
        PickHidden,
        PickAccept,
        PickEnter,
        PickCancel,
        PickAddress,
        PickList,
        PickName,
        PickFilter,
        PickWritable,
        PickAll,
        PickChoice,
        PickNextChoice,
        PickNewFolder,
        PickRefresh,
        PickSearch
    ]
);
pub(crate) fn bind_picker(cx: &mut App) {
    let list = Some("ExplorerFilePicker && !Input");
    let any = Some(PICKER);
    cx.bind_keys([
        KeyBinding::new("down", PickNext, list),
        KeyBinding::new("up", PickPrevious, list),
        KeyBinding::new("shift-down", PickExtendNext, list),
        KeyBinding::new("shift-up", PickExtendPrevious, list),
        KeyBinding::new("alt-up", PickUp, any),
        KeyBinding::new("backspace", PickUp, list),
        KeyBinding::new("ctrl-h", PickHidden, any),
        KeyBinding::new("ctrl-enter", PickAccept, any),
        KeyBinding::new("enter", PickEnter, list),
        KeyBinding::new("escape", PickCancel, any),
        KeyBinding::new("ctrl-l", PickAddress, any),
        KeyBinding::new("f6", PickList, any),
        KeyBinding::new("alt-n", PickName, any),
        KeyBinding::new("ctrl-f", PickSearch, any),
        KeyBinding::new("alt-f", PickFilter, any),
        KeyBinding::new("alt-w", PickWritable, any),
        KeyBinding::new("ctrl-a", PickAll, list),
        KeyBinding::new("alt-c", PickChoice, any),
        KeyBinding::new("alt-right", PickNextChoice, any),
        KeyBinding::new("ctrl-shift-n", PickNewFolder, any),
        KeyBinding::new("f5", PickRefresh, any),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui_kit::test]
    fn overlay_bindings_are_reserved_and_palette_hints_follow_the_installed_binding(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            crate::init(cx);
            for spec in COMMANDS {
                for (context, key) in spec.keys {
                    load_binding(spec, context, key, cx)
                        .unwrap_or_else(|error| panic!("{} {context} {key}: {error}", spec.id));
                }
            }
            let command = COMMANDS.iter().find(|c| c.id == "NewTab").unwrap();
            let mut prefs = file_explorer_core::state::Preferences::default();
            for key in ["alt-r", "alt-i", "alt-k", "ctrl-enter", "shift-tab"] {
                assert!(
                    valid_shortcut(command, key, &prefs.shortcuts, cx).is_err(),
                    "{key}"
                );
            }
            prefs.shortcuts.insert(command.id.into(), "alt-r".into());
            crate::preferences::install(prefs, None, cx);
            assert_eq!(shortcut(command, cx), None);
            assert_eq!(hints(command, cx), [Keystroke::parse("ctrl-t").unwrap()]);
            crate::preferences::change(cx, |p| {
                p.shortcuts.insert(command.id.into(), "ctrl-j".into());
            });
            let other = COMMANDS.iter().find(|spec| spec.id == "NewWindow").unwrap();
            let keys = &crate::preferences::current(cx).unwrap().shortcuts;
            assert!(valid_shortcut(other, "ctrl-t", keys, cx).is_ok());
            assert!(valid_shortcut(other, "ctrl-j", keys, cx).is_err());
            assert_eq!(shortcut(command, cx), Some("ctrl-j"));
            assert_eq!(hints(command, cx), [Keystroke::parse("ctrl-j").unwrap()]);
        });
    }
}
