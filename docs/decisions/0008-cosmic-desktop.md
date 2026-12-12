# ADR 0008. COSMIC desktop services and picker

Accepted. Extends ADRs 0004 and 0005 for Linux.

## Context

The folder MIME association, the FileManager1 bus name and the portal file chooser are independent. COSMIC's files applet provides desktop icons as well as a competing bus owner. Two independent explorer processes can overwrite the same session.

## Decision

Use an exclusive application name on the session bus for a single writer. Forward later launches to it. Resolve local paths and file URIs without converting native filenames through display text. A reveal selects in the parent and properties also opens the inspector. Preserve existing tabs, including locked ones. No bus means a standalone window.

Offer a separate, opt-in FileManager1 service. Only that explicit mode may request replacement of an existing replaceable owner. It forwards typed requests directly to a running GUI. When the GUI is absent, it starts the same executable only after creating a bounded worker to reap the child. Bound and time-limit metadata lookups independently of the GUI's shared worker pool. Resolve forwarded requests during startup. Gate delivery on a ready window with an explicit deadline. Both cold and forwarded requests succeed only when a window accepts them. Use a private socket inherited on standard input to transfer the bounded URI list and receive a fixed acknowledgment on cold launch. Release admission at acknowledgment, failure or timeout and reap the child independently. Terminate an unacknowledged launcher only if the bus confirms it does not own the active application. A request with only failed targets returns an error. Properties accepts one parent folder per request. Leave desktop icons and the COSMIC package in place. Never launch a shell or treat a supplied URI as a command.

Provide a separate opt-in org.freedesktop.impl.portal.FileChooser backend using GPUI, registered only for this interface. The picker has no session writer. It returns explicit choices as file URIs and never writes an application's save data. Only the current desktop portal owner may start a picker or close its own request. Cancel requests when the owner disappears. Reuse parent discovery on the same display across requests. Report cancellation separately from failure. Admit at most 16 live requests per backend, from registration through cleanup. A close before the folder worker commits cancels creation. A later close waits for completion and ends the dialog without a selection, using response 2 to distinguish it from a cancelled creation. Preserve native filename bytes until the user edits the suggestion. Parent-window discovery is asynchronous and optional. XDG Desktop Portal keeps responsibility for sandbox document grants. Keep the two services independent of window lifetimes and each other.

## Consequences

Installation and activation are explicit user choices. Applications using private dialogs can bypass the portal. Exercise the protocol on isolated buses without displacing the user's running desktop.
