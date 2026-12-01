# Product vision

## Identity

File Explorer is a keyboard-first desktop file explorer for Linux. It is written in Rust on GPUI through GPUI Kit. The target is a fast, panel-and-tab explorer in the spirit of [File Pilot](https://filepilot.tech). COSMIC on Wayland comes first.

The product personality is quiet speed. Navigation stays responsive because filesystem work runs off the UI thread and heavy metadata loads after the names appear.

## Positioning

The app should feel calm, compact, and quick. Every action is reachable from the keyboard. Visual chrome stays quiet, and the window follows the system light or dark appearance.

## Core jobs

1. Browse local folders quickly, including large ones.
2. Do everyday file work (new folder, rename, trash, and later copy and move) with clear feedback and no silent data loss.
3. Keep power navigation efficient with tabs, panels, keyboard selection, GoTo, a command palette, and search.

## Feature order

Features land in this order: core, navigation, search, then extras. The [roadmap](../ROADMAP.md) lists each item and what is done.

## Navigation model

```text
Window -> Tab -> Pane -> Folder listing -> Selection and cursor
```

Each tab owns one pane. A pane owns its history, listing, filter, sort, selection, and load state. The workspace owns the tabs, the address bar, the filter field, and the sidebar, and it routes actions to the active pane.

Same-folder refresh keeps the current rows visible and swaps in the new listing in one step. Selection follows entry names across the refresh.

Keyboard behavior:

- Every action is reachable from the keyboard.
- Arrow keys work with no focused row.
- Ctrl+A selects the visible items.
- Escape clears the selection.
- No row is selected when a folder loads.

## Safety

The app manipulates real user files.

- Filesystem work runs in Rust, in `crates/fs`. The views send intent and show results.
- Delete moves the selection to the trash. No confirmation step exists yet. Adding one is open work.
- The rename code never overwrites an existing entry. Rename is not wired to the UI yet.
- A new folder never reuses an existing name. It gets a number instead.
- Failed actions show a message in the status bar. A folder that cannot load names the folder.
- Opening a file uses the system default application. The app's own code starts no other process.

## Performance

The hot path is directory navigation.

- Read names and kinds first. Load sizes and dates in a second pass.
- Keep the list virtualized.
- Cancel superseded loads, and drop their results.
- Keep icons, thumbnails, Git state, hashes, previews, and cloud or network metadata off first paint.

Two targets are not built yet: streaming rows as they arrive, and caching snapshots of directories. Today the first pass reads the whole directory before any row appears.

Budgets live in the [roadmap](../ROADMAP.md#performance-budgets).

## Visual direction

The default window is compact:

- tab bar and toolbar at the top
- a places sidebar on the left
- a virtualized details list in the center
- a status bar at the bottom with the filter field

The file list is the center of gravity. Filenames are the strongest text. Size, date, type, and other metadata are quieter. Selection, hover, and focus stay clear without being loud. The [design brief](../DESIGN.md) has the rules.

## Theme

The default theme follows the system light or dark appearance. Both modes must feel designed rather than inverted. Avoid decorative chrome, blur, oversized shadows, loud gradients, and card-heavy layouts.

## Near-term direction

- Rename, wired to F2 and an inline editor.
- Panels: a second pane beside the first.
- GoTo with recent folders and path completion, and a command palette.
- Fuzzy filtering.
- Queued copy and move with progress, cancellation, and conflict handling.

## Long-term direction

- Search across the drive, with flattened results.
- A preview inspector and lazy preview adapters.
- Batch rename and saved layouts.
- Archive browsing and creation.
- File properties and hashes.
- Git state and actions.
- Cloud providers, FTP, and SFTP.
- A Windows backend behind the same crate boundaries.

Every extension follows the same rules. It must protect navigation speed, keep file operations in Rust, and make its integration boundary explicit.
