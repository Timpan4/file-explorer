# ADR 0009. Recovery, explicit replacement and folder merges

Accepted. Amends ADR 0003 and builds on ADR 0007.

## Context

Daily use needs recovery after Delete and a way to resolve collisions without duplicating whole trees.

## Decision

Keep Skip and Keep Both. Offer Replace only for eligible ordinary files, explicitly chosen by the user. Protect the old destination, publish without overwriting an unrelated arrival and retain the replaced version in Trash. A failed operation must report any retained copy or recovery path. Never silently turn a failed Trash operation into permanent removal. Merge directories by handling their children through the same conflict rules. Ignore no child failures. Do not follow destination links during recursive merges.

Undo records are local to the running app. Verify identity before undoing a successful move or copy and refuse to overwrite a newer entry. A copied item goes to Trash when undone. Recover trashed items by their trash records, never by display name alone. Restores cannot replace new files. Empty Trash requires a second, explicit confirmation and applies only to the displayed snapshot. Keep long operations off the UI thread and guard close during mutations.

On Linux, pin the directories involved in a guarded mutation. Move a selected entry without overwriting into a private directory on the same filesystem and verify its identity again. Roll the actual entry back on failure. Never recursively clean a holding directory. If rollback is blocked, report where the entry remains. Use same-filesystem no-replace moves and XDG Trash records for displaced versions and Undo. Refuse when recoverability cannot be established. For a staged move, sync the new file and its destination directory before retiring the source.

Treat publication of a restored payload as the commit point, even when removing its metadata later fails. Verify the displayed descendants of a trashed tree before removing them. Decline to purge an incomplete snapshot. A partial merge reports what happened and refreshes the directories changed by completed children, independent of the last child's result.

Permission changes require an explicit owner execute toggle or three octal digits on one ordinary file or directory. Validate the original device, inode and change time on the descriptor before changing its mode. Do not follow links, elevate privileges or edit special permission bits. Show numeric ownership. Calculate SHA-256 only on request, checking for file changes and cancellation throughout.

## Consequences

Undo can refuse when files have changed. Partial work remains visible and recoverable. Folder merges are per-item operations, not an atomic replacement of a directory tree.
