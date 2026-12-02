# ADR 0006: Native file clipboard

## Status

Accepted. Implements the clipboard clause of [ADR 0003](0003-queued-file-operations.md). Starts no process, so [ADR 0004](0004-desktop-process-launch.md) is unchanged.

## Context

Copy, Cut, and Paste work inside the app through the in-app clipboard from ADR 0003. Other file managers cannot see it, so a copy here cannot be pasted in COSMIC Files or Nautilus, and the reverse fails too. Those apps exchange files through two clipboard formats:

- `text/uri-list` (RFC 2483): one `file://` URI per line, CRLF-separated.
- `x-special/gnome-copied-files`: a first line of `copy` or `cut`, then one URI per line. Only this format carries cut.

COSMIC Files 1.12 offers and reads both, plus `text/plain`.

The pinned GPUI cannot carry either format. In `gpui-pre-linux 0.3.15` (`src/linux/wayland/clipboard.rs` and `client.rs`), `write_to_clipboard` offers only `TEXT_MIME_TYPES` and the app's private type, and `Clipboard::send` ignores the requested MIME type and writes the item's text. Reading returns only text or an image. `ClipboardEntry::ExternalPaths` exists in the API, but the Linux backend drops it on write and never produces it on read. The X11 backend is the same.

The task named two options. A third came up during the research and is compared here too.

| | A. Extend GPUI's platform layer | B. `wl-copy` / `wl-paste` helper | C. In-process data-control client |
| --- | --- | --- | --- |
| How | Vendor `gpui-pre-linux` under `[patch.crates-io]` and teach its Wayland and X11 clipboards file formats | Spawn `wl-copy --type <mime>` on copy and `wl-paste --type <mime>` on paste | Use the `wl-clipboard-rs` library to own the selection through `ext-data-control-v1` or `wlr-data-control-unstable-v1` |
| Code carried | A fork of a 17,600-line crate, re-ported on every `gpui-kit` bump | About 150 lines plus a process surface | About 200 lines plus one crate whose Wayland dependencies are already in `Cargo.lock` |
| Formats per copy | Any | One MIME type per `wl-copy` process (plus its text aliases), so `text/uri-list` and the GNOME format cannot be offered together | Any (`copy_multi`) |
| Process execution | None | Yes. A new ADR 0004 surface, and a long-lived child that serves the selection | None |
| Dependency on the host | None | `wl-clipboard` must be installed. It is not installed on the reference machine | The compositor must expose data-control |
| Detects losing the selection | Yes, inside GPUI | Only by watching the child exit | Yes. The source is cancelled and the serving call returns |
| Compositors | Every Wayland and X11 session GPUI supports | Wayland | Wayland compositors with data-control: COSMIC, KDE, and wlroots-based. Not GNOME Mutter, not X11 |

Measured on the reference machine (COSMIC 1.12, cosmic-comp 1.12.0): a client with no special permissions bound the data-control manager through `wl-clipboard-rs 0.9.5` and listed the current selection's MIME types. The library starts no process: without `foreground`, it serves from a thread it spawns (`copy::copy_internal`).

## Decision

Use option C, the in-process data-control client. It has the least code, adds no process surface, offers both formats in one selection, and reports when another app takes the selection. Option A stays the path if GPUI gains file clipboard support upstream, at which point this adapter goes away.

### Formats

- Encoding and parsing are pure functions in `crates/core`, with no IO. Paths are taken from raw `OsStr` bytes, and every byte outside the RFC 3986 unreserved set and `/` is percent-encoded, so names that are not valid UTF-8 round-trip.
- Copy and Cut offer, in one source:
  - `x-special/gnome-copied-files`: `copy` or `cut`, then `\n`-separated URIs, with no trailing newline.
  - `text/uri-list`: CRLF-separated URIs.
  - `text/plain;charset=utf-8`, `text/plain`, and `UTF8_STRING`: `\n`-separated absolute paths, so text fields in other apps paste paths.
- Paste accepts only `file://` URIs whose host is empty or `localhost`. Other URIs are skipped and reported. `#` comment lines in `text/uri-list` are ignored. A list with no usable path does nothing and reports that the clipboard held no local files.

### Ownership and the in-app clipboard

- The in-app clipboard from ADR 0003 stays the source of truth while this app owns the selection.
- Each Copy or Cut takes the selection with a new source served on a dedicated thread. When another client takes the selection, the source is cancelled, the thread ends, and it reports back with the clipboard generation it served. If that generation is still current, the in-app clipboard is cleared. A paste after the user copied in another app therefore never moves the old paths.
- Paste checks the in-app clipboard first, while this app owns the selection. Otherwise it reads the native selection on a background thread: `x-special/gnome-copied-files` first, then `text/uri-list`. `cut` becomes a queued move, and `copy` or a URI list becomes a queued copy. All conflict, staging, and Trash rules from ADR 0003 apply unchanged.
- A read gives up after a short timeout. Its result carries a request generation, and a stale result is dropped.

### Routing and isolation

- The adapter is a GPUI global, the same pattern as `DesktopLauncher` (ADR 0004) and `Locations` (ADR 0005). Only `crates/app/src/main.rs` installs the Wayland adapter.
- With no global installed, Copy, Cut, and Paste use the in-app clipboard only. Tests and the headless screenshot example therefore never touch the live session clipboard. Tests that exercise the native path install a recording fake.
- The Wayland adapter is compiled only on Linux. If data-control is missing (GNOME Mutter, X11, or a compositor that hides it), the adapter reports itself unavailable once, logs it, and the app falls back to the in-app clipboard with no error on every copy.

## Consequences

- Cross-app copy and paste works on COSMIC, KDE, and wlroots compositors. GNOME and X11 sessions keep in-app copy and paste only until GPUI supports file formats or a later ADR adds another backend.
- When the app exits, the selection ends with it unless a clipboard manager keeps a copy. Other Wayland apps behave the same way.
- One background thread lives per owned selection. It ends when another client takes the selection.
- `wl-clipboard-rs` joins `crates/app` on Linux. Its Wayland crates are the ones GPUI already links.
