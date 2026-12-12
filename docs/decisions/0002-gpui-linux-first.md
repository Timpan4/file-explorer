# ADR 0002: GPUI renderer, Linux first

## Status

Accepted. Supersedes the Tauri and Svelte parts of ADR 0001.

## Context

The daily-driver target moved to Linux on the COSMIC desktop, where the stock file manager freezes on large folders and lacks split views. The Tauri build was Windows-only: every filesystem call lived in `crates/platform-windows` without `cfg` gates, so the workspace did not compile on Linux. A webview also adds an IPC hop and a second language between the filesystem and the pixels.

GPUI (through GPUI Kit, originally pinned to `=0.12.0`, now `=0.13.0`) renders on the GPU from Rust, runs natively on Wayland with fractional scaling, and ships the controls an explorer needs: text input, virtualized lists, scrollbars, menus, and a command palette.

## Decision

- Replace Tauri and Svelte with a GPUI app in `crates/app`.
- Split the old core into `crates/core` (pure model, no IO) and `crates/fs` (blocking IO, run on background executors).
- Linux first. Windows comes later behind the same crates; `crates/platform-windows` stays out of the workspace until then.
- Keep ADR 0001's rules that still apply: Rust owns sorting, filtering, and file operations; no shell execution surface beyond opening a file with the system default handler; expensive enrichment stays off the navigation hot path.

## Consequences

- GPUI is pre-1.0 and changes weekly. Upgrades go through the pinned `gpui-kit` version, one bump at a time.
- Shell integration (icon themes, trash, mounts, context menus) is app code on each platform.
- The Bun, TypeScript, and Tauri toolchains leave the repo; CI runs Cargo only.
