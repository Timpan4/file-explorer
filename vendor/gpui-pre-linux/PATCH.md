# Wayland drag icon patch

This directory contains the published source and Apache 2.0 license of [gpui-pre-linux 0.3.16](https://crates.io/crates/gpui-pre-linux/0.3.16), Zed revision `344bcda06a42124147911e689684d48a8853ef6b`. Registry bookkeeping and the generated lockfile are omitted. The workspace lockfile pins its dependencies.

Only two upstream files differ. The normalized Cargo manifest enables the workspace's drag icon library on Linux Wayland. In `src/linux/wayland/client.rs`, the existing file drag uses the prepared icon if available. The source owns its lifetime. No other request, input handling or X11 behavior changes.

See [ADR 0012](../../docs/decisions/0012-wayland-drag-icon.md). When upgrading GPUI Kit, compare against the matching published crate, check if it supports native icons, and retire the patch if possible. Test a real drag outside the window before shipping.
