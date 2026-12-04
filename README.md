# File Explorer

A keyboard-first file explorer for Linux, written in Rust on GPUI through GPUI Kit. It aims at the panel-and-tab style of [File Pilot](https://filepilot.tech). COSMIC on Wayland comes first. Windows follows later behind the same crate boundaries.

## Status

The app can:

- browse with tabs, split panels, and a history dropdown. Tabs can be duplicated, locked, and closed in bulk. Middle-click closes a tab.
- show each panel as a details list or a thumbnail grid, and zoom the grid tiles
- navigate from a places sidebar, bookmarks, a GoTo bar with recent folders and path completion, and a command palette
- type a path in the address bar (`~` expands to home), and go back, forward, up, and refresh
- sort by column, show or hide dotfiles, and filter names by substring or fuzzy match
- search a folder recursively, and reveal a result in its own folder
- preview the cursor row in the inspector: text (long lines wrap by default), images (fitted to the dock, with zoom from Fit to 200%), and properties
- copy, cut, paste, duplicate, and move to trash through a queue with progress, cancel, and a conflict prompt
- drag rows onto another panel or a folder row to copy them there, and hold Shift when you release to move them. Files dragged in from other applications are copied into the folder they land on.
- open files with the default application, pick a handler with Open With, and open a terminal in the current folder
- restore bookmarks and the session (panels, tabs, view mode, and inspector) on the next start
- follow the system light or dark appearance

Delete moves the selection to the trash immediately. There is no confirmation step yet.

Not built yet: native clipboard formats, a drive-wide index, batch rename, saved layouts, custom themes, confirmation or undo for delete, and keyboard remapping. [ROADMAP.md](ROADMAP.md) tracks each item.

## Build and run

Install a stable Rust toolchain with `rustfmt` and `clippy`. The workspace uses Rust edition 2024.

Install the system packages for your distribution.

Arch:

```sh
sudo pacman -S wayland libxkbcommon vulkan-icd-loader fontconfig glib2
```

Debian and Ubuntu:

```sh
sudo apt-get install libwayland-dev libxkbcommon-x11-dev libvulkan-dev libfontconfig-dev libxcb1-dev libglib2.0-dev
```

The Ubuntu CI job also installs `libx11-xcb-dev`, `libssl-dev`, and `pkg-config`.

Run the app with an optional folder. Without one, or when the path does not exist, it opens your home folder.

```sh
cargo run --release -p file-explorer -- ~/some/folder
```

Run the same checks as CI on Ubuntu:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Install on Linux

The desktop entry in `packaging/linux/file-explorer.desktop` adds File Explorer to your application launcher and makes it a handler for folders. Its `Exec` line runs `file-explorer` from `PATH`, so install the binary first.

1. Install the binary into `~/.cargo/bin`. A rustup shell setup adds that directory to `PATH`, but a desktop session can start without it. Launchers need `file-explorer` on the session's `PATH`.

   ```sh
   cargo install --path crates/app --locked
   ```

2. Install the desktop entry:

   ```sh
   mkdir -p ~/.local/share/applications
   cp packaging/linux/file-explorer.desktop ~/.local/share/applications/
   update-desktop-database ~/.local/share/applications
   ```

   `update-desktop-database` is optional. It refreshes the launcher's index so the entry appears without a re-login.

3. Make File Explorer the default handler for folders:

   ```sh
   xdg-mime default file-explorer.desktop inode/directory
   xdg-mime query default inode/directory
   ```

   The first command writes your choice to `~/.config/mimeapps.list`. The second prints `file-explorer.desktop` when it took effect.

The app opens the first path it receives. It does not open several folders at once yet.

## Screenshots without a desktop

The screenshot example renders the workspace offscreen and writes a PNG. Use it to review visual changes.

```sh
cargo run --release -p file-explorer --example screenshot -- ~/dev /tmp/shot.png --select 3
```

Options:

- `--size WxH`: window size in logical pixels (default `960x720`)
- `--scale F`: device scale factor (default `1`)
- `--light`: light theme (the default is dark)
- `--select N`: select N rows, starting at the second row
- `--filter TEXT`: type TEXT into the filter
- `--split`: open a second panel
- `--rename`: start renaming the cursor row (the second row when nothing is selected)
- `--visit DIR`: navigate to DIR before the shot, so it lands in recent folders. Repeatable; the last visit stays open.
- `--palette`: open the command palette
- `--query TEXT`: type TEXT into the command palette
- `--goto TEXT`: open the GoTo bar with TEXT typed (`""` shows recent folders)
- `--inspector`: show the inspector dock for the cursor row
- `--grid`: show the active panel as a grid, waiting for thumbnails to load
- `--search TEXT`: open the recursive folder search and type TEXT into it
- `--lock`: lock the active tab, as Ctrl+Shift+L does

## Keyboard

The keys below come from `crates/app/src/actions.rs`. Commands with no key, such as Close other tabs, Show inspector, and Focus file list, run from the command palette (Ctrl+Shift+P).

Keys that act on the file list apply only when the list has focus and no text field is active.

### Moving and selecting

| Keys | Action |
| --- | --- |
| Up, Down | Move the cursor |
| Left, Right | Move the cursor left or right |
| Shift+Up, Shift+Down | Extend the selection up or down |
| Shift+Left, Shift+Right | Extend the selection left or right |
| Page Up, Page Down | Move by one page |
| Home, End | First or last row |
| Shift+Home, Shift+End | Extend the selection to the first or last row |
| Ctrl+A | Select all |
| Escape | Clear the selection |
| Space | Show or hide the inspector |
| Tab | Focus the other panel |

### Opening and navigating

| Keys | Action |
| --- | --- |
| Enter | Open the cursor row |
| Backspace, Alt+Up | Go to the parent folder |
| Alt+Left, Alt+Right | Back and forward |
| F5, Ctrl+R | Refresh |
| Ctrl+H | Show or hide dotfiles |
| Ctrl+P, Ctrl+G | Go to folder |
| Ctrl+L | Focus the address bar |
| Ctrl+F | Focus the filter |
| Ctrl+Shift+F | Search in the folder |
| Ctrl+Shift+P | Command palette |
| Ctrl+B | Add or remove a bookmark for the current folder |
| Ctrl+I | Show or hide the inspector |
| F6 | Focus file operations |

### Files

| Keys | Action |
| --- | --- |
| F2 | Rename |
| Delete | Move the selection to the trash |
| Ctrl+Shift+N | New folder |
| Ctrl+Alt+N | New file |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut, and paste |
| Ctrl+D | Duplicate the selection |
| Ctrl+Shift+C | Copy the path |
| Shift+F10 | Open the context menu |
| Ctrl+Shift+T | Open a terminal in the current folder |

### Tabs and panels

| Keys | Action |
| --- | --- |
| Ctrl+T, Ctrl+W | New tab and close tab |
| Ctrl+Tab, Ctrl+Shift+Tab | Next and previous tab |
| Ctrl+Shift+D | Duplicate the tab |
| Ctrl+Shift+L | Lock or unlock the tab |
| `Ctrl+\` | Show or hide the split view |

### Views

| Keys | Action |
| --- | --- |
| Ctrl+1, Ctrl+2 | Details view and grid view |
| Ctrl+=, Ctrl+- | Larger and smaller grid tiles |
| Ctrl+0 | Reset the grid tile size |

### Search overlay

| Keys | Action |
| --- | --- |
| Alt+I | Toggle ignored files |
| Alt+H | Toggle hidden files |

With the mouse, click selects, Ctrl+click toggles a row, Shift+click extends the selection, and double-click opens. Right-click opens the context menu. Middle-click closes a tab.

## Crates

- `crates/core`: the pure model. Entries, sorting, filtering, selection, and history. No IO and no GPUI.
- `crates/fs`: blocking filesystem IO. Listing, metadata, places, and file operations.
- `crates/app`: the GPUI app, its views, and key bindings.
- `crates/platform-windows`: old Windows shell code, kept outside the workspace until the Windows port.

See the [architecture blueprint](docs/architecture-blueprint.md) for ownership and data flow.

## Docs

- [Contributing](CONTRIBUTING.md)
- [Agent guide](AGENTS.md)
- [Docs index](docs/README.md)
- [Design brief](DESIGN.md)
- [Roadmap](ROADMAP.md) and [TODOs](TODOS.md)
- [Release readiness](docs/release.md)
