# ADR 0003: Queued file operations

## Status

Accepted. Applies the Rust-owned file operation rule from [ADR 0001](0001-rust-owned-filesystem-boundary.md) to copy, cut, and paste. Builds on [ADR 0002](0002-gpui-linux-first.md).

## Context

Today the app runs rename, new folder, and trash as single calls in `crates/fs/src/ops.rs`. Copy, cut, and paste need progress, cancellation, and conflict handling, and they can move or overwrite user data. Three hazards shape the design:

- `rename(2)` replaces an existing target on Linux, so a check-then-rename races with another process.
- A move across filesystems is a copy followed by a delete. A cancel or crash in between can lose data.
- A copy cancelled midway leaves a partial file under the real name.

This ADR is required because it changes destructive file operation behavior.

## Decision

### Conflicts and naming

- Paste prompts once per conflicting name with two choices: Skip and Keep Both. The prompt offers apply-to-remaining for the rest of the job.
- Duplicate, which copies into the same folder, starts with Keep Both and does not prompt.
- Keep Both picks the first free sibling name. The index goes before the final extension: `report.tar.gz` becomes `report.tar (2).gz`. A name with no extension gets the index at the end. The published name is claimed with the no-replace publish below, so a race cannot take it.
- v1 never overwrites a file and never merges directories. A directory conflict is Skip or Keep Both.
- Copying or moving a directory into itself or one of its descendants is rejected. The check compares device and inode identity for the destination's ancestors against the source, not path strings, so symlinks and bind mounts cannot bypass it.
- A cut into the folder it already occupies is a no-op. It reports that nothing changed.

### Commit points

- **Same-filesystem move.** Use `rustix::fs::renameat_with(..., RenameFlags::NOREPLACE)`. The kernel checks and creates the name in one step, so a conflict returns `EEXIST` and no check-then-rename race exists. If the filesystem rejects the flag, the item fails with an error naming the action and path. The app does not fall back to a separate existence check. Before each rename attempt, including after a conflict prompt, the source name must still resolve to the device and inode selected at the start. If it does not, the item fails and nothing moves. This narrows the window for a replaced source but cannot close it, because no rename call compares the entry it moves.
- **Copy.** Stage the copy in a private, dot-prefixed staging directory on the destination filesystem, with mode `0700`. Staging on the destination filesystem keeps the final publish a same-filesystem rename.
  - Regular files are copied with progress and cancellation checks between chunks. Mode bits and modification times are preserved. Extended attributes and ACLs are not copied in v1.
  - Directories are recreated. Hard links are copied as separate files in v1.
  - Symlinks are recreated as links with the same target. They are not followed.
  - Special files (FIFOs, sockets, device nodes) are rejected. The item fails with an error naming the path.
- **Publish.** A top-level item is published into its final name with `NOREPLACE` only after its staged copy succeeds. Nothing under a real name is partial.
- **Cleanup.** A failed or cancelled item removes only its own staging directory. Completed items stay. Other staging directories are never touched.

### Cross-filesystem moves and Trash

- **Cross-filesystem move (`EXDEV`).** Stage the copy on the destination filesystem, then verify it against the source walk (entry types, file sizes, and symlink targets). Sync the staged files and directories, publish the top-level item, and revalidate the source. If the source identity has not changed, retire the source through XDG Trash.
- **Copied, source retained.** If retirement fails, the source changed after staging, or the job was cancelled before retirement, the item reports `Copied, source retained` with both the source and destination paths. The source is never deleted in those cases.
- **Explicit Trash (Delete).** Each item moves to the Freedesktop Trash on its own (`files/` plus a `info/*.trashinfo` record), so one failure does not stop the rest. A failed item is reported with its path. There is no permanent-delete fallback.

### Clipboard

- An in-app clipboard holds the source paths and the mode (copy or cut). It lives on `Workspace`, so Copy in one panel and Paste in another work. A completed cut clears the in-app clipboard, so a second paste cannot move the same paths again.
- When the Wayland or X11 clipboard adapter supports them, Copy and Cut also write `text/uri-list` and the GNOME format (`x-special/gnome-copied-files`, with a `copy` or `cut` first line). Paste reads the in-app clipboard first. If it is empty, Paste reads the native formats, when the adapter supports reading them.

### Crate boundaries

- `core`: typed requests (copy, move, trash, and the destination folder), conflict choices (Skip, Keep Both, and apply-to-remaining), Keep Both name generation, and per-item outcomes (done, skipped, failed with action and path, cancelled, and copied with source retained). No IO and no GPUI.
- `fs`: staging, the `NOREPLACE` publish, verification, sync, Trash retirement, cancel flags, and progress events. Blocking calls run on `cx.background_spawn`.
- `app`: the workspace-owned job queue, job snapshots for the UI, the in-app clipboard, a close guard that warns or cancels while a job runs, and pane refresh for folders a job touched. Views do not touch the filesystem.

## Consequences

- Paste can stop and wait for a conflict choice, so the queue needs a visible prompt state.
- Staging needs free space on the destination filesystem for the item in progress. Published items take no extra space because publish is a rename.
- Cross-filesystem moves are slower than renames and keep the source until the copy is verified and retired.
- `RENAME_NOREPLACE` is Linux-specific. The Windows port needs its own publish primitive with the same no-overwrite guarantee. That port gets its own ADR.
- The implementing change adds `rustix` with the `fs` feature. Verify the latest stable version on crates.io when adding it.
- Permanent delete stays unavailable. Failed trash operations stay visible instead of falling back to `unlink`.
