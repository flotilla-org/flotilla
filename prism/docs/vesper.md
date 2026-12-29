# Vesper • notes for the next Prism pass

[Run and capture](../tools/vesper/README.md) · [Slang](../tools/vesper/src/flower.slang) · [Metal replay test](../tools/vesper/tests/metal.rs)

![The bud opens, sheds pollen and takes flight](../footage/vesper.jpg)

Read across at 0, 3, 6, 9, 12, 14, 15, 16, 17, 19, 21 and 23 seconds.
The contact sheet comes from 1920×1080 stills. The local film is 1,440
frames at 60 Hz. It lives in target/vesper.mp4 and can be rebuilt from source.

## The shot

The camera climbs a flower, enters its crown and follows a moth made of
the pollen it just saw released. Early renders had pale, blown-out petals
and a floating bud. Lower exposure, a stem, long folded leaves and a
darker throat gave the opening a direction. The first flight lost the tips
of both wings. Moving the aim point ahead of the lift bought room for the
wings to open before the camera followed.

The Moth camera uses 41.252964° vertical FOV. Selected transforms are
rounded here. Capture prints the full values.

| Seconds | Eye XYZ | Aim XYZ |
| ---: | --- | --- |
| 0 | −5.532, 2.219, 4.859 | 0, 1.480, 0 |
| 9 | 1.768, 5.460, 4.067 | 0, 0.985, 0 |
| 12 | 1.052, 4.424, 0.962 | 0, 0.686, 0 |
| 16 | 3.690, 11.027, 0.862 | −0.340, 1.165, 0 |
| 18 | 6.431, 14.289, 1.134 | −1.568, 2.618, 0 |
| 22 | 1.031, 13.449, 0.359 | −4.863, 4.832, 0 |

Two indexed grids feed World and sun projections. Six whorls of 6, 8,
10, 12, 14 and 16 blades open in staggered order. Each of 377 filaments
has a bent shaft and a pollen sac. The sun map is fixed at 2048². A
two-sided pigment model suggests transmission. The host sets a warm
centre glow independently of the sun. Indexed procedural surfaces keep
the CPU out of deformation, at the cost of evaluating the same positions
again for shadows and finite-difference normals.

The glaze draws 1,300 ambient motes, 1,900 loose grains and 13,000 grains
with wing, body or antenna destinations. Each grain has a stable address
in both the plant and the insect. The late grains sample the moving wing
at an earlier time to leave a wake. No particle buffers, replay checkpoints
or reverse integrator are needed. The wing hinges move in world space, so
an observer off the camera path can see the wings close edge-on.

## Evidence on Apple M4, Metal

Release build, fixed native 1920×1080, 30 warmups and 120 measurements
per held time. Each measurement starts before host preparation and ends
after submission and a blocking device poll. It includes CPU and waiting,
excludes readback, PNG encoding and presentation, and cannot isolate GPU
time. The first sweep sampled every whole second. The repeat intentionally
changed order. Values are median / p95 in milliseconds.

| Held time | Sweep | Repeat |
| --- | ---: | ---: |
| 1 s, bud | 11.1 / 13.6 | 4.5 / 5.4 |
| 6 s, opening | 5.2 / 19.1 | 4.9 / 6.2 |
| 9 s, approach | 5.6 / 14.6 | 4.8 / 6.5 |
| 14 s, release | 5.5 / 7.0 | 5.3 / 6.9 |
| 16 s, gathering | 5.4 / 6.6 | 6.4 / 9.2 |
| 20 s, flight | 3.2 / 4.3 | 2.7 / 4.1 |
| 22 s, flight | 2.6 / 3.8 | 2.8 / 3.8 |

The slowest median in the sweep was the bud. It fell to 4.9 ms on a
second revisit in the repeat run. The large early tails also disappeared.
Their cause is unresolved. The more consistent cost difference is between
the gathering and flight. A first version ran the 28-tap focus gather
even when its radius was zero. At 22 s that took 4.7 / 6.0 ms. Skipping
that resolve from 17 s and skipping invisible pollen before 11.8 s gave
identical PNGs at all 24 sample times. Resolution never changes.

```sh
target/release/examples/vesper-film target/repeat size=1920x1080 bench=120 at=22,1,16,6,9,20,0,14,1,22
```

The final native 1280×720 FIFO viewer run completed the 24-second shot.
After startup the 47 half-second samples reported 100–101 redraws/s.
These count host redraws and do not establish display scanout cadence.
The window ran unattended. No mouse or keyboard input was injected.

The 320×180 Metal test starts on two fresh devices. At 3, 9, 13, 18
and 22 seconds it offsets the eye by (−2, 1, 3), returns, advances time
under a fixed lens, seeks to zero and returns again. All original views
and both devices' alternate views matched byte for byte. Moving the eye
changed at least 151,898 of 230,400 bytes at each instant. The repeat
benchmark's eight distinct native PNGs also matched the sweep. This is
local evidence only. Floating-point hashes may change on other devices.
The initial author check failed Fathom's lens zoom replay at 46 s by
149 bytes before this host was built. The complete rerun passed unchanged.

## What belongs in the host

* The specimen, pigment, gravity-defying pollen and camera timing are
  artistic choices. Opening is analytic. Petals can intersect. Pollen
  detaches at the filament’s position when its sac opens. There is no tissue
  collision solve or aerodynamic simulation.
* I used a cheap focus approximation. World fragments write inverse axial
  depth into HDR alpha. Glaze preserves that alpha, so pollen borrows
  the depth behind it. MSAA edges mix depths. The filter rejects large
  differences to limit bleeding and fades out as flight starts. This
  sacrifices optical bokeh and accurate translucent focus. The focus
  distance stays tied to the plant when exploring with the free camera.
* The grains are unsorted soft quads with depth testing against the plant.
  Overlap can sparkle. They cast no shadows. The background is a
  direction field and has no translational parallax. The macro lens can
  expose faceted sacs, shadow bias and seams. Playback cuts at the loop.

## What a shared change could remove

1. A resolved depth input with declared units, clear value and MSAA
   policy would retire the private alpha convention. A dry scene cannot
   safely infer depth from other layers' colour. A separate particle
   depth or a documented pass after focus would also help with glaze.
2. A small native host kit could replace the copied winit loop from
   fathom-viewer, Loom's PNG writer, ffmpeg pipe, polling, benchmark and
   much of its Metal test harness. Keep the camera and clock policies
   injectable. Two examples called film can overwrite the same release
   binary in a shared target. Give captures distinct executable names.
3. The grid subdivisions and instance ranges are paired by hand across
   Rust and Slang. A shared grid helper with generated constants could
   replace the host index builder and prevent width mismatches. Keep
   the surface equations in the scene. Measure before caching deformed
   vertices because the focus resolve was already a larger opportunity.

No Core, World or shared SDK changes were required.

## Shared viewer follow-up

The [native surface](../tools/native-surface/README.md) now owns adapter and
surface setup in both Vesper and Fathom. Both tools count submitted presents.
The clocks, navigation and the rendering work stay in the host. The capture
and test harnesses remain separate.

On Apple M4, 13 decoded 1920×1080 outputs matched the original Vesper
render at 0, 3, 6, 9, 12, 14–19, 21 and 23 s. The release viewer exited
after the 20–24 s preview. Counts settled around 100 submitted frames per
second at 1280×720. This is a short window, without display timestamps.
The held lens and replay test passed on both Metal and Vulkan.

On the RTX 4090, run Vesper with `18 fps paused` on a private X11 display.
Step once, capture twice, step again, then step back. The held frames
matched. The additional step changed 1,588,622 RGB channels at 1280×720.
Stepping back restored the first capture. Holding D for half a second
changed 1,187,892 channels. F restored the same pixels. Resize to 960×540,
resume and exit. The window reached 19.7 s. These are within-device checks.

In the matching Fathom run, adaptive scale rose during pause. Wait for it
to settle before comparing unchanged poses. M, N, N switched lighting
modes, D changed 2,630,973 channels, and F restored the held view exactly.
Wayland and physical display timing remain untested.

## Shared depth trial

World at `d6801887` can supply a depth field independently of the HDR
colour chain. The original Vesper focus remains the default. To compare,
build the release film example from the Vesper manifest and run the two
commands with the same camera.

```sh
shots=0,3,6,9,12,14,15,16,17,18,19,21,23
"$film" target/alpha size=1920x1080 at=$shots
"$film" target/world size=1920x1080 at=$shots depth=world
```

Vesper reads the green channel, the mean reciprocal distance including
clear samples. The sky fills at clear depth. Additive pollen has no depth
writes and still sees the opaque depth behind it. The renderer allocates
one extra RG16Float field (7.91 MiB at 1080p) and retains the original
depth attachment while the effect runs. From 17 seconds the effect stops.

On M4 all 13 default images matched the original decoded RGB. The five
inactive shots also matched in world mode. The largest active mean absolute
channel difference was 0.01012 on a 0–255 scale at 12 s. A single pixel
at (796, 597) reached 190. Of 208 pixels with any channel off by more
than eight, 195 had a neighbour within a centred 11×11 box where nearest
and mean reciprocal depth differed by over 0.01. That includes the peak.

At 12 s, keep the new sky and pass but substitute the old alpha for the
centre and every tap. This restores the exact image. Changing just the
centre to World gives a peak of 196, just the taps 80. Using the old
radius with new centre and tap weights still gives 190. The filter's
depth rejection contributes independently of integer tap rounding.
These scratch shader substitutions isolate the dependency. They do
not establish which silhouette better represents the intended focus.

For timing, use `at=3,12,18 bench=80` with the same resolution, 30 warmups
and order alpha, world, world, alpha. Median submission through completion
in ms on M4, including the CPU work and wait, excludes display.

| Time | Alpha | World |
| --- | --- | --- |
| 3 s | 5.0, 4.8 | 5.2, 5.2 |
| 12 s | 4.9, 5.1 | 5.5, 5.4 |
| 18 s | 2.7, 3.3 | 3.4, 2.8 |

The three World cache tests and two Vesper replay tests passed both
on M4 Metal and RTX 4090 Vulkan. The 1× shader regenerated successfully
but has no browser runtime evidence. Keep this choice opt-in until a
moving edge comparison and a second independent consumer justify it.

The Metal viewer also ran from 12 s through the end of the shot with
`12 preview fps depth=world` at 1280×720, crossing the resolve cutoff.

## Capture follow-up

All three films now use `prism-capture` as a development dependency and
have distinct Cargo example names. Replace `--example film` with
`--example vesper-film`, `--example loom-film` or `--example fathom-film`.
Earlier shared capture checks cover padded
rows, short films and audio. The native surface and offline capture can
be used independently. The grid layout is still authored twice.

## Procedural grid follow-up

Vesper and Fathom now use `gpu::GridIndices` for the shared cell topology.
The second triangle starts on a different corner in each scene. Keeping
the original order preserves the provoking vertex and winding. Fathom
binds the same grid once for three refraction passes per plane. Vesper no
longer constructs a second byte vector for its index upload.

Edit `tools/vesper/src/flower_grid.json` under Prism, then run
`bash prism/tools/vesper/compile.sh` from the repository root. This writes
both sets of constants and the WGSL. In a scratch build, changing petals
from 24×48 to 11×21, pins from seven to nine sides, stem/head rows from
16/6 to 10/5 and the pin count from 377 to 233 changed all three images
at 3, 12 and 18 s at 386×216. Restoring the JSON and recompiling restored
the source tree and three PNGs exactly. Default generated WGSL matched
the pre-migration shaders in both scenes. Fathom uses `ocean_grid.json`
for the radial sheet. Its variable refraction grid size already travels
through the plane uniform.

## Per-grain focus experiment

Pass `depth=grains` to the viewer or film. Compare against `depth=world`
from 12.5 to 18.5 seconds. This is opt-in. The original material-alpha
and World modes still draw dust into the multisampled scene before focus.

The trial resolves the flower first. Within that same HDR pass it draws
premultiplied dust over the result, rejecting light behind the nearest
opaque axial sample. The vertex shader broadens each grain using its own
distance from the focus plane. A Gaussian with exponent 3.9 has variance
r²/7.8 per axis. Adding a uniform disc's variance b²/4 gives the new
squared radius r² + 1.95 b². Scaling intensity by the old to new area
ratio approximately preserves integrated light for an isolated grain.

Retain this path past 17 s with a single centre load for opaque colour.
Switching to Glaze as blur ended changed 19,075 RGB channels by more than
five levels on the same frame at 16.999 s, 1280×720. Single-sample coverage
and nearest-sample rejection differ from 4× MSAA. Thin silhouettes can
hide too much light. Overlapping grains still depend on draw order.
The held camera test compares adjacent representable times across 17 s.
It allows small changes because the particle positions keep moving.

M4 Metal release film, 1280×720, alternating World / Grains / Grains /
World, 30 warmup draws then 60 device waits per pose per run. Times in ms.

| Shot | World median / p95 | Grains median / p95 |
| --- | --- | --- |
| 14 s | 3.5 / 4.2, 3.4 / 4.8 | 3.1 / 4.6, 3.2 / 4.7 |
| 18 s | 2.3 / 3.6, 2.3 / 3.6 | 2.2 / 3.6, 2.5 / 3.8 |

These short runs measure submission through GPU completion. They say
little about display pacing. At 0, 12, 16.5 and 21 s all eight 1080p
reference PNGs from the two prior paths stayed byte-identical.
