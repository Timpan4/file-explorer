# Code organization

This page says where code belongs. The target architecture is in [architecture-blueprint.md](../architecture-blueprint.md).

## `crates/core`

The pure model: `Entry` and `EntryKind`, sorting and filtering (`project`), `Selection`, `History`, and natural ordering. No IO and no GPUI.

- `entry.rs`: entries, kinds, and metadata
- `projection.rs`: sort specs and `project`
- `selection.rs`: cursor, anchor, ranges, and remapping across refresh
- `history.rs`: back and forward
- `natural.rs`: natural name ordering
- `lib.rs`: the public surface

## `crates/fs`

Blocking filesystem IO, called from background tasks. It depends on `file-explorer-core` for `Entry`. No GPUI and no UI state.

- `listing.rs`: the two listing passes
- `ops.rs`: create folder, rename, and trash
- `places.rs`: sidebar places, XDG user folders, and mounts
- `lib.rs`: the public surface, `FsError`, and the cancel flag type

## `crates/app`

The GPUI app: views, actions, key bindings, and background task orchestration.

- `main.rs` and `desktop_bus.rs` start Explorer and route desktop requests.
- `lib.rs`: the library surface. `init` registers GPUI Kit and the key bindings.
- `workspace.rs` and `workspace/` own the window, split layout, sidebar and session.
- `panel/` owns a panel's tabs, toolbar, status bar and action routing.
- `pane/` owns one tab's state and its background loads.
- `portal/` implements the XDG FileChooser backend and picker views.
- `file_list.rs`: the column header and the virtualized rows.
- `actions.rs`: action types and key bindings.
- `format.rs`: size and date text.
- `examples/screenshot.rs`: offscreen rendering for visual review.
- `examples/bench_workspace.rs` measures rendered navigation and Wayland presentation timing.

Sorting, filtering, and selection rules go in `crates/core`, not in view code. Views call them.

## `crates/drag-icon`

The Linux app and pinned GPUI backend share a Wayland drag label and its lifetime through this crate. See [ADR 0012](../decisions/0012-wayland-drag-icon.md).

## `crates/platform-windows`

Old Windows shell code, kept for the Windows port. It is excluded from the workspace in the root `Cargo.toml`. Add it to the workspace only when the port starts. Platform code stays behind platform crates or `#[cfg]` gates.

## New top-level directories

Adding a new top-level source directory under `crates/` requires a one-line entry here before the directory becomes a pattern.

## Cross-cutting rules

- `core` stays free of IO and GPUI.
- `fs` stays free of GPUI and UI state.
- Views never run filesystem calls on the foreground thread. They use `cx.background_spawn`.
- Platform-specific code stays behind platform crates or `#[cfg]` gates.
- Key bindings live in `crates/app/src/actions.rs`.
- Changes to crate boundaries, destructive file behavior, process execution, or persistent storage require an ADR.
