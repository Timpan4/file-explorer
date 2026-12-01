# TODOs

Near-term work. [ROADMAP.md](ROADMAP.md) has the phases and what is already done.

## Immediate

- [ ] Wire rename: handle the `Rename` action (F2) and call `Pane::rename_entry`. This includes an inline editor.
- [ ] Move sort and filter projection off the foreground thread (`Pane::reproject` in `crates/app/src/pane.rs`).
- [ ] Clear the selection on an empty-space click.
- [ ] Plan a split for `crates/app/src/workspace.rs`, which is 611 lines and over the 500-line soft cap in [file size and split triggers](docs/handbook/file-size-and-split.md).

## Core

- [ ] Panels: a second pane beside the first.

## Navigation

- [ ] GoTo with recent folders.
- [ ] Path completion in GoTo.
- [ ] Command palette.
- [ ] Fuzzy filter.

## Maintenance

- [ ] Benchmark harness for the budgets in the roadmap.
- [ ] When the Windows port starts, replace the Windows `TODO` in `crates/fs/src/ops.rs`.
