#!/usr/bin/env bash
# Xvfb owns the keyboard and Weston's X11 backend translates it to Wayland.
# Keep the entire portal stack, preferences, files, runtime and bus private.
set -euo pipefail
unset PYTHONOPTIMIZE
export PYTHONDONTWRITEBYTECODE=1
if [[ ${1:-} != --inside ]]; then
    if [[ ${1:-} != --package ]]; then binary=$(realpath "${1:-target/debug/file-explorer}"); fi
    fixture=$(mktemp -d /tmp/explorer-portal.XXXXXXXX)
    trap 'rm -rf -- "$fixture"' EXIT
    export HOME="$fixture" XDG_RUNTIME_DIR="$fixture" XDG_CONFIG_HOME="$fixture/stage/.config"
    export XDG_CACHE_HOME="$fixture/cache" XDG_DATA_HOME="$fixture/stage/.local/share" XDG_STATE_HOME="$fixture/state"
    export XDG_CURRENT_DESKTOP=COSMIC XDG_SESSION_TYPE=wayland
    unset DISPLAY WAYLAND_SOCKET WAYLAND_DISPLAY XDG_ACTIVATION_TOKEN DBUS_SESSION_BUS_ADDRESS
    if [[ ${1:-} == --package ]];then
        export EXPLORER_TEST_BIN=/usr/bin/file-explorer CARGO_HOME="$fixture/.cargo"
        bash /usr/share/file-explorer/install-cosmic.sh --package
        # The isolated bus must only see this one activation file.
        mkdir -p "$XDG_DATA_HOME/dbus-1/services"
        ln -s /usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.fileexplorer.service "$XDG_DATA_HOME/dbus-1/services/"
    else
        EXPLORER_BIN="$binary" bash scripts/install-cosmic.sh --stage "$fixture/stage"
        export EXPLORER_TEST_BIN="$fixture/stage/.cargo/bin/file-explorer"
    fi
    mkdir -p "$fixture/files"
    printf 'original' > "$fixture/files/a file.txt"
    cc -O2 -DNDEBUG scripts/test-input.c -o "$fixture/input" -lX11 -lXtst
    cat > "$fixture/bus.conf" <<BUS
<busconfig>
  <type>session</type><listen>unix:tmpdir=/tmp</listen>
  <servicedir>$XDG_DATA_HOME/dbus-1/services</servicedir>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/><allow receive_sender="*"/><allow own="*"/>
  </policy>
</busconfig>
BUS
    if [[ -z ${EXPLORER_WINDOWS_ONLY:-} ]]; then
        bash scripts/test-portal-parent.sh "$EXPLORER_TEST_BIN"
    fi
    result=0
    WAYLAND_DISPLAY=wayland-test dbus-run-session --config-file="$fixture/bus.conf" -- xvfb-run -a -s '-extension GLX -screen 0 2020x1180x24' \
        weston --no-config --backend=x11 --renderer=pixman --idle-time=0 \
        --width=1920 --height=1080 --socket=wayland-test --log="$fixture/weston.log" \
        -- bash "$0" --inside || result=$?
    if [[ $result != 0 || ! -f $fixture/passed ]]; then
        tail -n 40 "$fixture/"*.log >&2 || true
        if (( result == 0 )); then result=1; fi
        exit "$result"
    fi
    exit
fi
export GTK_A11Y=none EXPLORER_TEST_DISPLAY="$DISPLAY"
unset DISPLAY
trap 'kill ${frontend:-} ${permissions:-} 2>/dev/null || true' EXIT
/usr/lib/xdg-permission-store >>"$HOME/helper.log" 2>&1 &
permissions=$!
/usr/lib/xdg-desktop-portal -v >"$HOME/frontend.log" 2>&1 &
frontend=$!
gdbus wait --session -t 12 org.freedesktop.portal.Desktop
if [[ -z ${EXPLORER_WINDOWS_ONLY:-} ]]; then
    timeout 35 uv run --no-project --python /usr/bin/python --no-managed-python python scripts/test-portal.py
    timeout 15 dbus-run-session --config-file="$HOME/bus.conf" -- \
        uv run --no-project --python /usr/bin/python --no-managed-python python scripts/test-portal.py --private-frontend
    EXPLORER_DRAG_CASE=single timeout 25 uv run --no-project --python /usr/bin/python --no-managed-python python scripts/test-drag.py
    EXPLORER_DRAG_CASE=multiple timeout 25 uv run --no-project --python /usr/bin/python --no-managed-python python scripts/test-drag.py
fi
timeout 38 uv run --no-project --python /usr/bin/python --no-managed-python python scripts/test-windows.py
touch "$HOME/passed"
