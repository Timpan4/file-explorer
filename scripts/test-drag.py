"""Drag actual GPUI rows out into a separate GTK 4 Wayland client."""
import os
import subprocess
import time
from pathlib import Path
import gi
from PIL import ImageGrab
from selection_band import selected_band

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk","4.0")
from gi.repository import Gdk, GLib, Gtk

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
single = os.environ.get("EXPLORER_DRAG_CASE") == "single"
if single:
    folder = root / "single"
    folder.mkdir()
    (folder / "part_ø_42.py").write_text("test file")
else:
    (folder / "second #2.txt").write_text("another sample")
expected = {str(p) for p in folder.iterdir()}
if len(expected) != (1 if single else 2):
    raise SystemExit("Unexpected drag fixture contents")

Gtk.init()
loop = GLib.MainLoop()
received = []
previews = []
errors = []
mouse = None
window = Gtk.Window()
window.set_decorated(False)
color = Gtk.CssProvider()
color.load_from_string("window { background: #10db45; }")
Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), color, 900)
drop = Gtk.DropTarget.new(Gdk.FileList, Gdk.DragAction.COPY)


def receive(_target, value, _x, _y):
    received.extend(f.get_path() for f in value.get_files())
    loop.quit()
    return True


def frame():
    return ImageGrab.grab(xdisplay=display).convert("RGB")


def select(deadline):
    if app.poll() is not None or time.monotonic() >= deadline:
        if os.environ.get("EXPLORER_TEST_SHOTS"):
            frame().save(Path(os.environ["EXPLORER_TEST_SHOTS"]) / "drag-timeout.png")
        errors.append("Explorer failed to start and select its rows")
        loop.quit()
        return False
    # Selecting all is idempotent while the window maps and loads. Wait for
    # a painted selection covering the fixture before attempting the drop.
    lines, after = selected_band()
    if len(lines) < 5 * len(expected):
        subprocess.run([root / "input", "Control_L", "a"], check=True)
        return True
    left, row, _ = lines[len(lines)//4]
    x = left + 90
    points = [(a, b) for a in range(75, after.width-220, 40)
              for b in range(75, after.height-95, 40)
              if all(after.getpixel((a+dx,b+dy)) == (16,219,69)
                     for dx in (0,90,180) for dy in (0,40,80))]
    if not points:
        print("No GTK drop destination", flush=True)
        loop.quit()
        return False
    tx, ty = max(points, key=lambda p: abs(x-p[0]) + abs(row-p[1]))
    baseline = after.crop((tx+12, ty+16, tx+175, ty+64)).load()
    global mouse
    mouse = subprocess.Popen([root / "input", "drag-hold", str(x), str(row), str(tx), str(ty)],
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def check_preview(deadline):
        # The target is a solid color. A label must have both a surface
        # and contrasting glyphs outside the cursor's footprint.
        shot = frame().crop((tx, ty, tx+180, ty+80))
        patch = shot.crop((12, 16, 175, 64))
        pixels = patch.load()
        ink = [pixel for y in range(patch.height) for x in range(patch.width)
               if baseline[x, y] == (16, 219, 69) and max(pixel := pixels[x, y]) - min(pixel) < 35]
        if (len(ink) > 650 and sum(max(p) < 110 for p in ink) > 10
                and sum(min(p) > 150 for p in ink) > 10):
            previews.append(shot)
        if not previews and time.monotonic() < deadline:
            return True
        if os.environ.get("EXPLORER_TEST_SHOTS"):
            name = "drag-filename.png" if single else "drag-outside.png"
            shot.save(Path(os.environ["EXPLORER_TEST_SHOTS"]) / name)
        mouse.stdin.close()
        return False

    def holding(stream, _condition):
        if stream.readline().strip() == b"holding":
            GLib.timeout_add(60, check_preview, time.monotonic()+1.5)
        return False

    GLib.io_add_watch(mouse.stdout, GLib.PRIORITY_DEFAULT, GLib.IO_IN, holding)
    return False


def start():
    global app
    app = subprocess.Popen([os.environ["EXPLORER_TEST_BIN"],folder])
    GLib.timeout_add(120, select, time.monotonic() + 8)


drop.connect("drop", receive)
window.add_controller(drop)
window.fullscreen()
window.present()
GLib.timeout_add(500, start)
GLib.timeout_add_seconds(14, lambda: loop.quit())
try:
    loop.run()
    if errors:
        raise AssertionError(errors[0])
    if len(received) != len(expected) or set(received) != expected:
        raise AssertionError((received, expected))
    if not previews:
        raise AssertionError("The files arrived but the external drag label was invisible")
    print(f"Wayland label and drag from Explorer to GTK passed ({len(expected)} paths)", flush=True)
finally:
    try:
        if mouse is not None:
            mouse.stdin.close()
            try:
                mouse.wait(timeout=3)
            except subprocess.TimeoutExpired:
                mouse.kill()
                mouse.wait()
    finally:
        try:
            window.destroy()
        finally:
            if "app" in globals() and app.poll() is None:
                app.terminate()
                try:
                    app.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    app.kill()
                    app.wait()
