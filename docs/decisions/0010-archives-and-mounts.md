# ADR 0010. Archive export, removable media and network mounts

Accepted. Extends ADRs 0003 and 0004.

## Context

Archive member paths in the browser are virtual. Mounted volumes may appear and disappear independently of the current listing.

## Decision

Keep archive navigation read-only. Export ordinary files and directories through private staging and no-replace publication. Reject traversal, links, special files, ambiguous names and resource-limit violations. A member opened in its normal handler gets a real extracted copy outside the archive. Make the copy's lifetime clear. Create archives through a new output file, never by updating the original in place. Use the same entry, name, depth and decoded-size limits for ZIP creation and extraction. Pin the input tree and reject link traversal. Check the archive descriptor before and after reading. A single-member export validates the chosen path and rejects duplicates and conflicts along that path. Unrelated records cannot be written. Full extraction validates every record.

Use GIO on Linux for mounts and volume operations. Refresh visible drives as the system changes. Only initiate an SMB or SFTP connection on a user action. Delegate authentication and trust decisions to the desktop, retain no passwords, and hand the existing filesystem model only real local paths, including GVfs FUSE paths. Unsupported backends and disconnected mounts produce actionable errors.

GVolumeMonitor needs a main thread and the default GLib context. Run it in the same binary's private volume mode with a bounded command stream on inherited pipes. The worker exits on EOF. It accepts typed mount actions only. Authentication challenges are answered in a masked input and forwarded to the pending GIO operation only, with password saving disabled. Never log the responses. Unsupported trust challenges must fail closed.

## Consequences

Network support depends on installed GVfs backends. Remote protocols are not part of the listing model. Mutations use the same safeguards as local copies and can be refused by a backend lacking those operations.
