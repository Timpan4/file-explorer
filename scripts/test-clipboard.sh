#!/usr/bin/env bash
# Build the test binaries before entering an empty HOME. Use a disposable
# wlroots seat since the regular headless Weston backend has no data-control.
set -euo pipefail
artifact() {
    bun -e 'for await (const line of console) {if(!line.trim())continue; const entry=JSON.parse(line); if(entry.executable && entry.target.name===process.argv[1]) console.log(entry.executable)}' "$1"
}
EXPLORER_TEST_PEER=$(cargo build -q -p file-explorer --example clipboard_peer --message-format=json | artifact clipboard_peer)
test -x "$EXPLORER_TEST_PEER"
export EXPLORER_TEST_PEER
binary=$(cargo test -q -p file-explorer --test app --no-run --message-format=json | artifact app)
test -x "$binary"
run_seat() (
    export EXPLORER_TEST_PROTOCOL="$1"
    echo "Testing the $1 Wayland clipboard"
    fixture=$(mktemp -d /tmp/explorer-clipboard.XXXXXXXX)
    trap 'rm -rf -- "$fixture"' EXIT
    cc -Wall -Wextra -Werror -O2 -DNDEBUG -DWLR_USE_UNSTABLE scripts/test-seat.c -o "$fixture/seat" $(pkg-config --cflags --libs wlroots-0.20 wayland-server)
    export HOME="$fixture" XDG_RUNTIME_DIR="$fixture" XDG_CONFIG_HOME="$fixture/config"
    export XDG_CACHE_HOME="$fixture/cache" XDG_DATA_HOME="$fixture/data" XDG_STATE_HOME="$fixture/state"
    export EXPLORER_TEST_SEAT="$fixture" WAYLAND_DISPLAY=wayland-explorer-test
    unset DISPLAY WAYLAND_SOCKET XDG_ACTIVATION_TOKEN DBUS_SESSION_BUS_ADDRESS
    mkdir -p "$fixture"/{files,peer}
    printf 'sent' > "$fixture/files/out file"
    printf 'copied' > "$fixture/peer/new file"
    printf 'moved' > "$fixture/peer/move file"
    timeout -k 3 20 bwrap --die-with-parent --unshare-pid --ro-bind / / --proc /proc --dev /dev \
        --bind "$fixture" "$fixture" -- "$binary" --exact file_ops::wayland_clipboard_interoperability --ignored --nocapture | tee "$fixture/result"
    grep -q '1 passed' "$fixture/result"
)
run_seat ext
run_seat wlr
