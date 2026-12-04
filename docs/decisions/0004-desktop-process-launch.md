# ADR 0004: Desktop process launch

## Status

Accepted. Extends the default-handler launch in [ADR 0002](0002-gpui-linux-first.md) with two typed, user-initiated launches. The rule from [ADR 0001](0001-rust-owned-filesystem-boundary.md) still applies: the app never executes arbitrary shell commands.

## Context

ADR 0002 allows opening a file with the system default handler. Two common desktop actions need more than that:

- **Open With** lets the user choose among the handlers registered for a file's type.
- **Open in Terminal** opens a terminal at the current folder.

Both start processes, which the add-an-ADR list in [ADR README](README.md) requires this ADR to allow.

## Decision

### Open With

- Handlers come from GIO app info (the `gio` crate's `AppInfo`), which reads the registered `.desktop` entries and the MIME defaults. The app does not parse `.desktop` `Exec` lines itself.
- The content type is read on the background executor for the selected entry. It is not read on the first listing pass.
- The menu offers the handlers GIO returns for that type. The selected handler is an `AppInfo` value, not a command string.
- Launch passes the file as a GIO `File` to `AppInfo::launch`. GIO expands the `Exec` field codes. The app builds no argument list from the desktop entry.
- Launch runs on the background executor. A failure reports the action and the path, for example `Could not open /path/to/file with Handler: no handler could launch it.`

### Open in Terminal

- Run `xdg-terminal-exec` with one argument, `--dir=<path>`. The argument is built as an `OsString`, so paths with spaces, quotes, or newlines pass through unchanged.
- The spec's `--dir=` form is required because it takes one argument with the value after `=`. The xdg-terminal-exec spec is still a proposal (terminal-wg merge request 3), so the flag contract is isolated in one function in `crates/app`.
- If `xdg-terminal-exec` is missing, the app tries a fixed, code-defined list of terminal binaries in order. Each is spawned with no arguments and with its working directory set to the folder. The list is part of the code, not user input. A user-editable fallback would add persistent configuration and needs its own approval.
- The spawned child is waited on by the background task that started it, so it is reaped. The UI thread never waits on a child.
- If no launcher runs, the error names the action and the path: `Could not open a terminal at /path: xdg-terminal-exec is not installed and no fallback terminal was found.`

### Launch routing

- Every launch, including the ADR 0002 default-handler open, goes through the `DesktopLauncher` GPUI global in `crates/app/src/desktop_actions.rs`.
- `main.rs` installs `DesktopLauncher::System`. With no launcher installed, a launch is refused with an error that names the action and the path. Tests and the headless screenshot example therefore never start a process on the host desktop.
- Tests that exercise launches install `LaunchRecorder`, which records each `DesktopLaunch` instead of starting it.

### Limits

- No `sh -c`, no shell interpolation, and no user-entered command strings.
- No path is concatenated into a command line.
- The two actions above are the only process launches this ADR allows. Other process execution needs a new ADR.

## Consequences

- The app gains a process-execution surface limited to these two launch paths.
- The `gio` crate links GLib and GIO system libraries. The implementing change adds them to the system package lists in `AGENTS.md`. Verify the latest stable `gio` version on crates.io when adding it.
- Terminal support depends on `xdg-terminal-exec` being installed. Users without it get the fallback list or a clear error.
- If the xdg-terminal-exec spec changes its flags, only the one isolated function changes.
