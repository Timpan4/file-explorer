#!/usr/bin/env bash
# Run the real binary on a private session bus and headless Wayland display.
set -euo pipefail
if [[ ${1:-} != --inside ]]; then
    fixture=$(mktemp -d /tmp/explorer-desktop.XXXXXXXX)
    trap 'rm -rf -- "$fixture"' EXIT
    export HOME="$fixture" XDG_RUNTIME_DIR="$fixture" XDG_STATE_HOME="$fixture/state" XDG_CONFIG_HOME="$fixture/stage/.config"
    export XDG_CACHE_HOME="$fixture/cache" XDG_DATA_HOME="$fixture/stage/.local/share"
    export XDG_CURRENT_DESKTOP=COSMIC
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
    gio mime inode/directory | sed -n '1p' | grep -q dev.file-explorer.desktop
    # No activation of system portal, keyring or volume daemons in a test.
    cat > "$fixture/bus.conf" <<'BUS'
<busconfig>
  <type>session</type><listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/><allow receive_sender="*"/><allow own="*"/>
  </policy>
</busconfig>
BUS
    dbus-run-session --config-file="$fixture/bus.conf" -- weston --no-config --backend=headless --renderer=pixman --fake-seat \
        --width=1440 --height=960 --socket="explorer-test-$$" --log="$fixture/weston.log" \
        -- bash "$0" --inside
    test -f "$fixture/passed"
    exit
fi
[[ $HOME == /tmp/explorer-desktop.* && $XDG_RUNTIME_DIR == "$HOME" && $WAYLAND_DISPLAY == explorer-test-* ]]
mkdir -p "$HOME"/{one,two,three,four} "$XDG_STATE_HOME/file-explorer"
touch "$HOME/three/a file"
trap 'kill ${service:-} ${window:-} ${applet:-} 2>/dev/null || true' EXIT
owner() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetConnectionUnixProcessID org.freedesktop.FileManager1
}
if command -v cosmic-files-applet >/dev/null; then
    cosmic-files-applet >"$HOME/applet.log" 2>&1 &
    applet=$!
    gdbus wait --session -t 10 org.freedesktop.FileManager1
    test "$(owner)" = "(uint32 $applet,)"
fi
"$EXPLORER_TEST_BIN" --desktop-service &
service=$!
gdbus wait --session -t 10 org.freedesktop.FileManager1
if [[ -n ${applet:-} ]]; then
    # The name already existed when we started. Wait for the new owner.
    for i in {1..100}; do
        if [[ $(owner) == "(uint32 $service,)" ]]; then break; fi
        kill -0 "$service"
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
"$EXPLORER_TEST_BIN" "$HOME/one" &
window=$!
gdbus wait --session -t 10 dev.file_explorer.Application
timeout 15 "$EXPLORER_TEST_BIN" "$HOME/two"
gio open "$HOME/four"
fm() {
    gdbus call --session --dest org.freedesktop.FileManager1 \
        --object-path /org/freedesktop/FileManager1 --method "org.freedesktop.FileManager1.$1" "['$2']" ''
}
fm ShowItems "file://$HOME/three/a%20file"
fm ShowFolders "file://$HOME/one"
fm ShowItemProperties "file://$HOME/three/a%20file"
if fm ShowItems 'file://remote.invalid/path' 2>/dev/null; then exit 1; fi
timeout 25 bun -e '
const fs = require("node:fs");
const root = process.env.XDG_STATE_HOME + "/file-explorer";
function check() {
  if (!fs.existsSync(root+"/session.json")) return;
  const s = JSON.parse(fs.readFileSync(root+"/session.json"));
  const text = JSON.stringify(s);
  if (!["one","two","three","four"].every(dir=>text.includes(process.env.HOME+"/"+dir))) return;
  if (!s.inspector_open || s.panels[0].tabs.length !== 4) return;
  console.log("Four tabs and properties in one window, including the default folder handler");
  process.exit(0);
}
fs.watch(root,check);
check();'
kill -0 "$window"
touch "$HOME/passed"
