# ADR 0008. COSMIC desktop services and picker

Accepted. Extends ADRs 0004 and 0005 for Linux.

## Context

The folder MIME association, the FileManager1 bus name and the portal file chooser are independent. COSMIC's files applet provides desktop icons as well as a competing bus owner. Two independent explorer processes can overwrite the same session.

## Decision

Use an exclusive application name on the session bus for a single writer. Forward later launches to it. Resolve local paths and file URIs without converting native filenames through display text. A reveal selects in the parent and properties also opens the inspector. Preserve existing tabs, including locked ones. No bus means a standalone window.

Offer a separate, opt-in FileManager1 service. Only that explicit mode may request replacement of an existing replaceable owner. It runs the same executable with typed open, reveal or properties requests when a window is needed. Leave desktop icons and the COSMIC package in place. Never launch a shell or treat a supplied URI as a command.

Provide a separate opt-in org.freedesktop.impl.portal.FileChooser backend using GPUI, registered only for this interface. The picker has no session writer. It returns explicit choices as file URIs and never writes an application's save data. Support request cancellation and report failure distinctly from cancellation. XDG Desktop Portal keeps responsibility for sandbox document grants. Keep the two services independent of window lifetimes and each other.

## Consequences

Installation and activation are explicit user choices. Applications using private dialogs can bypass the portal. Exercise the protocol on isolated buses without displacing the user's running desktop.
