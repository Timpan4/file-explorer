# Hygiene

Keep the codebase free of dead, duplicate, and orphaned code.

## Orphan files

An orphan file is a source file with no `mod` declaration or import from production code. Tests and deliberate examples do not count.

- Delete orphan files in the same change that creates or discovers them.
- Do not keep reference copies. Git history is the reference.
- Do not leave renamed stubs unless an external consumer depends on the old path.

## Superseded code

When a change replaces a function, type, or module:

- Delete the predecessor in the same change.
- Remove commented-out blocks and placeholder exports.
- Keep transition shims only with a real compatibility reason.

## Duplicate implementations

Avoid parallel versions of the same concept, such as:

- list row rendering
- key bindings or action handlers for the same action
- path formatters
- sort or filter logic outside `crates/core`
- two implementations of one filesystem operation

If duplication is intentional during a migration, document the endpoint and keep the overlap short-lived.

## Dead code

- Delete unused imports, unused items, unreachable branches, and commented-out blocks.
- Do not suppress Rust dead-code warnings without a written reason.
- Do not silence lints to keep dead paths compiling.

## Comments

Keep comments only for non-obvious invariants, external constraints, and safety contracts. Delete comments that narrate the code.

## Allowed

- TODO comments tied to a roadmap item, an ADR, or a follow-up task. The `TODO(windows)` in `crates/fs/src/ops.rs` is an example.
- Disabled capability flags wired for a documented future feature.
- Small fixtures or examples when they prove a reusable contract.
