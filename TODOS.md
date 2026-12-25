# TODOs

Near-term work. [ROADMAP.md](ROADMAP.md) has the phases, the open milestones, and what is already done.

## Immediate

- [x] Run file-list projections on workers for every folder size, including reveal and picker views.
- [x] Empty-space deselection and rubber-band selection.
- [x] Split workspace rendering, window routing, sidebar, settings, sheets and desktop actions into separate modules.
- [x] Split `crates/fs/src/state_store.rs` into `crates/fs/src/state_store/`.
- [ ] Continue splitting long modules along ownership boundaries as they change. See [file size and split triggers](docs/handbook/file-size-and-split.md).

## Queued copy, cut, and paste

Design: [ADR 0003](docs/decisions/0003-queued-file-operations.md). Core, fs, app, and the conflict UI are in place.

- [x] Core: typed requests, conflict choices, and per-item outcomes in `crates/core/src/file_ops.rs`.
- [x] Fs: private staging, `NOREPLACE` publish, file sync, Trash retirement, cancel, and progress in `crates/fs/src/transfer/`.
- [x] App: application-wide queue, in-app clipboard, conflict prompt, close guard, and pane refresh in `crates/app`.
- [x] Add `rustix` with the `fs` feature for `renameat_with`.
- [x] Native clipboard formats ([ADR 0006](docs/decisions/0006-native-file-clipboard.md)): `x-special/gnome-copied-files`, `text/uri-list`, the KDE cut marker, and plain-text paths, through an in-process Wayland data-control client.
- [ ] Native clipboard on GNOME Mutter and X11, which lack data-control. Copy and paste stay in-app there.

## Daily-driver follow-ups

- [ ] Hand-test pasting between this app and COSMIC Files, Nautilus, and Dolphin. The isolated clipboard test exchanges GNOME and KDE formats with a separate Wayland client.
- [x] Open archive members, extract ZIP and TAR archives, and create ZIPs.
- [ ] Search inside an archive.
- [ ] Batch rename undo covers only the last batch and lasts until exit ([ADR 0007](docs/decisions/0007-batch-rename.md)).
- [ ] Unchecked checkboxes are faint on the dark theme (the GPUI Kit default).
- [x] Restore missing archive folders at the deepest surviving inner directory.
- [x] Assert that an archive cache hit skips reader dispatch.
- [x] Prove zero transfer dispatches for refused native clipboard imports and internal archive drags.
- [x] Exercise the GNU sparse TAR extension limit with an actual archive.
- [x] Handle Right Arrow in the same keyboard sequence as a scroll to Open With.
- [x] Refresh panes opened during batch rename or undo, even with live refresh off.
- [x] Confirm Wayland offers after a compositor round trip. Release pending requests on shutdown.
- [ ] Folder sizes don't update when a file deep inside a subfolder changes, because the live watcher is not recursive. F5 recomputes them.
- [x] Reject archive member transfers and stale drop targets.
- [ ] Batch rename treats names byte for byte, so on a case-insensitive (casefold) folder a case-only rename previews as valid and then fails without replacing anything. Detect name equivalence and use a temporary hop.
- [x] Match directory identity before carrying a recursive size through refresh.
- [x] Refuse ambiguous file and folder records in either order. Links remain leaves.
- [ ] The non-Unix folder-size walk follows a replaced link and counts hard links twice. Fix it before the Windows port enables folder sizes.
- [x] Preserve archive parser and IO errors as error sources.
- [x] Keep workspace shortcuts out of context menu search.
- [x] Limit column resizing against the panel width during a drag.
- [x] Settle filter projection before selecting screenshot example rows.

## Desktop actions

Design: [ADR 0004](docs/decisions/0004-desktop-process-launch.md). Both actions are in the context menu.

- [x] Open With: list and launch handlers through GIO app info (`crates/app/src/desktop_actions.rs`). The `gio` crate is a dependency of `crates/app`, and AGENTS.md lists the GLib system packages.
- [x] Open in Terminal: run `xdg-terminal-exec --dir=<path>`, with the code-defined fallback list.
- [x] Add both actions to the context menu.

## Packaging

- [x] Per-user COSMIC launcher, icon, FileManager1 and XDG FileChooser integration. See [COSMIC setup](docs/cosmic.md).
- [x] Build, check and upgrade a local [Arch and CachyOS package](docs/release.md).

## Persistence

Design: [ADR 0005](docs/decisions/0005-persistent-bookmarks-and-session.md). Bookmarks and session state are stored as versioned JSON in the XDG config and state directories.

- [x] Bookmarks and session snapshots, written atomically, with restore and fallback to the nearest existing folder.
- [x] Remember custom shortcuts, folder views, nested panel trees and named layouts.
- [x] The stores take their directories as arguments (`Locations::new`), so tests pass temporary directories.

## Search and preview

- [x] Preview inspector (ROADMAP Phase 4). Text and image previews and properties.
- [x] Recursive folder search with flattened results and Reveal (ROADMAP Phase 3). Covered by `crates/app/tests/app/search.rs`.
- [x] Cross-root SQLite search and explicit refresh ([ADR 0011](docs/decisions/0011-index-preview-and-preferences.md)).
- [x] PDF, audio, video and office previews, bounded thumbnail cache and SHA-256.

## Navigation

- [x] Fuzzy filter for the file list. It matches by substring or fuzzy subsequence, and the palette and GoTo rank with fuzzy matching too.

## UX

- [x] Details and grid views, with background thumbnails and density zoom (ROADMAP Phase 1).
- [x] File drag and drop in both directions. Move tabs across panels and windows.
- [x] Restore multiple windows and tab scroll positions. Preserve offline drive targets for retry.

## Maintenance

- [x] Measure first visible rows, full enumeration, metadata, sorting, filtering, search, copy and frame cadence. See [performance](docs/performance.md).
- [ ] Add file-ID comparison for case-only rename on Windows in `crates/fs/src/ops.rs`. The Windows `TODO` that once marked it is gone from that file. Add the Windows no-overwrite publish from ADR 0003 when the Windows port starts.
