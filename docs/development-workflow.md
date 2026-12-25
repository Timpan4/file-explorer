# Development workflow

## Toolchain

Use a stable Rust toolchain with `rustfmt` and `clippy`. CI installs both. The workspace uses Rust edition 2024. The root `Cargo.toml` sets the minimum `rust-version`.

Install the system packages in the [README](../README.md#build-and-run) before the first build.

The root Cargo.lock is authoritative for all workspace crates. Use locked builds and tests. The [package builder](release.md) includes this lockfile and the GPUI patch.

## Commands

Run the app with a folder:

```sh
cargo run --release -p file-explorer -- ~/some/folder
```

Run the checks:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Render the workspace offscreen and check it visually:

```sh
cargo run -p file-explorer --example screenshot -- ~/dev /tmp/shot.png --select 3
```

The example takes `--size WxH`, `--scale F`, `--light`, `--select N`, and `--filter TEXT`.

## Local verification bundle

Before hand-off, run the three checks above. They match the Ubuntu job in CI. For a Linux release, also exercise the [private Wayland tests](cosmic.md#isolated-verification), [package upgrade](release.md) and [performance harness](performance.md).

## Continuous integration

`.github/workflows/ci.yml` runs on pull requests to `main` and on pushes to `main`. Changes that only touch Markdown skip it.

- Ubuntu: installs the system libraries, then runs `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked`. A last step runs the ignored cross-mount test from that same build. It filters by test name only, because `-p` or `--test` can recompile the dependencies.
- Windows: runs `cargo test -p file-explorer-core -p file-explorer-fs --locked`. The GPUI app is Linux-first, so the job only checks the portable crates.
- Both jobs build against the committed `Cargo.lock`, restore a Cargo cache keyed by OS, toolchain, manifests (including the root build profiles), and lockfile, and stop at an explicit timeout.

## Dependency policy

Use the latest stable version by default. Before adding, upgrading, or recommending a dependency, verify its current stable version from an authoritative source. Use `cargo search` or `cargo info`, or the crates.io page.

- GPUI Kit is pinned to `=0.13.0` in the workspace. Upgrade it in one deliberate step, because GPUI changes often ([ADR 0002](decisions/0002-gpui-linux-first.md)).
- Before using a GPUI Kit API, read its source in the cargo registry (`gpui-kit-0.13.0`, `gpui-component-0.13.0`, `gpui-base-0.13.0`, and `gpui-pre-0.3.16`). Do not invent APIs.

If the latest stable version conflicts with a project constraint, choose the newest compatible version and record why.

## Testing standard

Tests prove behavior, contracts, or invariants. Avoid tests that only mirror implementation branches.

- Unit tests sit in `#[cfg(test)]` modules next to the code. `crates/fs` tests use `tempfile` for real directories.
- `crates/app` integration tests are modules of one binary, `crates/app/tests/app/main.rs`. Add a module there instead of a new file in `tests/`, because each test target links its own copy of GPUI. Run one module with `cargo test -p file-explorer --test app rename::`.
- `crates/core` tests cover projection order, selection math, history, and natural ordering. These are pure, so they run fast and need no fixtures.
- `crates/fs` tests cover listing kinds, metadata, folder creation collisions, rename validation, and the user-dir and mount parsing in places.
- Use focused examples for regressions and user-visible behavior.
- Use property-style tests for deterministic logic with compact invariants, such as sort specs and selection ranges.

Before adding a test, check whether an existing test already fails on the same break.

## Verification by change

- Docs-only: check links and headings. No cargo run is needed.
- `crates/core` or `crates/fs` change: run `cargo test -p file-explorer-core -p file-explorer-fs`.
- `crates/app` behavior change: run the app on a real folder and smoke test the affected flow.
- `crates/app` visual change: render the screenshot example and look at the output.
- Before hand-off: run the full verification bundle once, on the finished change. Repeat only the checks that a later edit affects.

If a check cannot run locally, report the blocker and what remains unverified.

## Manual smoke areas

For changes to the app, check the affected path:

- launch the app on a normal folder
- open a large folder and confirm the list scrolls without a stall
- sort by each column, and filter by name
- refresh the same folder and confirm the rows stay visible
- select with the mouse and with the keyboard, including with no focused row
- navigate quickly through several folders and confirm the last one wins
- enter a path that is not a folder, and open a folder that cannot be read, and confirm the error names the action and the path

## Tracking

When work completes a roadmap or TODO item, update [ROADMAP.md](../ROADMAP.md) or [TODOS.md](../TODOS.md) in the same change. Do not tick items early.
