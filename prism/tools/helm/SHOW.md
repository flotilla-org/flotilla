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
cannot grab the new one. Both paths run the same geometry checks and offscreen GPU rehearsal.
Use the scheduled trial below to record a replay. Its editable mode
accepts proposals created after launch. The interactive window also
accepts a plain recipe without a cue.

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

## Original M4 measurements before sharing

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

## Live file offers in the scheduled host

An external author can use [the spatial inventory](recipes/independent/inventory.json)
to define an object and its bindings. No recompilation or file list at
startup is required. The two bundled alternatives still exercise the
original scheduled experiment when HELM_BINDING is absent.

Run from this directory with the release display binary built as above.
The last trial takes about two minutes. Run it without other GPU trials.

```sh
HELM_TEST_SPATIAL=1 HELM_SHARE=1 python3 -B verify-window.py "$bin" . "$out/pick"
python3 -B verify-contribution.py "$bin" "$out/live"
python3 -B verify-show.py "$bin" "$out/film-live" --movie "$out/live/live.json"
python3 -B verify-transport.py "$CARGO_TARGET_DIR/release" "$out/poses" --independent
python3 -B verify-cost.py "$bin" "$out/cost"
```

Build the pose-film example as described in [Transport](TRANSPORT.md) before
the second-host check. The timed trial accepts one private file updated
by atomic rename. The file may contain a complete relationship, literal
null for withdrawal, or a JSON object with an integer `at` and a `recipe`
holding either value. A bare value takes effect at the next observed
boundary after preparation. In the six-second show `at` counts primary
frames from zero, independently of seeks. In the unrestricted interactive
window it means the first draw at or after the source tick. A scheduled
frame missed in the scripted show leaves the incumbent in place. The reader
watches for directory events and checks the file again after rehearsal. It is
a latest-value mailbox, so intermediate changes may never be seen.

The reader validates the mapping, projects the mesh over 360 ticks and
renders both cameras at three poses. Host policy limits geometry to 8 KiB
in the default study. HELM_PREVIEW_MS optionally limits wall time. The
worker checks elapsed time before creating the renderer, between encodes
and after completion. It cannot preempt a submitted command. Set the limit
to zero to deny any added object. A superseded preview cannot replace the
newer observation. The host decides on the frame boundary. No callback
waits for a file, a pose reply or a preview fence.

HELM_SHARE=1 reuses immutable World programs on the same device and
format. The worker has its own simulation, images, camera history, binding
groups, sky and finish layers. Its scratch renderer retires after a file
preview or the second scheduled candidate. Held alternatives keep their
preview targets. HELM_DIRECT_CLOSE=1 suppresses native window animation
for the timing experiment. The two flags are independent and opt-in.

The recorded take embeds committed revisions and stores observed rejections.
The reader can coalesce input, so this is not an audit of every filesystem
write. The fixed drag script assumes known control visibility and cue times.
It only runs with the bundled pair and schedule. The interactive test
routes clicks through the actual windows. The paced file trial checks
cue timing, source loss, manual camera commands and exact replay separately.

### Acceptance checks

* Publish the lantern only after frame 54. Admit it at 108. Reject a
  withdrawal for frame 100 arriving after 114 and a malformed replacement.
  At 246 install the star, then withdraw at 336. Remove the source before
  replay. Both observers share preparation. Compare 24 sampled views and
  require the admitted interval to differ from a denied run on equal input.
* Use both lenses to tap each shape, check that the anchor moves, tap
  again, reset and compare. Put an opaque cover in front of a lowered
  lantern. Only the uncovered object may change its pad.
* Repeat the independent pair in Shot Viewer. The film host renders the
  local model against an independent or child pose source. A video alone
  cannot prove correct picking or continuous delivery.

### Repeated native measurements on M4

Run verify-cost.py above with display enabled. Four orders (ABCD, DCBA,
BADC, CDAB) give four launches per configuration. Each requests 360
frames at 60 Hz, 1280×720, on a 100 Hz display. A second 320×180 window
requests 10 Hz, pauses, resumes and closes. Timing runs omit readback.
Each row reports medians across launches, in milliseconds except MiB.

| Variant | First preview | Second | Peer drop | Input to shown | Display p99 | Gaps >25 ms | Host MiB | Metal MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A Separate |137.60|35.82|22.12|22.90|30|4.5|466.90|188.48|
| B Shared |55.08|35.70|23.00|22.68|30|5|455.85|182.65|
| C Separate, animation disabled |145.99|33.08|18.84|23.29|30|6|449.13|183.43|
| D Shared, animation disabled |51.81|35.80|20.27|22.67|30|5.5|447.02|189.57|

The first preview prepared seven effect jobs in A/C and zero in B/D.
Sharing also changes the target format policy and scratch lifetime.
This measures that combination. The second preview already reused work
in A/C. Memory columns are sampled maxima per launch. Host footprint
excludes the child and may overlap Metal device allocations. Do not add
them. All 27 injected drags per launch had matching positive display
timestamps within four frames.

**The strict delivery check failed.** Five repeated positive timestamps
in four shared runs (0-b, 1-b, 1-d and 3-d) occurred at frames 2–5.
In 1-d the callbacks for frames 1 through 3 reported the same presentation
time. No stamps ran backwards. Intervals use sorted unique positive
timestamps. Keep the separate failure even if p99 looks similar.
Record the first visible window transaction and compare a readiness
barrier with immediate startup before changing defaults.

Retiring the observer and retaining its receipts took under 0.1 ms in
every run. Dropping the remaining native view still exceeded one frame
at the median in every arm. Disabling animation did not resolve it.
Trace drawable release, surface destruction and native window close
separately before moving ownership between threads.

### Following native close into its owners

The release row splits the drop in declaration order. In four M4 runs
(separate/shared/shared/separate), total median drop was 25.08 ms.
Dropping the window handle took 25.01 ms, the wgpu surface 0.083 ms
and the remaining groups each under 0.001 ms. Logical observer
retirement took 0.072 ms. All four runs had a 30 ms display p99.
This localises the synchronous delay to the window call. A trace inside
the platform window implementation is still needed to distinguish AppKit
work from a wait triggered by closing the window. Do not retain a hidden
window indefinitely to move the delay outside the measurement.
