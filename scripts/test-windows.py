"""Check a Wayland tab handoff and session ownership on the isolated display."""
from pathlib import Path
import json
import os
import subprocess
from gi.repository import GLib, Gio
from PIL import ImageChops, ImageGrab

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
state = root / "windows"
os.environ["XDG_STATE_HOME"] = str(state)
session = state / "file-explorer/session.json"
session.parent.mkdir(parents=True)
folder = root / "tabs"
folder.mkdir()
for name in ("alpha","beta","gamma"):
    (folder / name).write_text(name)


def frame(tag):
    shot = ImageGrab.grab(xdisplay=display).convert("RGB")
    if os.environ.get("EXPLORER_TEST_SHOTS"):
        shot.save(Path(os.environ["EXPLORER_TEST_SHOTS"]) / (tag + ".png"))
    return shot


def settle(millis=200):
    # Weston commits a new frame asynchronously after each input.
    loop = GLib.MainLoop()
    GLib.timeout_add(millis, loop.quit)
    loop.run()


def send(*args):
    subprocess.run([root / "input", *map(str,args)], check=True)
    settle()


def position(tag):
    send("Escape")
    before = frame(tag + "-before")
    send("Control_L","a")
    after = frame(tag)
    diff = ImageChops.difference(before, after)
    bands = []
    for y in range(0, after.height, 2):
        changed = [x for x in range(0, after.width, 6) if max(diff.getpixel((x,y))) > 15]
        if len(changed) > 85:
            bands.append((changed[0], y, changed[-1]))
    assert len(bands)>20, (tag,bands[:5])
    x = min(b[0] for b in bands) - 216
    y = min(b[1] for b in bands) - 90
    return x,y


def place(tag, left, top):
    x,y = position(tag + "-start")
    send("drag", x+640,y+16, left+640,top+16)
    send("click",left+450,top+320)
    return position(tag + "-placed")


def await_tabs(count, locked, others=()):
    loop = GLib.MainLoop()
    watcher = Gio.File.new_for_path(str(session.parent)).monitor_directory(Gio.FileMonitorFlags.NONE)
    success = []
    def check(*args):
        if not session.exists():
            return
        data = json.loads(session.read_text())
        def shape(window):
            tabs = window["panels"][0]["tabs"]
            return len(tabs), sum(bool(t.get("locked")) for t in tabs)
        if shape(data) == (count, locked) and tuple(map(shape, data.get("windows", []))) == others:
            success.append(True)
            loop.quit()
    watcher.connect("changed",check)
    check()
    if not success:
        timer=GLib.timeout_add_seconds(4,loop.quit)
        loop.run()
        if success:
            GLib.source_remove(timer)
    watcher.cancel()
    assert success, (count,locked,others,session.read_text() if session.exists() else "missing session")


def focus_restored(baseline):
    # A bus acknowledgement can precede mapping and does not grant keyboard focus.
    for _ in range(40):
        current = ImageGrab.grab(xdisplay=display).convert("RGB")
        difference = ImageChops.difference(baseline, current)
        for x in range(current.width // 2, current.width - 130, 80):
            y = current.height // 2
            if all(max(difference.getpixel((x+dx, y+dy))) > 18
                   for dx in (-100, 0, 100) for dy in (-80, 0, 80)):
                send("click", x, y)
                position("restored-focus")
                return
        settle(75)
    raise AssertionError("restored Explorer window did not appear")


env=dict(os.environ)
if os.environ.get("TEST_DRAG_TRACE"):
    env["WAYLAND_DEBUG"]="client"
app = subprocess.Popen([os.environ["EXPLORER_TEST_BIN"],folder],env=env)
try:
    await_tabs(1,0)
    settle(500)
    left, top = place("first",25,60)
    send("Control_L","t")
    send("Control_L","Shift_L","l")
    await_tabs(2,1)
    send("Control_L","n")
    settle(650)
    right, second_y = place("second",680,230)
    assert right-left > 450, (left,top,right,second_y)
    frame("windows-before")
    send("drag",left+253,top+17,right+858,second_y+17)
    frame("windows-after")
    await_tabs(1, 1, ((2, 0),))
    # Close the first window. Its locked tab stays until explicitly unlocked.
    send("click",left+330,top+380)
    send("Control_L","Shift_L","l")
    await_tabs(1, 0, ((2, 0),))
    send("Control_L","w")
    await_tabs(2,0)
    send("Control_L", "n")
    await_tabs(2, 0, ((1, 0),))
    settle(500)
    # Dispatch lock and quit together. The deterministic persistence test
    # separately verifies that the lock was still pending before shutdown.
    send("Control_L", "Shift_L", "l", "q")
    assert app.wait(timeout=5) == 0
    await_tabs(2, 0, ((1, 1),))
    settle()
    baseline = frame("before-restore")
    app = subprocess.Popen([os.environ["EXPLORER_TEST_BIN"]], env=env)
    # Resolve a forwarded request while the saved windows are opening. The
    # acknowledgment is the readiness signal, independent of GPU startup time.
    name = "dev.file_explorer.Application"
    subprocess.run(["gdbus", "wait", "--session", "-t", "8", name], check=True)
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    bus.call_sync(name, "/dev/file_explorer/Application", name, "Open",
                  GLib.Variant("(sas)", ("open", [folder.as_uri()])), None,
                  Gio.DBusCallFlags.NONE, 8000, None)
    focus_restored(baseline)
    # Force a fresh snapshot from live restored windows. A stale disk file cannot pass.
    send("Control_L", "n")
    await_tabs(2, 0, ((1, 1), (1, 0)))
    send("Control_L", "Shift_L", "q")
    assert app.wait(timeout=5) == 0
    print("Wayland tab handoff, window promotion, quit and multi-window restore passed", flush=True)
finally:
    if app.poll() is None:
        app.terminate()
        app.wait(timeout=5)
