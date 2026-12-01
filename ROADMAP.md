# Roadmap

## Goal

Build a keyboard-first, Linux-first file explorer in the spirit of File Pilot. The app runs on GPUI through GPUI Kit. COSMIC on Wayland comes first. Windows follows later behind the same crate boundaries ([ADR 0002](docs/decisions/0002-gpui-linux-first.md)).

## Reading context

- [Product vision](docs/product-vision.md): identity, navigation model, and safety posture.
- [Architecture blueprint](docs/architecture-blueprint.md): crate boundaries and state ownership.
- [Design brief](DESIGN.md): visual and interaction authority.
- [Development workflow](docs/development-workflow.md): checks and CI.

## Feature order

Features land in this order:

1. Core: a fast virtualized list, tabs, panels, keyboard navigation, rename, trash, and new folder.
2. Navigation: GoTo with recents and path completion, a command palette, and fuzzy filtering.
3. Search: a drive-wide index with flattened results.
4. Extras: a preview inspector, batch rename, saved layouts, and themes.

`[x]` means the item is done at commit cdab0a5, verified in code. `[ ]` means it is not done. An item with partial work says what exists.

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
- No sorting or filtering of real directories on the foreground thread. The current code breaks this rule; see the UX track.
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
- [ ] Panels: a second pane beside the first. `Workspace` renders one active pane today.
- [x] Keyboard navigation: arrows, Shift to extend, Page Up and Down, Home and End, Ctrl+A, Escape, Enter, and Backspace.
- [x] Mouse selection: click, Ctrl+click, Shift+click, and double-click to open.
- [ ] Rename. `fs::rename` and `Pane::rename_entry` exist. F2 is bound to `Rename`, but no handler calls them and there is no inline editor.
- [x] Move to trash (Delete). It runs without a confirmation step.
- [x] New folder (Ctrl+Shift+N), numbered when the name is taken.
- [x] Sort by name, modified, type, and size from the column headers.
- [x] Hidden-file toggle (Ctrl+H).
- [x] Places sidebar: Home, the XDG folders that exist, the root, and mounts.
- [x] Back, forward, up, and refresh. Selection follows entry names across refresh.

## Phase 2: navigation

Goal: reach any folder from the keyboard in a few keystrokes.

- [ ] GoTo with recent folders. The address bar takes a typed path (with `~`) and nothing more.
- [ ] Path completion in GoTo.
- [ ] Command palette.
- [ ] Fuzzy filter. The current filter is a case-insensitive substring match.

## Phase 3: search

Goal: find files across the drive from one input.

- [ ] Drive-wide index. An ADR is required before the index is stored on disk ([ADR triggers](docs/decisions/README.md)).
- [ ] Flattened search results.

## Phase 4: extras

- [ ] Preview inspector.
- [ ] Batch rename.
- [ ] Saved layouts.
- [ ] Themes. The app follows the system light or dark appearance at launch. Live switching and custom themes are not built.

## Cross-cutting tracks

Safety and file operations:

- [x] File operations run in `crates/fs` on background tasks.
- [ ] Queued copy and move with progress, cancellation, and conflict handling.
- [ ] Confirmation or undo for delete. Trash is the only safety net today.
- [ ] ADR before exposing shell execution or plugin execution beyond opening files with the system default application.

UX and fidelity:

- [x] Keyboard first. Arrow keys work with no focused row.
- [x] No row is selected on load.
- [x] Same-folder refresh keeps rows visible and swaps them in one step.
- [x] The theme follows the system appearance at launch.
- [ ] Live theme switching while the app runs. `Theme::sync_system_appearance` runs once in `crates/app/src/main.rs`, and no observer re-syncs it.
- [ ] Sort and filter off the foreground thread. `Pane::reproject` runs `core::project` on the foreground thread.
- [ ] Clear the selection on an empty-space click.
- [ ] Show symlinks by icon or state, not only by the Type column text.
- [ ] Context menu for files and folders.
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
- [ ] Add other platform backends, such as macOS, after the Windows port meets the budgets.
