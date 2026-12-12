# Wayland drag icon patch

This directory contains the published source and Apache 2.0 license of [gpui-pre-linux 0.3.16](https://crates.io/crates/gpui-pre-linux/0.3.16), Zed revision `344bcda06a42124147911e689684d48a8853ef6b`. Registry bookkeeping and the generated lockfile are omitted. The workspace lockfile pins its dependencies.

The normalized Cargo manifest enables the workspace drag icon library on Linux Wayland. In `src/linux/wayland/client.rs`, the data source owns the icon and offers a per-drag MIME marker for tab transfers. `src/linux/wayland/clipboard.rs` exposes the existing MIME lookup to the receiver. Only an offer containing the active marker can move a tab between Explorer windows. Ordinary drops use the URI list.

The Wayland window reports the renderer's draw result to the benchmark through the Linux bridge in `src/linux/wayland/window.rs`. This compiles to a no-op without the development feature. Check failed presentations as well as successful draws when updating the patch.

The Wayland window handle implementation also exposes its surface to a scoped lookup by Explorer’s parent-window adapter. This keeps the owning connection alive while picker requests share a registry and avoids constructing a backend from a borrowed pointer. See [ADR 0008](../../docs/decisions/0008-cosmic-desktop.md).

See [ADR 0012](../../docs/decisions/0012-wayland-drag-icon.md). When upgrading GPUI Kit, compare against the matching published crate, check if it supports native icons, and retire the patch if possible. Test a real drag outside the window before shipping.
