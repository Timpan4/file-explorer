# TODOs

Near-term work. [ROADMAP.md](ROADMAP.md) has the phases, the open milestones, and what is already done. Line counts below are from commit 1b601bd.

## Immediate

- [ ] Move sort, filter, hidden-toggle, and reveal projection off the foreground thread for folders of every size. Sort, filter, and hidden-toggle already project in the background for folders of 500 or more entries (`REPROJECT_THRESHOLD` in `crates/app/src/pane/load.rs`). Smaller folders still project on the foreground thread. `Pane::reveal` (`crates/app/src/pane/reveal.rs`) calls the synchronous `reproject()` at any size.
- [ ] Clear the selection on an empty-space click. Escape clears it today.
- [ ] Split `crates/app/src/workspace.rs` (1752 lines). It is past the 800-line hard cap in [file size and split triggers](docs/handbook/file-size-and-split.md), so split it before adding behavior.
- [x] Split `crates/fs/src/state_store.rs` into `crates/fs/src/state_store/`.
- [ ] Plan splits for the other files past the 500-line soft cap: `crates/app/src/search.rs` (769), `crates/fs/src/transfer/mod.rs` (745), `crates/app/src/inspector/mod.rs` (715), `crates/fs/src/icons.rs` (680), `crates/fs/src/inspector.rs` (644), `crates/app/src/file_ops/mod.rs` (610), `crates/app/src/goto.rs` (555), `crates/app/src/file_list.rs` (539), `crates/core/src/file_type.rs` (518), and `crates/app/src/pane/load.rs` (515).

## Queued copy, cut, and paste

Design: [ADR 0003](docs/decisions/0003-queued-file-operations.md). Core, fs, app, and the conflict UI are in place.

- [x] Core: typed requests, conflict choices, and per-item outcomes in `crates/core/src/file_ops.rs`.
- [x] Fs: private staging, `NOREPLACE` publish, file sync, Trash retirement, cancel, and progress in `crates/fs/src/transfer/`.
- [x] App: workspace-owned queue, in-app clipboard, conflict prompt, close guard, and pane refresh in `crates/app`.
- [x] Add `rustix` with the `fs` feature for `renameat_with`.
- [x] Native clipboard formats ([ADR 0006](docs/decisions/0006-native-file-clipboard.md)): `x-special/gnome-copied-files`, `text/uri-list`, the KDE cut marker, and plain-text paths, through an in-process Wayland data-control client.
- [ ] Native clipboard on GNOME Mutter and X11, which lack data-control. Copy and paste stay in-app there.

## Daily-driver follow-ups

- [ ] Hand-test pasting between this app and COSMIC Files, Nautilus, and Dolphin. The formats were checked live against the COSMIC compositor with a probe client, not with those apps.
- [ ] Archives: open member files, extract, create, and search inside an archive. Browsing is read-only today.
- [ ] Batch rename undo covers only the last batch and lasts until exit ([ADR 0007](docs/decisions/0007-batch-rename.md)).
- [ ] Unchecked checkboxes are faint on the dark theme (the GPUI Kit default).
- [ ] A tab restored inside an archive whose inner folder no longer exists opens on a load error. Fall back to the deepest folder that still exists inside the archive (`crates/app/src/persistence.rs`).
- [ ] Archive indexes cap the entry count but not the decoded bytes read while indexing compressed TARs. Add a decoded-byte budget.
- [ ] Archive tests do not assert that a cache hit skips the reader. Add a reader dispatch counter.
- [ ] In the context menu, Right Arrow pressed in the same frame as the Down that scrolled Open With into view sees the old layout and moves the search caret instead of opening the submenu.

## Desktop actions

Design: [ADR 0004](docs/decisions/0004-desktop-process-launch.md). Both actions are in the context menu.

- [x] Open With: list and launch handlers through GIO app info (`crates/app/src/desktop_actions.rs`). The `gio` crate is a dependency of `crates/app`, and AGENTS.md lists the GLib system packages.
- [x] Open in Terminal: run `xdg-terminal-exec --dir=<path>`, with the code-defined fallback list.
- [x] Add both actions to the context menu.

## Packaging

- [x] Linux desktop entry at `packaging/linux/file-explorer.desktop`. Install steps are in the README.
- [ ] Choose a distribution format and the release flow ([release readiness](docs/release.md)).

## Persistence

Design: [ADR 0005](docs/decisions/0005-persistent-bookmarks-and-session.md). Bookmarks and session state are stored as versioned JSON in the XDG config and state directories.

- [x] Bookmarks and session snapshots, written atomically, with restore and fallback to the nearest existing folder.
- [x] The stores take their directories as arguments (`Locations::new`), so tests pass temporary directories.

## Search and preview

- [x] Preview inspector (ROADMAP Phase 4). Text and image previews and properties.
- [x] Recursive folder search with flattened results and Reveal (ROADMAP Phase 3). Covered by `crates/app/tests/search.rs`.
- [ ] Drive-wide index (ROADMAP Phase 3). An ADR is needed before it is stored on disk.

## Navigation

- [x] Fuzzy filter for the file list. It matches by substring or fuzzy subsequence, and the palette and GoTo rank with fuzzy matching too.

## UX

- [x] Details and grid views, with background thumbnails and density zoom (ROADMAP Phase 1).
- [x] Drag and drop between panels and from other applications.
- [ ] Clear the selection on an empty-space click (also listed under Immediate).

## Maintenance

- [ ] Benchmark harness for the budgets in the roadmap.
- [ ] Add file-ID comparison for case-only rename on Windows in `crates/fs/src/ops.rs`. The Windows `TODO` that once marked it is gone from that file. Add the Windows no-overwrite publish from ADR 0003 when the Windows port starts.
