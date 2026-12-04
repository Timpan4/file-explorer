# ADR 0005: Persistent bookmarks and session

## Status

Accepted. Stores two kinds of state on disk for the first time. Builds on [ADR 0001](0001-rust-owned-filesystem-boundary.md), which keeps filesystem work in Rust, and [ADR 0003](0003-queued-file-operations.md), whose no-overwrite rename guards the corrupt-file move-aside.

## Context

The explorer keeps its panels, tabs, and sidebar only in memory. Each launch starts at the home folder, and any pinned place the user adds is lost on exit.

AGENTS.md requires an ADR before persistent storage of metadata, history, or indexes. This ADR covers two stores:

- **Bookmarks** are folders the user pins to the sidebar. They are user-owned configuration.
- **Session** is the layout the user left: open panels, the split layout, each tab's folder, sidebar collapsed state, view mode and density, and inspector open state. It is ephemeral app state, and the user does not edit it.

Neither store holds file contents, directory listings, sizes, dates, icons, previews, or search indexes. Back and forward history is not stored.

## Decision

### Locations

- Bookmarks: `$XDG_CONFIG_HOME/file-explorer/bookmarks.json`, falling back to `~/.config/file-explorer/bookmarks.json`.
- Session: `$XDG_STATE_HOME/file-explorer/session.json`, falling back to `~/.local/state/file-explorer/session.json`.
- An XDG variable that is unset, empty, or relative is ignored. The XDG Base Directory spec requires this, and `crates/fs/src/places.rs` already applies it to `XDG_CONFIG_HOME`.
- Stores receive their directories as arguments: `Locations::new(config_dir, state_dir)`. Only `Locations::from_environment()` reads XDG variables, and only `crates/app/src/main.rs` calls it.
- The app installs `Locations` as a GPUI global, the same pattern as `DesktopLauncher` in [ADR 0004](0004-desktop-process-launch.md). With no global installed, nothing loads or saves. The headless screenshot example and tests pass temporary directories or install nothing. They never read the live `~/.config` or `~/.local/state`. Tests that do reach the environment path point `XDG_CONFIG_HOME` and `XDG_STATE_HOME` at temporary directories in a subprocess, as the trash test already does.

### Schema

- Both files are JSON objects with `schema_version: 1`. A reader accepts only versions it knows. A newer or missing version counts as unreadable.
- Bookmarks are an ordered array of `{ "path": <path> }`. Order is the sidebar order.
- Session holds the panels in order, each with its tabs, the active tab, and the split layout. It also holds sidebar collapsed state, view mode, density, and inspector open state. The implementing change maps these to the app's existing enums.
- Each path is stored as `{ "bytes": "<lowercase hex of the raw OS bytes>", "display": "<lossy UTF-8>" }`. Restore reads only `bytes`, so a name that is not valid UTF-8 round-trips exactly. `display` exists for people reading the file. Hex needs no extra crate.
- An entry with malformed `bytes` is dropped and reported as a warning. The rest of the file loads.
- The raw-bytes encoding uses Unix `OsStr` APIs. The Windows port needs its own encoding under its own ADR.

### Atomic writes

1. Serialize the snapshot to JSON.
2. Create a sibling temporary file in the same directory. Its name starts with a dot and is unique to the process. Create it with `create_new` and mode `0600`.
3. Write all bytes and `sync_all` the file.
4. `fs::rename` the temporary file onto the final name.
5. Sync the parent directory, so the rename survives a power loss.

Each store has one writer. It writes only the newest pending snapshot, so a slow earlier write cannot replace a newer one on disk. Writes run on `cx.background_spawn`. The UI thread only builds the snapshot, which is cheap because it copies the pure model.

Session saves are debounced on navigation, tab, and split changes. The implementing change sets the delay and cites its source, either a measurement or an existing project timing constant. This ADR does not fix a number. Bookmark pin, unpin, and reorder save at once.

### Corrupt and unreadable files

- A file that cannot be read, parsed, or version-checked loads as defaults: no bookmarks, and a session of one panel at the home folder.
- The workspace shows a non-fatal status message that names the file path and the problem. Startup does not fail.
- Loading never overwrites the bad file. The first user change that would save moves it aside first, with the no-replace rename from ADR 0003, to `<name>.corrupt-<unix-seconds>`. If that name already exists, the save fails with an error that names the path, and the bad file stays as it is.

### Restore

- On restore, each tab folder that is missing or not a directory opens at its nearest existing ancestor directory. If no ancestor exists, it opens at the home directory.
- Only the active tab lists at startup. Inactive tabs list on first activation, so a large saved session does not slow startup.
- A folder passed on the command line navigates the focused tab after restore. Other tabs and panels keep their restored folders. The new folder is saved like any other navigation.
- Selection is not restored. No row is selected on load, as AGENTS.md requires.

### Bookmarks and missing folders

- A bookmark whose folder is missing stays in the file and shows as unavailable. Activating it reports the action and the path.
- Bookmarks are never pruned automatically. An unplugged drive does not erase pins.
- Adding a folder that is already bookmarked is a no-op.

### Crate boundaries

- `core`: pure models `Bookmark`, `SessionSnapshot`, `PanelSnapshot`, and `TabSnapshot`, with `PathBuf` fields. No serde, no IO, no GPUI. `core` stays dependency-free.
- `fs`: XDG resolution, `Locations`, the versioned JSON codec, the atomic writer, the corrupt-file move-aside, and restore fallback to ancestors, which reads metadata. The codec uses serde DTO structs separate from the core models, so the file format can change without changing the model. `fs` adds `serde` and `serde_json`. Verify both on crates.io when adding them, as AGENTS.md requires.
- `app`: builds snapshots from `Workspace` and `Pane`, schedules debounced session saves and immediate bookmark saves, shows the warning status, applies the command-line folder, and installs `Locations` in `main.rs`. Views do not touch the filesystem.

## Consequences

- Two JSON files appear under the user's XDG directories. Deleting either one resets only its own state. The app must start cleanly without either file.
- Paths are absolute and stored in the clear. The files hold no file contents or listings.
- Navigation history resets on each launch.
- Bookmarks and session survive only on Unix. The Windows port defines its own encoding.
- The no-global default means a new entry point that forgets to install `Locations` runs without persistence and does not fail. Startup tests should assert that the installed state is present.
- Corrupt files are preserved, not deleted, which can leave `.corrupt-<unix-seconds>` files behind. The user can remove them.

## Amendment

Session schema version 1 also accepts three optional fields:

- `column_widths` stores the workspace-wide Modified, Type, and Size widths in logical pixels. Restore clamps each width to its supported range.
- `folder_sizes` stores whether Details shows folder sizes.
- `pinned_menu_actions` stores context-menu action IDs in pin order. Restore drops unknown IDs.

Missing fields use the application defaults. Older binaries ignore these fields when reading the session. Changes to all three preferences use the existing debounced session writer.
