# ADR 0015. Arch distribution

Accepted. Extends ADRs 0004 and 0008.

## Context

An executable copied into a home directory has no package ownership or upgrade path. The current desktop choices must remain per user.

## Decision

Build a local Arch package with makepkg from a versioned source snapshot and the workspace lockfile, including the pinned GPUI patch. Use system paths for the binary, desktop entries, icon, FileChooser descriptor, on-demand D-Bus service and documentation. Do not rewrite users' defaults or restart desktop services in a package hook. Provide an explicit, backed-up per-user switch for COSMIC including migration of the old user-local launchers. Never silently remove or replace a separate executable on PATH.

Serialize user installs, migrations and restores using a lock in the user state directory. Record the original and planned contents and permissions before publishing any change. An interrupted transaction can then restore each managed file still in its installed state and leave already restored files alone. Render managed preferences from those saved originals and recheck each destination immediately before publication. Preserve explicit picker and directory handler fallbacks in their original order and keep existing MIME file permissions. Check staged bytes against the recorded plan. Publish new files without overwriting an arrival. For existing entries exchange the staged file with the old one, then check the displaced entry against the snapshot before discarding it. For removal, move the entry aside first and make the same check. If an external edit is found, put it back without discarding another edit or report its saved path. Do not rely on an editor sharing the installer lock. Automatic rollback only reverses changes attempted by this transaction and skips later external edits. Reject other edits before a manual restore. Identify a previous local binary by its package or installer digest, or by the documented Cargo installation and matching application identity. A launcher alone is insufficient.

## Consequences

Pacman owns system artifacts, supports local upgrades and can remove them without touching personal state. Verify package contents, program startup, desktop integration and an upgrade in a disposable root before a live install.
