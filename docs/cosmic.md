# File Explorer on COSMIC

## What runs

The normal application uses the session bus to forward subsequent launches to one process. Pass folders, local file URIs or a mixture. A file opens its parent with the entry selected. One writer saves all open windows together. Ctrl+Shift+Q quits and restores that set next time. Closing one window removes it from the saved set while others remain. Closing the last one preserves its layout. The file clipboard, transfer queue, shortcuts and settings are shared.

| Entry point | Effect |
| --- | --- |
| `file-explorer ~/Documents ~/Downloads` | Reuse existing tabs or open both folders |
| `file-explorer --select /path/to/file` | Reveal the entry in its parent |
| `file-explorer --properties /path/to/file` | Reveal the entry and open the inspector |
| `file-explorer --desktop-service` | Serve ShowFolders, ShowItems and ShowItemProperties on FileManager1 |
| `file-explorer --portal` | Serve portal file requests on demand |

Only the opt-in desktop service requests replacement of a replaceable FileManager1 owner. An owner that refuses replacement keeps the name. Desktop icons remain with the COSMIC applet. Keep COSMIC Files installed. Apps that launch a specific binary or use their own dialogs can bypass these integrations.

Media previews need an FFmpeg build with the `fd:` input protocol, Bubblewrap with permission to create user namespaces, and `prlimit`. PDF previews also need the Poppler tools. If a valid file cannot be previewed, check `ffmpeg -protocols` for `fd` under Input. The packaged decoder tests exercise these capabilities. A disk thumbnail cache marked unavailable indicates that the directory probe or a previous tile write failed. Cached reads can still work. A successful tile write clears a previous write failure.

## Installation

Run the desktop switch in a COSMIC session. `XDG_CURRENT_DESKTOP` must be set with COSMIC first so its portal preference takes precedence. Use absolute home and XDG paths without `..` components. Migration refuses user paths that alias the package's own files. Staging and restoring backups do not require a COSMIC session.

### Arch and CachyOS

Follow the [package build and upgrade instructions](release.md). After pacman installs the package, run one of these commands as the desktop user.

```sh
# First-time setup
bash /usr/share/file-explorer/install-cosmic.sh --package

# Replace an earlier user-local Explorer installation
bash /usr/share/file-explorer/install-cosmic.sh --package --migrate
```

The binary, launchers, icon, picker service and portal descriptor live under /usr. A package install alone leaves user defaults alone. Migration backs up and retires the matching local copies. The desktop user keeps the COSMIC autostart entry, portal preference and folder association. Save the printed backup path. Finish any transfers before restarting Explorer. A normal login picks up all changes.

### Per-user installation from source

Build in the checkout with a stable Rust toolchain. See the [build dependencies](../README.md#build-and-run). The installer uses Bash, desktop-file-utils and xdg-utils. It also needs a basic cargo bin path without spaces.

```sh
cargo build --locked --release -p file-explorer
bash scripts/install-cosmic.sh --stage target/cosmic-preview
```

Staging creates an isolated home under a new directory. It leaves the desktop session and user configuration alone. For a live per-user install, run the following command as the desktop user.

```sh
bash scripts/install-cosmic.sh --install
```

The installer saves originals under `$XDG_STATE_HOME/file-explorer/installations/before.*` and prints the backup path. It also copies existing regular session, settings and bookmark files as a precaution. It updates the cargo bin executable, installs the launcher and icon, preserves the old desktop ID as a hidden entry, registers the folder MIME association, and adds a COSMIC autostart entry for FileManager1. It installs the file chooser descriptor, D-Bus service and per-user COSMIC portal configuration. Other portal choices come from the existing configuration. The default locations below honor XDG overrides and `CARGO_HOME`.

| Path under home | Purpose |
| --- | --- |
| `.cargo/bin/file-explorer` | App and service modes |
| `.local/share/applications/dev.file-explorer.desktop` | Launcher and directory association |
| `.local/share/applications/file-explorer.desktop` | Compatibility with older shortcuts |
| `.local/share/icons/hicolor/scalable/apps/dev.file-explorer.svg` | Dock and launcher icon |
| `.config/autostart/dev.file-explorer.Service.desktop` | FileManager1 provider |
| `.local/share/dbus-1/services/org.freedesktop.impl.portal.desktop.fileexplorer.service` | Picker activation |
| `.local/share/xdg-desktop-portal/portals/fileexplorer.portal` | Picker discovery |
| `.config/xdg-desktop-portal/cosmic-portals.conf` | COSMIC FileChooser preference |
| `.config/mimeapps.list` | Default folder handler |

The running desktop and applications are left in place. Sign out and back in when convenient to pick up every integration. Some older portal builds require a system-level backend descriptor. Verify discovery on the target before relying on a user install. These commands show the effective folder association and bus owner.

```sh
xdg-mime query default inode/directory
gio mime inode/directory
busctl --user status org.freedesktop.FileManager1
```

For rollback, finish any transfers and close Explorer. Run the same installer with the --restore option and the printed absolute backup path. It checks for later edits before changing desktop files. Bookmarks, settings and session data stay in place. Older backups without an after manifest require manual restoration from their mirrored paths and created list.

## Daily use

A new folder may show a first group of rows while loading. The order can change once all names arrive. F5 retries a failed refresh. Stale rows remain visible but read-only. Reconnect the original drive to refresh a disconnected tab. When the drive has a UUID, another device at that path will not reopen the saved tab. If the original drive had no UUID, verify the mounted device before pressing F5 to open it.

- **Settings** opens with Ctrl+comma. Choose Keyboard shortcuts and type a command name or key to filter the list. Choose a command, enter a GPUI keystroke such as `ctrl-j`, then press Enter. Submit an empty value to restore its default. The palette reflects active bindings. Toggle session restore, folder views, Git decoration, media decoding and disk thumbnails here. Disabling restore suspends both reading and saving sessions while preserving the previous file.
- **Panels** split to the right with Ctrl+Alt+Right and below with Ctrl+Alt+Down. Drag a divider or resize with Ctrl+Alt+= and Ctrl+Alt+Minus. Double-click a divider to reset it. Ctrl+Backslash collapses a split layout to its active panel. Save the layout first with Ctrl+Alt+L to keep it available.
- **Tabs** can be reordered, moved to another panel or dragged onto another window's tab strip. Ctrl+N opens a window. Ctrl+Alt+W detaches the active tab. Ctrl+Alt+T moves it to the next panel. Closing a locked tab requires unlocking it first.
- **Selection** supports mouse back and forward, blank-space deselection and rectangles starting between tiles, below rows or in list gutters. Hold Ctrl to toggle or Shift to add to the selection.
- **Transfer conflicts** use F6 to focus the operation bar. Alt+S skips, Alt+K keeps both, Alt+R replaces a file and Alt+M merges folders. Alt+A toggles the same decision for remaining compatible conflicts. Esc returns focus to the list without answering.
- **Recovery** uses Ctrl+Z for the most recent supported change. Ctrl+Shift+Delete opens Trash. Select with arrows, Enter restores, Ctrl+E asks to empty the displayed records and Ctrl+Enter confirms. Esc backs out. Replacements retain the prior file in Trash. Folder merges apply per child and may finish partially. Recovery can refuse if a file changed, a destination became occupied, a Trash record disappeared, or the operation exceeded the 100,000-entry verification budget. Undo records live in memory.
- **Archives** open like folders. Enter on a member opens a private read-only copy that survives closing the tab. Explorer keeps up to 16 recently opened copies until exit. A copy can be evicted after a minute when another one needs its slot. Ctrl+Alt+Z creates a ZIP from the selection. Ctrl+Alt+E extracts ZIP or TAR, including gzip, XZ and Zstandard TAR variants, to a new sibling folder. The exporter rejects unsafe names, links and special files. It never silently overwrites another entry.
- **Drives** appear through GIO volume monitoring. Ctrl+Shift+M offers supported mount, unmount and eject actions. Ctrl+K accepts addresses such as `sftp://user@host/path` or `smb://host/share`. Credentials are prompted separately and are never saved by Explorer. Network paths need a working GVfs FUSE mount. On Arch, SFTP is supplied by `gvfs` and SMB by `gvfs-smb`. UDisks and a working desktop authorization agent are needed for protected drive operations.
- **Properties** shows numeric owner and group, octal and symbolic mode, dates and size. Ctrl+Alt+P edits one normal file or directory's mode. Ctrl+Alt+X toggles the owner's execute bit. Special modes and links stay read-only. Ctrl+Alt+H computes SHA-256 for a file and a second press copies it.
- **Previews** use built-in text, image and document readers. Office files show text from the main document, first slide or shared strings. PDF previews require `pdftoppm` from Poppler. FFmpeg renders a video frame or a waveform for the first 30 seconds of audio. No audio plays. These external previews require `bubblewrap` and `prlimit`. If a decoder or its sandbox is unavailable, the inspector still shows metadata.
- **Clipboard** uses Wayland data-control where supported. Other sessions keep the internal file clipboard. File and tab drags keep a filename or selection count beside the pointer when crossing a Wayland window boundary. Archive members must be extracted before transfer.

## Search and local storage

Building an index or creating a ZIP requires Linux 5.6 or newer and permission to use `openat2`. If unavailable, Explorer stops before publishing the new archive or index. Existing indexes remain searchable.

Ctrl+Shift+F walks the current tree on demand. Ctrl+Alt+I manages persistent indexes. Select the current folder, home directory or filesystem root, or navigate to another mounted drive and add it separately. The walker stays on one mount, skips linked trees, and records names and paths, including hidden names. It never indexes file contents.

Ctrl+Alt+F searches completed indexes across roots. Switching between live and indexed search keeps the query. The first two characters search name prefixes. Three or more characters also match inside names and paths. Results are limited to 500. Alt+H includes hidden entries and Alt+I includes ignored development folders. Alt+R builds or refreshes the current folder's index, or stops an update in progress. Updates run in the background. The old snapshot remains usable until the new one is published. Results can be stale between refreshes. Forget a root from the index manager to remove its snapshot. If the root cannot be read, use Forget unavailable index with the displayed cache ID. A newer rebuild is left alone.

| Store | Contents |
| --- | --- |
| `$XDG_CONFIG_HOME/file-explorer/bookmarks.json` | Pinned places |
| `$XDG_CONFIG_HOME/file-explorer/settings.json` | Shortcuts, named layouts, feature switches and up to 256 folder views |
| `$XDG_STATE_HOME/file-explorer/session.json` | All windows, split layouts, tabs, locks, active panels and tabs, scroll positions, mount hints, views and inspector |
| `$XDG_CACHE_HOME/file-explorer/indexes` | Rebuildable SQLite snapshots |
| `$XDG_CACHE_HOME/file-explorer/thumbnails` | Disposable thumbnail slots, limited to 128 MiB including the staging slot. A symlinked or untrusted cache directory shows as unavailable in Settings. In-memory thumbnails still work. |

## File chooser

The [XDG FileChooser backend](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.impl.portal.FileChooser.html) serves OpenFile, SaveFile and SaveFiles. It accepts suggested paths, multiple selections, directory requests, file type filters and application-defined choices. Enter opens a highlighted directory. Ctrl+Enter accepts a selection or the current folder. Use Ctrl+L for a location, Ctrl+F to filter, Ctrl+H for hidden names, Ctrl+Shift+N for a folder, F6 for the list and Alt+N for the save name. Alt+F cycles file types. Alt+C changes an application option and Alt+Right moves to the next one. Alt+W toggles write access for open requests. Esc cancels.

The picker returns local file URIs. Save requests leave the actual write to the calling application. Existing regular files need a second confirmation. SaveFiles proposes free names in the supplied order. Parent attachment uses xdg-foreign v2 when a Wayland parent is available. The [desktop portal configuration](https://flatpak.github.io/xdg-desktop-portal/docs/portals.conf.html) selects only this backend's FileChooser interface. Sandbox document access remains with XDG Desktop Portal.

### GTK applications

The portal preference selects Explorer for applications that call the desktop file chooser. Some GTK 3 applications need [GTK’s portal opt-in](https://gitlab.gnome.org/GNOME/gtk/-/blob/3.24.52/gtk/gtkprivate.c) at startup. For example, start OrcaSlicer with `GTK_USE_PORTAL=1 orca-slicer` to use the picker for Ctrl+I. An already running instance retains its original environment.

Administrators can set `GTK_USE_PORTAL=1` in `/etc/environment` for all logins on systems using PAM’s environment module. Back up the file first. This preference can affect other GTK integrations. Each account keeps its own choice of portal backend. Apps with custom dialogs may still bypass the portal. The Explorer installer leaves this system policy alone.

## Isolated verification

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p file-explorer-fs --lib inspector::media::tests -- --ignored
bash scripts/test-install.sh target/debug/file-explorer
bash scripts/test-desktop.sh target/debug/file-explorer
bash scripts/test-clipboard.sh
bash scripts/test-portal.sh target/debug/file-explorer
```

`cargo test --workspace` also builds `target/debug/file-explorer`, so the harnesses need no extra build. They check behavior, not speed, so do not make a release build for them. While iterating, run only the harness for the area you changed. `EXPLORER_WINDOWS_ONLY=1` limits the portal harness to tab transfer and window restore. For a release, the [package checks](release.md#verify-both-packages) repeat the desktop and portal harnesses on the packaged release binary.

The installer test verifies backups, user MIME defaults and portal preferences in a disposable home. The desktop harness checks real CLI, GIO and FileManager1 requests on a private D-Bus and Weston session, including replacement of the COSMIC applet's bus name when the applet is installed. The clipboard test builds a disposable wlroots 0.20 seat and an independent Wayland client. The portal harness runs the installed portal frontend and service activation with temporary XDG directories, Xvfb and Weston. Its separate headless wlroots 0.20 display checks the actual GTK 4 parent relationship, importer reuse, and cleanup when the frontend disconnects. It also exercises outbound dragging to GTK 4 and tab transfer between windows, quit and a real multi-window relaunch. These tests require the corresponding development packages, a C compiler, pkg-config, XTest, Bun, uv, system Python with PyGObject and Pillow, and a working GPU or software Vulkan driver. The portal script uses the Arch paths for the frontend and permission store. Tests leave the real file clipboard, portal selection and desktop services untouched.
