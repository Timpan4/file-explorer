#!/usr/bin/env bash
# Run the real binary on a private session bus and isolated Xvfb/Wayland display.
set -euo pipefail
script=$(realpath -e -- "$0")
cd "$(dirname "$script")/.."
if [[ ${1:-} != --inside ]]; then
    fixture=$(mktemp -d /tmp/explorer-portal.XXXXXXXX)
    trap 'rm -rf -- "$fixture"' EXIT
    export HOME="$fixture" XDG_RUNTIME_DIR="$fixture" XDG_STATE_HOME="$fixture/state" XDG_CONFIG_HOME="$fixture/stage/.config"
    export XDG_CACHE_HOME="$fixture/cache" XDG_DATA_HOME="$fixture/stage/.local/share"
    export XDG_CURRENT_DESKTOP=COSMIC
    export XDG_CONFIG_DIRS="$fixture/system-config" XDG_DATA_DIRS=/usr/share
    mkdir -p "$XDG_CONFIG_DIRS/xdg-desktop-portal"
    cp packaging/linux/cosmic-portals.conf.example "$XDG_CONFIG_DIRS/xdg-desktop-portal/cosmic-portals.conf"
    unset XDG_DESKTOP_PORTAL_DIR
    unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET XDG_ACTIVATION_TOKEN DBUS_SESSION_BUS_ADDRESS
    if [[ ${1:-} == --package ]];then
        export EXPLORER_TEST_BIN=/usr/bin/file-explorer CARGO_HOME="$fixture/.cargo"
        bash /usr/share/file-explorer/install-cosmic.sh --package
    else
        export EXPLORER_TEST_BIN
        EXPLORER_TEST_BIN=$(realpath "${1:-target/debug/file-explorer}")
        EXPLORER_BIN="$EXPLORER_TEST_BIN" bash scripts/install-cosmic.sh --stage "$fixture/stage"
        cmp "$EXPLORER_TEST_BIN" "$fixture/stage/.cargo/bin/file-explorer"
        export EXPLORER_TEST_BIN="$fixture/stage/.cargo/bin/file-explorer"
    fi
    test "$(xdg-mime query default inode/directory)" = dev.file-explorer.desktop
    expected=/usr/share/applications/dev.file-explorer.desktop
    if [[ ${1:-} != --package ]]; then expected="$XDG_DATA_HOME/applications/dev.file-explorer.desktop"; fi
    timeout -k 2 15 uv run --no-project --python /usr/bin/python --no-managed-python python - "$expected" <<'PY'
from gi.repository import Gio
import sys
entry = Gio.DesktopAppInfo.new("dev.file-explorer.desktop")
if not entry or entry.get_filename() != sys.argv[1]:
    raise SystemExit("GIO picked a desktop entry outside the installation under test")
PY
    gio mime inode/directory | sed -n '1p' | grep -q dev.file-explorer.desktop
    # No activation of system portal, keyring or volume daemons in a test.
    cat > "$fixture/bus.conf" <<BUS
<busconfig>
  <type>session</type><listen>unix:path=$fixture/bus</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/><allow receive_sender="*"/><allow own="*"/>
  </policy>
</busconfig>
BUS
    cc -O2 -DNDEBUG scripts/test-input.c -o "$fixture/input" -lX11 -lXtst
    WAYLAND_DISPLAY=wayland-test timeout -k 5 75 dbus-run-session --config-file="$fixture/bus.conf" -- \
        xvfb-run -a -s '-extension GLX -screen 0 1640x1060x24' \
        weston --no-config --backend=x11 --renderer=pixman --idle-time=0 \
        --width=1440 --height=960 --socket=wayland-test --log="$fixture/weston.log" \
        -- bash "$script" --inside
    test -f "$fixture/passed"
    exit
fi
[[ $HOME == /tmp/explorer-portal.* && $XDG_RUNTIME_DIR == "$HOME" && $WAYLAND_DISPLAY == wayland-test ]]
export EXPLORER_TEST_DISPLAY="$DISPLAY"
unset DISPLAY
mkdir -p "$HOME"/{one,two,three,four} "$XDG_STATE_HOME/file-explorer"
mkdir "$HOME/three/selected"
touch "$HOME/three/a file"
cleanup() {
    # The window can start before its bus name or PID is available.
    if [[ -n ${service:-} ]]; then
        kill -- "-$service" 2>/dev/null || true
        timeout --foreground 3 tail --pid="$service" -s .05 -f /dev/null || kill -KILL -- "-$service" 2>/dev/null || true
        wait "$service" 2>/dev/null || true
    fi
    if [[ -n ${applet:-} ]]; then
        kill "$applet" 2>/dev/null || true
        timeout --foreground 3 tail --pid="$applet" -s .05 -f /dev/null || kill -KILL "$applet" 2>/dev/null || true
        wait "$applet" 2>/dev/null || true
    fi
}
trap cleanup EXIT
owner() {
    timeout 2 gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetConnectionUnixProcessID org.freedesktop.FileManager1
}
if command -v cosmic-files-applet >/dev/null; then
    cosmic-files-applet >"$HOME/applet.log" 2>&1 &
    applet=$!
    gdbus wait --session -t 10 org.freedesktop.FileManager1
    test "$(owner)" = "(uint32 $applet,)"
fi
setsid "$EXPLORER_TEST_BIN" --desktop-service &
service=$!
gdbus wait --session -t 10 org.freedesktop.FileManager1
if [[ -n ${applet:-} ]]; then
    # The name already existed when we started. Wait for the new owner.
    deadline=$((SECONDS + 12))
    while true; do
        current=$(owner 2>/dev/null || true)
        if [[ $current == "(uint32 $service,)" ]]; then break; fi
        if (( SECONDS >= deadline )); then
            echo "Timed out waiting for FileManager1, last owner ${current:-none}" >&2
            exit 1
        fi
        kill -0 "$service"
        sleep 0.05
    done
    kill -0 "$applet"
fi
test "$(owner)" = "(uint32 $service,)"
echo 'Confirmed FileManager1 ownership'
# Mirror the installer's atomic replacement while the service is alive.
if [[ $EXPLORER_TEST_BIN == "$HOME/stage/.cargo/bin/file-explorer" ]]; then
    cp --reflink=auto "$EXPLORER_TEST_BIN" "$EXPLORER_TEST_BIN.next"
    mv -T "$EXPLORER_TEST_BIN.next" "$EXPLORER_TEST_BIN"
else
    [[ $EXPLORER_TEST_BIN == /usr/bin/file-explorer ]]
fi
fm() {
    gdbus call --session --dest org.freedesktop.FileManager1 \
        --object-path /org/freedesktop/FileManager1 --method "org.freedesktop.FileManager1.$1" "['$2']" ''
}
await_tab() {
    EXPECT="$1" COUNT="$2" INSPECTOR="${3:-false}" timeout 12 bun -e '
const fs = require("node:fs");
const root = process.env.XDG_STATE_HOME + "/file-explorer";
function check() {
  if (!fs.existsSync(root+"/session.json")) return;
  const s = JSON.parse(fs.readFileSync(root+"/session.json"));
  const panel = s.panels[s.active_panel];
  if (s.windows?.length || s.panels.length !== 1 || panel.tabs.length !== Number(process.env.COUNT)) return;
  if (panel.tabs[panel.active_tab].dir.display !== process.env.HOME+"/"+process.env.EXPECT) return;
  if (Boolean(s.inspector_open) !== (process.env.INSPECTOR === "true")) return;
  console.log("Active tab", process.env.EXPECT, "of", panel.tabs.length, "inspector", Boolean(s.inspector_open));
  process.exit(0);
}
fs.watch(root,check);
check();'
}

# The private staged launcher can exit successfully without creating a
# window. FileManager1 must report failure even though spawn succeeded.
if [[ $EXPLORER_TEST_BIN == "$HOME/stage/.cargo/bin/file-explorer" ]]; then
    mv -T "$EXPLORER_TEST_BIN" "$EXPLORER_TEST_BIN.real"
    printf '#!/bin/sh\nexit 0\n' > "$EXPLORER_TEST_BIN"
    chmod 755 "$EXPLORER_TEST_BIN"
    if fm ShowFolders "file://$HOME/one" 2>"$HOME/no-window"; then exit 1; fi
    grep -Fq 'did not acknowledge a window' "$HOME/no-window"
    mv -T "$EXPLORER_TEST_BIN.real" "$EXPLORER_TEST_BIN"
fi
# Both resolution paths must reject a request with no usable targets.
if fm ShowFolders "file://$HOME/not-found" 2>"$HOME/no-target"; then exit 1; fi
grep -Fq 'did not acknowledge a window' "$HOME/no-target"
# Exercise the cold launch after replacing the executable, then the live route.
fm ShowFolders "file://$HOME/one"
gdbus wait --session -t 10 dev.file_explorer.Application
pid=$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.GetConnectionUnixProcessID dev.file_explorer.Application |
    sed -n 's/^(uint32 \([0-9]*\),)$/\1/p')
[[ $pid =~ ^[0-9]+$ && /proc/$pid/exe -ef $EXPLORER_TEST_BIN ]]
window=$pid
await_tab one 1
if fm ShowItems "file://$HOME/absent" 2>"$HOME/no-target-warm"; then exit 1; fi
grep -Fq 'absent' "$HOME/no-target-warm"
await_tab one 1
timeout 15 "$EXPLORER_TEST_BIN" "$HOME/two"
await_tab two 2
timeout --foreground -k 2 12 gio open "$HOME/four"
await_tab four 3
fm ShowFolders "file://$HOME/one"
await_tab one 3
fm ShowItems "file://$HOME/three/selected"
await_tab three 4
# Enter with no row selected does nothing. Only the revealed row can
# navigate into this directory. Nothing else touches selection here.
uv run --no-project --python /usr/bin/python --no-managed-python python scripts/selection_band.py
"$HOME/input" Return
await_tab three/selected 4
"$HOME/input" Alt_L Left
await_tab three 4
fm ShowItemProperties "file://$HOME/three/a%20file"
await_tab three 4 true
if fm ShowItems 'file://remote.invalid/path' 2>"$HOME/invalid-uri"; then exit 1; fi
grep -Fq 'org.freedesktop.DBus.Error.InvalidArgs' "$HOME/invalid-uri"
grep -Fq 'Expected a local file URI' "$HOME/invalid-uri"
if gdbus call --session --dest org.freedesktop.FileManager1 --object-path /org/freedesktop/FileManager1 \
    --method org.freedesktop.FileManager1.ShowItemProperties "['file://$HOME/three/a%20file','file://$HOME/two']" '' 2>"$HOME/invalid-parent"; then exit 1; fi
grep -Fq 'org.freedesktop.DBus.Error.InvalidArgs' "$HOME/invalid-parent"
grep -Fq 'one folder' "$HOME/invalid-parent"
test "$(owner)" = "(uint32 $service,)"
kill -0 "$window"
touch "$HOME/passed"
