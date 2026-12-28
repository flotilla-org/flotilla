# Making Bellwake

I considered a bicycle on a long downhill run and a glider between roof
gardens. A little boat won because a player can stop in the middle of the
world, turn all the way around and see both where they came from and what
they might have missed. The flood has left just the hilltops of the village
above water. Each tower has a colour, a silhouette, a voice and a neighbour.

## What the player changes

Pip hears something asleep beneath the water. Rue saves you a spark. Moss
sings bass. A greeting lights the dock, adds a part to a six-beat score and
sends a lantern fish out after your skiff. Each visit brings the bay closer
to night. A second ring gets a different reply. Ring away from the docks
to startle the fish. Collecting all 16 stars leaves a gold trail.

Once the three voices are with you, ring the big bell at home. Turn back
to the bay and hold jump. Ring in flight near the whale for a reply in
the order you called the friends. The first friend's colour travels along
her seams. You can release jump to dive, keep flying, ring again or go
after the missing stars. Remove the home bell input at tick 3219 in a
copy of the voyage and try the same jump. The skiff lands back in the sea.

## Motion and drawing

The game owns the 120 Hz simulation, the SDL and winit input adapters
and a 48 kHz stereo synthesizer. One tick generates 400 sample pairs.
The live clock caps a single stall at 100 ms. Background play pauses
on focus loss. A replay consumes exactly the recorded ticks. Movie frame
`n` observes state `floor(120 n / fps)`. A backward seek resets and
simulates from tick zero. The history of wake samples is part of that state.
The scenery hash starts with `0x8a5b4c29` and the wave noise generator in
the score starts at zero.

The skiff carries lateral velocity into a turn. Water damps it faster
than air. At speed the rudder loses some authority and the Tiller camera
pulls back. The bell reaches 10 m plus 0.42 seconds of current speed,
capped at 18 m. The last eligible dock remains available for 0.75 seconds
so braking cannot take away a greeting. A jump just before landing stays
buffered for 17 ticks. Circular banks and piers need only a radial push
and a small rebound. Rigid bodies would add little to this interaction.
The same footprints constrain flight. You can fly around a tower but
cannot cross the island directly.

[Bay](src/render.rs) implements a Prism World layer. The engine owns
the camera and frame, shadow pass, multisampled depth and HDR colour,
resolve scheduling and final transfer. Static village triangles stay on
the GPU. Rust rebuilds the moving triangles each draw, including the
whale's swimming spine, pleats and seam lights. The sky and mirrored
geometry meet at the waterline. A quarter-resolution gather spreads the
brightest ink into the night. The final resolve ripples the reflection
and draws the chart and lettering as round pen strokes.

## Reproduce the checks

From the host directory, with the target directory exported as in the
[play guide](README.md), run

```sh
cargo fmt --check
cargo clippy --release --locked --all-targets -- -D warnings
cargo test --release --locked -- --include-ignored --nocapture --test-threads=1
cargo test --release --locked --no-default-features
"$CARGO_TARGET_DIR/release/bellwake" bench voyage.txt 0 400 800 1130 1490 1900 2500 2800 3200 3750 3890 4020 4200 4790
```

The GPU and virtual pad tests opt in through `--include-ignored`. For a
shader change use `./compile.sh` with Slang 2026.24 on PATH and then
`../check-shaders.sh`. The project author checks, including Metal, ran
before development. Buck regeneration found no shared changes.

The contact sheet reads across in ticks 0, 400, 800, 1490, 2500, 3200,
3750, 3890 and 4790. Divide by 120 for seconds. Tiller follows the
filtered heading with zero roll, a 0.10 to 510 m clip range and a
speed-dependent vertical field of view. The bench prints every transform
in Prism's left-handed coordinates. These were the extremes by median
among the 14 samples on Apple M4 Metal at a fixed 1280 × 720.

| Shot | Eye | Target | FOV rad | Median | p95 |
| --- | --- | --- | --- | --- | --- |
| First leap, 3.333 s | 0, 8.136, −19.874 | 0, 5.448, −6.826 | 0.953 | 1.54 ms | 2.03 ms |
| Duet, 32.417 s | 0.157, 20.299, −25.342 | 1.894, 17.287, −13.673 | 0.880 | 2.60 ms | 4.04 ms |

Each shot had 30 warmups and 120 timed draws. Times include geometry
generation, submission and waiting for GPU completion. They exclude
simulation, readback, encoding and window presentation. The highest p95
was 4.08 ms at tick 4790. A separate 40-second native preview presented
3,360 frames during 4,800 ticks. This count includes display pacing.

The full game state matched at 24, 30, 59, 60 and 144 draws per second.
On two warmed renderers at 640 × 360, ticks 0, 800, 3750 and 3890 repeated
with zero differing RGBA bytes after moving the held eye by (3, 2, 0),
restoring it, seeking away and returning, and comparing with a fresh run.
The two 40-second movies contained 960 and 2,400 frames and identical
decoded audio. H.264 compression changes individual pixels. The 480 common
sample times measured 0.970 mean SSIM across channels. Cross-device
bit equality and physical GameSir behaviour remain untested.

## Where the host has to help

* The stock sea's capture pair belongs to its material. A layer can
  contribute to those captures but cannot directly sample them through
  the compact lens. The skiff needs an illustrated, opaque sea. A second
  instance of every model draws below the plane and stores a water mask
  in alpha. This avoids a second camera but doubles the vertex work.
  It assumes a single flat sea and a dry lens. Screen edges and silhouettes
  can show undistorted slivers. Exposing a filtered planar colour view
  could remove the mirror instance and alpha convention.
* The original palette uses the display-linear contract, which bypasses
  stock bloom and dither. This host supplies both glow and paper grain.
  A reusable pre-transfer glow pass would replace the gather texture,
  shader entries and bindings. Far highlights still shimmer and dense
  geometry can pop out of the camera clearance zone while backing up.
* The standalone shot viewer is built around elapsed seconds. Bellwake
  reuses its Desk and device wait helper, the native surface and Prism
  Capture. The window lifecycle follows the shot viewer's winit pattern,
  with a separate input clock and no film transport. SDL discovery inside
  a window callback re-entered Cocoa on this Mac, so the host opens SDL
  first. A shared live tick loop could remove much of `live.rs`.
* A record contains only simulation inputs. Pause length, muting, chart
  visibility and controller-specific hints stay local. The game has one
  bay and no saved campaign. All models, lettering, characters, sound
  and tapes were made for this host. World and Core are unchanged.

## Repeating the water across GPUs

The detour at tick 5200 exposed different glints at the bottom of the
screen. A disposable Slang diagnostic selected individual intermediate
values through the unused fourth clock component. Its ordinary output
matched both original images. Comparing the Apple M4 Metal and RTX 4090
Vulkan captures, the water mask differed by more than eight levels in six
RGB channels, the glow in zero, and the three fields feeding the ripples
in 80,402. Small rounding differences before taking a fractional part can
move a lattice corner between opposite extremes. Later noise octaves use
the previous octave to move their coordinates.

Keep neighbouring lattice coordinates integral until the hash and make
the multiply-add order explicit. This preserves the existing Mac rendering
on the tested shots. It does not guarantee identical floating-point
arithmetic on every compiler. The first two experiments below each
changed just one part of the original shader.

| Tick 5200, 1280 × 720 | RGB channels differing by more than 8 |
|---|---:|
| Original | 32,562 |
| Integer neighbours alone | 30,131 |
| Explicit multiply-add order alone | 12,499 |
| Both | 1,782 |

Capture both input tapes with each build on each machine. Set `game` to
the absolute executable path and `out` to a fresh output directory. Run
this from the Bellwake directory.

```sh
mkdir -p "$out"
for trip in voyage detour; do
    "$game" trace "$trip.txt" > "$out/$trip.log"
    case "$trip" in
        voyage) set -- 0 800 3750 3890 ;;
        detour) set -- 663 2300 4100 5200 ;;
    esac
    for tick in "$@"; do
        "$game" still "$trip.txt" "$tick" "$out/$trip-$tick.png"
    done
done
```

The reference directories here are the
signed Mac bundle before and after. The other two are Linux headless
release runs. From this directory, with Pillow available, run

```sh
python3 compare.py "$mac_before" "$linux_before" "$linux_after" "$mac_after"
```

The comparison requires both unchanged journey logs and a byte-identical
repeat on the reference machine. It reports cross-adapter differences
without inventing a universal threshold. Relative to 35a0a347, all eight
shots improved on mean absolute RGB error and counts over eight. Total
counts fell from 90,454 to 18,405. The largest individual difference is
still 187 levels on voyage 3750. Both release builds passed all nine tests
including the virtual controller and the independent-renderer replay.
Hardware input and live presentation were outside this test.

For cost, run `bench detour.txt 5200 2300` then `bench voyage.txt 3750`
in original / changed / changed / original order. These are fenced draw
times at 720p, 30 warm frames then 120 timed, without readback. The M4
medians moved less than 0.01 ms at each pose. The 4090 varied more. For
a second check, run `bench detour.txt 2300 5200 5200 5200` in reversed
order then original order. Across twelve windows per build at 5200, the
median of medians rose from 0.624 to 0.691 ms and the median of p95s
from 1.54 to 1.80 ms. This specific visual improvement has a possible
cost on Vulkan. Keep it local to the bay material.
