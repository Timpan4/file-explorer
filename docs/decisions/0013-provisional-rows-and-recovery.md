# ADR 0013. Provisional rows and recovery

Accepted. Extends ADRs 0002 and 0010.

## Context

Waiting for all names before the first paint hurts large or slow directories. A failed refresh can discard a perfectly good snapshot. An unmounted drive can leave a different directory at the same path.

## Decision

A cold directory read can publish one bounded prefix, filtered and sorted with the same view as the final result. This provisional order may change. The pane stays in the loading state. Only the complete listing commits pending renames, reveals, metadata and enrichment. Refreshes replace a complete snapshot atomically. Generation and view checks apply to both publications. All real file list projections run on a background executor.

Keep the last good rows on a failed refresh. Mark the path unavailable, show the error and a retry action, and prevent file actions against stale rows. A failed navigation must never expose the previous folder under the new address. Keep unavailable removable and network paths recognizable for retry. A reconnect refreshes affected tabs. Resolve saved paths when their tabs first load. Isolate potentially blocking mount reads from the shared executor with a bounded number of dedicated threads. Do not mount, authenticate, follow a replacement volume or perform any destructive recovery automatically.

## Consequences

The visible order can change once as the list grows. Measure first rows, full enumeration and enrichment separately. A slow or absent device must not prevent use of other panes.
