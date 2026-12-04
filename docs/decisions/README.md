# Architecture decision records

ADRs capture decisions that should not change by accident during normal feature work.

## Current ADRs

- [0001: Rust-owned filesystem boundary](0001-rust-owned-filesystem-boundary.md). Partly superseded by ADR 0002. The rule that Rust owns filesystem behavior still applies.
- [0002: GPUI renderer, Linux first](0002-gpui-linux-first.md). The renderer decision. ADRs 0003 and 0004 extend it.
- [0003: Queued file operations](0003-queued-file-operations.md). Copy, cut, paste, conflicts, no-overwrite publish, and Trash retirement.
- [0004: Desktop process launch](0004-desktop-process-launch.md). Open With and Open in Terminal, with no shell execution.
- [0005: Persistent bookmarks and session](0005-persistent-bookmarks-and-session.md). Bookmarks in XDG config and session state in XDG state, as versioned JSON with atomic writes.
- [0006: Native file clipboard](0006-native-file-clipboard.md). Cross-app copy, cut, and paste through an in-process Wayland data-control source, with no helper process and no GPUI fork.
- [0007: Batch rename](0007-batch-rename.md). Live preview, blocking conflicts, dependency-ordered `NOREPLACE` renames with rollback, and an in-memory undo of the last batch.

## Add an ADR before changing

- crate boundaries: `core`, `fs`, `app`, and the platform crates
- destructive file operation behavior, such as delete, overwrite, or move
- shell or process execution, beyond opening a file with the system default application
- cross-platform backend abstractions
- plugin or extension execution model
- persistent storage of metadata, history, previews, hashes, or search indexes
- network, cloud, FTP/SFTP, or Git integrations that can affect navigation latency or credentials

Keep ADRs short: context, decision, consequences.
