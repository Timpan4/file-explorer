#!/usr/bin/env bash
# A private wlroots display exposes xdg-foreign v2 and observes the actual
# parent. Weston covers the unsupported-parent fallback separately.
set -euo pipefail
script=$(realpath -e -- "$0")
cd "$(dirname "$script")/.."
binary=$(realpath -e -- "${1:-target/debug/file-explorer}")
test -x "$binary"
fixture=$(mktemp -d /tmp/explorer-parent.XXXXXXXX)
trap 'rm -rf -- "$fixture"' EXIT
cc -Wall -Wextra -Werror -O2 -DWLR_USE_UNSTABLE scripts/test-parent-display.c \
    -o "$fixture/display" $(pkg-config --cflags --libs wlroots-0.20 wayland-server)
cat > "$fixture/bus.conf" <<BUS
<busconfig>
  <type>session</type><listen>unix:path=$fixture/bus</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/><allow receive_sender="*"/><allow own="*"/>
  </policy>
</busconfig>
BUS
export HOME=$fixture XDG_RUNTIME_DIR=$fixture XDG_CONFIG_HOME=$fixture/config
export XDG_CACHE_HOME=$fixture/cache XDG_STATE_HOME=$fixture/state XDG_DATA_HOME=$fixture/data
export WAYLAND_DISPLAY=wayland-parent-test XDG_SESSION_TYPE=wayland GDK_BACKEND=wayland
export GTK_A11Y=none GSK_RENDERER=cairo GTK_USE_PORTAL=0
unset DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS XDG_ACTIVATION_TOKEN PYTHONOPTIMIZE
timeout -k 3 55 dbus-run-session --config-file="$fixture/bus.conf" -- \
    uv run --no-project --python /usr/bin/python --no-managed-python python scripts/test-portal-parent.py "$binary"
