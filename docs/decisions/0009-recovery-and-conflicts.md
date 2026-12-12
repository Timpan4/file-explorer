# ADR 0009. Recovery, explicit replacement and folder merges

Accepted. Amends ADR 0003 and builds on ADR 0007.

## Context

Daily use needs recovery after Delete and a way to resolve collisions without duplicating whole trees.

## Decision

Keep Skip and Keep Both. Offer Replace only for eligible ordinary files, explicitly chosen by the user. Protect the old destination, publish without overwriting an unrelated arrival and retain the replaced version in Trash. A failed operation must report any retained copy or recovery path. Never silently turn a failed Trash operation into permanent removal. Merge directories by handling their children through the same conflict rules. Ignore no child failures. Do not follow destination links during recursive merges.

Undo records are local to the running app. For an inline edit keep the creation handle, or pin the source before a rename, and record only the verified result. Publish a new folder from private staging when possible. A filesystem unable to support that publication can create a folder directly without offering Undo. Verify identity before undoing a successful move or copy and refuse to overwrite a newer entry. A copied item goes to Trash when undone. Recover trashed items by their trash records, never by display name alone. Restores cannot replace new files. Empty Trash requires a second, explicit confirmation and applies only to the displayed snapshot. Keep long operations off the UI thread and guard close during mutations.

On Linux, pin the directories involved in a guarded mutation. Move a selected entry without overwriting into a private directory on the same filesystem and verify its identity again. Roll the actual entry back on failure. Never recursively clean a holding directory. If rollback is blocked, report where the entry remains. Use same-filesystem no-replace moves and XDG Trash records for displaced versions and Undo. Refuse when recoverability cannot be established. Use the mount identities of the selected entries and the actual Trash directories to decide which renames are possible. For a staged move, sync the new file and its destination directory before retiring the source. Keep merge parents pinned through child operations. Use verified same-mount Trash staging for ordinary deletion and cross-mount retirement too. Derive move history from publication itself. Keep rollback relative to the approved directory, even if its displayed path changed. Preserve permissions explicitly when reconstructing an empty folder. Track committed removals separately from retryable steps. Undo of a replacement holds the current version until the previous one is restored. Roll back the current version on a failed restore. Cancellation cannot split this operation.

Treat publication of a restored payload as the commit point, even when removing its metadata later fails. Verify the displayed descendants of a trashed tree before removing them. Decline to purge an incomplete snapshot or a tree whose parents cannot stage child removals. Exclude these from the confirmation count, keeping them available for restore. Validate remaining aliases of a hard-linked file against its post-unlink stamp. Allow cancellation between verified removals and report partial deletion. A partial merge reports what happened and refreshes the directories changed by completed children, independent of the last child's result.

Permission changes require an explicit owner execute toggle or three octal digits on one ordinary file or directory. Validate the original device, inode and change time on the descriptor before changing its mode. Do not follow links, elevate privileges or edit special permission bits. Show numeric ownership. Calculate SHA-256 only on request, checking for file changes and cancellation throughout.

Resolve the configured home data directory before entering its Trash subtree. Keep rejecting symlinks inside Trash. When several confirmed names share an inode, carry forward only the changes verified after our own rename or unlink, including link count and change time. Check the full source stamp immediately before an ordinary move. A cross-mount replacement verifies the published file again after syncing the destination directory and before retiring the source.

Retain the exact Trash record and payload stamps returned by a successful move. Resolve both Trash children from one validated root and sync the directories after publishing the payload. Report a durability failure after commit separately from a failed move. If only a cross-mount destination changes, retain the independent source restore. Revalidate original parent identities on Undo, including the new identities of folders recreated by the same Undo. For shared inodes, advance recorded stamps only across changes made by this job.

Use a verified private holding directory for same-mount moves and folder creation. Refuse unsafe staging or use the existing direct creation fallback without Undo. Recheck all ancestors of a confirmed deletion beneath the pinned root. Distinguish files kept in holding from files still at the source. When displaying Trash, compare each original path with the record read from the same descriptor used for its stamp.

## Consequences

Undo can refuse when files have changed. Partial work remains visible and recoverable. Folder merges are per-item operations, not an atomic replacement of a directory tree.
