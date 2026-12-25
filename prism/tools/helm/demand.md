# Time from a restored request to two visible lenses

A drawable request happens after the wake simulation. The thumbnail can
also wait for the whole foreground submission before asking for its own
drawable. Starting a stopwatch at each drawable hides both costs.

This Mac-only replay follows [Swell's schedule](../../docs/swell-demand.md)
with both Helm windows open. The 1280×720 foreground requests ticks
0–119 and 300–359 at 60 Hz. The 320×180 observer requests every sixth
tick in 60–179 and 300–359. There is no simulation or draw demand during
ticks 180–299. At 300 both lenses share one simulation, including replay
of 71 contact steps. Eight extra ticks let pending receipts arrive.

Run from this directory on a Mac with both windows visible. Keep the
image comparison separate because synchronous readback changes timing.

```sh
cargo test --release --locked --features display
cargo build --release --locked --features display
bin="${CARGO_TARGET_DIR:-target}/release/prism-helm"
d=$(mktemp -d)
export HELM_TRACE=1 HELM_PAIR=1
unset HELM_BATCH HELM_FRAMES HELM_PUBLISH HELM_DELAY_RESTORE
HELM_DEMAND=shared "$bin" --cadence > "$d/shared.csv"
HELM_DEMAND=separate "$bin" --cadence > "$d/separate.csv"
HELM_DEMAND=shared HELM_DELAY_RESTORE=1 "$bin" --cadence > "$d/delayed.csv"
HELM_DEMAND=shared HELM_PUBLISH=1 "$bin" --cadence > "$d/published.csv"
python3 demand.py "$d"/*.csv
for mode in shared separate; do
  HELM_DEMAND=$mode HELM_FRAMES="$d/$mode" "$bin" --cadence > "$d/$mode-proof.csv"
done
python3 demand.py "$d"
```

## Reading the measurements

* Each `source` record identifies a lens, drawable serial, scheduled time,
  entry before checking the simulation, scene tick and preparation number.
  The host samples Core Animation time alongside the scheduling epoch.
  The two clocks are read consecutively. The comparison assumes the Mac
  stays awake during the six-second test.
* For restoration the report measures three consecutive intervals, all
  against that one source deadline. The first ends just before simulation.
  The second ends on the first drawable request from that lens. The third
  ends at its first positive presentation timestamp. Check which tick
  that was. A pending callback, unstamped drawable or tied timestamp
  cannot establish independent visibility. Last serial wins on ties.
* The optional delay sleeps for 16 ms before simulation on the return.
  It tests whether pre-request cost appears in both views. Separately
  enabling publication starts with worker-built geometry and includes
  pose updates. The initial worker join happens before replay begins.
* Each draw uses one full-resolution diagnostic GPU interval between
  outer marked passes. GPU ticks have a different epoch. The tool checks
  all 210 measured intervals and reports spans older than 250 ms separately.
  Only fresh spans are eligible for adaptive feedback. The replay keeps
  adaptation disabled. A late span is still work. A missing span fails
  the audit. A saturation run can exhaust the six query slots.
* Statistics show count and median/p95/maximum in ms. Host encoding
  includes drawable acquisition. Host and GPU costs can overlap. Input
  starts at the injected fader change. The display timestamp is a Metal
  receipt. Neither hardware input delay nor panel scanout is measured.

## Restoring on Apple M4 Metal

Seven ad hoc signed release launches on 24 December 2026 preserved
all 1,470 GPU intervals. This includes the first 14 measurements after
the pause and 70 thumbnail-only spans that arrived outside the feedback
window. The earlier intermittent first-frame GPU timestamp defect
remained fixed. All twenty captures matched the corresponding guarded
reference files byte for byte. Comparing the two modes to each other,
eight matched and thumbnails 90 and 354 each differed by one level in
one channel, as before.

The five runs without readback recorded the following milliseconds.
“Before request” is the time omitted by starting each stopwatch at
its own drawable request. “First stamp” measures from the common
restoration deadline to the first positive presentation timestamp.

| Run | Foreground before request | Foreground first stamp | Thumbnail before request | Thumbnail first stamp |
| --- | ---: | ---: | ---: | ---: |
| Shared | 7.32 | 66.59 | 12.36 | 126.59 |
| Separate | 5.52 | 57.95 | 9.06 | 127.95 |
| Shared with injected delay | 21.98 | 79.05 | 23.91 | 129.05 |
| Shared with publication | 2.53 | 45.58 | 4.19 | 125.58 |
| Shared repeat | 2.25 | 45.28 | 3.94 | 125.28 |

The injected delay produced the **shortest** request-to-stamp time for
the thumbnail (105.14 ms) and the **longest** deadline-to-stamp time.
Startup and machine load also varied. A single run cannot rank the
publication modes. All 100 foreground changes and 39 of 40 eligible
thumbnail changes had positive stamps across those five runs.

### Why tick 306

In all seven runs, including both capture controls, thumbnail serial 21
was acquired and encoded for tick 300. Its GPU interval was 2.64–3.47 ms.
The presented callback entered 28.75–43.93 ms after the deadline, but
the layer reported no positive presentation time. The bridge records
that as `UINT64_MAX`. A pending callback would be zero. The callback
preceded the next thumbnail request by 59.26–74.67 ms.

The host requests no thumbnails on ticks 301–305. The next due tick,
306, was exactly 100 ms later. Serial 22 got a positive timestamp
25.18–29.05 ms after that tick's own deadline. This accounts for the
125–129 ms to the first positive receipt. There were no intervening
ties. In a synthetic copy of the first trace, assigning a positive stamp
to serial 21 moved the audit result to tick 300. Removing the first
foreground GPU interval separately failed the audit.

Both startup and restoration also lacked a positive first foreground
timestamp in all seven trials. These traces cannot establish physical
visibility of an unstamped drawable or the cause inside the display
stack. Check independent scanout evidence or a controlled extra request
after inactivity before changing the 10 Hz demand policy.

## Cost of checking a press against the displayed scene

Use the shared published run above with HELM_PICK_DEPTH=0 and again with
HELM_PICK_DEPTH=1. Pass each CSV to `python3 -B demand.py`. Keep both
windows visible. Repeat in reverse order. Separately set HELM_FRAMES to
a fresh directory in each mode and compare the two directories.

Four native Mac runs per arm in order ABBA BAAB produced these medians
of per-run p50 / p95 times in ms. A omits depth picking. B reads the
nearest opaque depth in the control's projected bounds.

| Interval | A | B |
| --- | --- | --- |
| Primary GPU alone | 4.99 / 6.56 | 5.25 / 6.92 |
| Primary GPU alongside observer | 5.16 / 6.88 | 5.30 / 6.86 |
| Observer GPU alongside primary | 2.36 / 2.99 | 2.37 / 3.03 |
| Restored primary GPU | 5.74 / 7.29 | 5.89 / 7.59 |
| Primary input to shown | 25.46 / 33.53 | 26.43 / 33.53 |
| Observer input to shown | 45.84 / 65.69 | 47.12 / 65.08 |

Each arm showed 80/80 primary and 31/32 observer movements. Each run
used 190 preparations for 210 draws. The small sample cannot establish
a latency bound. Ten scheduled captures and 26 interactive captures
matched exactly across modes, including covered controls in both scenes.

Two further B runs with counters each recorded 168,515,852 primary
bytes and 29,184 observer bytes across the schedule, zero empty crops
and a 20,988,928 byte peak logical buffer footprint. The crop counts
include pair packing. The footprint counts retained, recycled and
scratch buffer capacities. It excludes the original depth attachment,
driver allocations and transfer overhead. A full-screen primary crop
can dominate even with a small observer. Keep the feature opt-in while
testing tighter bounds and occlusion at the edges of moving controls.
