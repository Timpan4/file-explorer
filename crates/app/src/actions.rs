use gpui_kit::{App, KeyBinding, actions};

/// Key context of a focused file list.
pub const FILE_LIST: &str = "FileList";
/// Key context of the whole window; bindings here work from any focused element.
pub const WORKSPACE: &str = "Workspace";
/// Key context of one panel (tabs, toolbar, list, bottom bar).
pub const PANEL: &str = "Panel";

actions!(
    file_list,
    [
        SelectPrevious,
        SelectNext,
        ExtendPrevious,
        ExtendNext,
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
        TrashSelected,
        CopyPath,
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
        NewFolder,
        NewTab,
        CloseTab,
        NextTab,
        PreviousTab,
        FocusAddress,
        FocusFilter,
        ToggleSplit,
        FocusOtherPanel,
    ]
);

pub fn bind_keys(cx: &mut App) {
    // A text input inside the list (inline rename) propagates keys it does not use,
    // such as Enter, Escape, and Backspace at the start; `!Input` checks the whole
    // focus path, so list commands stay off while one is focused.
    let list = Some("FileList && !Input");
    let workspace = Some(WORKSPACE);
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, list),
        KeyBinding::new("down", SelectNext, list),
        KeyBinding::new("shift-up", ExtendPrevious, list),
        KeyBinding::new("shift-down", ExtendNext, list),
        KeyBinding::new("pageup", SelectPageUp, list),
        KeyBinding::new("pagedown", SelectPageDown, list),
        KeyBinding::new("home", SelectFirst, list),
        KeyBinding::new("end", SelectLast, list),
        KeyBinding::new("shift-home", ExtendFirst, list),
        KeyBinding::new("shift-end", ExtendLast, list),
        KeyBinding::new("ctrl-a", SelectAll, list),
        KeyBinding::new("escape", ClearSelection, list),
        KeyBinding::new("enter", OpenSelected, list),
        KeyBinding::new("f2", Rename, list),
        KeyBinding::new("delete", TrashSelected, list),
        KeyBinding::new("ctrl-shift-c", CopyPath, list),
        KeyBinding::new("backspace", GoUp, list),
        KeyBinding::new("tab", FocusOtherPanel, list),
        KeyBinding::new("alt-left", GoBack, workspace),
        KeyBinding::new("alt-right", GoForward, workspace),
        KeyBinding::new("alt-up", GoUp, workspace),
        KeyBinding::new("f5", Refresh, workspace),
        KeyBinding::new("ctrl-r", Refresh, workspace),
        KeyBinding::new("ctrl-h", ToggleHidden, workspace),
        KeyBinding::new("ctrl-shift-n", NewFolder, workspace),
        KeyBinding::new("ctrl-t", NewTab, workspace),
        KeyBinding::new("ctrl-w", CloseTab, workspace),
        KeyBinding::new("ctrl-tab", NextTab, workspace),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, workspace),
        KeyBinding::new("ctrl-l", FocusAddress, workspace),
        KeyBinding::new("ctrl-f", FocusFilter, workspace),
        KeyBinding::new("ctrl-\\", ToggleSplit, workspace),
    ]);
}
