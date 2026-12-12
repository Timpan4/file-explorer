"""Export a real GTK toplevel and check two related Explorer pickers."""
import os
import subprocess
import sys
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("GdkWayland", "4.0")
from gi.repository import Gio, GLib

root = Path(os.environ["HOME"])
if (not __debug__ or root.parent != Path("/tmp") or not root.name.startswith("explorer-parent.")
        or os.environ["XDG_RUNTIME_DIR"] != str(root)
        or os.environ["WAYLAND_DISPLAY"] != "wayland-parent-test" or "DISPLAY" in os.environ):
    raise SystemExit("Use the disposable parent display and bus from test-portal-parent.sh")

frontend = "org.freedesktop.portal.Desktop"
backend = "org.freedesktop.impl.portal.desktop.fileexplorer"
desktop = "/org/freedesktop/portal/desktop"
request = desktop + "/request/isolated/parent"
flags = Gio.DBusCallFlags.NONE


def owner():
    connection = Gio.DBusConnection.new_for_address_sync(
        os.environ["DBUS_SESSION_BUS_ADDRESS"],
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None, None)
    status, = connection.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                                   "org.freedesktop.DBus", "RequestName",
                                   GLib.Variant("(su)", (frontend, 4)), None, flags, 2000, None).unpack()
    assert status == 1, status
    return connection


def wait_for(predicate, description):
    loop = GLib.MainLoop()
    expired = []
    def timeout():
        expired.append(True)
        loop.quit()
        return False

    timer = GLib.timeout_add_seconds(5, timeout)
    context = loop.get_context()
    while not predicate() and not expired:
        context.iteration(True)
    if expired:
        raise AssertionError(f"Timed out waiting for {description}")
    GLib.source_remove(timer)


def exercise(display, binary):
    from gi.repository import Gtk, GdkWayland
    Gtk.init()
    parent = Gtk.Window(title="Parent fixture")
    parent.present()
    wait_for(lambda: parent.get_mapped() and parent.get_surface() is not None, "GTK toplevel")
    handles = []
    assert GdkWayland.WaylandToplevel.export_handle(
        parent.get_surface(), lambda _surface, handle, *_: handles.append(handle))
    wait_for(lambda: handles, "xdg-foreign export")
    events = []
    def receive(_, condition):
        line = display.stdout.readline().strip()
        events.append(line)
        return bool(line) and not condition & GLib.IO_HUP

    GLib.io_add_watch(display.stdout, GLib.PRIORITY_DEFAULT, GLib.IO_IN | GLib.IO_HUP, receive)
    client = owner()
    portal = subprocess.Popen([binary, "--portal"])
    try:
        subprocess.run(["gdbus", "wait", "--session", "-t", "4", backend], check=True)
        for attempt in range(2):
            outcomes = []
            def finished(connection, result, replies=outcomes):
                try:
                    replies.append(connection.call_finish(result).unpack())
                except GLib.Error as error:
                    replies.append(error)

            client.call(backend, desktop, "org.freedesktop.impl.portal.FileChooser", "OpenFile",
                        GLib.Variant("(osssa{sv})", (request, "org.example.Parent",
                                                     "wayland:" + handles[0], "Select", {})),
                        None, flags, 10000, None, finished)
            wait_for(lambda: events or outcomes, "compositor parent association")
            assert events, outcomes
            attached, count, imported = events.pop(0).split()
            assert (attached, count) == (b"attached", b"1") and int(imported) > 0
            if attempt == 0:
                client.close_sync(None)
            else:
                client.call_sync(backend, request, "org.freedesktop.impl.portal.Request", "Close",
                                 None, None, flags, 3000, None)
            wait_for(lambda: len(events) >= 2, "picker closure and xdg-foreign import destruction")
            assert sorted(events) == [b"closed", b"released " + imported], events
            events.clear()
            if attempt == 0:
                # A replacement frontend must be able to reuse this request path.
                client = owner()
            else:
                wait_for(lambda: outcomes, "Close reply")
                assert outcomes == [(1, {})], outcomes
            assert portal.poll() is None
        print("Parent attached twice on one display. Disconnect and Close both released the picker.")
    finally:
        portal.terminate()
        portal.wait(timeout=2)
        if not client.is_closed():
            client.close_sync(None)
        parent.destroy()


with subprocess.Popen([root / "display"], stdout=subprocess.PIPE, bufsize=0) as server:
    try:
        assert server.stdout.readline() == b"ready\n"
        exercise(server, sys.argv[1])
    finally:
        server.terminate()
