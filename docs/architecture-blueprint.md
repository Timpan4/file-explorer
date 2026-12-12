# Architecture blueprint

The Linux application uses Rust and GPUI Kit. See the [engineering handbook](handbook/) for project conventions and [ADR 0002](decisions/0002-gpui-linux-first.md) for the UI decision.

## Ownership

| Component | Responsibility |
| --- | --- |
| `crates/core` | Pure entries, projection, selection, history, file operations and panel layouts. No IO or GPUI. |
| `crates/fs` | Blocking filesystem, archive, preview, transfer, index and store operations. No GPUI or window state. |
| `crates/app` | GPUI views and actions, async scheduling, portal windows, D-Bus, clipboard and volume integrations. |
| `crates/drag-icon` | The Wayland drag label shared with the pinned GPUI patch. See [ADR 0012](decisions/0012-wayland-drag-icon.md). |
| `crates/platform-windows` | Earlier shell code excluded from the workspace pending the Windows port. |

A Pane holds one tab's history, listing, projected row indices, selection, filter, sort, cancellation flags, load generations, focus and scroll state. A Panel owns the tab strip, address and filter fields, view mode and action errors. Workspace routes commands to the active panel, manages the split layout, sidebar and inspector and renders overlays.

The application owns the ordered window collection, clipboard, operation queue and state writers. The normal executable uses one session-bus name. Later requests reuse that process. FileManager1, the XDG FileChooser backend and the GIO volume helper run separately. See [COSMIC setup](cosmic.md) and [the session policy](decisions/0014-window-sessions.md).

## Listing and projection

1. A load cancels earlier work and captures the path, generation and view. A restored tab resolves its path on first use. Unavailable volumes keep their original path. Known mount reads run on a bounded number of separate threads so a stuck kernel call cannot exhaust the GPUI executor.
2. The background listing reads names and kinds, resolving symlinks. Regular files need no stat on this pass. A new directory may publish one provisional prefix of 256 entries. The pane still reports loading. Archive browsing waits for a complete validated index.
3. Full enumeration replaces the rows in one step. The visible order can change as new names arrive. The pane remaps selection by raw name and applies pending reveals and edits. Refreshes skip the prefix and preserve the previous rows. A cached recursive size carries across only after the directory's identity is checked.
4. The metadata pass fills size, modified time and identity. Missing metadata stays blank and a warning identifies the failed path. Size or date ordering can trigger a fresh projection. Thumbnails, Git and optional recursive size work do not gate the initial list.

Core projects entries into display indices on a worker. Folders come first. The filter accepts a case-insensitive substring or fuzzy subsequence. Natural name order breaks ties. Keyboard ranges use projected positions. View and load generations reject superseded results, including delayed filter changes and reveals. See [the listing decision](decisions/0013-provisional-rows-and-recovery.md) and [measurements](performance.md).

A failed navigation never makes another directory's rows actionable under the new path. A failed refresh retains the last complete rows for reference, disables actions and offers F5. Drive removal invalidates current work. A matching reconnect reloads previously active tabs. A saved UUID guards against a different drive at the same path.

## Interaction and operations

Key definitions live in `crates/app/src/actions.rs`. FileList handles navigation, selection and file commands. Workspace handles window and layout commands. Menus and dialogs have their own focus and key contexts. Details and grid views both use virtualized uniform lists and theme tokens.

Inline rename and create operations run in background tasks. F2 on multiple entries opens batch rename. On completion, refresh all loaded panes viewing the folder, including those opened during the operation. File transfers run on a dedicated thread because conflict decisions can suspend a job. The queue guards window closure, presents progress and errors, and coordinates undo. Delete sends items to Trash. Archive members are read-only and can be exported through a separate staging operation.

The [decisions index](decisions/README.md) records the boundaries for process launch, destructive actions, persistence and integrations. Keep future platform-specific behavior out of core and views.
