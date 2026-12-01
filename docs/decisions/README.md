# Architecture decision records

ADRs capture decisions that should not change by accident during normal feature work.

## Current ADRs

- [0001: Rust-owned filesystem boundary](0001-rust-owned-filesystem-boundary.md). Partly superseded by ADR 0002. The rule that Rust owns filesystem behavior still applies.
- [0002: GPUI renderer, Linux first](0002-gpui-linux-first.md). The current decision.

## Add an ADR before changing

- crate boundaries: `core`, `fs`, `app`, and the platform crates
- destructive file operation behavior, such as delete, overwrite, or move
- shell or process execution, beyond opening a file with the system default application
- cross-platform backend abstractions
- plugin or extension execution model
- persistent storage of metadata, history, previews, hashes, or search indexes
- network, cloud, FTP/SFTP, or Git integrations that can affect navigation latency or credentials

Keep ADRs short: context, decision, consequences.
