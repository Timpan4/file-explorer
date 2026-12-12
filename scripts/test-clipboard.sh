#!/usr/bin/env bash
# Build the test binaries before entering an empty HOME. Use a disposable
# wlroots seat since the regular headless Weston backend has no data-control.
set -euo pipefail
export EXPLORER_TEST_PEER="$(realpath "${CARGO_TARGET_DIR:-target}/debug/examples/clipboard_peer")"
cargo build -q -p file-explorer --example clipboard_peer
binary=$(cargo test -q -p file-explorer --test file_ops --no-run --message-format=json |
    bun -e 'for await (const line of console) {if(!line.trim())continue; const entry=JSON.parse(line); if(entry.executable && entry.target.name==="file_ops") console.log(entry.executable)}')
test -x "$binary"
fixture=$(mktemp -d /tmp/explorer-clipboard.XXXXXXXX)
trap 'rm -rf -- "$fixture"' EXIT
cc -O2 -DWLR_USE_UNSTABLE scripts/test-seat.c -o "$fixture/seat" $(pkg-config --cflags --libs wlroots-0.20 wayland-server)
export HOME="$fixture" XDG_RUNTIME_DIR="$fixture" XDG_CONFIG_HOME="$fixture/config"
export XDG_CACHE_HOME="$fixture/cache" XDG_DATA_HOME="$fixture/data" XDG_STATE_HOME="$fixture/state"
export EXPLORER_TEST_SEAT="$fixture" WAYLAND_DISPLAY=wayland-explorer-test
unset DISPLAY WAYLAND_SOCKET XDG_ACTIVATION_TOKEN DBUS_SESSION_BUS_ADDRESS
mkdir -p "$fixture"/{files,peer}
printf 'sent' > "$fixture/files/out file"
printf 'copied' > "$fixture/peer/new file"
printf 'moved' > "$fixture/peer/move file"
timeout 20 "$binary" --exact wayland_clipboard_interoperability --ignored --nocapture | tee "$fixture/result"
grep -q '1 passed' "$fixture/result"
