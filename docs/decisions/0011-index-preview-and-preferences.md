# ADR 0011. Indexed search, previews and workspace preferences

Accepted. Extends ADRs 0004 and 0005.

## Context

Recursive on-demand search, image previews and a single session cover only part of daily navigation.

## Decision

Index names and paths locally under XDG cache on explicit request. Scope indexes to a chosen root, avoid linked trees and filesystem crossings, and keep a previous completed generation available until a replacement is ready. Indexes are rebuildable, contain no file contents and can be removed. An unreadable index can be forgotten explicitly from the index manager. Identify it by the generated cache ID and observed file state, so cleanup never deletes a newer rebuild or arbitrary files in the cache. A stale hit must still navigate through the normal listing. Keep ordinary folder search available without an index.

Store layout and view preferences in versioned local state, using the existing atomic writer. Treat cached thumbnails as bounded, disposable data. Keep user documents and portal requests out of preference records.

For optional PDF, video and audio previews use fixed local tools with typed arguments, no shell, restricted inputs, bounded output, cancellation and process cleanup. Never play audio automatically. Require Bubblewrap with private process, user and network namespaces and a read-only filesystem containing the selected decoder, system libraries and any necessary PDF font resources. Pass an already-open regular file on stdin. If sandbox setup or resource limits are unavailable, skip this preview. Read Git working tree status without running project hooks or user commands. Keep hashes, preview processing and repository discovery off the first listing pass.

A session records the split tree, divider positions and tab locks. Old sessions default to side-by-side panels. A separate preferences store owns named layouts, user shortcuts and a bounded list of folder display choices. Global shortcuts are validated before registration. A tab transfer retains the pane, including history, and binds its subscriptions to the new window. One application writer owns session publication. Revoke admission synchronously when restore is disabled and let a background worker drain an already admitted rename. Secondary windows cannot overwrite the primary layout while it is open.

Only use disk tiles in a verified private directory. Pin its directory descriptor for reads and publication. Use the same private, writable lock file for the cache probe and the staging slot, including on filesystems that require write access for exclusive locks. Recheck the open source revision after reading. Keep staging bounded across interruptions and coordinate final publication with revocation when caching is disabled.

## Consequences

An index has a visible refresh boundary. Native thumbnail and text previews still work without media packages. The user can opt out of extra repository and indexing work.
