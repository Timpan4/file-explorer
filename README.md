# File Explorer

A keyboard-first file explorer for Linux, written in Rust on GPUI through GPUI Kit. It aims at the panel-and-tab style of [File Pilot](https://filepilot.tech). COSMIC on Wayland comes first. Windows follows later behind the same crate boundaries.

## Status

The app is early. At this commit it can:

- open, close, and switch tabs
- browse from a places sidebar: Home, the XDG folders that exist, the root, and mounted removable drives or `/mnt` entries
- select with the keyboard and the mouse
- open folders in place, and open files with the system default application
- go back, forward, up, and refresh, and type a path in the address bar (`~` expands to home)
- sort by column and filter names by substring
- show or hide dotfiles
- move the selection to the trash and create a new folder
- follow the system light or dark appearance at launch

Delete moves the selection to the trash immediately. There is no confirmation step yet.

Not built yet: rename, split panels, GoTo with recents, path completion, the command palette, fuzzy filtering, search, previews, batch rename, saved layouts, and custom themes. [ROADMAP.md](ROADMAP.md) tracks each item.

## Build and run

Install a stable Rust toolchain with `rustfmt` and `clippy`. The workspace uses Rust edition 2024.

Install the system packages for your distribution.

Arch:

```sh
sudo pacman -S wayland libxkbcommon vulkan-icd-loader fontconfig
```

Debian and Ubuntu:

```sh
sudo apt-get install libwayland-dev libxkbcommon-x11-dev libvulkan-dev libfontconfig-dev libxcb1-dev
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

## Keyboard

| Keys | Action |
| --- | --- |
| Up, Down | Move the cursor |
| Shift+Up, Shift+Down | Extend the selection |
| Page Up, Page Down | Move by one page |
| Home, End | First or last row (Shift extends) |
| Ctrl+A | Select all visible rows |
| Escape | Clear the selection |
| Enter | Open the cursor row |
| Backspace, Alt+Up | Go to the parent folder |
| Alt+Left, Alt+Right | Back and forward |
| F5, Ctrl+R | Refresh |
| Ctrl+H | Show or hide dotfiles |
| Ctrl+Shift+N | New folder |
| Delete | Move the selection to the trash |
| Ctrl+T, Ctrl+W | New tab and close tab |
| Ctrl+Tab, Ctrl+Shift+Tab | Next and previous tab |
| Ctrl+L | Focus the address bar |
| Ctrl+F | Focus the filter |

With the mouse, click selects, Ctrl+click toggles a row, Shift+click extends the selection, and double-click opens.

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
