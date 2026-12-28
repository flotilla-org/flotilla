# Moving the joint producer out of Helm

The live host still owns the show. Setting `HELM_POSE=process` runs the
same joint generator in a child of Helm. Its entry point runs before any
GPU setup. The child needs the study's port order, epoch and 60 Hz source
tick. It receives no camera, graphics resource, device or pick. The host
continues to apply overrides and the authored relationship locally.

The normal path computes the requested pose locally. The process path
asks for 12 deterministic poses at a time and prefetches the next block
halfway through. That leaves up to six 60 Hz ticks of lead for a pipe
round trip. A precomputed score permits this. Live MIDI cannot predict
those ticks. The transport should change for observations arriving now.
No change to Jackstay is proposed here.

A 20-byte request carries HP01, then two little-endian u64s for epoch
and aligned first tick. The child echoes the request and appends 12
rows of six faders and fifteen pads as little-endian normalized f32s.
Each response is 1,028 bytes. Exact epoch and tick matching prevents
a previous request from supplying a seek. The host must issue a fresh
epoch on each discontinuity. The decoder rejects malformed headers,
incomplete replies and nonfinite or out-of-range samples.

Only one request may be outstanding. The host polls once for a completed
block and retains two blocks. Missing data returns immediately to the
host's fallback policy. A pending request with no reply after two seconds
retires the child on the next poll. A separate owner thread can reap the
child even when its pipe reader stalls. Film export can wait for a pose
and deliberately fails if it cannot get one.

## Repeat on macOS

Run from the Flotilla root. The output directory must be new. The film
check uses FFmpeg and invokes the trusted Helm binary from this build.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_PROFILE_RELEASE_DEBUG=0
unset HELM_POSE HELM_RECIPES LOOM_HD_HZ
tool=prism/tools/helm
cargo test --release --locked --features display --manifest-path "$tool/Cargo.toml" -- transport::
cargo build --release --locked --features display --manifest-path "$tool/Cargo.toml"
cargo build --release --locked --manifest-path "$tool/Cargo.toml" --example pose-film
target/release/prism-helm --pose-check
python3 -B "$tool/verify-transport.py" target/release "$(mktemp -d)/proof"
PRISM_AMBIENT_ENGINE=$(git rev-parse HEAD) cargo build --release --locked --manifest-path prism/tools/ambient/Cargo.toml
target/release/prism-ambient compare
```

## Reading the evidence

On the M4, [Shot Viewer](../shot-viewer/README.md) owned a second render
target and sampled the same 60 Hz source at 24 fps. The film host
projected the panel in its own space, exchanged the orbiting glider's
recipe at three seconds, rewound the source at frame 200 of the source
clock and withdrew the mapping at five seconds. The held camera looks
across the instrument from the opposite side to the moving camera.
The offline checks compare decoded films and also PNGs before video
encoding. They measure content parity, not on-screen pacing.

The [Loom](../ambient/README.md) check exercised the existing local
Jackstay Metal handoff. CPU, staged, direct and signalled targets had
zero maximum channel error at all ten probes, with three exact queued
pairs. The surface carries a finished view at 640 × 360. Its logical
RGBA8 extent is 921,600 bytes per image. A direct Metal handoff shares a
resource and fence, so this extent must not be counted as bytes copied
over a pipe. A full sequential run of joint poses needs five request and
response pairs per second (5,240 logical bytes including headers). It
buys local occlusion, relighting and a different camera at the cost of
a matching local model and renderer. These are different workloads.
Neither comparison measures a speedup or live Wheelhouse presentation.

The two six-second 640 × 360 films matched locally and across the pipe
for all 144 decoded frames per lens. Ten independent 960 × 540 PNGs
also matched. The first four poses on each lens differed from an unmapped
panel, the last exactly matched it after withdrawal.

The separate CPU check compared all 21 positions and every generated
glider vertex and index over 360 and 144 samples at 60 and 24 Hz.
After preroll, the only empty first poll on each run occurred at the
unexpected loop, source frame 200. The offline check waited for the
correct block. The live host must choose a fallback then. The checker
also rejected a pending first-epoch result, retired the actual worker
and recovered with a fresh child. A separate Unix test advanced a
watchdog against an unresponsive child. These tests simulate neither
network congestion nor a real-time externally clocked producer.
