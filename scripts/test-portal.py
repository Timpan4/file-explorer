"""Exercise the installed XDP frontend and the test backend on the private bus."""
import os
import subprocess
import sys
from pathlib import Path
from gi.repository import Gio, GLib

if not __debug__:
    raise SystemExit("Run this integration test without Python optimization")
root = Path(os.environ["HOME"])
display = os.environ["EXPLORER_TEST_DISPLAY"]
if (root.parent != Path("/tmp") or not root.name.startswith("explorer-portal.")
        or os.environ["XDG_RUNTIME_DIR"] != str(root)
        or os.environ["WAYLAND_DISPLAY"] != "wayland-test"
        or not display.startswith(":") or not display[1:].isdigit()
        or "DISPLAY" in os.environ):
    raise SystemExit("Expected the isolated Weston test display and temporary home")
folder = root / "files"
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
variant = GLib.Variant
desktop = "/org/freedesktop/portal/desktop"
frontend = "org.freedesktop.portal.Desktop"
backend = "org.freedesktop.impl.portal.desktop.fileexplorer"


def cancel_backend():
    loop = GLib.MainLoop()
    handle = desktop + "/request/isolated/close"
    result = []
    errors = []
    def created(*_args):
        try:
            bus.call_sync(backend, handle, "org.freedesktop.impl.portal.Request", "Close", None,
                          None, Gio.DBusCallFlags.NONE, 3000, None)
        except Exception as error:
            errors.append(error)
            loop.quit()

    def finished(b, pending):
        try:
            result.append(b.call_finish(pending).unpack())
        except Exception as error:
            errors.append(error)
        finally:
            loop.quit()

    sub = bus.signal_subscribe(backend, "org.freedesktop.impl.portal.Request", "Created", handle, None,
                               Gio.DBusSignalFlags.NONE, created)
    bus.call(backend, desktop, "org.freedesktop.impl.portal.FileChooser", "OpenFile",
             variant("(osssa{sv})", (handle, "org.example.Test", "", "Choose", {})),
             None, Gio.DBusCallFlags.NONE, 5000, None, finished)
    loop.run()
    bus.signal_unsubscribe(sub)
    if errors:
        raise errors[0]
    assert result == [(1, {})], result
    print("Request.Close passed", flush=True)


# A second disposable bus lets the harness exercise the frontend-only API.
if sys.argv[1:] == ["--private-frontend"]:
    status, = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                            "org.freedesktop.DBus", "RequestName", variant("(su)", (frontend, 4)),
                            None, Gio.DBusCallFlags.NONE, 3000, None).unpack()
    if status != 1:
        raise SystemExit("Expected a fresh private bus with no frontend")
    cancel_backend()
    raise SystemExit(0)

# Regular application clients must go through the desktop portal.
denied = bus.call_sync(backend, desktop, "org.freedesktop.impl.portal.FileChooser", "OpenFile",
                       variant("(osssa{sv})", (desktop + "/request/isolated/foreign",
                                                "org.example.Test", "", "Choose", {})),
                       None, Gio.DBusCallFlags.NONE, 5000, None).unpack()
assert denied == (2, {}), denied


def check(method, token, options, keys, expected):
    loop = GLib.MainLoop()
    result = []
    ready = []
    errors = []
    path = desktop + "/request/" + bus.get_unique_name()[1:].replace(".", "_") + "/" + token

    def responded(_bus, _name, _path, _iface, _signal, params):
        result.append(params.unpack())
        loop.quit()

    def send():
        if os.environ.get("EXPLORER_TEST_SHOTS") and root.name.startswith("explorer-portal."):
            # Ready confirms focus and listing. Give Weston's opening animation
            # time to settle before taking an optional diagnostic screenshot.
            settle = GLib.MainLoop()
            GLib.timeout_add(260, settle.quit)
            settle.run()
            output = Path(os.environ["EXPLORER_TEST_SHOTS"]) / (token + ".png")
            subprocess.run(["import", "-display", os.environ["EXPLORER_TEST_DISPLAY"],
                            "-window", "root", str(output)], check=True)
        for chord in keys if isinstance(keys[0], list) else [keys]:
            subprocess.run([root / "input", *chord], check=True)
        return False

    def on_ready(*_args):
        ready.append(True)
        try:
            if token == "open_folder":
                try:
                    bus.call_sync(backend, path, "org.freedesktop.impl.portal.Request", "Close",
                                  None, None, Gio.DBusCallFlags.NONE, 3000, None)
                except GLib.Error as error:
                    if "AccessDenied" not in str(error):
                        raise
                else:
                    raise AssertionError("A different client closed the portal's request")
            send()
        except Exception as error:
            errors.append(error)
            loop.quit()

    subs = [
        bus.signal_subscribe(frontend, "org.freedesktop.portal.Request", "Response", path, None,
                             Gio.DBusSignalFlags.NONE, responded),
        bus.signal_subscribe(backend, "org.freedesktop.impl.portal.Request", "Ready", path, None,
                             Gio.DBusSignalFlags.NONE, on_ready)
    ]
    options.update(handle_token=variant("s", token),
                   current_folder=variant("ay", os.fsencode(folder) + b"\0"))
    subprocess.run([root / "input"], check=True)
    handle, = bus.call_sync(frontend, desktop, "org.freedesktop.portal.FileChooser", method,
                            variant("(ssa{sv})", ("wayland:unavailable" if token=="save" else "", "Pick", options)), None,
                            Gio.DBusCallFlags.NONE, 5000, None).unpack()
    assert handle == path, (handle, path)
    timer = GLib.timeout_add_seconds(7, lambda: loop.quit())
    loop.run()
    for sub in subs:
        bus.signal_unsubscribe(sub)
    if errors:
        raise errors[0]
    assert ready, f"{method} picker never became ready"
    assert result, f"{method} did not complete"
    GLib.source_remove(timer)
    status, data = result[0]
    if expected is None:
        assert status == 1, (method, result)
    else:
        assert status == 0 and data["uris"] == [(folder / p).as_uri() for p in expected], (method, result)
    print(method, token, "passed", flush=True)
    return data


check("OpenFile", "open_folder", {"directory": variant("b", True)}, ["Control_L", "Return"], [""])
check("SaveFile", "save", {"current_name": variant("s", "new.txt")}, ["Return"], ["new.txt"])
check("SaveFiles", "many", {"files": variant("aay", [b"a file.txt\0", b"second\0"])},
      ["Control_L", "Return"], ["a file (1).txt", "second"])
check("OpenFile", "cancel", {}, ["Escape"], None)

# Exercise file selection and the real desktop portal's type conversions, not
# just the backend. The second fixture is also used by the drag test.
(folder / "second #2.txt").write_text("another sample")
(folder / "subfolder").mkdir()
(folder / "skip.png").write_text("excluded by filter")
text_filter = ("Text", [(0, "*.txt")])
data = check("OpenFile", "multiple", {
    "multiple": variant("b", True),
    "filters": variant("a(sa(us))", [("Images", [(1, "image/*")]), text_filter]),
    "current_filter": variant("(sa(us))", text_filter),
    "choices": variant("a(ssa(ss)s)", [("extra", "Extra", [], "false")]),
}, [["F6"], ["Control_L", "a"], ["Alt_L", "c"], ["Return"]], ["a file.txt", "second #2.txt"])
assert data["current_filter"] == text_filter, data
assert data["choices"] == [("extra", "true")], data
(folder / "subfolder").rmdir()
(folder / "skip.png").unlink()
(folder / "second #2.txt").unlink()
assert [p.name for p in folder.iterdir()] == ["a file.txt"]
assert (folder / "a file.txt").read_text() == "original"
