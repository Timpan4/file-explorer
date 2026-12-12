#!/usr/bin/env bash
# Real GPUI wheel input on a private high-refresh Wayland compositor by default.
set -euo pipefail

live=false
unset EXPLORER_BENCH_OUTPUT_MHZ
usage() {
    echo "Usage: $0 [--live | --live-output MILLIHZ] [--min-fps N] [files>=1000 [runs>=2]]" >&2
    exit 2
}
while (($#)); do
    case "$1" in
        --live) "$live" && usage; live=true; shift ;;
        --live-output)
            "$live" && usage
            [[ ${2:-} =~ ^[1-9][0-9]{4,6}$ ]] || usage
            live=true
            export EXPLORER_BENCH_OUTPUT_MHZ="$2"
            shift 2 ;;
        --min-fps)
            [[ ${2:-} =~ ^[1-9][0-9]{0,3}$ ]] || usage
            export EXPLORER_BENCH_MIN_FPS="$2"
            shift 2 ;;
        -*) usage ;;
        *) break ;;
    esac
done
files=${1:-100000}
runs=${2:-9}
width=${EXPLORER_BENCH_WIDTH:-1200}
height=${EXPLORER_BENCH_HEIGHT:-760}
refresh=${EXPLORER_BENCH_REFRESH_MHZ:-165000}
renderer=${EXPLORER_BENCH_RENDERER:-gl}
[[ $# -le 2 && $files =~ ^[1-9][0-9]*$ && $runs =~ ^[1-9][0-9]*$ && $files -ge 1000 && $runs -ge 2 ]] || usage
[[ $width =~ ^[1-9][0-9]{2,3}$ && $height =~ ^[1-9][0-9]{2,3}$ && $refresh =~ ^[1-9][0-9]{4,6}$ ]] || usage
[[ $renderer == gl || $renderer == vulkan || $renderer == pixman ]] || usage
examples=$(realpath "${CARGO_TARGET_DIR:-target}/release/examples")
for bin in bench_listing bench_workspace; do
    [[ -x "$examples/$bin" ]] || { echo "Build the release example $bin first" >&2; exit 1; }
done
if "$live"; then
    display=${WAYLAND_DISPLAY:?--live requires a running Wayland session}
    [[ $display == /* ]] || display="${XDG_RUNTIME_DIR:?}/$display"
    [[ -S $display ]] || { echo "No Wayland socket at $display" >&2; exit 1; }
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/explorer-bench.XXXXXXXX")
runtime=
cleanup() {
    rm -rf -- "$work"
    if [[ -n $runtime ]]; then rm -rf -- "$runtime"; fi
}
trap cleanup EXIT
runtime=$(mktemp -d /tmp/explorer-display.XXXXXXXX)
work=$(realpath "$work")
echo "Kernel $(uname -rm), $(rustc --version), release"
LC_ALL=C lscpu | grep -E '^Model name:|^CPU\(s\):'
echo "Fixture filesystem $(stat -f -c %T "$work"), $files files, $runs runs, no cache drop"
entries=$("$examples/bench_listing" --files "$files" --create-fixture "$work/listing")
mkdir "$work/empty" "$work/home"
# If timeout terminates GPUI, its TempDir destructor cannot run.
export TMPDIR="$work" HOME="$work/home" XDG_RUNTIME_DIR="$runtime" XDG_SESSION_TYPE=wayland GTK_A11Y=none
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state" XDG_CACHE_HOME="$HOME/.cache"
unset WAYLAND_SOCKET WAYLAND_DISPLAY DISPLAY XDG_ACTIVATION_TOKEN
cat > "$runtime/bus.conf" <<'BUS'
<busconfig>
  <type>session</type><listen>unix:tmpdir=/tmp</listen>
  <policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy>
</busconfig>
BUS

command=(dbus-run-session --config-file="$runtime/bus.conf" --)
if "$live"; then
    if [[ -v EXPLORER_BENCH_OUTPUT_MHZ ]]; then
        echo "Live click-through test on the $EXPLORER_BENCH_OUTPUT_MHZ mHz output, with keyboard focus unchanged"
        : "${EXPLORER_BENCH_TIMEOUT:=15}"
    else
        echo "Live Wayland display. Keep the benchmark window visible and focused."
    fi
    export WAYLAND_DISPLAY="$display"
else
    echo "Private Weston output, $width x $height, $refresh mHz, $renderer"
    # Weston's usual 7 ms repaint window exceeds a whole frame at 165 Hz.
    printf '[core]\nrepaint-window=3\n' >"$runtime/weston.ini"
    export WAYLAND_DISPLAY=wayland-bench
    command+=(weston --config="$runtime/weston.ini" --backend=headless --fake-seat --idle-time=0
        --socket="$WAYLAND_DISPLAY" --log="$runtime/weston.log" --renderer="$renderer"
        --width="$width" --height="$height" --refresh-rate="$refresh" --)
fi
# Timeout the client inside the session so Weston and the private bus exit with it.
if ! "${command[@]}" timeout -k 2 "${EXPLORER_BENCH_TIMEOUT:-90}" "$examples/bench_workspace" \
    "$work/listing" "$work/empty" "$entries" "$runs" | tee "$runtime/result" ||
    ! grep -qx BENCHMARK_COMPLETE "$runtime/result"; then
    [[ ! -s $runtime/weston.log ]] || tail -n 8 "$runtime/weston.log" >&2
    echo "Benchmark failed or incomplete" >&2
    exit 1
fi
