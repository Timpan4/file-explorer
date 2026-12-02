use gpui_kit::{Action, App, KeyBinding, actions};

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
        GoToFolder,
        OpenSearch,
        ToggleSplit,
        FocusOtherPanel,
        ToggleInspector,
        ShowInspector,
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
    pub name: &'static str,
    /// `(key context, keystroke)` pairs, in display order.
    pub keys: &'static [(&'static str, &'static str)],
    pub action: fn() -> Box<dyn Action>,
}

/// Declares every command once. Generates [`COMMANDS`] for the palette and
/// [`bind_keys`] for the keymap, so a new action is added in one place.
macro_rules! commands {
    ($($name:literal => $action:ident [$($context:ident: $key:literal),* $(,)?]),* $(,)?) => {
        pub const COMMANDS: &[CommandSpec] = &[
            $(CommandSpec {
                name: $name,
                keys: &[$(($context, $key)),*],
                action: || Box::new($action),
            }),*
        ];

        pub fn bind_keys(cx: &mut App) {
            cx.bind_keys([
                $($(KeyBinding::new($key, $action, Some($context)),)*)*
            ]);
            bind_context_menu_keys(cx);
        }
    };
}

commands! {
    "Command palette" => OpenCommandPalette [WORKSPACE: "ctrl-shift-p"],
    "Go to folder" => GoToFolder [WORKSPACE: "ctrl-p", WORKSPACE: "ctrl-g"],
    "Search in folder" => OpenSearch [WORKSPACE: "ctrl-shift-f"],
    "Open" => OpenSelected [LIST: "enter"],
    "Go back" => GoBack [WORKSPACE: "alt-left"],
    "Go forward" => GoForward [WORKSPACE: "alt-right"],
    "Go up" => GoUp [WORKSPACE: "alt-up", LIST: "backspace"],
    "Refresh" => Refresh [WORKSPACE: "f5", WORKSPACE: "ctrl-r"],
    "Toggle hidden files" => ToggleHidden [WORKSPACE: "ctrl-h"],
    "Show folder sizes" => ToggleFolderSizes [WORKSPACE: "ctrl-shift-s"],
    "New file" => NewFile [PANEL: "ctrl-alt-n"],
    "New folder" => NewFolder [WORKSPACE: "ctrl-shift-n"],
    "Open in terminal" => OpenInTerminal [PANEL: "ctrl-shift-t"],
    "Open context menu" => OpenContextMenu [LIST: "shift-f10", LIST: "menu"],
    "Rename" => Rename [LIST: "f2"],
    "Batch rename" => OpenBatchRename [],
    "Undo batch rename" => UndoBatchRename [LIST: "ctrl-z"],
    "Move to trash" => TrashSelected [LIST: "delete"],
    "Copy" => CopySelection [LIST: "ctrl-c"],
    "Cut" => CutSelection [LIST: "ctrl-x"],
    "Paste" => PasteSelection [LIST: "ctrl-v"],
    "Duplicate" => DuplicateSelection [LIST: "ctrl-d"],
    "Copy path" => CopyPath [LIST: "ctrl-shift-c"],
    "Toggle split view" => ToggleSplit [WORKSPACE: "ctrl-\\"],
    "Focus other panel" => FocusOtherPanel [LIST: "tab"],
    "Toggle inspector" => ToggleInspector [WORKSPACE: "ctrl-i", LIST: "space"],
    "Show inspector" => ShowInspector [],
    "Toggle bookmark for current folder" => ToggleBookmark [WORKSPACE: "ctrl-b"],
    "Details view" => ViewDetails [PANEL: "ctrl-1"],
    "Grid view" => ViewGrid [PANEL: "ctrl-2"],
    "Larger grid tiles" => ZoomIn [PANEL: "ctrl-="],
    "Smaller grid tiles" => ZoomOut [PANEL: "ctrl--"],
    "Reset grid tile size" => ZoomReset [PANEL: "ctrl-0"],
    "Reset column widths" => ResetColumnWidths [],
    "New tab" => NewTab [WORKSPACE: "ctrl-t"],
    "Close tab" => CloseTab [WORKSPACE: "ctrl-w"],
    "Lock or unlock tab" => ToggleTabLock [PANEL: "ctrl-shift-l"],
    "Duplicate tab" => DuplicateTab [PANEL: "ctrl-shift-d"],
    "Close other tabs" => CloseOtherTabs [],
    "Next tab" => NextTab [WORKSPACE: "ctrl-tab"],
    "Previous tab" => PreviousTab [WORKSPACE: "ctrl-shift-tab"],
    "Focus address bar" => FocusAddress [WORKSPACE: "ctrl-l"],
    "Focus filter" => FocusFilter [WORKSPACE: "ctrl-f"],
    "Focus file list" => FocusList [],
    "Focus file operations" => FocusFileOperations [WORKSPACE: "f6"],
    "Select all" => SelectAll [LIST: "ctrl-a"],
    "Clear selection" => ClearSelection [LIST: "escape"],
    "Select previous" => SelectPrevious [LIST: "up"],
    "Select next" => SelectNext [LIST: "down"],
    "Extend selection up" => ExtendPrevious [LIST: "shift-up"],
    "Extend selection down" => ExtendNext [LIST: "shift-down"],
    "Select left" => SelectLeft [LIST: "left"],
    "Select right" => SelectRight [LIST: "right"],
    "Extend selection left" => ExtendLeft [LIST: "shift-left"],
    "Extend selection right" => ExtendRight [LIST: "shift-right"],
    "Page up" => SelectPageUp [LIST: "pageup"],
    "Page down" => SelectPageDown [LIST: "pagedown"],
    "Select first" => SelectFirst [LIST: "home"],
    "Select last" => SelectLast [LIST: "end"],
    "Extend selection to first" => ExtendFirst [LIST: "shift-home"],
    "Extend selection to last" => ExtendLast [LIST: "shift-end"],
}

/// Key context of the recursive search overlay.
pub const SEARCH: &str = "Search";

actions!(search, [ToggleSearchIgnored, ToggleSearchHidden]);

/// Search filter toggles. They act only inside the search overlay, so they stay out
/// of [`COMMANDS`] and the palette.
pub fn bind_search_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("alt-i", ToggleSearchIgnored, Some(SEARCH)),
        KeyBinding::new("alt-h", ToggleSearchHidden, Some(SEARCH)),
    ]);
}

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

pub fn bind_batch_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", BatchNextField, Some(BATCH_RENAME)),
        KeyBinding::new("shift-tab", BatchPreviousField, Some(BATCH_RENAME)),
        KeyBinding::new("escape", BatchCancel, Some(BATCH_RENAME)),
        KeyBinding::new("enter", BatchApply, Some(BATCH_RENAME)),
        KeyBinding::new("up", BatchPreviewUp, Some(BATCH_RENAME_PREVIEW)),
        KeyBinding::new("down", BatchPreviewDown, Some(BATCH_RENAME_PREVIEW)),
    ]);
}
