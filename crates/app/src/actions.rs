use gpui_kit::{Action, App, KeyBinding, actions};

/// Key context of a focused file list.
pub const FILE_LIST: &str = "FileList";
/// Key context of the whole window; bindings here work from any focused element.
pub const WORKSPACE: &str = "Workspace";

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
        FocusList,
        OpenCommandPalette,
        GoToFolder,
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
        }
    };
}

commands! {
    "Command palette" => OpenCommandPalette [WORKSPACE: "ctrl-shift-p"],
    "Go to folder" => GoToFolder [WORKSPACE: "ctrl-p", WORKSPACE: "ctrl-g"],
    "Open" => OpenSelected [FILE_LIST: "enter"],
    "Go back" => GoBack [WORKSPACE: "alt-left"],
    "Go forward" => GoForward [WORKSPACE: "alt-right"],
    "Go up" => GoUp [WORKSPACE: "alt-up", FILE_LIST: "backspace"],
    "Refresh" => Refresh [WORKSPACE: "f5", WORKSPACE: "ctrl-r"],
    "Toggle hidden files" => ToggleHidden [WORKSPACE: "ctrl-h"],
    "New folder" => NewFolder [WORKSPACE: "ctrl-shift-n"],
    "Rename" => Rename [FILE_LIST: "f2"],
    "Move to trash" => TrashSelected [FILE_LIST: "delete"],
    "New tab" => NewTab [WORKSPACE: "ctrl-t"],
    "Close tab" => CloseTab [WORKSPACE: "ctrl-w"],
    "Next tab" => NextTab [WORKSPACE: "ctrl-tab"],
    "Previous tab" => PreviousTab [WORKSPACE: "ctrl-shift-tab"],
    "Focus address bar" => FocusAddress [WORKSPACE: "ctrl-l"],
    "Focus filter" => FocusFilter [WORKSPACE: "ctrl-f"],
    "Focus file list" => FocusList [],
    "Select all" => SelectAll [FILE_LIST: "ctrl-a"],
    "Clear selection" => ClearSelection [FILE_LIST: "escape"],
    "Select previous" => SelectPrevious [FILE_LIST: "up"],
    "Select next" => SelectNext [FILE_LIST: "down"],
    "Extend selection up" => ExtendPrevious [FILE_LIST: "shift-up"],
    "Extend selection down" => ExtendNext [FILE_LIST: "shift-down"],
    "Page up" => SelectPageUp [FILE_LIST: "pageup"],
    "Page down" => SelectPageDown [FILE_LIST: "pagedown"],
    "Select first" => SelectFirst [FILE_LIST: "home"],
    "Select last" => SelectLast [FILE_LIST: "end"],
    "Extend selection to first" => ExtendFirst [FILE_LIST: "shift-home"],
    "Extend selection to last" => ExtendLast [FILE_LIST: "shift-end"],
}
