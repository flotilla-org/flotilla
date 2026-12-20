# Local Prism trial

Coordination lives on [Wheelhouse #976](https://github.com/flotilla-org/wheelhouse/issues/976#issuecomment-7876160050). Read the [intake brief](../../../prism/README.md) for the offline probe and intended boundary.

## Native build on macOS

From the monorepo root with the pinned Zig installed, run the first line once if the Ghostty prefix is absent. Use an isolated test dashboard before opening any personal session.

```sh
bash cleat/tools/prepare-ghostty-vt.sh
cd wheelhouse
WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh wheelhouse release
cargo test -p prism-overview --release --locked --lib -- --nocapture
out=$(mktemp -d)
WHEELHOUSE_PRISM=1 WHEELHOUSE_PRISM_TRACE=1 python3 tools/benchmark-overview.py \
  --output "$out/grid" --counts 16 --overview-view-mode grid --overview-readable-width 0 \
  --preview-refresh-budget --preview-surface-budget --preview-render-budget
WHEELHOUSE_PRISM=1 WHEELHOUSE_PRISM_TRACE=1 python3 tools/benchmark-overview-live.py \
  --output "$out/live" --count 16 --transitions --fit-grid --screenshots
```

Omit WHEELHOUSE_PRISM at launch for the original draw path. Omit WHEELHOUSE_PRISM_BUILD at build time to remove the dynamic library dependency. The build links from this local target directory. Keep the worktree in place.

For active frame timings, use the same binary without readback. The two runs should be sequential and on the same display.

```sh
for enabled in 0 1; do
  WHEELHOUSE_PRISM=$enabled WHEELHOUSE_PRISM_TRACE=1 python3 tools/benchmark-overview-live.py \
    --output "$out/time-$enabled" --count 16 --transitions --fit-grid
done
python3 tools/prism-overview/compare.py "$out/time-0" "$out/time-1"
```

The timer subtracts explicit event wait from the shell frame duration. The trace measures elapsed time from request to shell import, including asynchronous queueing and the delay until the next UI frame. Neither measure is a GPU timestamp.

## What the live check exercises

The native benchmark starts independent Ghostty terminal producers. On this base the window can build before it has a drawable. The shell restores its previous cache versions for unpresented work. The test inspects the selected workspace immediately after building, before that restoration. It still requires an admitted, nonzero hash and matching content version. This hook only observes the frame.

The ordinary Rows viewport can leave producers offscreen. Fit Grid requests all 16 so the all-producers marker check has a chance to pass. The screenshot run requests a bounded number of additional ticks after all markers arrive so that the drained checkpoint gets a drawable. It still requires a presented, drained frame. The timing runs request no extra ticks. Keep the standard Rows test separately for offscreen provider policy.

## Trial boundary

Wheelhouse resolves its own overview. The layer copies normalized rectangles, stable group IDs, current and attention flags, and closed-cluster counts capped at eight for the stack geometry. Wheelhouse retains the exact counts. No borrowed text leaves the frame. A per-window worker draws a plate for each tile into one immutable texture for the scene. Camera changes reuse it under the parent box clip. The UI keeps its own previews, labels, actions and picks. Trace lines in output.log show when a completed texture was imported. A completed replay without trace lines cannot prove that the layer appeared.

Green marks current, amber marks attention and the remaining hue follows stable group ID provisionally. The prototype has a 512-plate limit, a 1536-pixel long side and bounded in-flight work. It falls back while a new layout is pending. The command queue wait occurs only on the worker. The shell retains the Metal texture and retires it through its existing frame lifetime. Run separate timings without screenshots, since readback synchronizes the test.

## What needs proving next

- Distinguish cold start from steady state. Record texture readiness as an explicit benchmark event and compare matching ready checkpoints. Preserve the existing replay checks.
- Test real attention and regrouping, monitor changes and window close during GPU work. Use stable group identity and the shell's actual palette when available.
- Profile device memory across windows. The current worker owns a separate device per enabled window. Share the device before testing many windows.
- Try one live preview sampled inside Prism with explicit producer/consumer synchronization. Today Wheelhouse composites previews on top. Compare latency and quality before extending the approach.

## Local evidence on b3ea075

The release build used pinned Ghostty and a 1200×800 window resized to 900×600 and back. The capture run saved seven checkpoints under local/prism/capture. Four no-readback runs were ordered off1, on1, on2, off2. Each started 16 terminal providers and reached 16 final markers and idle. Durations below are active shell milliseconds after first paint.

| Run | Median | p95 | Max | First Prism texture, elapsed ms |
|---|---:|---:|---:|---:|
| off1 | 2.553 | 4.370 | 33.941 | — |
| on1 | 2.530 | 3.877 | 37.192 | 60.865 |
| on2 | 2.431 | 4.308 | 42.030 | 80.176 |
| off2 | 2.405 | 4.333 | 35.989 | — |

Each enabled timing run imported five textures. Later imports arrived in 9.92–13.26 ms. The repeated synthetic Grid check in local/prism/confirm passed twice. The earlier warmup rectangle count difference may recur because readiness remains asynchronous. The standard live Rows check only saw five final markers. No change to offscreen provider scheduling was made. Stable identity and attention tests await the new frame in Wheelhouse #976.

## ABI 25 native trial on d2eee56

The adapter follows the core's resolved views. Closed clusters have no tiles, so each gets a plate at its own bounds. A matte inset keeps accents outside native text. The cache compares the visual inputs directly. A version alone misses animated layout rectangles, and a text change alone needs no new plate. The shell owns labels, preview scheduling and activation by item ID. Result 1 is pending (native drawing alone), 2 imports a matching texture and 0 reuses it.

After the build above, run from wheelhouse with a fresh destination.

```sh
python3 tools/prism-overview/windows.py "$out/windows"
cargo test --release --locked -p wheelhouse-ffi --lib overview
```

The scripted replay runs two separate app processes concurrently. Both use the same pattern of 48 scripted terminals. The readable grid starts at 1200×800 and the fitted grid at 480×340. The latter keeps the current workspace live and shows 47 closed summaries, then chips at resize. A third 1100×750 run exercises cards. The longer phases give cold Metal pipelines time to finish. The normal 30-frame benchmark still runs unchanged. Require trace evidence of a matching import and camera reuse, plus eight native captures per run. The FFI test activates a saved item ID during an actual camera flight and checks the focus effect. No OS pointer event is injected.

The separate live test uses 16 real terminal processes with generated output. All final markers arrived and seven captures passed in local/prism/matte-live. The signed binary b8086db6 loaded the updated local dylib 11b91fd4. One sequential pair without screenshots gave active shell p50/p95/max of 2.362/4.294/36.030 ms disabled and 2.458/4.569/39.972 ms enabled. The latter imported in 86.276 ms then 9.444–10.994 ms. This is a spot check. Earlier cold capture saw 1552 ms to first texture and a 90 ms initialization frame. A short replay can end with no Prism texture. Longer observation makes this detectable and does not fix startup.

No personal dashboard was used. Each unplaced workspace makes its own cluster, so this does not verify multi-member stacks, real attention, or the usefulness of many adjacent counts of one. The paired run does not exercise sharing a device between windows in a single process. Next use a representative project tree with mixed attention and compare named summaries with singleton chips.
