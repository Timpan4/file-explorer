# Agent Guide

A keyboard-first, Linux-first desktop file explorer written in Rust on GPUI (through GPUI Kit). The product target is a fast, panel-and-tab explorer in the spirit of File Pilot. Windows follows later behind the same boundaries ([ADR 0002](docs/decisions/0002-gpui-linux-first.md)).

Before implementation changes, skim the [docs index](docs/README.md) and the ADRs in `docs/decisions/`.

## Architecture

| Crate | Owns | Must not |
| --- | --- | --- |
| `crates/core` (`file-explorer-core`) | Pure model: `Entry`, sorting, filtering (`project`), `Selection`, `History`, natural ordering | Do IO or depend on GPUI |
| `crates/fs` (`file-explorer-fs`) | Blocking filesystem IO: two-pass listing, metadata, places, create/rename/trash | Depend on GPUI or hold UI state |
| `crates/app` (`file-explorer`) | GPUI views (`Workspace`, `Pane`, file list), actions and key bindings, background task orchestration | Sort, filter, or touch the filesystem directly |
| `crates/platform-windows` | Tauri-era Windows shell code, kept for the Windows port | Join the workspace before the port |

- `Pane` owns one tab's state: history, listing, projected rows, selection, load generation, cancel flag.
- `Workspace` owns tabs, the address and filter inputs, the sidebar, and routes actions to the active pane.
- Filesystem calls run in `cx.background_spawn`. Results carry the load generation; stale results are dropped. File transfers are the exception: they can block for minutes (or on a conflict prompt), so they run on their own `file-transfer` thread and never hold a shared background worker.
- Listing is two-pass: names and kinds first (no `stat`), then sizes and dates. Keep expensive enrichment (icons, thumbnails, Git, previews, search indexes) off the first pass and cancelable.
- Same-folder refresh keeps the current rows visible and swaps in one step. Selection carries across refresh by entry name.

## GPUI Kit rules

- Depend on `gpui-kit` only (pinned `=0.13.0` in the workspace). GPUI is `use gpui_kit::*`.
- Never invent an API. Check the source under `~/.cargo/registry/src/index.crates.io-*/gpui-kit-0.13.0`, `gpui-component-0.13.0`, `gpui-base-0.13.0`, and `gpui-pre-0.3.16`.
- Use theme tokens (`cx.theme()`), not literal colors.
- Large lists use `uniform_list` with a `UniformListScrollHandle`. Repeated elements get domain-derived ids (entry names, entity ids), not loop indexes where avoidable.
- Bindings live in `crates/app/src/actions.rs`. List actions bind in the `FileList` context, window actions in `Workspace`.

## UX rules

- Keyboard first: every action reachable from the keyboard; arrow keys work with no focused row.
- Do not auto-select the first row on load.
- Compact, quiet, dense. Surfaces follow the five layers in [DESIGN.md](DESIGN.md): a frosted window sheet, a faintly frosted content well, lit opaque edges on raised and floating surfaces. Chrome fills and lines come from `Glass::of(cx)`. No in-window blur, gradients, or decorative cards.
- Motion is short and purposeful, built with the `motion` helpers from theme motion tokens. Exits, hover, and selection are instant.
- Follow the system light/dark appearance.
- Transient states (loading, errors) render in stable slots without layout shift.
- Errors name the failed action and path, not internals.

## Verification

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --release -p file-explorer -- ~/some/folder
```

While iterating, run only the tests for the code you touched. Run the workspace commands above once, on the finished change. Run one Cargo build at a time.

Visual changes: render a screenshot offscreen and look at it. Skip `--release`: dev builds optimize the dependencies and rebuild faster.

```sh
cargo run -p file-explorer --example screenshot -- ~/dev /tmp/shot.png --select 3
```

The [desktop, portal and install harnesses](docs/cosmic.md#isolated-verification) run on the dev binary that `cargo test` already built. Do not make a release build for them.

System packages on Arch: `wayland libxkbcommon vulkan-icd-loader fontconfig glib2`. On Debian/Ubuntu: `libwayland-dev libxkbcommon-x11-dev libvulkan-dev libfontconfig-dev libxcb1-dev libglib2.0-dev`.

## Implementation style

- Prefer existing patterns. Keep changes scoped.
- Model state in `core` types first; keep views thin.
- No `unwrap()` on `Result` outside tests.
- Comments only for non-obvious invariants.
- Verify new dependency versions on crates.io before adding them.

## ADR triggers

Write an ADR before changing: the crate boundaries above, destructive file operation behavior, shell or process execution, persistent storage of metadata/history/indexes, plugin execution, or network/cloud integrations.

## Git workflow

Run `git branch --show-current` before git writes. On `gitbutler/workspace`, use `but` for all writes. Otherwise use non-destructive git. Branch names: `feat|fix|refactor|docs|test|chore|perf/<2-6-word-slug>`. One concrete outcome per commit subject. No AI or coauthor attribution.
