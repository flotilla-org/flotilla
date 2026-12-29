# Helm

[Run the two-camera contribution study](SHOW.md) · [Author a placement](AUTHORING.md) · [Move poses to a child process](TRANSPORT.md)

A passive 21-control study on the pink Swell launch. The current boat pose
carries the panel, its protective meter rail and the selected fader contact.
The independent Dawn and Film layers supply sky and display-linear output.
The stock water pass still owns its environment lighting.

This offscreen Metal experiment has a separate Cargo workspace to keep
the boats, equipment and study features out of ordinary host builds.
It builds the Prism crates in this checkout and uses pollster to wait for wgpu.
Run from the repository root.

```sh
export CARGO_TARGET_DIR="$PWD/target/helm"
cargo run --locked --manifest-path prism/tools/helm/Cargo.toml -- "$CARGO_TARGET_DIR/proof"
cd "$CARGO_TARGET_DIR/proof"
for n in *.rgba; do
  ffmpeg -loglevel error -y -f rawvideo -pixel_format rgba -video_size 1280x720 \
    -i "$n" -frames:v 1 "${n%.rgba}.png"
done
```

## Same publication over the Studio Pool

Run from this directory. The two offscreen runs share the worker, control
layout, pose update, recording and renderer. Each folder gets 1280×720
RGBA captures. The pool fixture always uses the worker.

```sh
export CARGO_TARGET_DIR="$PWD/../../../target/helm"
cargo test --release --locked --features display
cargo build --release --locked --features display
bin="$CARGO_TARGET_DIR/release/prism-helm"
HELM_TAKE=take.txt HELM_PUBLISH=1 "$bin" "$CARGO_TARGET_DIR/ship"
HELM_TAKE=take.txt HELM_POOL=1 "$bin" "$CARGO_TARGET_DIR/pool"
```

The first conflict was placement identity. The original Swell helper
looks up one assembly named `published` in the output mesh. A second
copy of the same source passes its pointer check, overwrites the first
pose and targets the first assembly on removal. Studio Pool keeps the
original name for a stationary reference. It gives a moving console
its own persistent World mount, applies the published pose before
extraction and binds each material table to its own occurrence afterwards.
A pick carries the mount ID and playback generation. Swell and the
inspection bench still reserve a single name in their separate meshes.

The display build first runs the window's existing layer conflict checks
offscreen. It rejects two skies, two final passes and optics after final
colour. The 25 pool captures then check the following.

- At tick 114 the right console switches from generated readings to
  `take.txt`. Its shadow darkens the terrace beyond the panel edge at
  (930,360), leaving (320,360) unchanged. A separate opaque cover hides
  strip 2 in the close camera alone. The retained clear pose can still
  identify it after the panel moves. The fixed copy and a seek reject
  that hit.
- Primary frames at 122 and 138 match byte for byte with and without
  the observer. Both replays reach the same fluid state. A synthetic
  tap at 114 ends at 115 via `advance_hidden`. Holding until the next
  requested image lets the solver ring again at 120. The CPU test
  reproduces two strikes versus one.
- At 138 the worker accepts another recording request. Before taking
  the reply, the host switches back to generated input. It discards the
  late reply and restores the observer. Compare `resumed` with `pair-138`.
  Both cameras change, the readings match the generator at 138 and
  `resumed-solo` matches the returned primary. Picks from the first
  generated frame and the recording both fail. The returned close-up
  accepts a fresh pick.
- Seeking restores both recorded frames. Changing strip 2 light alone
  changes the reflection below row 460. Removing the moving console and
  its rail restores both baseline frames with the fixed copy still present.

The binding generation changes on a source switch or backward tick.
Using just the source name and tick could revive an old result after
switching away and back. The worker retains one mobile mesh throughout.
The host allows one pending request and checks the generation on receipt.
Detaching closes the channel with an unread reply. The scoped thread
must exit before the proof reports success. The CPU test also checks
that no worker reference keeps the mesh alive.

On Apple M4 Metal the 25 images with `HELM_DEPTH=observers` matched their
respective uniform-depth controls exactly. Compare each `-0.rgba` with the
default run and each `-1.rgba` with `HELM_DEPTH=reverse`. The light-only
change affected 1,223 water pixels. All 22 earlier pool images matched
`c21bc574` exactly. All 17 published Swell and bench
captures matched the release built from `15ce22dd`.

This is a synchronous Metal fixture with a synthetic take and a scripted
orbit above the rim. It checks a retained image, without presentation
timestamps, physical input, support geometry or an external process.
The worker handles requests during the replay. Both channels are blocking
and have zero queue capacity. Cancellation discards a result after the
worker computes it. This fixture cannot recover a stalled worker or
measure interactive latency. See [demand](demand.md) for window tests.

### Stalled workers, CPU experiment only

From this directory run the deterministic stall tests without a display.

```sh
cargo test --release --locked --features display publication::feed::stall
```

The blocking replay above waits for a cancelled request before the
replacement can run. The test-only host instead polls two fixed workers,
each with one outstanding request at most. Both use the same snapshot
update as the recording replay. A replacement may use the free worker
while an obsolete request still occupies the first. The host attempts at
most two sends per request and two receives per poll, all nonblocking.
With no free worker it declines the update. The experiment uses three
synthetic host steps as a deadline to exercise both sides of expiry.
This clock continues forward across a recording rewind.

The driver pauses workers at explicit gates. It checks a replacement
pose and a retired pick, a rewind with a ready reply, expiry before
adoption and detach before release. Two paused workers consume all
capacity for 100 host updates while a Studio Pool strike appears, ages
one second and expires. When the first worker becomes available, its
new result survives a simultaneous obsolete reply from the second.

Only the test driver waits for gates and joins the workers after release.
Dropping the host closes its channels. It cannot interrupt a stuck
computation or reclaim that thread's memory. Two permanently wedged
workers would exhaust this pool. No native window, Metal replay or
latency claim uses this policy.

## Assertions in the capture

- At tick 114 the chase and close cameras share one preparation. Compare
  `stock` without the panel and `live` with generated port readings. Both
  use the same custom sky, grade, hulls and 72-tick wake window.
- The close eye can pick strip 2. A second ray reaches the same nominal
  contact without the rail, and the rail rejects that ray when mounted.
  The hit follows the cap and hull to tick 138. A new occurrence key
  rejects the old selection.
- At tick 138 the primary image and fluid state match with one camera
  (`solo`) or two (`pair`). The observer does no simulation work.
- Seek back to 114, rebuild the wake and read the in-memory recording by
  port. Both `seek` images match `live` byte for byte. Playing tick 138's
  controls over the same tick 114 sea changes both images (`substitute`).
  Rewind the panel geometry and contacts in place. Both `removed` views
  match `stock` byte for byte.
- A separate low lens compares `dark` and `bright` while changing only
  strip 2 feedback, which also drives the rail. The reflection callback
  runs and the bottom quarter of the image changes. On the initial Mac
  run 1,023 water pixels changed. That count is diagnostic and depends on
  the backend and view.

In this original proof only the fixture rail and panel cap tops participate in CPU picking.
The roof placement is authored. No general collision solver, device
commands, window presentation, live capture or timing claims. The harness
builds geometry per snapshot, renders observers serially and waits for
each readback. It exercises one sky owner and one final-colour owner in
fixed order. The optional window below adds conflict checks. The separate depth trial below exercises reversed lenses.

## Interactive window

The optional native host runs the same Swell simulation, mount, control
layout, sky and film. It is a standalone Mac study. It does not control
equipment, change Wheelhouse or require the Orbit package. Run from the
repository root on a Mac with a visible desktop.

```sh
cd prism/tools/helm
export CARGO_TARGET_DIR="$(pwd)/../../../target/helm"
cargo build --release --locked --features window
bin="$CARGO_TARGET_DIR/release/prism-helm"
"$bin" --live
```

Start on the cabin roof. Drag a slider vertically, or click a pad to
toggle its reading. O adds Prism's HDR optics before Film. Strip 2
then changes exposure and key 3 changes bloom. Try those with Space
to pause the simulation. C switches between the close and chase eyes.
M removes or mounts the instrument. R clears overrides. Escape closes.

The local panel holds a grabbed reading while the boat moves. Local
overrides take precedence over generated samples until reset or removal.
Camera changes, seeks, resize and mount changes invalidate capture.
The host checks proposed layers before encoding. Two skies, a resolve
after a display-linear finish or an inert layer claiming final colour
are refused under this study's policy. A second sky, a second Film and
HDR after Film exercise the first two cases against live objects.
The stack policy is local. The engine still accepts other orderings.

### Reproduce

From the same shell, use a fresh output directory. The capture trial
requires a 1280 × 720 physical client area and a visible window.

```sh
out=$(mktemp -d)
"$bin" "$out/reference"
python3 verify-window.py "$bin" "$out/reference" "$out/full"
HELM_REUSE=1 python3 verify-window.py "$bin" "$out/reference" "$out/reuse"
for f in "$out/full/"*.rgba; do cmp "$f" "$out/reuse/${f##*/}" || exit 1; done
"$bin" --cadence
HELM_REUSE=1 "$bin" --cadence
```

The Python driver sends one command at a time over the experimental
stdin path. The window replies after copying its own drawable, converting
BGRA to RGBA. Scripted coordinates come from projected anchors and enter
the same ray and drag functions as native pointer events. The script
checks all 23 steps including held motion, pad toggle, external optics,
removal, remount and stale drag. Pixel comparisons use the matching
build's offscreen reference. Frame 9 shows the optics, frame 13 the
lowered fader, frame 14 the bare roof. The original 15 debug captures
also matched the pre-window files byte for byte. The low camera test
still changed 1,023 water pixels under light-only substitution.

Each continuous trial submits 120 frames with the panel, 120 with
optics, then 120 without the panel. No readbacks or input script.
HELM_REUSE=1 reuses prepared geometry for unchanged simulation ticks,
port values and layer participation. The camera can still change.
Four M4 release runs in order produced the following warm p95 interval
between calls returning from queue presentation, excluding the first
ten draws of each phase.

| Preparation | Preparations / 360 | Panel ms | Optics ms | Bare ms |
| --- | ---: | ---: | ---: | ---: |
| Every draw | 360 | 12.80 | 12.46 | 14.29 |
| Reuse | 217 | 14.25 | 14.11 | 14.43 |
| Reuse | 216 | 14.34 | 14.45 | 14.36 |
| Every draw | 360 | 12.77 | 12.08 | 12.05 |

All 23 captures matched between the two policies. Reuse stays opt-in
because the slower intervals got worse. The numbers cover submission
cadence, not GPU execution or actual display. Picking uses the last
submitted pose. Window-system input, physical screen timing, full mesh
occlusion, cross-process geometry, two simultaneous interactive views
and removal under GPU loss still need testing.

### Metal presentation receipts

From this directory, with an absolute target path and the same release
references as above, run on macOS with a visible 100 Hz display.

```sh
cargo build --locked --release --features display
bin="$CARGO_TARGET_DIR/release/prism-helm"
python3 measure-display.py "$CARGO_TARGET_DIR/receipts" --binary "$bin"
python3 measure-display.py "$CARGO_TARGET_DIR/receipts"
python3 verify-window.py "$bin" "$out/reference" "$CARGO_TARGET_DIR/shown"
```

The optional host owns a CAMetalLayer under the normal winit view.
A callback keeps only the timeline alive. Zero means no receipt yet,
UINT64_MAX means a callback with no positive presentation time. Only the
first 511 draws keep timestamps. The latest positive serial continues
throughout interactive use. A pick requires a matching saved pose in the
eight-entry ring, window dimensions and panel generation. The default
window build still uses submission order.

Four M4 release launches, each 360 submissions plus eight drain draws.
Warm differences use consecutive distinct positive Metal timestamps
within a phase after its first ten submissions. Equal timestamps use the
last serial. All callbacks arrived. Unstamped and tied counts cover the
whole trial. Each row had 327 warm intervals.

| Reuse | Prepares | Unstamped | Ties | p99 ms | Max ms | >15 ms | Same tick | Skipped ticks (events) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Off | 360 | 6 | 0 | 10 | 20 | 2 | 128 | 0 |
| On | 217 | 6 | 0 | 10 | 30 | 2 | 131 | 1 |
| On | 216 | 3 | 1 | 10 | 20 | 2 | 131 | 0 |
| Off | 360 | 7 | 0 | 10 | 30 | 3 | 129 | 1 |

The 60 Hz simulation repeats poses at 100 Hz. Submission jitter alone
overstated the difference in displayed intervals. These short runs do
not resolve rare stalls or measure energy savings. Reuse stays opt-in.

The rehearsal waits for a positive receipt between steps and redraws
unstamped poses. All 23 common images matched the ordinary window byte
for byte. Three extra steps return to the mounted panel, submit tick
138 and press immediately while tick 114 is still the latest receipt.
The captured value was 0.75569415 from tick 114. This exercises the
scripted pointer path at dispatch, without measuring physical input
latency or the time photons arrive at the eye.

### One boat in two windows

Run the display build from above. Give each command a fresh output directory.

```sh
HELM_PAIR=1 "$bin" --live
HELM_PAIR=1 python3 verify-window.py "$bin" "$out/reference" "$out/paired"
for close in primary observer; do
  HELM_PAIR=1 HELM_RETIRE=$close python3 verify-window.py "$bin" "$out/reference" "$out/drop-$close"
done
python3 measure-display.py --pair "$out/pair-trials" --binary "$bin"
python3 measure-display.py --pair "$out/pair-trials"
```

C changes the focused camera. Space, M, O and R affect the performance
in both windows. Closing either live window leaves the other running.
The close handler retains the remaining surface size in World and HDR
optics before requesting another draw. The retirement rehearsals pair
1280×720 with 320×180, check World's retained targets before redraw and
compare the surviving drawable at the same tick with optics enabled.
This tests ownership, not the time at which Metal reclaims physical memory.

Each view has its own surface, camera, cursor and displayed-pose ring.
A grip belongs to the window that took it. Releasing a grip leaves the
control value in place until reset or dismount.

The first uncovered view drives the live clock once per cycle. Both
views share the same device, sea, geometry preparation and layer stack.
The pair always reuses unchanged preparation. Camera roles stay attached
to views across lens changes. GPU work is submitted separately in order,
so the second camera can use the same mutable rendering resources.
A slow drawable can hold up both views. The experiment assumes matching
surface formats and a common adapter.

The scripted two-window rehearsal steps one camera at a time. It checked
26 drawable captures apiece with ordinary and instrumented windows, all
matching between builds. The first 21 captures used eight preparations.
Checks include picking through the second camera, rejecting the other
window's drag, identical pixels at equal lenses, shared pad feedback,
stale picks on removal, closing the first view mid-grip, preserving its
setting and restoring the original moving reference after reset.
The continuous two-window runs below exercise simultaneous redraws.
They do not inject pointer events or read back pixels.

Two counterbalanced sweeps on M4 Metal at 100 Hz, 360 cycles per launch
plus eight drain cycles. Compare positive timestamps for the same cycle,
omitting the first ten cycles per phase. Each launch yielded 330 pairs.
The measure is absolute skew above 5 ms. Per-launch counts matter
because an offset can persist for the rest of the launch.

| Present policy | First sweep | Second sweep | Split pairs |
| --- | --- | --- | ---: |
| Immediately after each submission | 330, 0, 0, 0 | 0, 330, 330, 220 | 1210 / 2640 |
| After both submissions | 0, 0, 4, 0 | 0, 0, 0, 0 | 4 / 2640 |

HELM_BATCH=1 defers the two present calls until both command buffers
have been submitted. The calls remain separate and the maximum observed
batched skew was 30 ms. Keep this opt-in pending latency, asymmetric
load, resize and mixed-display checks. Rehearsal deliberately presents
each requested image immediately. Batched fidelity and interaction
latency still need their own checks.

### Batch fidelity and drag latency

With the macOS display build and fresh output directories, run these
checks separately. Avoid overlapping timing runs with other GPU work.

```sh
python3 verify-batch.py "$bin" "$out/reference" "$out/paired-pixels"
python3 measure-display.py --pair --input "$out/drag" --binary "$bin"
python3 measure-display.py --pair --input "$out/drag"
```

The image check holds each phase at tick 114 for the first 24 frames,
then advances from tick 138. Both drawables are copied before presentation
and read back after the two present calls. At four poses per phase and two
cameras, all 24 drawables were byte-identical across policies. The first
mounted and removed images from both lenses matched the original study.

Timing runs use the live clock without image copies. A script projects
strip 2 from the latest displayed pose, presses via the window's pointer
path and waits for a clear view if the rail blocks the centre. At tick
122 with value 0.75 the low camera's ray hits the rail first. The high
camera can still grab the cap. This is covered by the pitching boat test.
A rehearsal now retries a temporarily unavailable drawable on redraw,
without repeating the user command.

The script alternates between 25% and 75% every four scene steps for 20
moves from each camera. The first camera controls the plain panel and
the second controls it with optics active. Each event starts at host
time directly before dispatch of the drag. Each window gets credit for
the first reported presentation carrying the requested value within
four draws. Tied timestamps only credit the last drawable. This excludes
input hardware, time queued in AppKit and panel scanout. It includes the
cost of acquiring and drawing both windows when that precedes display.

M4 at 100 Hz, two sweeps in order 01101001 (0 presents immediately,
1 defers both). Each row combines four launches. Both windows received
all 160 requested changes in every row. The last column counts warm
pairs more than 5 ms apart out of 1,320.

| Sweep | Policy | Owner p50 / p95 ms | Peer p50 / p95 ms | Split |
| --- | --- | ---: | ---: | ---: |
| 1 | Immediate | 36.48 / 38.43 | 36.48 / 38.84 | 330 |
| 1 | Deferred | 37.94 / 47.96 | 38.34 / 47.96 | 828 |
| 2 | Immediate | 36.42 / 38.31 | 36.42 / 38.94 | 990 |
| 2 | Deferred | 38.17 / 48.02 | 38.30 / 48.02 | 990 |

Keep immediate presentation. The earlier no-input advantage did not
repeat under interaction. The two workloads also differ in preparation
count. Splits persist across whole launches, so the individual frames
are correlated. We cannot attribute the offset specifically to input.
A next test should trace per-window acquisition and outstanding drawable
counts against receipts, including asymmetric load and resize.

### Which window waits for a drawable?

The macOS display build includes a paired cadence experiment. It uses
immediate presentation throughout. Each trial starts with one camera
acquiring, submitting and presenting before the other. Reversing order
does not exchange cameras, roles, selection or simulation ownership.

```sh
python3 trace-windows.py "$out/fixed" --binary "$bin"
python3 trace-windows.py "$out/reverse" --swap --binary "$bin"
python3 trace-windows.py "$out/adaptive" --balance --binary "$bin"
python3 verify-batch.py --order "$bin" "$out/reference" "$out/order-pixels"
```

Omit --binary to reanalyse each directory. Each sweep uses 16 launches,
both starting orders and the same 40 pointer moves per launch. Half
resize the observer from 1280×720 to 640×360 for steps 112–231 and
restore it. The audit verifies actual Metal texture sizes, acquisition
order, shared ticks, preparation counts and presentation receipts.
The two resizes happen between gestures. An earlier resizing attempt
during a drag cancelled the grip and invalidated the scripted motion.

HELM_TRACE measures the blocking call to CAMetalLayer.nextDrawable
and timestamps entry into its completion callback. Outstanding means
issued draws still awaiting a presentation callback, including any
already shown but awaiting notification. It is not a hardware queue
depth. The host compares counts before either acquisition. The offline
audit reconstructs counts at entry to the first acquisition. These
instants can differ by the time spent on window and surface checks.

For skew, exclude the first ten steps of each 120-step phase and the
eight steps after each scheduled resize, even on fixed-size trials.
Count a split over 5 ms on two positive timestamps. Keep long intervals
over 15 ms separately across both windows from step 10 onward, including
resize. The reversal trial switches unconditionally at step 80. The
adaptive trial gives the second view first choice when it has more
unresolved callbacks for three consecutive cycles. Neither waits for
an extra display event. Both use the same prepared scene.

Three M4 Metal sweeps on the same 100 Hz screen. Each policy was run
as its own block. Camera order and resize were counterbalanced within
each block. All 640 drag changes per block had receipts on both windows.

| Policy | Split / measured | Missing pairs | Owner p95 ms | Peer p95 ms | Long intervals | Max ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Fixed order | 2494 / 4988 | 36 | 48.01 | 47.96 | 36 | 40 |
| Reverse at 80 | 619 / 4988 | 36 | 38.56 | 38.88 | 46 | 40 |
| Adaptive | 3 / 4982 | 42 | 47.98 | 47.98 | 37 | 50 |

Eight fixed-order launches had persistent skew. The second view was late
in every split regardless of camera identity. It had one more outstanding
callback in all 2,494 split pairs, with a drawable wait above 5 ms in
2,420 while the first waited at most 5 ms. Counts matched for all 2,494
aligned pairs. These observations identify a useful scheduling signal.
They cannot isolate compositor policy from GPU and CPU scheduling.

The one-time reversal and adaptive trials had zero measured splits from
step 90 onward. The adaptive policy changed order 12 times in total.
It brought the views together without reducing tail input latency.
Order reversal preserved all 24 fixed-time images and four original
reference matches. This proves the two issue orders on those poses.
Feedback-driven changes at arbitrary times still need long runs,
unequal refresh rates, resize under active input and host validation.
Keep all scheduling experiments confined to paired cadence runs.

## Replay one panel on the launch and a dry bench

Run the two offscreen Metal proofs from `prism/tools/helm`. Keep the default
proof for the rail occlusion and light-only reflection checks.

```sh
export CARGO_TARGET_DIR="$(pwd)/../../../target/helm"
cargo test --locked
cargo run --locked -- "$CARGO_TARGET_DIR/default"
HELM_TAKE=take.txt cargo run --locked -- "$CARGO_TARGET_DIR/take"
cd "$CARGO_TARGET_DIR"
for i in 0 1; do
    cmp "default/live-$i.rgba" "take/ship-live-$i.rgba" || exit 1
    cmp "default/stock-$i.rgba" "take/ship-removed-$i.rgba" || exit 1
done
```

`take.txt` is a synthetic recording independent of the generated inputs.
Each row gives a 60 Hz tick, six strips and fifteen keys in port order.
Values range from 0 to 127. The reader holds each row until the next tick.
The proof expects the supplied poses at 114, 122 and 138.

- Both environments replace generated input at tick 114. The launch
  cameras and the bench must all change. The bench keeps one assembly
  and source mesh while its joint poses and materials change. Its image
  must match a fresh build. A point beyond the panel darkens in shadow
  while an exposed point stays lit.
- The close view holds tick 114 while the chase view and bench reach 122.
  A ray through strip 2 in the held image misses that strip on the newer
  frame. Picking against the held pose follows the strip to its new
  position. The bench resolves the same port under its own occurrence.
  The ship pick cannot transfer to the bench or survive a seek.
- Drop the close view and compare both later chase images and final fluid
  state with a paired run. Seek to 114, restore generated input, then
  remove the panels. Each step must restore the matching images exactly.

The bench has a fixed plate. The assembly palette moves caps and skirts.
The launch needs the entire plate to pitch with the hull, so Helm still
bakes the full panel into that mesh. Both consume one observation per tick.
This proves shared input across two placement paths. Independent geometry
publication, GPU residency across scene changes, whole-mesh depth picking
and concurrent window presentation remain open. The held view here is a
completed offscreen capture.

## Metal replay on the monorepo pin

At `a38a67c2`, Helm uses wgpu 31.0.1. The offscreen proofs passed with
default features and with all features. The 15 default and 26 recording
captures matched between builds. The interactive results above predate
this port. No window or timing trial ran during the port.

Against Helm `48bb1dca`, all ten unmounted images matched exactly. All 31
mounted images differed. The largest count was 101,989 changed pixels in
`default/pair-1.rgba`. The largest absolute channel difference was 28
on the 8-bit scale. No comparison threshold changed.

To isolate the change, we built the same Helm sources against each side
of `f5ea7def`. The 41 captures on its parent `ae9a1daa` matched the old
set byte for byte. The 41 on `f5ea7def` matched the new set byte for byte.
That commit changed the equipment grain and water spray shaders. The dry
bench also changed, so water alone cannot explain the difference.

To repeat this comparison, run the two proofs above with each revision's
Prism crates. Keep each revision's output in a separate directory.
Compare the `default` and `take` directories with `diff -qr`.

## Check who owns a covered pick

From `prism/tools/helm`, run the default proof and the depth trial separately.

```sh
export CARGO_TARGET_DIR="$(pwd)/../../../target/helm"
cargo run --locked -- "$CARGO_TARGET_DIR/default"
python3 verify-depth.py "$CARGO_TARGET_DIR/debug/prism-helm" "$(mktemp -d)/depth"
HELM_DEPTH=1 cargo run --locked -- "$CARGO_TARGET_DIR/depth"
cd "$CARGO_TARGET_DIR"
for i in 0 1; do
    cmp "default/live-$i.rgba" "depth/clear-$i.rgba" || exit 1
done
```

At tick 114 an independent layer draws an orange square with `Layer::solid`.
It covers strip 2 in the close view. The chase view can still see the cap.
The panel never receives the square's geometry. Its cap and rail test
accepts both clicks, including the one on the square.

A second plate sits 9 mm above the cap and below the rail top. It
blocks only the close view. The original rail-plane test accepted that
hidden control. Film now records the nearest reciprocal axial depth,
the pixel centre ray and its four corners. The host calculates the
closest possible cap surface across that pixel, including the 0.7 mm
ridges in the authored panel and one relative step of RG16Float storage.
This accommodates the nearest MSAA sample landing off centre.

The trial checks the projected contact, swaps camera order, removes
the square and introduces the lower plate. Three of ten contacts are
hidden. The same decisions must hold for forward, reverse, primary-only
reverse and observer-only reverse. The matrix checks each mixed frame
byte for byte against its matching projection. Comparing different
depth conventions directly can reveal rasterization differences.

This offscreen proof samples one known point per lens. Depth does not
identify the occluder. Transparent geometry without depth writes and
covers within the uncertainty bound can still pass. The probe reads
back once per view. Live input still needs the displayed pose and depth
for a pointer location that can arrive later. No window picking policy
changed.

### Independent local geometry delivery

With `HELM_PUBLISH=1`, a worker builds a mobile panel once. Native windows
join during startup and then refresh only the palette and feedback from the
ordinary input path. Neither lens rebuilds the panel. The host still owns
the rail, presentation receipts, picking, occurrence lifetime and mount.
A nonempty environment setting enables the experiment. Unset it for stock.

In the recording test the worker receives requests and hands back
snapshots over a synchronous channel. Each carries its control frame and
matching material table and shares the same mesh. The moving Swell host
and the bench apply different parent transforms to that publication.
The observer drops out after tick 114. A held frame is picked across
motion, then both environments replay it after worker exit. The output
check captures a new bench view at tick 138 without a stock counterpart.
Blocking receive and join in this replay are offline only. There is no
independent process, service, dynamic schema negotiation or live network.
The cap and rail tests remain local. The separate axial depth experiment
still owns independent cover rejection.

From this directory with an absolute Cargo target path and a visible Mac display:

```sh
cargo build --release --offline --locked --features display
bin="$CARGO_TARGET_DIR/release/prism-helm"
out=$(mktemp -d)
python3 verify-publication.py "$out/images" --binary "$bin"
python3 measure-display.py "$out/motion" --pair --input --publication --binary "$bin"
```

Omit the binary to recheck saved evidence. The window verifier still demands
exact agreement with each implementation's own offscreen references. The
cross-implementation report prints every differing image and requires
identical control transcripts. It does not certify visual equality.

On M4, 13/15 regular and 14/16 comparable recording images matched across
implementations. The single window matched 22/26 and the paired run 24/26.
The worst window changed 18 pixels at 1280×720, up to 21 levels per channel.
One earlier stock attempt missed a display receipt on seek. A complete
repeat passed. Repeating the comparison requires the same build profile,
since even the unmounted boat can differ between debug and release.

In one counterbalanced eight-launch 100 Hz survey with batching off, both
views received all 160 scripted edits per mode. Owner event to shown
median/p95 measured 45.05/64.66 ms for inline and 38.56/58.70 ms for
published. Warm intervals over 15 ms across the two views were 342/2616
and 326/2616 respectively. Same-step stamps differed by over 5 ms on
949/1320 and 731/1320 comparable pairs. The per-launch ranges overlapped.
Both modes have substantial pacing and simultaneity issues. These are
injected view events, not physical input latency or a speed guarantee.

### How long are the two views showing different states?

Run `python3 -B paired-delivery.py FRESH_DIR --binary "$bin"` with the
display build. Omit the binary to reanalyse a run. This uses the published
panel in both arms. Eight matched pairs alternate launch order. Half resize
the second view and both initial drawing orders are represented. Each
view now records its submitted tick and preparation count at its own draw.
The old trace printed the same end-of-pair counters twice.

Treat a positive Metal timestamp as holding until the next positive
timestamp for that view. Use the latest submission on ties. Integrate
disagreement in (tick, preparation) over the overlap after both views
reach step ten. This includes resize transitions. Keep the earlier split
metric separately with its own warm-up exclusions. Receipts estimate
presentation, not physical scanout. A controller change can force a
different preparation without advancing the simulation.

| Sweep and issue order | Time apart | Split pairs | Intervals over 15 ms | Owner p50 / p95 ms |
| --- | ---: | ---: | ---: | ---: |
| Initial, fixed | 36.38% | 1371/2494 | 479 | 38.68 / 55.85 |
| Initial, callback feedback | 15.55% | 571/2495 | 557 | 45.91 / 58.26 |
| Per-view receipts, fixed | 26.07% | 976/2492 | 329 | 38.51 / 58.31 |
| Per-view receipts, callback feedback | 0.68% | 8/2496 | 28 | 37.51 / 47.89 |

Both lenses received 320/320 edits per arm per sweep. In the second
fixed sweep 791 of 976 splits coincided with the original second view
having one extra unacknowledged presentation and waiting over 5 ms while
the first waited at most 5 ms. The first sweep changed order 105 times
and the second only three. Workload and scheduling varied between
launches. The initial sweep used the old counter recording. This evidence
supports keeping the experiment available, with no default policy change.

For sparse observer costs and restoration after hidden demand, see the
[native two-window demand replay](demand.md). It follows the shared
source deadline through simulation, drawable acquisition and presentation.

### Pick a covered control in the native windows

`HELM_PICK_DEPTH=1` asks Film for the lens's original opaque depth.
At resolve, a compute pass packs the nearest half-float samples from the
projected bounds of the 360 × 216 mm panel. Each of the eight per-view
presentation slots keeps that crop alongside its camera, mount, occurrence
and controls. This applies to any pointer position in the crop. The panel
and its worker receive no information about other components.

A press selects the latest positive display receipt in the Mac display
build. The host polls once without waiting. Missing receipts, unavailable
maps or points outside the crop reject the press. A retained grip still
belongs to the initiating window until release or invalidation. Other
builds use the last submitted pose and cannot establish display timing.

```sh
# From prism/tools/helm with a visible Mac desktop
export CARGO_TARGET_DIR="$(pwd)/../../../target/helm"
cargo build --locked --offline --features display --release
bin="$CARGO_TARGET_DIR/release/prism-helm"
out=$(mktemp -d)
HELM_PUBLISH=1 "$bin" "$out/reference"
for pick in 0 1; do
  HELM_PUBLISH=1 HELM_PAIR=1 HELM_TEST_COVER=1 HELM_PICK_DEPTH=$pick \
    python3 -B verify-window.py "$bin" "$out/reference" "$out/cover$pick" || exit 1
done
diff -qr "$out/cover0" "$out/cover1"
```

The rehearsal inserts an independent opaque square between strip 2 and
the close camera. It presses while the new submission is still pending,
after presentation, in the other lens and during removal. It repeats
the sequence after moving the published panel from Swell to the bench.
The test checks the pictured contact pixel, grip ownership and restoration
of the clear image. The no-depth control deliberately accepts a hidden hit.

Keep this experiment opt-in. It adds an axial resolve and GPU readback,
and the rehearsal itself waits for screenshots. The test does not bound
input latency during continuous motion. The same reciprocal-depth precision
and edge limitations as the earlier probe apply. Transparent layers that
do not write depth still need a separate input policy.

With publication enabled, the native rehearsal produced 26 identical
RGBA captures with and without depth picking. All 104 captures of the
existing single and paired window scripts across those two settings
matched the pre-change references. The separate offscreen depth check
accepted seven exposed contacts out of ten and matched all 20 mixed-role
frames to their respective uniform-depth references.

## Panel suspension

Enable the optional `suspension` feature to replay a shock on the Swell
console. This is a test of picking an independently moving instrument.
Grab the second strip at tick 114 while the right foot is clear, carry
the grip through landing, change cameras and rewind. The rail and the
hit test use the same solved mount as the visible panel.

The 2 kg case rests on two 1 kg sprung shoes. Each amber end light shows
its share of the upward reaction, saturating at the full panel weight.
Four 240 Hz steps contribute to each 60 Hz reading. At tick 108 an
off-centre upward impulse lifts the case. Both lights go out, then the
left and right shoes catch it in sequence. The test compares the sum
against the panel momentum change and gravity over every interval.
Scalar normal impulses alone missed about 0.28 N after settling because
the solver's contact normals tilt and friction contributes vertically.

Run from this directory on a Metal Mac with an isolated output directory.

```sh
export CARGO_TARGET_DIR="$(mktemp -d)"
out="$CARGO_TARGET_DIR"
cargo test --locked --features display,suspension
cargo build --locked --features display,suspension
bin="$out/debug/prism-helm"
"$bin" "$out/reference"
python3 verify-window.py "$bin" "$out/reference" "$out/single"
HELM_PAIR=1 python3 verify-window.py "$bin" "$out/reference" "$out/pair"
```

The simulation produces one fixed four-second deck-local recording with
a one-second preroll. Both windows sample it and hold its final pose.
The boat carries the recording. Waves do not feed back into the springs.
The mount command hides the instrument for comparison while the recorded
loads continue. This does not simulate lifting a case off a live deck.

### Fixed rack on the launch

The launch now keeps a four-foot roof rack when the panel is removed.
The shared panel has no knowledge of the boat. The rack is one static
rigid placement per launch, in the same basis as the deck. The suspension
experiment still supplies its own posts. The pool and bench have no rack.
The bent tubes are visual geometry outside the control footprint. They
do not add pick targets or collision volumes.

Compare the chase and overhead images from the publication trial above.
Check the shoes under the plate, the air over the windscreen, both strips
of deck under the flanges and the empty rack after detaching the panel.
