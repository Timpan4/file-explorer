# Design brief

This document is the design authority for the file explorer window.

## North star

A compact, keyboard-first file explorer for Linux. It should feel calm, dense, and quick. Use the stock file managers for behavior and predictability. Keep the chrome quiet.

## Positioning

The app is not a flashy alternative file manager, a web app in a desktop window, or a dashboard. It uses the [File Pilot](https://filepilot.tech) model: keyboard first, panels and tabs, and fast selection. Visual weight stays low.

Avoid heavy surfaces, decorative layering, and slow-feeling chrome. The interface should look built for speed.

## Hard constraints

- Light and dark appearance are both first-class. The window follows the system light or dark setting.
- A manual override may come later in settings.
- Every action is reachable from the keyboard.
- The app must be credible as a daily file manager.
- Density matters, but the UI must not feel cramped.
- The working window must not look like a website, dashboard, or marketing page.

## Layout

From top to bottom:

- Tab bar. Each tab shows a folder icon and the folder name. A `+` button opens a new tab.
- Toolbar. Back, forward, up, and refresh, then the address field.
- Body. A fixed-width places sidebar on the left and the file list in the center.
- Status bar. The filter field on the left, the last error in the middle, and on the right the item count, the selected count, a hidden-files marker, and the load state.

Optional preview or details panes should be opt-in and should not complicate the default layout.

## Sidebar

The sidebar gives global navigation context: Home, the XDG folders that exist, the root, and mounted drives. Future entries may add cloud storage, network locations, or tags.

Rules:

- Keep it fixed-width, slim, and structured.
- Use compact rows.
- Make the active row obvious but quiet.
- Prefer collapsible groups over extra nesting.
- Do not use cards, oversized surfaces, or website-style navigation.

## Address bar and filter

The address bar is a primary control, not decoration.

- It shows the current folder as editable text. Enter navigates. A path that is not a folder shows an error in the status bar.
- Target: clickable breadcrumb segments and clear current-location emphasis. The current field is text only.
- Keyboard-driven navigation through the address bar stays available.

The filter is a compact field in the status bar. Enter jumps to the first match, and Escape clears it. It matches names by substring.

## File list

The file list is the center of gravity. If it feels wrong, the product feels wrong.

Columns, in order: Name, Modified, Type, Size.

Rules:

- Name is the widest and strongest column.
- Size is right-aligned.
- Metadata is visually quieter than filenames.
- Folders group first in both sort directions.
- Click a column header to sort. The active column shows its direction.
- Selected rows use a soft accent tint. The cursor row has an accent border.
- Hidden entries are dimmed.
- Rows are compact but readable.
- Avoid default striping unless it proves useful.
- Large lists stay virtualized.

Transient states keep stable slots. Loading appears in the status bar, not as a spinner that moves rows. A folder that fails to load shows its error in the list area.

Icons should load fast and distinguish files and folders clearly. Symlinks should show a distinct state, such as an icon or badge, without relying on the Type text alone. Today the Type column shows `Link` or `Folder link`, and the icon does not change.

## Tabs

Tabs are utility chrome, not browser chrome.

- Keep tabs small and quick to scan.
- Switching should feel cheap.
- Avoid heavy animations, oversized tab bars, and features that make each tab expensive.

## Theme

Both themes need deliberate palettes. Do not design dark mode first and invert it.

Use restrained surface levels:

- app background
- sidebar surface
- tab bar and status bar surfaces
- content surface
- selected state surface

Dark mode should be calm, precise, low-glare, and contrasty enough for long sessions. Avoid neon accents, glow, all-blue surfaces, and glass effects.

Light mode should be crisp, clean, and structured. Avoid pure-white emptiness, weak hierarchy, and borderless flatness.

Take colors from the theme tokens (`cx.theme()`), not from literal values.

## Typography and color

Use a system-friendly sans-serif face. Keep hierarchy compact:

- primary: filenames, current path, selected content
- secondary: column headers, controls, section labels
- tertiary: metadata, counts, minor status

Use color sparingly:

- accent color for selection, the cursor, and active navigation
- muted metadata
- a clear folder and file distinction
- no decorative gradients
- no color-only meaning

## Interaction

Users should not need to relearn file management. Match these expectations:

- fast hover response
- crisp selection feedback
- Ctrl and Shift for multi-select, the same as common file managers
- obvious keyboard focus
- keyboard navigation even when no row is focused
- no row selected on load
- stable rename, once rename is wired
- predictable context menu, once one exists
- drag-and-drop affordances, once they exist

## Performance-aware visual rules

The UI should look like it was designed by people who care about frame time.

Avoid:

- nested decorative surfaces
- translucency or blur
- oversized shadows
- heavy animation
- complex transitions
- overbuilt icon systems
- browser-like chrome
- airy layouts that reduce scan efficiency

Prefer:

- flat or lightly layered surfaces
- subtle motion
- compact hit areas with enough breathing room
- strong alignment and hierarchy
- stable status slots that do not shift layout

## Implementation guidance

Future UI proposals should specify:

- layout changes
- component-level behavior
- light and dark theme treatment
- spacing and hierarchy rules
- interaction states
- performance risks
- simplifications compared with the current UI

Keep the result specific enough to guide implementation.
