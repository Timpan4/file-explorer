# ADR 0007: Batch rename

## Status

Accepted. Extends the no-overwrite rename from [ADR 0003](0003-queued-file-operations.md) to many entries at once. Required because it changes destructive file operation behavior.

## Context

Single rename (`crates/fs/src/ops.rs`, `rename`) validates the name and publishes with `renameat2(RENAME_NOREPLACE)`, so it never overwrites. Renaming many entries in one step adds hazards that a single rename does not have:

- Two entries can be given the same new name, or a new name can belong to an entry outside the batch.
- New names can form chains and cycles. `a → b` while `b → c`, or a swap `a ↔ b`, cannot run in an arbitrary order without a collision.
- A failure halfway (permissions, a race with another process, a full disk) leaves the folder half renamed.
- The folder can change between the preview and the apply.
- A wrong rule can rename hundreds of files at once, so the user needs to see the result first and be able to take it back.

## Decision

### Scope

- Batch rename works on the selected entries of one folder. It renames in place. It never moves an entry to another folder, never recurses, and never targets unselected entries. "Concurrency limits" below states what that means when another process changes the folder during apply.
- `F2` with two or more entries selected opens batch rename. With one entry, `F2` keeps the inline rename. Batch rename is also in the command palette and the context menu.
- A symlink is renamed as a link. Its target is not followed.

### Rules and preview

- A pure function in `crates/core` turns the entries, in the list's visible order, and a rule into a plan: one row per entry with the old name, the new name, and a status. The rule has a name template with tokens for the original stem, the extension, and a counter with a start value and zero padding. It also has find and replace, either literal or as a regular expression, and a case change. By default the rule edits the stem and keeps the extension.
- The dialog shows the whole plan live as the rule changes. Each row is one of: unchanged, renamed, invalid, or conflicting. An invalid name fails the same checks as single rename (empty, `.` or `..`, `/`, or NUL). A conflicting name either duplicates another row's new name or names an existing entry outside the batch.
- Applying a rule never builds more than 64 KiB of intermediate text for one name. A rule that would, such as a long replacement at every match, makes the row invalid as too long. Each piece is checked before it is appended. A regular-expression replacement is checked against its longest possible expansion, every `$` reference counted as the whole match.
- Apply stays disabled while any row is invalid or conflicting. Conflicts are shown, never resolved automatically. There is no Keep Both and no overwrite. Unchanged rows are skipped.

### Apply

1. **Revalidate.** On the background executor, list the folder again. Confirm every source still exists with the identity from the pane listing's metadata pass, and that every target is either free or the current name of a source in the batch. If anything changed, nothing is renamed. The dialog shows the refreshed plan and names the entries that changed.
2. **Order.** Renames run in dependency order. A rename whose target is free goes first. A rename whose target is another source's current name waits until that source has moved. Only the entries in a cycle take a temporary name: a dot-prefixed sibling unique to the process and the batch, claimed with `NOREPLACE`. The other entries never get one.
3. **Publish.** Every step, including the moves to and from temporary names, uses `renameat2(RENAME_NOREPLACE)`. A collision with another process fails that step and never overwrites.
4. **Abort and rollback.** A failed step, or Cancel pressed during apply (checked between steps), stops the batch. The steps already done are reversed in reverse order, each with `NOREPLACE`. Without rollback failures, the outcome is all or nothing. A step that cannot be reversed is reported with both names and its error, so the user can see which entries were left renamed and where any temporary name remains.
5. **Report.** Success reports how many entries were renamed. Errors name the action, the folder, and the entry.

### Concurrency limits

Linux has no rename that runs only if the source is still a given inode. Between any identity check and its `renameat2`, another process can replace a selected name with a different entry, and the rename then moves that entry. The existing single rename has the same window, as do other file managers. This ADR narrows the window and detects the race. It does not claim to close it.

- Immediately before each step, the source name is checked again against the recorded device and inode. A mismatch fails the step before any rename.
- Immediately after each step, the new name is checked. If it holds a different identity than expected, the outcome is ambiguous: either the source was replaced after the check, so the step moved that replacement, or another process replaced the new name after the step. The app cannot tell which, so it does not move the entry it found there. The batch aborts, the steps before it roll back under the usual rules, and the report names both names and says the entry changed during the rename. Leaving an entry renamed is recoverable. Moving an entry the app did not rename is not.
- The same per-step checks apply to temporary-name steps, rollback, and undo. A rollback or undo step that finds a different identity stops at that step in the same way.
- An identity is the device, the inode, and the birth time when the listing provides one. The listing reads birth time with `Metadata::created()`, and Linux verification reads the same timestamp with `statx` and `STATX_BTIME`. Birth time distinguishes a new file that reuses a deleted file's inode. When birth time is unavailable in the listing, verification relies on device and inode.
- The pane listing's metadata pass records entry identities, including the identity of each symlink itself. The first pass still lists names and kinds. Until the dialog opens, selection is by name, as everywhere in the pane: a refresh or the metadata pass carries a selected name to whatever entry now holds it, and that entry's identity is the one the dialog binds. The dialog's checks protect the plan the user sees; they do not tell whether the file behind a selected name changed before the dialog opened. The metadata pass records no identity for a name whose type changed since the first pass, because the row no longer describes the entry. Batch Rename refuses to open while any selected entry still lacks its listing identity, and shows an error instead. The error says the details are still loading while the pass runs, and names the entry and asks for a refresh once it has finished. The dialog never fills in an identity by name after it opens, so the entries it verifies are the ones the user selected. Capture checks the current entries against those listing identities and keeps the identity it verified, including a birth time the listing lacked. A mismatch invalidates the row.
- `NOREPLACE` still guarantees that no step ever overwrites an existing name, whatever another process does.

### Undo

- After a successful batch, "Undo batch rename" reverses the most recent batch. It is held in memory only, is not persisted, and lasts until the app exits or another batch replaces it.
- Undo stores only the rows whose names changed. It checks that each renamed entry still exists under its new name with the same identity, and that every old name is free or held by another entry in the undo plan. If any check fails, undo changes nothing and names the entry that blocks it.
- Undo runs the inverse plan through the same order, publish, and rollback rules as Apply.

### Crate boundaries

- `core`: the rule, plan building, status checks, dependency ordering with cycle detection, and the inverse plan. No IO.
- `fs`: identity capture, revalidation, the `NOREPLACE` steps, cancel checks, and rollback. Unix-only parts are `cfg(unix)` until the Windows port.
- `app`: the dialog, the live preview, background apply and undo, and pane refresh with the selection carried to the new names.

## Consequences

- A crash in the middle of a cycle can leave a dot-prefixed temporary name in the folder. Its name identifies the batch, and the report from a failed rollback names it.
- Undo covers only the last batch and only until the app exits. A durable undo history would be persistent storage and needs its own ADR.
- Regular expressions add the `regex` crate to `crates/core`. Its matching runs in linear time, so a hostile pattern cannot stall the preview.
