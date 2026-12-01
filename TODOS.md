# TODOs

Near-term work. [ROADMAP.md](ROADMAP.md) has the phases, the open milestones, and what is already done.

## Immediate

- [ ] Move user-triggered sort, filter, and hidden-toggle projection off the foreground thread (`Pane::reproject` in `crates/app/src/pane/mod.rs`). Initial loads already project off the foreground thread.
- [ ] Clear the selection on an empty-space click. Escape clears it today.
- [ ] Split `crates/app/src/panel.rs` (992 lines). It is past the 800-line hard cap in [file size and split triggers](docs/handbook/file-size-and-split.md), so split it before adding behavior.
- [ ] Plan splits for the other files past the 500-line soft cap: `crates/app/src/search.rs` (769), `crates/fs/src/transfer/mod.rs` (745), `crates/app/src/inspector/mod.rs` (746), `crates/app/src/workspace.rs` (691), `crates/fs/src/icons.rs` (680), `crates/fs/src/inspector.rs` (644), `crates/app/src/file_ops/mod.rs` (604), and `crates/app/src/goto.rs` (555).

## Queued copy, cut, and paste

Design: [ADR 0003](docs/decisions/0003-queued-file-operations.md). Core, fs, app, and the conflict UI are in place.

- [x] Core: typed requests, conflict choices, and per-item outcomes in `crates/core/src/file_ops.rs`.
- [x] Fs: private staging, `NOREPLACE` publish, file sync, Trash retirement, cancel, and progress in `crates/fs/src/transfer/`.
- [x] App: workspace-owned queue, in-app clipboard, conflict prompt, close guard, and pane refresh in `crates/app`.
- [x] Add `rustix` with the `fs` feature for `renameat_with`.
- [ ] Native clipboard formats: `text/uri-list` and the GNOME copy and cut format, when the clipboard adapter supports them.

## Desktop actions

Design: [ADR 0004](docs/decisions/0004-desktop-process-launch.md). Both actions are in the context menu.

- [x] Open With: list and launch handlers through GIO app info (`crates/app/src/desktop_actions.rs`). The `gio` crate is a dependency of `crates/app`, and AGENTS.md lists the GLib system packages.
- [x] Open in Terminal: run `xdg-terminal-exec --dir=<path>`, with the code-defined fallback list.
- [x] Add both actions to the context menu.

## Search and preview

- [x] Preview inspector (ROADMAP Phase 4). Text and image previews and properties.
- [x] Recursive folder search with flattened results (ROADMAP Phase 3). Covered by `crates/app/tests/search.rs`.
- [ ] Drive-wide index (ROADMAP Phase 3). An ADR is needed before it is stored on disk.

## Navigation

- [ ] Fuzzy filter for the file list. The palette and GoTo already rank with fuzzy matching.

## UX

- [ ] Grid or thumbnail view and a density slider (ROADMAP UX and fidelity). Not started.

## Maintenance

- [ ] Benchmark harness for the budgets in the roadmap.
- [ ] When the Windows port starts, replace the Windows `TODO` in `crates/fs/src/ops.rs`. Add the Windows no-overwrite publish from ADR 0003.
