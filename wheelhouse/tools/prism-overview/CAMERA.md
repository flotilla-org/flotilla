# Continuous camera handoff in one Wheelhouse tab

This macOS experiment asks whether two independently started renderers can
replace one another behind a single read-only Jackstay publication. The
fixture uses Tide's voyage and Orbit's two-deck Slipstream score. Neither
renderer imports the other. Both already write consecutive RGBA8 frames.

```mermaid
flowchart LR
    L[Fixture launcher] -->|grant and pipe handle| P[Local publisher]
    L -->|demand| T[Tide]
    L -->|demand| O[Orbit Stage]
    T -->|960 × 540| P
    O -->|1280 × 720| P
    P -->|Jackstay v3 CPU frames| V[One Wheelhouse tab]
    V -->|presentation feedback| P
```

The launcher resolves named offers and authorises a route using the same
[session table](session_routes.py) as the two-way terminal trial. Neither
registration nor approval starts a renderer. On demand the launcher starts
the camera and passes its stdout read end once via SCM_RIGHTS. Closing the
launcher's copy leaves the camera and publisher directly connected. The
publisher offers video and presentation feedback only. Input is absent.

The private local command uses four native 32-bit unsigned integers for
generation, width, height and rate. A descriptor proposes a replacement.
A command without a descriptor withdraws the named generation. The
launcher owns the generation counter for this publication. These are
trusted process-local handles. This protocol changes no Jackstay tracks.

The publisher holds two fixed frame buffers. It continues reading the
current source until a complete replacement frame enters the Jackstay
producer. A dropped publish retries the same bytes. Partial candidates
never enter the live slot. A candidate gets ten seconds for its first
complete frame. The live camera gets two seconds between publications.
These generous limits accommodate cold pipeline construction and a
loaded build machine. One reader per camera and bounded pipes apply
backpressure. A dead or revoked current source is replaced by opaque
black. The tab stays open. A retired generation cannot overwrite its
successor or cancel a later grant.

## Reproduce

Use an isolated checkout of Orbit at `80e0b71` with its local Studio
dependencies. Use the configured Wheelhouse build environment including
Cleat's Ghostty prefix. Run from the Flotilla root. The first verifier
prints its scratch directory. Keep it until the second run finishes.

```sh
tools=wheelhouse/tools/prism-overview
bash "$tools/verify-tide.sh" "$orbit"
# Set evidence to the /tmp/wh-tide.* directory printed above.
stage="$orbit/orbit/tools/prism/stage"
cargo build --locked --manifest-path "$stage/Cargo.toml" --release --example score
bash "$tools/verify-camera.sh" "$evidence" "$stage/target/release/examples/score"
```

The second verifier rebuilds a disposable signed receiver with the
[receipt probe](camera-receipts.patch), restores the earlier binary and
runs against the separately instrumented copy. Use its printed directory
to find executable hashes, source stderr, publication logs and receipt
logs. `return-rgba` records the CPU bytes accepted for an actual texture.
`return-draw` records inclusion in a draw list. The test joins these by
version, checks dimensions, CRC32 and control denial, and checks redaction
through automation. Submission and texture clocks use CLOCK_MONOTONIC.
Only these synthetic pixels are instrumented.

## Continuous round trip

The same tab also takes a [fixed-camera variant](continuous-tide.patch)
built in a scratch sibling of Tide. It calls the existing shot parser and
renderer on each step. The fixed pose exposes terminal changes while
holding camera and world time still. A second signed Wheelhouse instance
starts two generated Cleat terminals. Each has an independent read-only
Jackstay subscription. Petrel feeds two placements. Tern feeds one.
The launcher changes a scripted input through the fixture pipe. The
Jackstay camera never obtains keyboard access.

The test requires three successive admitted frames with the same checksum
for each state. Empty, Petrel, both, Tern and edited Tern must be distinct.
After withdrawing the last terminal the scene must match the original
empty image. Withdrawing the camera itself must instead publish black.
The earlier [display probe](verify-displays.swift) checks individual
placements on fixed JPEGs. The continuous check compares full RGBA frames.

## What is still separate

The travelling renderer examples advance
fixed source steps under pipe backpressure. They do not follow a live
performance clock. Publication-to-texture time excludes rendering,
the pipe and display presentation. A successful texture copy does not
establish a scanout time or final colour conversion. Ordinary user grants,
process discovery, GPU transport and remote replacement stay open.

## Metal presentation receipts

The disposable signed receiver now tags its CPU texture with the Jackstay
version. The Metal probe follows the tag through cached surfaces and
records it on an encoded UI draw after clipping. A new surface pass clears
the inherited tag on first touch. This check assumes one source per tab.
Combining different versions in one command is an error in this fixture.

The [audit](camera_presentation.py) runs at the end of each order. To
repeat it on saved traces, run `python3 -B camera_presentation.py TRIAL`
from this directory, with TRIAL containing camera-first and host-first.
Keep result.json and tab/{sender,receiver}.log together. It writes
presentation.json beside each result. Read the recorded intervals as follows.

* Publication begins immediately before the sender offers RGBA bytes to
  Jackstay. The camera may have been rendering or waiting in a pipe before
  this point.
* Each drawable request brackets CACurrentMediaTime with CLOCK_MONOTONIC
  samples. Add the elapsed Core Animation time through presentedTime to
  the midpoint. Sort callbacks by presentedTime. Count the first positive
  timestamp per version. Keep zero stamps, missing callbacks and versions
  without a receipt separate. A retained texture may span multiple refreshes.
* The terminal interval begins at the scripted command write. It includes
  processing, publication at the requested 4 Hz, Tide composition and
  the return to Wheelhouse. It ends at the first presented version whose
  CRC matches the verified updated terminal scene.
* Loss and revocation begin immediately before terminating the source or
  withdrawing the grant. End at the first positively stamped opaque clear.
  The publisher can't recall a frame already queued at the display.

The audit checks the ordered producer and clear sequence and all six
terminal states, including return to the empty scene. A superseded camera
frame is reported even if another refresh displayed identical pixels.
The trace is evidence of a stamped drawable containing the sampled texture.
It cannot measure optical scanout, detect every possible occluder, or
establish latency before the first source observation. The input remains a
generated test fixture. Ordinary sessions never enable this instrumentation.
