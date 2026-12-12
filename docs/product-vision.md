# Product vision

## Identity

File Explorer is a keyboard-first desktop file explorer for Linux. It is written in Rust on GPUI through GPUI Kit. The target is a fast, panel-and-tab explorer in the spirit of [File Pilot](https://filepilot.tech). COSMIC on Wayland comes first.

The product personality is quiet speed. Navigation stays responsive because filesystem work runs off the UI thread and heavy metadata loads after the names appear.

## Positioning

The app should feel calm, compact, and quick. Every action is reachable from the keyboard. Visual chrome stays quiet, and the window follows the system light or dark appearance.

## Core jobs

1. Browse local folders quickly, including large ones.
2. Do everyday file work (new folder, rename, trash, copy and move) with clear feedback and no silent data loss.
3. Keep power navigation efficient with tabs, panels, keyboard selection, GoTo, a command palette, and search.

## Feature order

Features land in this order: core, navigation, search, then extras. The [roadmap](../ROADMAP.md) lists each item and what is done.

## Navigation model

```text
Window -> Panel -> Tab -> Pane -> Folder listing -> Selection and cursor
```

Each tab owns one pane. A pane owns its history, listing, filter, sort, selection, and load state. Each panel owns its tabs and inputs. The workspace owns the panel layout and sidebar and routes actions to the active pane.

Same-folder refresh keeps the current rows visible and swaps in the new listing in one step. Selection follows entry names across the refresh. If a folder becomes unavailable, its last successful rows stay visible and read-only until a retry succeeds.

Keyboard behavior:

- Every action is reachable from the keyboard.
- Arrow keys work with no focused row.
- Ctrl+A selects the visible items.
- Escape clears the selection.
- No row is selected when a folder loads.

## Safety

The app manipulates real user files.

- Filesystem work runs in Rust, in `crates/fs`. The views send intent and show results.
- Delete moves the selection to Trash. Emptying Trash requires confirmation.
- F2 opens inline rename or a batch preview. Rename never overwrites an existing entry.
- A new folder never reuses an existing name. It gets a number instead.
- Failed actions show a message in the status bar. A folder that cannot load names the folder.
- Open a file with its default application or choose another handler. The [decision records](decisions/README.md) cover desktop processes, mounts and optional preview tools.

## Performance

The hot path is directory navigation.

- Read names and kinds first. Load sizes and dates in a second pass.
- Keep the list virtualized.
- Cancel superseded loads, and drop their results.
- Keep icons, thumbnails, Git state, hashes, previews, and cloud or network metadata off first paint.

A cold read can show up to 256 provisional entries while enumeration continues. Sorting and filtering run on workers. See the [Wayland measurements](performance.md).

Budgets live in the [roadmap](../ROADMAP.md#performance-budgets).

## Visual direction

The default window is compact:

- tab bar and toolbar at the top
- a places sidebar on the left
- a virtualized details list in the center
- a filter in the toolbar and a status bar at the bottom

The file list is the center of gravity. Filenames are the strongest text. Size, date, type, and other metadata are quieter. Selection, hover, and focus stay clear without being loud. The [design brief](../DESIGN.md) has the rules.

## Theme

The default theme follows the system light or dark appearance. Both modes must feel designed rather than inverted. Avoid decorative chrome, blur, oversized shadows, loud gradients, and card-heavy layouts.

## Direction

The [roadmap](../ROADMAP.md) covers the Linux features available today. Near-term work includes real-device testing, broader clipboard compatibility and accessibility. Git branch actions, cloud providers and the Windows backend remain future work.

Every extension follows the same rules. It must protect navigation speed, keep file operations in Rust, and make its integration boundary explicit.
