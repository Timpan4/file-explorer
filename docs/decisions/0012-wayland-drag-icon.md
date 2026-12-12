# ADR 0012. Native Wayland drag labels

Accepted. Extends ADRs 0002 and 0008. The clipboard in ADR 0006 stays independent.

## Context

GPUI hands the gesture to Wayland when the pointer leaves a window. The Linux backend in gpui-pre-linux 0.3.16 always passes a null icon to wl_data_device.start_drag. GPUI Kit exposes files and their directory flags at this boundary. Only the backend owns the data device, implicit grab and source lifetime.

## Decision

Keep GPUI Kit as the app's sole GPUI dependency. Carry a pinned crates.io patch of the Linux backend with the original license. The patch passes an optional icon surface to the existing drag request and retains it through finish or cancellation. File payloads remain URI lists. A tab adds a fresh per-gesture MIME marker. The receiver checks the marker against the active source before moving the live pane.

A small Linux-only library supplies the label shared by the app and that backend. The app supplies theme colors and text for a file, selection or tab. The pending label is a weak reference scoped to the current UI thread and the GPUI drag view. The backend consumes it once. It paints one bounded, scale-aware, premultiplied image into anonymous memory. The compositor moves the surface. Failure to create an icon leaves file transfer available. No extra seat, pointer grab, helper process or persisted state is needed.

The FileManager1 helper keeps the executable location it resolved on startup. It launches that same path after atomic upgrades so a running service can open the updated application.

The benchmark may use the same Linux bridge to observe one renderer submission on the current thread. Restrict this observer to development builds with the benchmark feature. It keys the next draw to the window surface. A compositor callback without a successful renderer submission invalidates the run.

## Consequences

The native image adds a build dependency on Pango and Cairo. Verify a visible label beyond the source window in a private Wayland compositor and verify delivery to a separate client. On GPUI upgrades review the local patch and remove it when GPUI supports native drag images.
