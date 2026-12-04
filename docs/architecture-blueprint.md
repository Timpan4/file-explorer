# Architecture blueprint

This page describes the architecture at commit cdab0a5, and the direction it grows in. For file layout, size limits, and hygiene rules, see the [engineering handbook](handbook/). The decision to use GPUI on Linux is in [ADR 0002](decisions/0002-gpui-linux-first.md).

## Data flow

```text
input -> actions (crates/app/src/actions.rs) -> Workspace -> active Pane
Pane -> cx.background_spawn -> file-explorer-fs (blocking IO)
fs result -> Pane (generation check) -> core (project, Selection, History) -> GPUI views
```

## Crates

| Crate | Owns | Must not |
| --- | --- | --- |
| `crates/core` (`file-explorer-core`) | Pure model: `Entry`, sorting, filtering (`project`), `Selection`, `History`, natural ordering | Do IO or depend on GPUI |
| `crates/fs` (`file-explorer-fs`) | Blocking filesystem IO: two-pass listing, metadata, places, create, rename, trash | Depend on GPUI or hold UI state |
| `crates/app` (`file-explorer`) | GPUI views (`Workspace`, `Pane`, the file list), actions and key bindings, background task orchestration | Sort, filter, or touch the filesystem directly |
| `crates/platform-windows` | Old Windows shell code, kept for the Windows port | Join the workspace before the port |

`crates/platform-windows` is excluded in the root `Cargo.toml`. Its manifest uses `workspace = true` for `chrono`, `base64`, `image`, and `windows`. The root manifest does not define those four dependencies, so the crate cannot resolve as it stands.

## Ownership

`Pane` owns one tab's state:

- `History` (back and forward)
- the listing: the folder path and its entries
- the projected rows: indices into the listing, filtered and sorted
- the filter, sort, and hidden-file setting
- the selection
- the load state and the load generation
- the cancel flag for the current load
- the name to select after the next load
- the scroll and focus handles

`Workspace` owns:

- the tabs and the active tab index
- the address and filter input fields
- the places list for the sidebar
- the last error message, shown in the status bar

The workspace routes actions to the active pane. When the active pane navigates or changes its filter, the workspace copies the folder and filter into its input fields.

## Two-pass listing

Listing a folder runs in two passes on a background task.

1. `list_directory` reads the directory and records each name and kind. On Linux the kind comes from the directory read itself, so regular files are not `stat`-ed. Symlinks are resolved once, so a link to a folder navigates like a folder. The pass checks the cancel flag for each entry.
2. `read_metadata` fills in size and modified time for each entry, in the same order. It also checks the cancel flag for each entry.

The pane applies the first pass as soon as it returns, so names paint before metadata loads. The metadata pass applies later, and sorting by size or modified time re-projects the rows.

Limit: the first pass reads the whole directory before anything applies. It does not stream partial batches.

## Stale results and generations

Each load gets a new generation number and a new cancel flag. The pane keeps the generation of the current load and sets the old load's cancel flag when a new load starts.

- `apply_listing`, `apply_metadata`, and `fail_load` return early unless their generation matches the current one. A result from a superseded load does not change the pane.
- A cancelled pass returns without touching the pane.
- The background task stops at the next entry check once its flag is set.

Same-folder refresh keeps the current rows visible until the new listing arrives. The pane compares the old and new folder. For the same folder, it remaps the selection by entry name (`Selection::remap`). For a different folder, it clears the selection and scrolls to the top. The previous folder's rows stay visible, dimmed, until the first pass of the new folder applies.

## Projection and selection

`core::project(entries, filter, show_hidden, sort)` returns the visible rows as indices into the listing:

- Folders group first in both sort directions.
- The filter is a case-insensitive substring match on the name.
- Sort ties break by natural name order.

`Selection` stores entry indices, a cursor, and an anchor for Shift-range selection. Its operations take the visible rows in display order, because keyboard and range behavior follow what is on screen. `retain_visible` drops selected entries that the filter hides.

Limit: `Pane::reproject` calls `project` on the foreground thread after each listing, filter change, and sort change. The roadmap lists moving this off the foreground thread as open work.

## File operations

- New folder runs `fs::create_folder` on a background task. The pane selects the new name after the refresh.
- Delete runs `fs::trash` on a background task. Before the call, the pane picks the next unselected row as the new cursor, and it selects that name after the refresh.
- Rename has a backend, `fs::rename` and `Pane::rename_entry`, but no UI calls it yet.

Errors reach the user in one of two ways. The pane emits `PaneEvent::Failed` for trash failures, and the workspace stores other failures as its status error. The status bar shows the message until the next navigation.

## Events

`Pane` emits `PaneEvent::Navigated` when its folder changes, and `PaneEvent::Failed` for a failed action. `Workspace` subscribes to every pane. On `Navigated`, it clears the error and syncs the inputs if the pane is active.

## Actions and key bindings

Actions and their key bindings are defined in `crates/app/src/actions.rs`. There are two key contexts:

- `FileList`: list navigation, selection, open, and trash. Bound when a list has focus.
- `Workspace`: navigation, refresh, hidden files, new folder, tabs, and focus. Bound from anywhere in the window.

Handlers live in `crates/app/src/workspace.rs`. `Rename` is bound to F2 in `FileList`, but no handler exists yet.

## Rendering

- `crates/app/src/file_list.rs` draws the column header and the rows.
- The rows use `uniform_list` with a fixed row height. Each row's id comes from its entry name.
- Colors come from the theme (`cx.theme()`).
- The status bar shows the visible and total item counts, the selected count, a hidden-files marker, and the load state.

## Windows port

`crates/platform-windows` holds code from the earlier Windows app. It stays out of the workspace until the port. Platform code goes behind the same crate boundaries. Windows-specific behavior should not leak into `core` or into the views. [ADR 0002](decisions/0002-gpui-linux-first.md) sets this rule.

## Extension points

- Panels: a second pane beside the first.
- Preview adapters.
- A search index.
- Batch rename and saved layouts.
- Themes beyond the system light and dark.
- Git integration.
- Cloud providers, FTP, and SFTP.
- Plugin boundaries.
- Platform backends.

Each extension must state four things. Does it run on the hot path? How is it cancelled? What does it cache? What data crosses from `crates/fs` into the app?
