# ADR 0014. Window sessions

Accepted. Extends ADRs 0005, 0008 and 0011.

## Context

A primary window saving itself loses secondary windows on exit. Each window must contribute without competing writers, regardless of tab detaches, closing order or session age.

## Decision

Keep one atomic session file, one writer and one application-owned ordered collection of window snapshots. The original top-level fields remain the first window. Additional windows use an optional array of the same layout records. No expiry. Keep raw paths, panel trees, locks and the active tab and panel per window. Store a scroll anchor when available. Leave selection, typed filters, geometry and back/forward history transient. The compositor places the windows.

Ordinary window closure removes that window while others remain. Preserve the final window for the next launch. Explicit application quit preserves all open windows. An unclean shutdown restores the last published set. Publish nothing from a partially restored set. Restore deferred tabs lazily. Prefer the deepest valid local or archive folder on missing paths. Preserve offline mount targets for retry. Save the mount root and its filesystem UUID when GIO provides one. Do not retain a server URI or authentication material. Require a matching mount before reusing a tab bound to that drive. A root without a UUID cannot identify a device after disconnect or restart. Keep its saved tab offline until the user explicitly accepts the current mount at that root with F5. Do not carry the old selection into a replacement. Invalid records produce a warning, with the unreadable-store protection of ADR 0005. Disabling session restore bypasses loading and saving the session and leaves the previous file available. Revoke outstanding writes at the final rename so a worker that already took a snapshot cannot publish after this change. Decode windows, named layouts and tabs independently. Promote a readable secondary window if the primary is corrupt. Ignore invalid scroll offsets and drop tabs whose mount identity cannot be decoded.

## Consequences

Existing single-window sessions and named layouts remain usable. Older versions can only restore the first window. Session writes include all changed window state as one unit.
