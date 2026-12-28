# Same observations, two delivery paths

Mac-only study in the native Shot Viewer. Use a take from Helm's
[external observation verification](../SHOW.md#unknown-observations-and-retirement).
The input is the sequence of 21 readings after expiry handling. This
isolates delivery from input timing. The two runs share the film camera,
scene, recipes and withdrawal schedule in panel_film.rs. Both render once
per request at 1280×720 and blit into the supplied target. Local pose
uses a private texture. Frame delivery uses a Jackstay native arena
attachment and samples the acquired IOSurface. The same queue orders
the read after the full write. The completion callback owns the lease
until the read retires. The receiver imports on each frame.

From prism/tools/helm with a fresh output directory

```sh
cargo build --locked --release --manifest-path delivery/Cargo.toml
python3 -B delivery/verify.py \
  "${CARGO_TARGET_DIR:-delivery/target}/release/helm-delivery" \
  /path/to/take.json /path/to/new-directory
```

Eight scripted exports match byte for byte, including the adoption and
withdrawal. The native window then advances one recorded input per draw
and wraps, irrespective of wall time. Compare only the common demand
prefix across four launches, excluding the first 60 draws. The earlier
unattended trial had 542 measured requests per arm with 10.22–10.37 ms
p99 draw intervals and widely varying CPU time. The repeat on Apple M4
had 537 requests per arm.

| Delivery | Submissions | Draw interval p99 ms | Over 15 ms | CPU median / p99 ms |
|---|---:|---:|---:|---:|
| Local pose | 597 | 11.623 | 2 | 1.273 / 1.891 |
| Frame | 606 | 11.483 | 1 | 1.344 / 1.954 |
| Frame | 604 | 11.781 | 1 | 1.314 / 2.016 |
| Local pose | 608 | 11.914 | 1 | 1.269 / 1.876 |

CPU time ends at command submission and callback registration. Neither
run establishes a speed advantage, GPU cost or display latency. This
isolates local slot delivery. A separate publisher would need explicit
synchronization, independent demand, retirement and source-loss handling.
The capture comparison exercises the same callback offscreen. It cannot
prove parity at display time.

For display evidence run verify.py with PRISM_PRESENT_TRACE=1, then
`python3 ../../shot-viewer/display.py --start 1 --end 5 /path/to/new-directory/[0-3]*.log`
from this directory. On M4 the two pose runs showed 399 and 400 frames.
The frame runs showed 400 and 383. The latter had 16 intervals over
15 ms, the former none. All warm requests had display stamps. These
short samples support neither zero overhead nor a consistent slowdown.

## Independent queue

`HELM_DELIVERY=independent` gives the publisher thread its own wgpu
device, renderer and queue on the same Mac GPU. Only the worker waits
for Jackstay publication completion. It hands back a lease and the lens
for that exact image. Each sampling submission retains the lease until
GPU completion, including the final draw before shutdown. The native
window begins clear and holds the last reply while a request is pending.
A closed channel clears it. A caller may also set HELM_MAX_AGE_MS. Validity begins at demand
and admission checks it on the next draw. Late arrival cannot renew the
lease. Omit it for the original indefinite hold. This bounds what is
shown but cannot interrupt a blocked GPU call or restart the worker. Export waits for the requested frame with a timeout.

The verifier compares all eight exports across the three paths. It also
checks the single outstanding request bound and a separate source exit
before request 24 (zero-based). The closed check covers the receiver
state and clear submission, not a readback of the desktop. Worker demand
is counted by requested sample, so a slow producer plays the take more
slowly. It does not reconstruct elapsed time or skip ahead to catch up.

An initial loop waited until the next callback to refill after each
reply. It received 296 distinct replies in 600 draws. Immediate refill
received 594 in 599. Both measurements include startup. These counts
describe consumption, not display or input latency. Use the separate
Metal receipt log to count presentations. The sender and receiver
still share process lifetime. No independent process, XPC trust policy
or cross-GPU behavior is implied.

On a subsequent M4 run the worker supplied 594 images in 603 callbacks.
Metal reported 590 active presentations from 590 distinct replies, including
400 presentations in seconds 1–5 after first presentation. The separate
loss run presented all 24 replies, cleared on disconnect and completed
604 draws. Receipt gaps at startup and shutdown are omitted from the
active total. The original four warm runs showed 399, 400, 400 and 400
frames in the same four-second interval. This is short-run evidence on
one GPU. It says nothing about long-running drift or remote throughput.


The stall fixture pauses the producer for 650 ms before zero-based
request 24. Its 200 ms validity period leaves time for normal replies
while separating the hold and expired phases by several display ticks.
The verifier checks for a held picture, clear while connected, rejected
reply 25 (one-based), and a later active reply. With
`PRISM_PRESENT_TRACE=1` it also joins drawable numbers with reply counts.
A missing display stamp is never counted as a displayed frame. A visible
window can still show a clear frame, hence the separate active count.
No timeout is selected for other callers.

## A separate local publisher

On macOS, append `--process` to the verification command above with
`PRISM_PRESENT_TRACE=1`. This opt-in test requires a logged-in GUI
session. It temporarily registers uniquely named user launchd jobs for
private copies of the test binary and checks their removal on exit. Only
use the launcher with a trusted build. The XPC client trusts the service
the launcher created. The PID comparison catches miswiring. Neither
the PID string nor the arena access token authenticates an unknown server.

The driver leaves the take with the viewer. For each request the viewer's
worker sends a sample, frame, time and optional lens on a private local
socket. The separate publisher uses the same panel renderer and completion
rule as the in-process worker. It returns a cursor and the lens actually
used. The viewer requires that precise cursor on its Jackstay XPC attachment
before sampling the IOSurface. Only the worker performs control I/O. The
camera follows the accepted picture, including while a reply is pending.
The control protocol is specific to this study. No Jackstay wire change
or application-wide service lookup is required.

For replacement the driver prepares two services in advance. The first
exits before responding to the exposure at frame 180 in offline export,
or frame 24 in the window. One attempt on the second service repeats
that same request without resetting the viewer's clock. The new attachment
owns its own cursor sequence. The worker never interprets a new arena's
cursor as progress on the old one. The independent comparison, replacement
comparison and private rendering all have to produce the same eight PNGs.

This works because the panel can be reconstructed from one sample,
two bundled recipes and the requested time. It does not transfer evolving
fluid history or guarantee safe retry for commands with side effects.
The test with a replacement holds the last image during connection.
The tests with no successor clear on disconnect or on expiry.

`continuity.py` joins each recorded Metal request to the reply count in
the corresponding draw. It counts repeated images and clear submissions
separately and checks that accepted pictures never go backwards. The
receiver's stdout and stderr are captured separately and joined only
after exit. Sharing a descriptor can split a frame row in the middle of
a worker diagnostic. Use the per-run log, not the diagnostics file, for
the joined trace.

On an M4 at 1280×720, all eight exposures matched byte for byte, including
the first replacement at 3.01 s. The window trial used one receiver PID
and two publisher PIDs. Of 578 stamped draws, 573 showed distinct active
replies, two were clear at startup and the remainder repeated a picture.
The interval between the final old and first new picture was 30 ms with
no clear frame between. Both publishers had prepared their renderers.
Only the primary had attached a receiver before the failure. The separate
normal run showed 586 fresh pictures. With no successor, 24 replies were
displayed before the receiver cleared. A 650 ms stall gave 670 ms between
fresh pictures and a confirmed clear followed by recovery. All temporary
services were removed.

### Cost of a prepared successor

Run the same command with `--handover` in place of `--process` and
`PRISM_PRESENT_TRACE=1`. It rotates three modes over nine six-second
windows. Both processes and their renderers already exist in every mode.
Cold here refers to attaching the replacement service after loss. Neither
preparation mode sees a future input. Draw renders a discarded zero-input
frame into the standby arena after attachment.

| Successor | Preparation on receiver worker | Request to new lease | Displayed changeover |
|---|---:|---:|---:|
| Attach after failure | deferred | 21.7–26.5 ms | 30 / 30 / 30 ms |
| Already attached | 1.3–4.1 ms | 18.3–20.1 ms | 20 / 20 / 30 ms |
| Attached and drew once | 24.7–40.8 ms | 2.5–4.3 ms | 10 / 10 / 10 ms |

The last column spans the last visible old reply to the first visible
new reply on a 100 Hz M4 display. No clear frame intervened. Preparing
the second service here delays the worker before its first demand.
That shifts work to startup. It does not make startup free, account
for running two source processes in a tight memory budget or prove
that changing the default is desirable. A director should start this
work off the foreground path and only advertise a ready successor after
the first render, given enough budget. Treat this as one workload.

### Repeated replacement in one receiver

Use `--chain` instead of `--process` with `PRISM_PRESENT_TRACE=1` and
the same take. Five publishers exist before the viewer starts. Each has
its own service, token, control socket and Jackstay arena. The first four
exit just before servicing requests 24, 75, 144 and 180 respectively.
The viewer retries the same pure render request once on the next
publisher and never returns to an earlier service. No standby attaches
in advance. The replay's frame index wraps after 368 requests, whereas
the displayed reply count must continue to increase.

Eight 1280×720 exports, including the four retried exposures, matched
local rendering byte for byte. Across three six-second M4 windows at
100 Hz the display receipts showed 584/593, 585/594 and 582/593 fresh
pictures. Each intermediate publisher appeared on the display, the
viewer never cleared, and the 200 ms validity never expired. Eleven
handover intervals were 30 ms and one was 40 ms. Thus a retained
picture covers several refreshes even when the replacement is ready.
The fixture exercises repeated loss after successful frames. It does
not try to skip a broken successor, discover a new service at runtime,
or transfer simulation state private to an exiting process.

### Live observations and independently replaced GPU publishers

All four delivery modes can use the [Helm observation file](../SHOW.md#unknown-observations-and-retirement)
for a window. Set `HELM_OBSERVATIONS` instead of `HELM_TAKE`. The
watcher reads outside the draw path. Validity uses 60 ticks per second
from the viewer's first draw. The camera uses continuous elapsed seconds.
A late draw skips ticks. A recording still advances by demand index for
matched comparisons, and offline export retains its explicit time.

The viewer owns the observation watermark. It samples once and sends
the resolved controls with each request. A publisher retry reuses that
request. No file is opened by the publisher. An old image can cover newer
readings of the same generation until its own expiry. The viewer drops
images from a retired generation immediately on observing the change,
including late GPU replies still inside the request timeout. Missing
input requests a neutral panel. No valid GPU image means the window
clears while it waits. These are distinct states.

From this directory's parent with the release binary in `$bin` and a
fresh directory `$out` on a Mac with a GUI session

```sh
mkdir "$out"
python3 -B delivery/verify-live.py "$bin" "$out/process" --proof
for mode in pose frame independent; do
    python3 -B delivery/verify-live.py "$bin" "$out/$mode" --mode "$mode" --proof --repeat "$out/process"
done
python3 -B delivery/verify-live.py "$bin" "$out/retire" --proof --retire
```

The driver invents control values only after the viewer reports reaching
the relevant tick. It reuses those values in the other modes. The
separate publisher exits on the first request at or past tick 120.
A delayed observation from generation 1 arrives after the switch to 2.
It must not become active, even when generation 2 expires. The driver
checks actual presentation receipts for both sides of the replacement,
neutral and recovery. The optional retirement run additionally holds a
reply from tick 75 until after the generation changes at tick 84, with a
1.5 second timeout to distinguish source retirement from timeout.

`--proof` blits the actual source texture to a separate sRGB target,
reads it synchronously on changes and at one-second boundaries, then
compares it to a local pose export at the same fractional exposure time.
It does not capture the final composited desktop. The driver records
synthetic inputs and diagnostic images locally. Do not use proof timings.

To measure without readback, run the driver without `--proof` in a fresh
directory per launch. Pass these directories to `delivery/live-report.py`.
It reports active presentations and distinct camera exposure times from
0.5 to 5.5 seconds after first presentation. It also joins each change's
first observing draw request to the first stamped picture carrying that
change. That interval includes drawable acquisition and omits the time
before the app observes an event. It cannot measure physical input latency.

M4 Metal, 1280×720 at 100 Hz. Five proof runs (all four paths plus
retirement) matched all 55 sampled textures. The held reply for tick
75 returned at 94 before its age limit and original tick 104 expiry,
but after generation 2 took over at tick 84. The viewer rejected it.
A separate release recheck repeated the same retirement and 11 matches.

Two six-second launches per path in forward then reverse order, with
the same inputs and no readbacks. Each cell shows the first / second
launch over the five-second measurement interval.

| Path | Displayed | With an active picture | Distinct camera times |
|---|---:|---:|---:|
| Local pose | 500 / 498 | 500 / 498 | 500 / 498 |
| Same queue frame | 499 / 500 | 499 / 500 | 499 / 500 |
| Separate queue | 499 / 499 | 495 / 495 | 495 / 495 |
| Separate process with replacement | 499 / 499 | 495 / 495 | 493 / 492 |

The asynchronous consumers each cleared four times when a picture was
no longer valid and its replacement had not yet arrived. Publisher
handover can repeat a valid picture instead. Across both process runs
the first observing draw request to shown interval ranged from 45.65 to
58.42 ms. Those twelve changes cannot establish a stable latency ranking.
This is an isolated Helm experiment with generated inputs on one Mac.
The driver checks each run against its own demand times. The four
windows are not simultaneous observers of one wall-clock performance.

### Covering an observation change locally

If the viewer has the panel model, it can draw the current pose while
a separate queue or process catches up. Set `HELM_LOCAL_BRIDGE=1` for
a live window. Default and recorded delivery stay unchanged. The viewer
and publisher call the same panel renderer with the same image format.
The extra renderer is constructed only when enabled. This works because
each panel exposure is reconstructible from its input and time. It would
be wrong to advance a separate copy of a stateful simulation.

Local coverage begins only when an observation invalidates a previously
accepted image. If the replacement request already carries valid input,
use its exact camera time while waiting, so it cannot rewind the picture
when it arrives. Otherwise render the latest observation, including the
neutral pose on expiry. Actual disconnect or request timeout still clears.
A delivery row with `active=true local=true` means local coverage, never
a successful remote reply. There is no coverage before the first image.

From prism/tools/helm with a fresh directory

```sh
mkdir "$out"
python3 -B delivery/verify-live.py "$bin" "$out/delayed" --bridge --proof --retire
for fault in disconnect timeout; do
    python3 -B delivery/verify-live.py "$bin" "$out/$fault" --bridge --fault "$fault"
done
python3 -B delivery/verify-live.py "$bin" "$out/control" --repeat "$out/delayed"
python3 -B delivery/verify-live.py "$bin" "$out/local" --repeat "$out/delayed" --bridge
python3 -B delivery/live-report.py "$out/control" "$out/local"
```

M4 at 1280×720 and 100 Hz, four process runs per path in ABBA BAAB
order with identical control values and no proof readback. After the
first picture each control run showed five clears, each enabled run
showed five local pictures and zero clears. From 0.5–5.5 seconds the
control runs showed 493–494 distinct camera times and the enabled runs
491–495. Across the wider 0.1–5.5 second interval, one control interval
and five enabled intervals exceeded 15 ms. None exceeded 21 ms. The
trial shows continuity through control changes, not a throughput gain.

In four separate ABBA launches with residency sampling, viewer peak
Metal allocations were 40.25 and 54.4 MiB disabled, 67.8 MiB both enabled.
Sampled physical footprint ranged from 134.7 to 166.2 MiB disabled and
189.8 to 193.3 MiB enabled. The publisher runs in another process.
A delayed process proof and a separate worker proof each matched 11
local exports. Disconnect without a successor and a 600 ms timeout
trial cleared as expected. The timeout trial recovered remote pictures.

### Late join across native hosts

Helm and Shot Viewer can age the same observation against a shared
same-Mac origin. Set `HELM_SOURCE_ORIGIN_NS` to the producer's start in
monotonic nanoseconds (the native display probe's time domain, already
started). Each reader samples that clock at the point of selection.
The source counts 60 ticks per second. It owns the observation interval
and lease expiry. The viewer still exposes its camera at local fractional
seconds and Helm advances its own score. Without this option each host
keeps its previous local convention. This clock is unsuitable across
machines or boot sessions. The input is latest-value, with no guarantee
that a reader observes short events between polls.

Build Helm with `--release --locked --features display` and the delivery
binary as above. From prism/tools/helm, supply absolute executable paths
and a new directory per trial.

```sh
python3 -B delivery/verify-shared.py "$helm" "$viewer" "$out/timing"
HELM_SHARED_PROOF=1 python3 -B delivery/verify-shared.py "$helm" "$viewer" "$out/proof"
```

The test launches the viewer after Helm starts sampling. It uses a
private publisher and sends random inputs to both hosts, retires the
first generation, tries to resurrect it, lets the second expire and
recovers. The trace joins actual presentation stamps and distinguishes
a neutral panel from an empty drawable. The secondary Helm window
deliberately suspends demand at frames 150–239. It can miss the entire
neutral interval. Its previous frame can remain on screen throughout
the pause. The script reports that missing transition as None.

The proof run adds readbacks, shuts down the publisher and removes the
observation file before reproducing 24 Helm images from the recorded
decisions. Compare timing separately. Agreement on the same inputs
does not imply atomic presentation or common camera motion.

In three M4 trials at 100 Hz the main Helm window and Shot Viewer
showed all six transitions in order. First presentation on the viewer
ranged from 10 ms earlier to 30 ms later. The scheduled secondary
missed the neutral period each time and presented recovery 250–350 ms
after the primary. The separate proof matched all 24 images. This is
a same-machine observation test with generated controls and local
fallback enabled. It does not measure network delay.

### Concurrent publisher and observer failure

Run the Mac window build and Helm display build as in the shared trial.

```sh
HELM_SHARED_COMBINED=1 HELM_SHARED_PROOF=1 python3 -B delivery/verify-shared.py "$helm" "$viewer" "$fresh"
```

Each publisher starts its injection clock at its first request. Cold
launches can consume hundreds of shared ticks. The first publisher stalls
for 300 ms across a generation change, then two successive publishers
stop. The 1.5 s request deadline isolates supersession from timeout.
Changing sequence within a still valid generation permits an older frame.
The receiver must reject the obsolete generation before its deadline.

The observer skips eight draws, delays four and closes. Require all 368
primary submissions, six transitions on both primary displays, stamped
remote frames from each process and the surviving images on clean replay.
A delayed observer can miss a whole interval. Never infer simultaneous
display from matching inputs. Run without HELM_SHARED_PROOF for cadence.

In the combined trial the viewer traces every sampled remote lease by
publisher PID and cursor. Several draws can share one lease. The check
requires every corresponding queue completion before its final release,
even for draws with no display timestamp. Only the traced trial drains
the device on shutdown, with a two-second timeout. One run counted 565
reads across 546 leases on three publisher processes. One lease remained
selected until close, then all were released. This measures the lifetime
of sampled frames in the receiver. It does not observe unsampled replies
or the publisher's allocator.
