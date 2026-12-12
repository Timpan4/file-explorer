# ADR 0006: Native file clipboard

## Status

Accepted. Implements the clipboard clause of [ADR 0003](0003-queued-file-operations.md). Starts no process, so [ADR 0004](0004-desktop-process-launch.md) is unchanged.

## Context

Copy, Cut, and Paste work inside the app through the in-app clipboard from ADR 0003. Other file managers cannot see it, so a copy here cannot be pasted in COSMIC Files or Nautilus, and the reverse fails too. Those apps exchange files through two clipboard formats:

- `text/uri-list` (RFC 2483): one `file://` URI per line, CRLF-separated.
- `x-special/gnome-copied-files`: a first line of `copy` or `cut`, then one URI per line. Only this format carries cut.

COSMIC Files 1.12 offers and reads both, plus `text/plain`. KDE (Dolphin, through KIO) does not read the GNOME format. It offers `text/uri-list` and marks a cut with `application/x-kde-cutselection`, whose payload is `1`.

The pinned GPUI cannot carry either format. In `gpui-pre-linux 0.3.15` (`src/linux/wayland/clipboard.rs` and `client.rs`), `write_to_clipboard` offers only `TEXT_MIME_TYPES` and the app's private type, and `Clipboard::send` ignores the requested MIME type and writes the item's text. Reading returns only text or an image. `ClipboardEntry::ExternalPaths` exists in the API, but the Linux backend drops it on write and never produces it on read. The X11 backend is the same.

The task named two options. A third came up during the research and is compared here too.

| | A. Extend GPUI's platform layer | B. `wl-copy` / `wl-paste` helper | C. In-process data-control client |
| --- | --- | --- | --- |
| How | Vendor `gpui-pre-linux` under `[patch.crates-io]` and teach its Wayland and X11 clipboards file formats | Spawn `wl-copy --type <mime>` on copy and `wl-paste --type <mime>` on paste | Own the selection through `ext-data-control-v1`, or `wlr-data-control-unstable-v1` where only that exists, from one client thread in the app |
| Code carried | A fork of a 17,600-line crate, re-ported on every `gpui-kit` bump | About 150 lines plus a process surface | About 400 lines on `wayland-client`, `wayland-protocols` (`staging`), and `wayland-protocols-wlr`, which GPUI already builds with those features. No new crate |
| Formats per copy | Any | One MIME type per `wl-copy` process (plus its text aliases), so `text/uri-list` and the GNOME format cannot be offered together | Any |
| Process execution | None | Yes. A new ADR 0004 surface, and a long-lived child that serves the selection | None |
| Dependency on the host | None | `wl-clipboard` must be installed. It is not installed on the reference machine | The compositor must expose data-control |
| Detects losing the selection | Yes, inside GPUI | Only by watching the child exit | Yes. The source is cancelled and the serving call returns |
| Compositors | Every Wayland and X11 session GPUI supports | Wayland | Wayland compositors with data-control: COSMIC, KDE, and wlroots-based. Not GNOME Mutter, not X11 |

Measured on the reference machine (COSMIC 1.12, cosmic-comp 1.12.0): a client with no special permissions bound the data-control manager and listed the current selection's MIME types.

The `wl-clipboard-rs` library was the first candidate for option C and was rejected. It opens a new connection per copy and flushes the selection request from the serving thread, so two quick copies can reach the compositor out of order and the older one can win. Its paste makes blocking round trips with no deadline. Writing the client directly on the crates GPUI already links fixes both.

## Decision

Use option C, the in-process data-control client. It has the least code, adds no process surface or crate, offers both formats in one selection, and reports when another app takes the selection. Option A stays the path if GPUI gains file clipboard support upstream, at which point this adapter goes away.

### Client

- One dedicated thread owns one Wayland connection, its event queue, and the data-control device for the default seat. It connects to `WAYLAND_DISPLAY`, or to `wayland-0` when that is unset, as libwayland does. GPUI keeps any inherited `WAYLAND_SOCKET`. It takes commands over a channel, woken through a pipe or eventfd polled alongside the Wayland socket, so it never blocks on anything but `poll`.
- Serialize offers on the single connection. Keep serving the accepted source until cancellation or a confirmed replacement. Confirm publication only when the compositor reports the matching selection marker. A sync callback alone cannot establish acceptance. Keep the candidate until confirmation, cancellation or its deadline, and destroy rejected sources. A publication timeout leaves the worker available for reads, shutdown and subsequent offers. A closed confirmation channel, selection loss or superseding offer cancels that generation’s waiting pastes without reading someone else’s clipboard. Waiting pastes claim a confirmed Cut in request order. Recheck that claim when the queued move starts. A replaced selection cancels the queued move while leaving any operation already in progress alone. An explicit new paste after a rejected replacement can read the compositor’s retained selection. When there is no native adapter, use the local clipboard directly.
- The thread tracks the current selection from `selection` and `data_offer` events, so it always knows the offered MIME types without a round trip.
- A paste read asks the current offer to write into a pipe, flushes, closes the write end, and reads the other end on a worker thread. One deadline covers both the reply from the Wayland thread and the pipe read. The Wayland thread skips abandoned read requests.
- A `cancelled` event on the app's own source means another client took the selection.

### Formats

- Encoding and parsing are pure functions in `crates/core`, with no IO. Paths are taken from raw `OsStr` bytes, and every byte outside the RFC 3986 unreserved set and `/` is percent-encoded, so names that are not valid UTF-8 round-trip.
- Copy and Cut offer, in one source:
  - `x-special/gnome-copied-files`: `copy` or `cut`, then `\n`-separated URIs, with no trailing newline.
  - `text/uri-list`: CRLF-separated URIs.
  - `application/x-kde-cutselection`: `1`, offered only for Cut, so Dolphin pastes a cut from here as a move.
  - `text/plain;charset=utf-8`, `text/plain`, and `UTF8_STRING`: `\n`-separated absolute paths, so text fields in other apps paste paths. These are text formats, so names that are not valid UTF-8 are converted lossily here. The two URI formats stay byte-exact.
- Paste accepts only `file://` URIs whose host is empty or `localhost`. Other URIs are skipped and reported. `#` comment lines in `text/uri-list` are ignored. A list with no usable path does nothing and reports that the clipboard held no local files.

### Ownership and the in-app clipboard

- The in-app clipboard from ADR 0003 stays the source of truth while this app owns the selection.
- Each Copy or Cut takes the selection with a new source tagged with the clipboard generation. When another client takes the selection, that source is cancelled and the client thread reports the generation. If it is still current, the in-app clipboard is cleared. A paste after the user copied in another app therefore never moves the old paths.
- The UI and Wayland thread share a payload slot for each source generation. When the UI accepts an in-app cut paste, it empties the slot synchronously before dispatching the move. Each `send` takes a snapshot from the slot and closes its file descriptor without writing if the slot is empty. A write already in flight finishes with its snapshot.
- When the move finishes, the paths that moved leave the in-app clipboard. The UI restores only the remaining paths to the matching slot. A spent cut leaves the slot empty. The generation, offered MIME types, and compositor selection stay the same throughout.
- Paste checks the in-app clipboard first, while this app owns the selection. Otherwise it reads the native selection on a background thread: `x-special/gnome-copied-files` first, then `text/uri-list`. `cut` in the GNOME format, or a URI list offered together with `application/x-kde-cutselection` whose payload is `1`, becomes a queued move. Anything else becomes a queued copy. All conflict, staging, and Trash rules from ADR 0003 apply unchanged.
- A read gives up after a short timeout. Follow-up MIME reads are tied to the selection that supplied the initial payload. Reads and writes to other clients run on dedicated threads, never on the shared background executor, and the number of writes served at once is bounded. A request over the bound is closed at once. A write first grows the pipe to the payload's size where the user's pipe size limit allows, so a reader that stalls cannot receive a URI cut short.
- A paste request takes its place in the file-operation queue when it is made. Foreign reads can run concurrently, but every transfer requested later (another paste, a drop, Duplicate, or Trash) waits until earlier paste requests dispatch or report a failure. A read failure or skipped-entry warning shows in the initiating tab while it still shows the paste's folder. Otherwise the file-operation queue shows it.

### Routing and isolation

- The adapter is a GPUI global, the same pattern as `DesktopLauncher` (ADR 0004) and `Locations` (ADR 0005). Only `crates/app/src/main.rs` installs the Wayland adapter.
- The binary opens one Workspace. Tabs and split panels share its queue and clipboard. That queue receives selection loss for the generations it offers.
- With no global installed, Copy, Cut, and Paste use the in-app clipboard only. Tests and the headless screenshot example therefore never touch the live session clipboard. Tests that exercise the native path install a recording fake.
- The Wayland adapter is compiled only on Linux. If data-control is missing (GNOME Mutter, X11, or a compositor that hides it), the adapter reports itself unavailable once, logs it, and the app falls back to the in-app clipboard with no error on every copy.

## Consequences

- Cross-app copy and paste works on COSMIC, KDE, and wlroots compositors. GNOME and X11 sessions keep in-app copy and paste only until GPUI supports file formats or a later ADR adds another backend.
- When the app exits, the selection ends with it unless a clipboard manager keeps a copy. Other Wayland apps behave the same way.
- One client thread lives for the app's lifetime when data-control is available.
- `crates/app` depends directly on `wayland-client`, `wayland-protocols`, and `wayland-protocols-wlr` on Linux, at the versions and features GPUI already uses.
