# PR and agent checklist

Run this before opening a PR or marking an agent task done.

## Verification

- [ ] `cargo fmt --all --check` passes.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes.
- [ ] `cargo test --workspace` passes.
- [ ] A `crates/core` or `crates/fs` change has a test for the invariant it touches, and the test passes.
- [ ] A visual change was rendered with the screenshot example and looked at.
- [ ] A behavior change was run on a real folder, and the affected flow works.
- [ ] CI is green on Ubuntu and Windows for a PR.

## Architecture

- [ ] `crates/core` has no IO and no GPUI dependency.
- [ ] `crates/fs` has no GPUI dependency and holds no UI state.
- [ ] `crates/app` sorts and filters through `core`, and does not touch the filesystem directly. Filesystem calls run in `cx.background_spawn`.
- [ ] Background loads carry their generation. Stale results are dropped.
- [ ] Key bindings are in `actions.rs`. List actions bind in `FileList`, and window actions bind in `Workspace`.
- [ ] Platform-specific code stays out of the workspace crates until the Windows port.
- [ ] No `unwrap()` on a `Result` outside tests.

## UX and performance

- [ ] Large lists use `uniform_list`.
- [ ] Same-folder refresh keeps the current rows visible.
- [ ] Loading and error states use stable slots, with no layout shift.
- [ ] No expensive enrichment runs on the first listing pass.
- [ ] Keyboard paths work, including with no focused row.
- [ ] Colors come from theme tokens.
- [ ] Errors name the failed action and the path.

## Organization

- [ ] New files follow [code-organization.md](code-organization.md).
- [ ] Files that cross the soft cap have a split plan.
- [ ] Superseded code is deleted.
- [ ] No duplicate handler, helper, or sort or filter path was added.

## Tracking

- [ ] Completed roadmap and TODO items are updated.
- [ ] Changes to a locked-in boundary have an ADR under [decisions/](../decisions/).
- [ ] Verification evidence is in the final response or the PR description.
