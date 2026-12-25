# Roadmap

## Goal

Build a keyboard-first, Linux-first file explorer in the spirit of File Pilot. The app runs on GPUI through GPUI Kit. COSMIC on Wayland comes first. Windows follows later behind the same crate boundaries ([ADR 0002](docs/decisions/0002-gpui-linux-first.md)).

## Reading context

- [Product vision](docs/product-vision.md): identity, navigation model, and safety posture.
- [Architecture blueprint](docs/architecture-blueprint.md): crate boundaries and state ownership.
- [Design brief](DESIGN.md): visual and interaction authority.
- [Development workflow](docs/development-workflow.md): checks and CI.

## Active milestones

The [COSMIC integration](docs/cosmic.md) includes the desktop service, portal picker, mounted volumes and indexed search. Wave 6 adds [release measurements](docs/performance.md), [window and mount recovery](docs/decisions/0014-window-sessions.md) and [Arch packaging](docs/release.md). See the [backlog review](docs/backlog.md) for older audit tickets.

## Feature order

Features land in this order:

1. Core: a fast virtualized list, tabs, panels, keyboard navigation, rename, trash, and new folder.
2. Navigation: GoTo with recents and path completion, a command palette, and fuzzy filtering.
3. Search: recursive folder search with flattened results, then a drive-wide index.
4. Extras: a preview inspector, batch rename, saved layouts, and themes.

`[x]` marks implemented work in this tree. `[ ]` means it is not done. An item with partial work says what exists.

## Performance budgets

The [release harness](docs/performance.md) measures these targets. Results depend on the machine, filesystem and compositor.

- Cold start to interactive shell: under 900 ms on a modern desktop.
- Warm folder switch: first visible rows in under 100 ms.
- Large folder navigation: incremental rows immediately, no UI freeze.
- Sort on cached 10k-item directory: under 120 ms.
- Details-view scrolling targets at least 120 presented fps on high-refresh displays, with an 8.33 ms frame budget.
- Cancellation: stale navigation jobs never overwrite current view state.

## Non-negotiables

- No `stat` calls on the first listing pass.
- No large lists without virtualization.
- No heavy metadata on first paint.
- No filesystem IO on the foreground thread.
- Keep all real directory sorting and filtering on workers, including reveals and picker views.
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
- [x] Split pane state into modules for loading, projection, rename, creation, reveal, file operations, volume recovery and scrolling.
- [x] Large-folder listing benchmark example.
- [x] Benchmark harness for startup, navigation, search, sort, and file operations.

## Phase 1: core

Goal: a fast single-window explorer for daily browsing and basic file work.

- [x] Virtualized list with `uniform_list`. Row ids come from entry names.
- [x] Entries are identified by their raw `OsString` name, so names that are not valid UTF-8 or look alike still target the right file.
- [x] Two-pass listing: names and kinds first, with no `stat` on Linux regular files; then sizes and dates.
- [x] Loads can be cancelled. Results from a superseded load are dropped by generation.
- [x] Tabs: open, close, cycle, and open the current folder in a new tab. Tabs can also be duplicated, closed in bulk, and closed by middle-click.
- [x] Tab lock (Ctrl+Shift+L). A locked tab survives close and close-other-tabs.
- [x] History dropdown in the toolbar. It lists back and forward entries, and a row jumps to that folder in one step.
- [x] Nested horizontal and vertical panel splits, divider resizing and tab moves between windows.
- [x] Keyboard navigation: arrows, Shift to extend, Page Up and Down, Home and End, Ctrl+A, Escape, Enter, and Backspace.
- [x] Mouse selection: click, Ctrl+click, Shift+click, and double-click to open.
- [x] Rename: inline editor opened with F2, also right after creating a folder.
- [x] Move to trash (Delete). It runs through the file operations queue without a confirmation step.
- [x] New folder (Ctrl+Shift+N), numbered when the name is taken.
- [x] New file (Ctrl+Alt+N).
- [x] Sort by name, modified, type, and size from the column headers. The Type column sorts by its descriptive labels.
- [x] Descriptive file types in the Type column.
- [x] Hidden-file toggle (Ctrl+H).
- [x] Places sidebar: Home, the XDG folders that exist, the root, and mounts. Devices show free space bars.
- [x] Back, forward, up, and refresh. Selection follows entry names across refresh.
- [x] Live folder watching. Changes in the open folder refresh the rows. The watcher starts off the UI thread.
- [x] Details and grid views (Ctrl+1 and Ctrl+2). The grid decodes thumbnails for PNG, JPEG, GIF, and WebP files in the background, and a bounded cache holds them. Ctrl+=, Ctrl+-, and Ctrl+0 change the tile size. Each panel keeps its view mode and grid tile size in the session.

## Phase 2: navigation

Goal: reach any folder from the keyboard in a few keystrokes.

- [x] GoTo with recent folders. Recents are session-scoped, most recent first, and listed when the bar is empty.
- [x] Path completion in GoTo. Child folders are ranked for the partial name, and accepting one adds a trailing separator.
- [x] Command palette (Ctrl+Shift+P). It lists every command with its keys and filters them fuzzily. The palette and the GoTo bar render as elevated overlays.
- [x] Long breadcrumbs keep the current folder visible. A `…` menu lists the hidden parent folders.
- [x] Fuzzy filter for the file list. A name matches by case-insensitive substring or fuzzy subsequence, and the active sort and folders-first order stay in place.

## Phase 3: search

Goal: find files across the drive from one input.

- [x] Recursive folder search (Ctrl+Shift+F). It searches below the active folder and streams results while the walk runs. Ranking reruns as results arrive. Enter reveals the highlighted entry selected in its own folder. The Ignored and Hidden toggles apply. Covered by `crates/app/tests/app/search.rs`.
- [x] Local SQLite indexes over user-chosen roots, cancellable updates and cross-root search ([ADR 0011](docs/decisions/0011-index-preview-and-preferences.md)).

## Phase 4: extras

- [x] Preview inspector. Ctrl+I toggles the dock, and Space toggles it from the file list. The dock shows text and image previews and the properties of the cursor row. Image previews fit the dock by default and zoom in 50% steps from 100% to 200%. Text previews wrap long lines by default, with a toggle. Previews load in the background, and a superseded load never shows. Image files up to 16 MiB and decoded images up to 25 million pixels are previewed. Covered by `crates/app/tests/app/inspector.rs`.
- [x] Batch rename ([ADR 0007](docs/decisions/0007-batch-rename.md)). F2 with two or more rows selected, or the context menu, opens a dialog with a name template, find and replace (literal or regex), a counter, and a case change. The live preview marks invalid and conflicting names, and Apply stays disabled until none remain. Renames publish with `NOREPLACE` in dependency order, roll back on failure, and Ctrl+Z undoes the last batch. Covered by `crates/app/tests/app/batch_rename.rs`.
- [x] Named layouts, persistent folder views, custom shortcuts and tab locks.
- [ ] Themes. The app follows the system light or dark appearance at launch and while it runs. Custom themes are not built.

## Cross-cutting tracks

Safety and file operations:

- [x] File operations run in `crates/fs` on background tasks.
- [x] Queued copy, cut, paste, duplicate, and move to trash ([ADR 0003](docs/decisions/0003-queued-file-operations.md) is accepted). The shared application queue runs the jobs with progress and cancel. Conflict choices include Skip, Keep Both, Replace for regular files and Merge for folders. Each file is published with a no-overwrite rename (`NOREPLACE`) from a private staging directory. A close guard checks the queue before the window closes. Covered by `crates/app/tests/app/file_ops.rs` and the transfer tests in `crates/fs`.
- [x] Native clipboard formats ([ADR 0006](docs/decisions/0006-native-file-clipboard.md)). Copy and Cut offer `x-special/gnome-copied-files`, `text/uri-list`, the KDE cut marker, and plain-text paths through an in-process Wayland data-control client. Paste reads them from other apps. GNOME Mutter and X11 sessions keep in-app copy and paste only.
- [x] Undo Delete, restore from Trash and confirm emptying the displayed Trash records.
- [x] Open With and Open in Terminal ([ADR 0004](docs/decisions/0004-desktop-process-launch.md) is accepted). Open With lists the GIO handlers for a file and launches the one picked. Open in Terminal runs `xdg-terminal-exec --dir=<path>` and falls back to a fixed list of terminals. Both are in the context menu.
- [x] Persistent bookmarks and multi-window sessions with lazy tab restore, scroll positions, drive recovery and opt-out. See [ADR 0014](docs/decisions/0014-window-sessions.md).
- [ ] ADR before exposing plugin execution or any shell execution beyond the launches in ADR 0004.

UX and fidelity:

- [x] Keyboard first. Arrow keys work with no focused row.
- [x] No row is selected on load.
- [x] Same-folder refresh keeps rows visible and swaps them in one step.
- [x] The theme follows the system light or dark appearance at launch and while the app runs.
- [x] Background sorting and filtering for all views and directory sizes.
- [x] Empty-space deselection and rubber-band selection in both views.
- [x] Symlinks carry a link mark after the name, and the Type column reads "Link" or "Folder link".
- [x] Context menu for files and folders, opened with Shift+F10, the Menu key, or a right-click. It includes Open With, Open in Terminal, the clipboard actions, and Properties. Typing filters it, and Alt+P pins an action to the top. Pins persist in the session.
- [x] Folder sizes (Ctrl+Shift+S). Folder rows compute their size in the background, on one device, without following links or counting hard links twice. Results are cancelable and generation-checked, and size sort uses them.
- [x] Resizable Details columns. Drag a column edge to resize it. Widths persist in the session, and narrow windows still drop columns.
- [x] Inactive split panels are dimmed under a translucent overlay.
- [x] The sidebar runs the full window height, and its Recents section collapses.
- [x] Row icons resolve through the freedesktop icon theme chain. A COSMIC session is detected from `XDG_CURRENT_DESKTOP`.
- [x] Drag and drop. Drag rows onto another panel's list, or onto a folder row, to copy them there. Hold Shift when you release to move them instead. Files dragged in from other applications are copied into the folder they land on. Native outbound drags offer file URIs on Wayland.

Maintainer discipline:

- [ ] Pre-commit or validation hook for size and secrets checks.
- [ ] Keep ROADMAP and TODOS updated as milestones land.

## Packaging

- [x] COSMIC launcher and icon, single instance, FileManager1 and XDG FileChooser backend. See [COSMIC setup](docs/cosmic.md).
- [x] Build an [Arch package](docs/release.md) with pacman ownership, upgrades and reversible user migration.

## Later

These items have no phase yet. Items that touch the trigger list in [ADR triggers](docs/decisions/README.md) need an ADR first.

- [x] Read-only archive browsing for zip, tar, tar.gz, tar.xz, and tar.zst. Archives open like folders, and actions that would change them are refused. Saved archive tabs restore inside the archive.
- [x] Archive extraction, ZIP creation and opening read-only member copies.
- [x] SHA-256, permissions, numeric ownership and bounded media and document previews.
- [ ] Tags.
- [x] Keyboard remapping.
- [x] Local Git status indicators.
- [ ] Git branch actions.
- [ ] Cloud drive providers. Needs an ADR.
- [x] SFTP and SMB via GIO and GVfs, with volume monitoring and drive controls.
- [ ] FTP.
- [ ] Plugin or extension boundaries and safety rules. Needs an ADR.

## Windows port

Goal: a Windows backend behind the same crate boundaries, once the Linux build is solid.

- [ ] Move Windows-only logic into a platform crate that joins the workspace. `crates/platform-windows` still holds the old Windows shell code and is excluded from the workspace.
- [ ] Add file-ID comparison for case-only rename on Windows in `crates/fs/src/ops.rs`. The `TODO` that once marked this is gone from that file, so this item tracks the work until the Windows backend lands.
- [ ] Define platform backend contracts for listing, places, trash, and opening with the default application.
- [ ] Add a Windows no-overwrite publish for queued operations ([ADR 0003](docs/decisions/0003-queued-file-operations.md)).
- [ ] Add other platform backends, such as macOS, after the Windows port meets the budgets.
