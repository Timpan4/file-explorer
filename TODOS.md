# TODOs

Near-term work. [ROADMAP.md](ROADMAP.md) has the phases, the active milestones, and what is already done.

## Immediate

- [ ] Move user-triggered sort, filter, and hidden-toggle projection off the foreground thread (`Pane::reproject` in `crates/app/src/pane.rs`). Initial loads already project off the foreground thread.
- [ ] Clear the selection on an empty-space click. Escape clears it today.

## Queued copy, cut, and paste

Design: [ADR 0003](docs/decisions/0003-queued-file-operations.md).

- [ ] Core: typed requests, conflict choices, Keep Both naming, and per-item outcomes in `crates/core`.
- [ ] Fs: private staging, `NOREPLACE` publish, verification, sync, Trash retirement, and cancel and progress in `crates/fs`.
- [ ] App: workspace-owned queue, in-app clipboard, conflict prompt, close guard, and pane refresh in `crates/app`.
- [ ] Native clipboard formats: `text/uri-list` and the GNOME copy and cut format, when the clipboard adapter supports them.
- [ ] Add `rustix` with the `fs` feature. Verify the latest stable version on crates.io first.

## Desktop actions

Design: [ADR 0004](docs/decisions/0004-desktop-process-launch.md).

- [ ] Open With: list and launch handlers through GIO app info. Add the `gio` crate and the GLib system packages to the list in `AGENTS.md`.
- [ ] Open in Terminal: run `xdg-terminal-exec --dir=<path>` with one argument, plus the code-defined fallback list.
- [ ] Add both actions to the context menu.

## Search and preview

- [ ] Preview inspector (ROADMAP Phase 4). A preview cache on disk needs an ADR.
- [ ] Recursive search with flattened results (ROADMAP Phase 3). A drive-wide index needs an ADR before it is stored on disk.

## Navigation

- [ ] Fuzzy filter for the file list. The palette and GoTo already rank with fuzzy matching.

## Maintenance

- [ ] Benchmark harness for the budgets in the roadmap.
- [ ] When the Windows port starts, replace the Windows `TODO` in `crates/fs/src/ops.rs`. Add the Windows no-overwrite publish from ADR 0003.
