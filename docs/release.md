# Releases

The project does not publish release artifacts yet. The release process is not defined. This page lists the readiness gate that a release candidate must pass, and it will gain a maintainer flow once the distribution format is chosen.

## Release readiness

A release candidate should have:

- passing `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`
- a passing release build: `cargo build --release -p file-explorer`
- a passing `desktop-file-validate packaging/linux/file-explorer.desktop` when the desktop entry changed (the tool comes from the `desktop-file-utils` package)
- a manual smoke test of the app on Linux, using the flow in [development workflow](development-workflow.md#manual-smoke-areas)
- updated [roadmap](../ROADMAP.md) and [TODO](../TODOS.md) tracking for completed scope
- no known navigation, refresh, or file-operation regressions

## Publishing checklist

Before a release is published:

- Confirm the release build starts and opens a normal folder.
- Confirm navigation works in the home folder and in a large folder.
- Confirm trash and new-folder actions behave as expected if they changed.
- Confirm a missing or unreadable folder shows an error that names the folder.
- Confirm no debug-only setting is enabled by default.

## Linux packaging

The desktop entry is at `packaging/linux/file-explorer.desktop`. It runs `file-explorer` from `PATH`, and it declares `inode/directory` as its folder MIME type. The [README](../README.md#install-on-linux) has the install steps: `cargo install`, copying the entry into `~/.local/share/applications/`, and `xdg-mime default file-explorer.desktop inode/directory`.

The packaging format is not chosen. The Windows and macOS builds are not decided either.
