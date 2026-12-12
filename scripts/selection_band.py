"""Observe the selection band in the isolated Weston fixture's default theme."""
import os
import time
from pathlib import Path
from PIL import ImageGrab


def selected_band():
    root = Path(os.environ["HOME"])
    display = os.environ["EXPLORER_TEST_DISPLAY"]
    if (not __debug__ or root.parent != Path("/tmp") or not root.name.startswith("explorer-portal.")
            or os.environ["XDG_RUNTIME_DIR"] != str(root)
            or os.environ["WAYLAND_DISPLAY"] != "wayland-test" or "DISPLAY" in os.environ
            or not display.startswith(":") or not display[1:].isdigit()):
        raise SystemExit("Expected the isolated Weston display and temporary home")
    shot = ImageGrab.grab(xdisplay=display).convert("RGB")
    pixels = shot.load()
    # Ignore icons, text, narrow sidebar highlights and the green GTK window.
    # Explorer paints a broad blue accent behind each selected Details row.
    lines = []
    for y in range(0, shot.height, 3):
        points = []
        for x in range(0, shot.width, 12):
            red, green, blue = pixels[x, y]
            if blue - red > 18 and green - red > 8 and blue + 25 > green:
                points.append(x)
        if len(points) > 40:
            lines.append((points[0], y, points[-1]))
    return lines, shot


if __name__ == "__main__":
    deadline = time.monotonic() + 6
    while time.monotonic() < deadline:
        lines, _ = selected_band()
        if len(lines) >= 5:
            break
        time.sleep(0.06)
    else:
        raise SystemExit("Timed out waiting for Explorer to highlight the revealed row")
