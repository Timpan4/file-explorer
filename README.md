# File Explorer

A keyboard-first file explorer for Linux, written in Rust on GPUI through GPUI Kit. It aims at the panel-and-tab style of [File Pilot](https://filepilot.tech). COSMIC on Wayland comes first. Windows follows later behind the same crate boundaries.

## Status

The Linux build runs on GPUI Kit 0.13. It opens multiple folders in tabs, reuses the running instance, and supports a separate FileManager1 service and XDG Open and Save dialogs. See the [COSMIC setup and usage guide](docs/cosmic.md).

- Split any panel right or down, drag dividers, move tabs between panels and windows, and save named layouts.
- Browse with a keyboard, mouse navigation buttons, a places sidebar, bookmarks, recent folders, a command palette and a GoTo bar.
- Choose details or a zoomable grid. The app remembers folder views, follows the desktop appearance and shows Git status.
- Search the current tree on demand, or search local indexes across chosen roots.
- Preview text, images, documents, PDF pages, video frames and audio waveforms. Inspect ownership, change permissions and calculate SHA-256.
- Copy, move, duplicate, rename, batch rename, resolve conflicts and undo the last supported change. Delete moves items to Trash. Browse Trash to restore an entry or confirm emptying it.
- Use native Wayland clipboard formats and drag files into and out of the app.
- Browse ZIP and TAR archives, open read-only member copies, extract to a fresh folder and create ZIPs.
- Manage removable drives and connect to SFTP and SMB servers through GIO.

## Build and run

Install a stable Rust toolchain with `rustfmt` and `clippy`. The workspace uses Rust edition 2024 and requires Rust 1.100 or later.

Install the system packages for your distribution.

Arch:

```sh
sudo pacman -S wayland libxkbcommon vulkan-icd-loader fontconfig glib2 pango cairo
```

Debian and Ubuntu:

```sh
sudo apt-get install libwayland-dev libxkbcommon-x11-dev libvulkan-dev libfontconfig-dev libxcb1-dev libglib2.0-dev libpango1.0-dev libcairo2-dev
```

The Ubuntu CI job also installs `libx11-xcb-dev`, `libssl-dev`, and `pkg-config`.

Run the app with one or more folders or local file URIs. With no arguments it restores the saved session, falling back to the home folder.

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

On Arch or CachyOS, see [building and upgrading the pacman package](docs/release.md). Build it locally as an ordinary user.

```sh
bash scripts/build-arch.sh --pkgrel 1
```

The [COSMIC setup guide](docs/cosmic.md) covers per-user opt-in, migration from the earlier Cargo installation and rollback. Other distributions can use the user-local installer below.

```sh
cargo build --release --locked -p file-explorer
bash scripts/install-cosmic.sh --stage target/cosmic-preview
```

The staging directory must be new. To install for the current desktop user, run `bash scripts/install-cosmic.sh --install`. It backs up existing files, sets the folder association and configures the optional desktop and portal services for the next login. No services are restarted. The [COSMIC guide](docs/cosmic.md) covers dependencies, activation, rollback and limitations.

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
| Ctrl+Alt+F | Search indexed folders |
| Ctrl+Alt+I | Add, refresh or forget indexes |
| Ctrl+Shift+M | Manage drives |
| Ctrl+K | Connect to a server |
| Ctrl+, | Settings and keyboard shortcuts |
| Ctrl+Shift+P | Command palette |
| Ctrl+B | Add or remove a bookmark for the current folder |
| Ctrl+I | Show or hide the inspector |
| F6 | Focus file operations |

### Files

| Keys | Action |
| --- | --- |
| F2 | Rename one file or batch rename the selection |
| Delete | Move the selection to Trash |
| Ctrl+Z | Undo the last supported operation |
| Ctrl+Shift+Delete | Browse Trash |
| Ctrl+Alt+Z | Create a ZIP |
| Ctrl+Alt+E | Extract an archive |
| Ctrl+Alt+H | Calculate SHA-256, then copy it on the next press |
| Ctrl+Alt+P | Edit three octal permission digits |
| Ctrl+Alt+X | Toggle owner execute permission |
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
| Ctrl+N | New window |
| Ctrl+Shift+Q | Quit and retain all open windows for the next launch |
| Ctrl+T, Ctrl+W | New tab and close tab |
| Ctrl+Alt+W | Detach the current tab |
| Ctrl+Alt+T | Move tab to next panel |
| Ctrl+Shift+Page Up / Page Down | Move tab left / right |
| Ctrl+Alt+Right / Down | Split the active panel right / below |
| Ctrl+Alt+= / - | Enlarge / shrink the active panel |
| Ctrl+Alt+L | Save, restore or remove a layout |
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
| Alt+R | Index the current folder or stop the running index update in indexed search |

With the mouse, click selects, Ctrl+click toggles a row, Shift+click extends the selection, and double-click opens. Right-click opens the context menu. Middle-click closes an unlocked tab. Drag a tab to another strip to move it. Click blank space to deselect or drag a selection rectangle.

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
- [Arch packages and release checks](docs/release.md)
- [Performance measurements](docs/performance.md)
