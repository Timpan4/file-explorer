# Roadmap

## Goal

Build a keyboard-first, Linux-first file explorer in the spirit of File Pilot. The app runs on GPUI through GPUI Kit. COSMIC on Wayland comes first. Windows follows later behind the same crate boundaries ([ADR 0002](docs/decisions/0002-gpui-linux-first.md)).

## Reading context

- [Product vision](docs/product-vision.md): identity, navigation model, and safety posture.
- [Architecture blueprint](docs/architecture-blueprint.md): crate boundaries and state ownership.
- [Design brief](DESIGN.md): visual and interaction authority.
- [Development workflow](docs/development-workflow.md): checks and CI.

## Active milestones

- **Inspector and preview.** Phase 4. Not started. A preview cache on disk needs an ADR ([ADR triggers](docs/decisions/README.md)).
- **Queued copy, cut, and paste.** Safety track. Not started. [ADR 0003](docs/decisions/0003-queued-file-operations.md) is accepted.
- **Recursive search.** Phase 3. Not started. Flattened results come first. A drive-wide index needs its own ADR.
- **Context menu and desktop actions.** The context menu exists. Open With and Open in Terminal are not started. [ADR 0004](docs/decisions/0004-desktop-process-launch.md) is accepted.

## Feature order

Features land in this order:

1. Core: a fast virtualized list, tabs, panels, keyboard navigation, rename, trash, and new folder.
2. Navigation: GoTo with recents and path completion, a command palette, and fuzzy filtering.
3. Search: a drive-wide index with flattened results.
4. Extras: a preview inspector, batch rename, saved layouts, and themes.

`[x]` means the item is done and was verified in code at commit 7b333a2. `[ ]` means it is not done. An item with partial work says what exists.

## Performance budgets

These are targets. No benchmark harness measures them yet (Phase 0).

- Cold start to interactive shell: under 900 ms on a modern desktop.
- Warm folder switch: first visible rows in under 100 ms.
- Large folder navigation: incremental rows immediately, no UI freeze.
- Sort on cached 10k-item directory: under 120 ms.
- Details-view scrolling: stable 60 fps in virtualized lists.
- Cancellation: stale navigation jobs never overwrite current view state.

## Non-negotiables

- No `stat` calls on the first listing pass.
- No large lists without virtualization.
- No heavy metadata on first paint.
- No filesystem IO on the foreground thread.
- No sorting or filtering of real directories on the foreground thread. Initial loads comply. Sort, filter, and hidden-toggle changes do not yet; see the UX track.
- No long-running work inline with navigation.
- No filesystem, sort, or filter logic in `crates/app` views. Views call `crates/core` and `crates/fs`.
- `crates/core` stays free of IO and GPUI.

## Phase 0: foundations

Goal: set the crate boundaries and the tooling that later phases rely on.

- [x] Split the explorer into `crates/core` (pure model), `crates/fs` (blocking IO), and `crates/app` (GPUI).
- [x] Replace the Tauri and Svelte app with the GPUI app on Linux ([ADR 0002](docs/decisions/0002-gpui-linux-first.md)).
- [x] Unit tests for the core model (projection, selection, history, natural order) and for fs (listing, metadata, rename, folder creation, places).
- [x] CI on Ubuntu for format, clippy, and tests. Portable crate tests on Windows.
- [x] Docs index, engineering handbook, and ADR directory.
- [ ] Benchmark harness for startup, navigation, search, sort, and file operations.

## Phase 1: core

Goal: a fast single-window explorer for daily browsing and basic file work.

- [x] Virtualized list with `uniform_list`. Row ids come from entry names.
- [x] Two-pass listing: names and kinds first, with no `stat` on Linux regular files; then sizes and dates.
- [x] Loads can be cancelled. Results from a superseded load are dropped by generation.
- [x] Tabs: open, close, cycle, and open the current folder in a new tab.
- [x] Panels: split view shows two panels side by side. Ctrl+\ toggles it, and an accent marks the panel the keyboard drives.
- [x] Keyboard navigation: arrows, Shift to extend, Page Up and Down, Home and End, Ctrl+A, Escape, Enter, and Backspace.
- [x] Mouse selection: click, Ctrl+click, Shift+click, and double-click to open.
- [x] Rename: inline editor opened with F2, also right after creating a folder.
- [x] Move to trash (Delete). It runs without a confirmation step.
- [x] New folder (Ctrl+Shift+N), numbered when the name is taken.
- [x] Sort by name, modified, type, and size from the column headers.
- [x] Hidden-file toggle (Ctrl+H).
- [x] Places sidebar: Home, the XDG folders that exist, the root, and mounts. Devices show free space bars.
- [x] Back, forward, up, and refresh. Selection follows entry names across refresh.
- [x] Live folder watching. Changes in the open folder refresh the rows. The watcher starts off the UI thread.

## Phase 2: navigation

Goal: reach any folder from the keyboard in a few keystrokes.

- [x] GoTo with recent folders. Recents are session-scoped, most recent first, and listed when the bar is empty.
- [x] Path completion in GoTo. Child folders are ranked for the partial name, and accepting one adds a trailing separator.
- [x] Command palette (Ctrl+Shift+P). It lists every command with its keys and filters them fuzzily.
- [ ] Fuzzy filter for the file list. The palette and GoTo rank with fuzzy matching. The file-list filter is still a case-insensitive substring match.

## Phase 3: search

Goal: find files across the drive from one input.

- [ ] Recursive search with flattened results. Active milestone.
- [ ] Drive-wide index. An ADR is required before the index is stored on disk ([ADR triggers](docs/decisions/README.md)).

## Phase 4: extras

- [ ] Preview inspector.
- [ ] Batch rename.
- [ ] Saved layouts.
- [ ] Themes. The app follows the system light or dark appearance at launch and while it runs. Custom themes are not built.

## Cross-cutting tracks

Safety and file operations:

- [x] File operations run in `crates/fs` on background tasks.
- [ ] Queued copy, cut, and paste with progress, cancellation, and conflict handling. [ADR 0003](docs/decisions/0003-queued-file-operations.md) is accepted. Not started.
- [ ] Confirmation or undo for delete. Trash is the only safety net today.
- [ ] Open With and Open in Terminal. [ADR 0004](docs/decisions/0004-desktop-process-launch.md) is accepted. Not started.
- [ ] ADR before exposing plugin execution or any shell execution beyond the launches in ADR 0004.

UX and fidelity:

- [x] Keyboard first. Arrow keys work with no focused row.
- [x] No row is selected on load.
- [x] Same-folder refresh keeps rows visible and swaps them in one step.
- [x] The theme follows the system light or dark appearance at launch and while the app runs.
- [ ] Sort and filter off the foreground thread for user changes. Initial loads already project off the foreground thread. Sort, filter, and hidden-toggle changes still run `Pane::reproject` on the foreground thread.
- [ ] Clear the selection on an empty-space click. Escape clears it today.
- [ ] Show symlinks by icon or state, not only by the Type column text.
- [x] Context menu for files and folders. Open With and Open in Terminal are not yet in it.
- [ ] Drag and drop affordances.

Maintainer discipline:

- [ ] Pre-commit or validation hook for size and secrets checks.
- [ ] Keep ROADMAP and TODOS updated as milestones land.

## Later

These items have no phase yet. Items that touch the trigger list in [ADR triggers](docs/decisions/README.md) need an ADR first.

- [ ] Session restore across restarts: tabs and folders.
- [ ] Archive browsing, extraction, and creation.
- [ ] File properties and hashes.
- [ ] Tags.
- [ ] Keyboard remapping.
- [ ] Git status and branch actions.
- [ ] Cloud drive providers. Needs an ADR.
- [ ] FTP and SFTP. Needs an ADR.
- [ ] Plugin or extension boundaries and safety rules. Needs an ADR.

## Windows port

Goal: a Windows backend behind the same crate boundaries, once the Linux build is solid.

- [ ] Move Windows-only logic into a platform crate that joins the workspace. `crates/platform-windows` still holds the old Windows shell code and is excluded from the workspace.
- [ ] Replace the Windows `TODO` in `crates/fs/src/ops.rs` with file-ID comparison for case-only rename.
- [ ] Define platform backend contracts for listing, places, trash, and opening with the default application.
- [ ] Add a Windows no-overwrite publish for queued operations ([ADR 0003](docs/decisions/0003-queued-file-operations.md)).
- [ ] Add other platform backends, such as macOS, after the Windows port meets the budgets.
