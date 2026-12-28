# Replace a contribution while Helm is running

This native macOS study exercises the [live contributions roadmap](../../docs/live-contributions.md).
It has three independent consumers. Studio Pool uses two placements, Swell
shows two live cameras, and Shot Viewer exports a shot at a different rate.
Only the pose generator can run in another process. The host owns the
placement, geometry, controls, shader passes and display.

## Try it

Run from prism/tools/helm with room for the release build and captures.
The study uses synthetic data and no hardware input beyond the window.

```sh
export CARGO_TARGET_DIR="$(cd ../../.. && pwd)/target" CARGO_PROFILE_RELEASE_DEBUG=0
cargo build --release --locked --features display
bin="$CARGO_TARGET_DIR/release/prism-helm"
out=$(mktemp -d)
cp recipes/a.json "$out/binding.json"
HELM_PAIR=1 HELM_BINDING="$out/binding.json" "$bin" --live &
```

Drag strip 2 on the moving console. In the same shell replace the file
with the second proposal. Try a different pair from
[Crosswind](recipes/crosswind) without rebuilding. The two windows use the
same relationship. Press C to change a camera. Replace the file with the
literal `null` to withdraw the relationship.

```sh
cp recipes/b.json "$out/new" && mv "$out/new" "$out/binding.json"
echo null > "$out/new" && mv "$out/new" "$out/binding.json"
```

This is the [trusted local file reader](../../crates/world/src/rehearsal.rs).
It watches the parent directory for replacements. Malformed replacements leave the incumbent and its
grip intact. Adoption before the next draw group invalidates old input.
A click still referring to a displayed image from the retired placement
cannot grab the new one. This editable path uses stock geometry and skips
the scheduled trial's extra GPU preview. The scripted trial below owns
admission and timeline recording. It does not listen to live file edits.

## Run the scheduled show

Close other test windows before measuring. Run the commands sequentially.
Use a fresh output directory. The Python checks require assertions enabled.
The movie step needs ffmpeg.

```sh
cargo test --release --locked --features display
HELM_TEST_BINDING=1 python3 -B verify-window.py "$bin" . "$out/windows"
HELM_PEARL=1 python3 -B verify-depth.py "$bin" "$out/depth"
python3 -B verify-show.py "$bin" "$out/proof"
python3 -B verify-show.py "$bin" "$out/film" --movie "$out/proof/process.json"
python3 -B verify-show.py "$bin" "$out/timing" --timing 4
```

The display build uses native Metal receipts. The scripted show requests
360 primary frames at 60 Hz and eight tail frames for receipts. The
1280×720 main window shares one preparation with a 320×180 observer
requested at 10 Hz. The observer pauses at frame 150, resumes at 240 and
closes after 319. The primary runs throughout. [The score](recipes/cues.json)
uses monotonic show frames for decisions and a separate epoch and source
tick for motion. Set HELM_CUES to a trusted alternate score and HELM_RECIPES
to a directory with a.json and b.json when launching manually.

```sh
HELM_PAIR=1 HELM_TRACE=1 HELM_DEMAND=shared HELM_PUBLISH=1 \
HELM_SHOW=live HELM_POSE=process HELM_RECORD="$out/performance.json" \
"$bin" --cadence > "$out/display.csv"
```

| Show frame | Request and expected outcome |
| --- | --- |
| 36 | Begin A. A worker validates 360 projected poses and bounds the added mesh. |
| 108 | Install A if ready. The copper glider follows strip 4, driven by strip 2. |
| 126 and 129 | Request B before its scheduled delivery. Retain A. Begin preparing B three frames later. Readiness alone never changes a cue. |
| 156 and 234 | Invoke the host camera command and return. The observer retains its own lens. |
| 160 | Send an invalid proposal. The old route survives. |
| 200 | Rewind the source to tick 144 with a fresh epoch. A planned loop can prefetch. On a miss the host can calculate this particular generator locally. |
| 246 | Install B on a fresh cue. The glider follows key 9 and strip 4 reverses. |
| 278–287 | Retire the producer, hold the last observation, then start a replacement before 288. |
| 336 | Withdraw. Release the rehearsal worker and its targets after the last requested route. |

The additive geometry limit of 8 KiB is a fixture allowance for one
4,368-byte folded glider, including vertices and indices. It leaves space
for detail experiments. It is not an estimate of total GPU residency.
The denial control sets the allowance to zero. The preview worker owns
a separate Renderer, Sea, Dawn and Film on the same device and queue.
It prepares seven pending pipelines once. For each candidate it renders
the moving mount at ticks 114, 122 and 138 in both lenses and waits for
GPU completion on the worker before offering it. The host polls completed
work and never joins it in draw. Each retained alternative keeps a compiled
relationship and two preview targets. The live scene has one mesh and the
two views share its pose. Keeping a second renderer can still compete with
the show for device time and memory.

The JSON take embeds the exact submitted pair, observation after overrides,
fader ownership, requested and committed routes, lens, camera overrides,
fallback, epoch and tick. The CSV associates them with view serials and
actual presentation timestamps. Replay needs neither the proposing worker
nor the pose process. It reruns the rendering code, so archive the build
alongside the take for future comparisons. Treat the local fixture files
as trusted inputs.

## What the checks distinguish

* The first capture takes the fader from the image actually shown. A
  second launch can pick a slightly different pose. For visual comparison
  the verifier replays only those fader overrides and compares all other
  source values before comparing frames. Timing runs inject fresh drags
  through the normal pointer handler, including while A and B are active.
* A visible-window test presses the previous image across an edit, then
  grabs the newly displayed control. Invalid input retains the grip.
  A valid change cancels it. Both views restore after withdrawal.
* The analytic pearl uses its own fragment shader. It projects the ray
  hit through the host lens, writes depth and discards misses. A cap
  hidden in the close view remains pickable from the other lens. The
  same sphere behind the cap leaves that contact exposed. The depth
  matrix checks forward, reverse and mixed roles. This custom shader has
  no planar or shadow pass. The glider uses stock geometry for both.
* [Authoring](AUTHORING.md) covers Pool's pending picks and the two
  independently written pairs. [Transport](TRANSPORT.md) covers Shot
  Viewer, process failures, the narrower pose protocol and the comparison
  to a finished Loom surface.

## Native results on the M4

Four releases of each mode ran in alternating forward and reverse order,
20 launches in total. Each launch requested six seconds of motion.
The timing runs did no image readback. Values are medians of the four
run statistics except the worst interval, which includes every launch.
The second window returned 37 positive display receipts per launch.

| Mode | Distinct primary times / 360 | Gaps over 25 ms | p99 / worst ms | Drag ms | Peak host / Metal MiB | Recovery ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | 356 | 4.5 | 30 / 50 | 22.91 | 354 / 123 | 27.13 |
| Preview then discard | 356 | 6 | 30 / 40 | 22.70 | 446 / 182 | 27.65 |
| Retain both, stay on original | 355.5 | 4.5 | 30 / 40 | 22.09 | 461 / 183 | 24.49 |
| Switch locally | 356 | 5.5 | 30 / 40 | 23.94 | 445 / 183 | 27.05 |
| Switch with child poses | 355.5 | 5.5 | 30 / 40 | 22.58 | 443 / 183 | 20.85 |

All 27 injected drags in each launch matched a positive primary receipt
within four requested frames. Drag time runs from synthetic dispatch to
the first such match. Recovery starts at the scheduled frame 288 deadline
and ends at the first displayed sample outside fallback. All 20 launches
held only during 278–287. Recreating the child starts one frame early.
These figures exclude physical device latency. The trials are too short
to rank delivery modes.

**Display ordering failed in four launches.** Counting only positive
Metal presentation times, 0-rehearse repeated two, 2-rehearse and
1-baseline repeated one each, and 1-process repeated one and stamped
frame 3 earlier than 2. The first audit stopped at that reversal. We
kept the captures, finished the remaining runs and reanalysed all 20.
The verifier now calculates gaps between distinct sorted timestamps and
reports non-increasing serial order separately as a failing timing check.
A receipt cannot tell us whether the user saw a backwards frame. The
latest input serial advances monotonically. No smoothness guarantee follows
from identical replay images.

Releasing the peer's input and renderer state took 0.029–0.125 ms.
Dropping the remaining native view took 20.9–29.7 ms on the event thread.
That exceeds one 60 Hz period even with the original scene. Separate
window teardown from draw scheduling before relying on live viewer churn.
The measurements do not isolate AppKit from surface destruction.

Memory samples use the host's physical footprint and Metal device allocation
before drawing each frame. They overlap and exclude child process footprint
and between-sample peaks. At frame 359 Metal had returned to 87.81 MiB in
both switching modes and the original. Preview-only and retained trials
kept 159.23 and 167.36 MiB respectively. A dedicated preview renderer
costs considerably more than the added mesh. Test sharing immutable
pipeline resources before expanding the number of resident candidates.

The separate functional run matched 23 sampled images across local, child,
unplanned seek and recorded replay, including both lenses. Denying both
candidates matched the original in all 23. Withdrawing them restored the
reference. The six-second film renders the recorded decisions at 60 fps.
Use the CSV for actual timing. The timing binary predates removal of an
unreachable second retirement block in the idle-frame loop.
