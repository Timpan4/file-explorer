# Release performance on Wayland

Explorer targets at least 120 presented frames per second during active Details scrolling on a high-refresh display. That gives each frame 8.33 ms. The workspace and Open/Save picker follow the compositor during interaction, including in power saver. This can use more power during interaction. GPUI still limits inactive windows without sustained input and keeps its thermal limits. There is no continuous repaint loop.

## Reproduce

Build the examples in a checkout or unpacked source snapshot. Run from that directory. Use a private Weston display by default. This requires a working Vulkan driver for GPUI, dbus-run-session and Weston with a headless backend, fake seat and configurable refresh rate. Weston 15.0.1 was used here.

```sh
cargo build --release --locked -p file-explorer-fs --example bench_listing
cargo build --release --locked -p file-explorer --example bench_workspace
mkdir -p target/bench
export TMPDIR="$PWD/target/bench"
for files in 10000 100000; do
    target/release/examples/bench_listing --files "$files" --runs 9
done
for rate in 164835 359979; do
    export EXPLORER_BENCH_REFRESH_MHZ="$rate"
    EXPLORER_BENCH_FRAMES=1200 bash scripts/bench-wayland.sh --min-fps 120 10000 9
    EXPLORER_BENCH_WIDTH=2560 EXPLORER_BENCH_HEIGHT=1440 EXPLORER_BENCH_FRAMES=2400 \
        bash scripts/bench-wayland.sh --min-fps 120 100000 9
done
```

Use `EXPLORER_BENCH_RENDERER=pixman` if Weston cannot start its GL renderer. The chosen renderer, real GPU, power mode, refresh interval and actual viewport matter. Frame rate is a machine-specific release check. CI exercises the timestamp accounting and persistence behavior without a timing threshold.

### Live display

`--live` opens a temporary window on the current Wayland desktop. Leave it visible and focused. On COSMIC, `--live-output MILLIHZ` instead shows a temporary click-through layer on the single display matching that refresh rate. It does not reserve desktop space or accept keyboard, pointer or touch input. The output must be on. Ambiguous matches fail. Both modes use private fixtures, a private session bus and isolated state. Only the benchmark dispatches synthetic scroll input internally. The live layer has a 15 second client timeout. Set `EXPLORER_BENCH_TIMEOUT` in seconds for longer runs.

```sh
# Substitute the display's actual rate in millihertz.
EXPLORER_BENCH_GPUI_DEFAULTS=1 EXPLORER_BENCH_FRAMES=180 \
    bash scripts/bench-wayland.sh --live-output 164835 100000 2
EXPLORER_BENCH_FRAMES=1200 \
    bash scripts/bench-wayland.sh --live-output 164835 --min-fps 120 100000 2
EXPLORER_BENCH_CUT=1 EXPLORER_BENCH_FRAMES=900 \
    bash scripts/bench-wayland.sh --live-output 164835 --min-fps 120 100000 2
```

## What is timed

Both examples use the same seeded file generator. The file count excludes 300 directories. Names mix extensions, hidden entries and numeric suffixes. The workspace starts empty, navigates to the populated folder, sorts by Type, filters for `report`, resets and returns. Render records the state of the frame. A deferred callback times completion of the draw. Visible rows must belong to the requested folder and have a nonempty viewport. Provisional rows, full enumeration and metadata have separate observations. A missing folder and immediate cancellation back to empty are checked at the end.

The last iteration scrolls the real virtualized list with session saving enabled. The default is 600 distinct offsets of up to three rows each. Each offset uses a pixel scroll event in the focused window. The unfocused live layer splits that same distance across three pointer events per draw to exercise GPUI's sustained-input path. The Cut variant marks the second half of the visible entries and checks the first and last marker. It uses only an in-process file clipboard. No files are moved.

One [Wayland presentation feedback](https://wayland.app/protocols/presentation-time) request is armed while rendering each offset. The benchmark checks the renderer's submission result for that surface. A failed draw cannot be counted via a callback-only commit. The rate uses intervals between distinct compositor timestamps. Discarded and coalesced updates do not count as extra frames. Missing or out-of-order results fail. The optional minimum also checks distinct presentations over the full scroll workload to catch discards at either end. GPUI draw time ends at the deferred callback. Only a hardware completion flag provides hardware evidence here. A 60 Hz negative control delivered 59.82 fps and failed the 120 fps check.

## Recorded runs on 12 December 2026

AMD Ryzen 7 9800X3D, 16 logical CPUs, NVIDIA GeForce RTX 5080, 30 GiB usable RAM, NVMe Btrfs, CachyOS 7.3.8-1-cachyos, Rust 1.100.0. Cargo release profile with line tables. GPUI reported nominal thermal state. All runs used Power Saver unless marked Performance.

### Physical COSMIC output at 164.835 Hz

The live layer measured a 1240 × 800 viewport with 100,000 files plus 300 directories. The control restores GPUI's default pacing in the same benchmark. The other runs use Explorer's window policy.

| Scrolling workload | Hardware completions / requests | Presented fps | Interval p95 | Interval p99 | Intervals over 8.33 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default GPUI pacing | 180 / 180 | 26.30 | 42.485 ms | 48.517 ms | 179 |
| Explorer | 1,200 / 1,200 | 163.47 | 6.082 ms | 6.297 ms | 6 |
| Explorer with 49,189 Cut markers | 900 / 900 | 163.74 | 6.081 ms | 6.114 ms | 1 |

The normal run averaged 162.88 distinct presentations per second over the entire timed scroll. Draw p95 was 2.239 ms. The indexed marker lookup preserves paste order and removes completed moves. The former linear lookup averaged 14.53 fps on a private 165 Hz output with that many Cut markers, compared with 163.31 fps after indexing.

At 2560 × 1440 the same display reached 164.15 fps with 1,200 hardware completions and no discards. The p99 interval was 6.096 ms. One interval exceeded 8.33 ms.

System load matters. An earlier live Cut stress run during heavy CPU contention and swapping averaged 82.46 fps with ten discarded updates out of 900. A high-refresh monitor alone cannot guarantee a minimum rate. These are scrolling measurements. Startup, folder enumeration, decoding, other display modes and input-to-photon latency are separate workloads.

### Physical COSMIC output at 359.979 Hz

Each run used 100,000 files plus 300 directories, two navigation passes and 1,200 distinct scroll offsets. The table groups runs by the viewport GPUI reported. Each rate is the median of the run averages. All 22,728 distinct presentations had hardware completion feedback. There were 72 discarded updates.

| Profile | Viewport | Runs | Median fps | Range of averages | Hardware completions / requests | Intervals over 8.33 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Performance | 2560 × 1440 | 8 | 266.8 | 190.16 to 280.58 | 9,576 / 9,600 | 2.88% |
| Power Saver | 2560 × 1440 | 8 | 248.5 | 176.33 to 256.67 | 9,555 / 9,600 | 3.97% |
| Performance | 1200 × 760 | 3 | 323.0 | 320.61 to 325.71 | 3,597 / 3,600 | 0.22% |

GPUI reported HighPower or LowPower as appropriate during every run. The ranges overlap and other workloads continued on the machine. All 19 runs cleared 120 fps, though none sustained 360 fps.

To reproduce the full-size run with a temporary Performance hold, use the following command on a matching powered display. On this compositor the client frame added 40 pixels per dimension. Check the actual viewport in the output.

```sh
EXPLORER_BENCH_WIDTH=2520 EXPLORER_BENCH_HEIGHT=1400 EXPLORER_BENCH_FRAMES=1200 \
    EXPLORER_BENCH_TIMEOUT=32 powerprofilesctl launch --profile performance -- \
    bash scripts/bench-wayland.sh --live-output 359979 --min-fps 120 100000 2
```

### Private Weston outputs

Weston used its headless GL renderer with the same two refresh rates as the desktop. Hardware completion was zero for these virtual outputs. These measurements cover the private compositor only.

| Files | Viewport | Refresh | Distinct presentations | Presented fps | Interval p95 | GPUI draw p95 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 1200 × 760 | 164.835 Hz | 1,200 | 164.79 | 6.067 ms | 3.378 ms |
| 100,000 | 2560 × 1440 | 164.835 Hz | 2,400 | 164.19 | 6.067 ms | 2.819 ms |
| 10,000 | 1200 × 760 | 359.979 Hz | 1,200 | 350.69 | 2.778 ms | 2.497 ms |
| 100,000 | 2560 × 1440 | 359.979 Hz | 2,400 | 253.38 | 6.111 ms | 4.058 ms |

The 164.835 Hz navigation runs below started in fresh benchmark processes. Fixture creation warms filesystem caches. System caches were left intact. The first run is separate from the median of the following eight.

| GPUI measurement in ms | 10k first | 10k warm | 100k first | 100k warm |
| --- | ---: | ---: | ---: | ---: |
| First visible rows | 7.36 | 7.31 | 11.65 | 7.74 |
| All names projected | 11.78 | 12.96 | 68.57 | 54.88 |
| Metadata complete | 22.49 | 25.16 | 177.37 | 162.56 |
| Cached Type sort | 12.43 | 9.98 | 56.49 | 52.45 |
| Filter results | 8.36 | 7.15 | 22.87 | 19.68 |
| Switch to empty | 5.04 | 4.95 | 7.86 | 4.68 |

The empty workspace appeared in 516 ms and 481 ms respectively. The filter returned 607 and 6,145 matches. At 100k the error view took 7.21 ms and cancellation to an empty folder took 4.69 ms. D-Bus activation of the installed binary and a restored session can yield different timings.

## Work on the background executor

These isolated warm medians exclude scheduling and painting. The baseline uses the same release benchmark from immediately before Wave 6. The optimized filter tests membership without computing search relevance. Known ASCII file type labels use a cheaper comparison. The match counts were identical in both builds.

| Operation in ms | 10k before | 10k after | 100k before | 100k after |
| --- | ---: | ---: | ---: | ---: |
| Name sort | 1.96 | 2.00 | 27.88 | 27.50 |
| Type sort | 15.52 | 3.39 | 209.97 | 38.19 |
| Filter | 2.94 | 0.16 | 31.40 | 1.94 |

At 100k the recursive search walk took 16.94 ms. It counts candidates and excludes ranking and index building. A 4 MiB local copy through the transfer worker took 0.81 ms including sync. The payload is repetitive and can compress well on Btrfs. The timer stops before validation, logging and fixture teardown. The example verifies the bytes after every copy. These numbers characterize this fixture only.
