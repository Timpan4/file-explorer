# Contributing

This is a keyboard-first, Linux-first file explorer in Rust on GPUI. Keep the crate boundaries intact. `crates/core` is pure. `crates/fs` does blocking IO. `crates/app` renders state and orchestrates background work.

## Read first

Before changing code, read:

- [README.md](README.md) for build steps and current state.
- [docs/product-vision.md](docs/product-vision.md) for product direction.
- [docs/architecture-blueprint.md](docs/architecture-blueprint.md) for crate boundaries and state ownership.
- [docs/development-workflow.md](docs/development-workflow.md) for checks and testing expectations.
- [docs/handbook/README.md](docs/handbook/README.md) for organization and hygiene rules.
- [AGENTS.md](AGENTS.md) for the GPUI Kit rules and the UX rules.

For UI work, also read [DESIGN.md](DESIGN.md).

## Setup

Install a stable Rust toolchain with `rustfmt` and `clippy`, plus the system packages in the [README](README.md#build-and-run). Then run:

```sh
cargo run --release -p file-explorer -- ~/some/folder
```

Checks:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Pull requests and pushes to `main` run `.github/workflows/ci.yml`. The Ubuntu job runs the three checks above, with `--locked` on Clippy and the tests. The Windows job runs `cargo test -p file-explorer-core -p file-explorer-fs --locked`, because the GPUI app is Linux-first.

## Rules

- Keep each change focused on one outcome.
- Do not put filesystem work in `crates/app` views. Run it through `cx.background_spawn` and return results to the pane.
- Do not add IO or GPUI dependencies to `crates/core`.
- Check GPUI Kit APIs against the source in the cargo registry. Do not guess an API.
- Keep `gpui-kit` pinned. Upgrade it in one deliberate step.
- Keep large lists virtualized with `uniform_list`.
- Keep expensive enrichments off the navigation path.
- Preserve same-folder refresh: keep the current rows visible until the replacement is ready.
- Update [ROADMAP.md](ROADMAP.md) or [TODOS.md](TODOS.md) when tracked work lands.
- Add an ADR under [docs/decisions/](docs/decisions/) before changing a locked-in boundary. The triggers are listed in [docs/decisions/README.md](docs/decisions/README.md).

## Git workflow

Before any git write, check the current branch:

```sh
git branch --show-current
```

If the branch is `gitbutler/workspace`, use GitButler for all writes:

- use `but` for add, commit, push, branch, and PR operations
- use `but diff --no-tui` for diffs
- stay on `gitbutler/workspace`
- if `but` is unavailable or unclear, run `but --help`. Do not fall back to raw git writes

Otherwise, use non-destructive git. Branch names use `feat/`, `fix/`, `docs/`, `refactor/`, `test/`, `chore/`, or `perf/` with a 2 to 6 word kebab-case slug. Commit subjects state one concrete outcome. Do not add AI or coauthor attribution unless requested.

## Before hand-off

Run through [docs/handbook/pr-checklist.md](docs/handbook/pr-checklist.md). Report:

- what changed
- what checks ran
- what remains unverified

Docs-only changes need link and content review. They do not need a cargo build.
