# Lampway

The last lamplighter of a mountain pass rides a wheeled sled down to the lake while the sun
sets. Passing close to a lamp lights it. The ride takes about 75 seconds. Lampway uses a separate
Cargo workspace and the Prism crates in this checkout.

Run these commands from the repository root. This workspace has its own
lockfile. The window build uses winit and builds SDL3 from source with CMake.
The film and test paths work without a window. Rendering still needs a
graphics adapter. The native replay measurements below used macOS and Metal.

```sh
export CARGO_TARGET_DIR="$PWD/target/lampway/build"
```

## Play

```sh
cargo run --release --locked --manifest-path prism/tools/lampway/Cargo.toml --features window --bin play
```

| | Keys | Controller |
|---|---|---|
| Steer | Left, Right or A, D | Left stick or d-pad |
| Tuck, for speed | Up or W | Right trigger |
| Heels down, to brake | Down or S | Left trigger |
| Slide. A tap tightens the line, a hold scrubs speed | Space or Shift | Bottom button or right shoulder |
| Camera: chase, contact, trackside | C | Top button |
| Slow motion | T | Left shoulder |
| Pause | P | Start, or + |
| Restart | R | Back, or - |
| Quit | Esc | |

The sled holds at the top until you steer or tuck.

Connect an SDL gamepad before or during a ride. If it disconnects while in
use, the ride pauses. Compatible controllers rumble during slides, on landings,
against the bank and as each lamp lights. Use `-- pad=off` for keyboard only.

Lamps stand on the outside of bends, so the fast line and the bright line differ.
After a second of riding, restart or quit to save to `target/lampway/last.txt`.
Use `-- record=FILE` to choose another path. Add `-- take=FILE` to watch a
ride in the window. Steering takes over from it. Timed trials skip saving.

## Replay and film

One recorded run, close up and wide:

```sh
cargo run --release --locked --manifest-path prism/tools/lampway/Cargo.toml --bin film -- target/lampway/stills take=prism/tools/lampway/takes/lamps.txt at=13.9,22.9,51.6 view=contact,chase
```

Give an `.mp4` instead of a directory for a film, with `from=`, `to=`, `fps=` and `slow=4`.
`bench=120` times each still, and `without=trees,blur` leaves parts out. The stills use the built-in PNG writer. Movies require FFmpeg.

`takes/` holds four runs: `lamps` lights 36 of 51, `line` is the fastest, `wide` takes the
outside of the same bends, and `bad` steers into the bank at 9 s and rides on.

## Change it

- `SLANGC=/path/to/slangc prism/tools/lampway/compile.sh` regenerates the WGSL.
- After a change to the course or the physics, write the takes again:
  `film prism/tools/lampway/takes/lamps.txt drive=lamps`, and the same for the other three.
- `cargo test --release --locked --manifest-path prism/tools/lampway/Cargo.toml --features window`
- To exercise moving shadows and mixed camera sizes on Metal, append
  `-- --ignored --test-threads=1` to the test command.
- [Asset sources](assets/README.md) lists the generation and preparation steps.

[Study notes](NOTES.md) cover the reference, timings and original engine limitations.
Short commit IDs below refer to local research builds. Without those builds,
run the depth comparison with just the current film binary.

## Surface pictures

[`surface.rs`](src/surface.rs) decodes six WebPs and chooses the sampler.
[Prism](../../LAYERS.md#pictures-in-a-custom-material) prepares the mipmaps
and uploads the array. Only the larch, fern and grass use cut-out coverage.
The stone, turf and house keep the data in their alpha channels.

On Metal, the release film matched the default forward renders at
`20b38db9` across the 60 PNGs described below. A separate CPU comparison
against that revision's `chain` matched all 66 levels byte for byte
(33,554,424 bytes). The comparison covers the existing game materials.
That revision still stored wall coordinates in vertex colour.

## Dressed stone

`Scene::setup_surfaces` accepts independent masonry tint and larch
shadow options. Both film and play accept `masonry=terracotta` and
`larch=cutout`, separately or together. Both use untinted stone and slim
solid shadow casters by default. The opt-in [moving shadow study](NOTES.md#larch-shadows-in-motion)
uses `larch=stable` to keep a single caster model across the light volume.
For a matching pair
on the same descent, run

```sh
cargo build --release --locked --manifest-path prism/tools/lampway/Cargo.toml --bin film
for finish in plain terracotta; do
  "$CARGO_TARGET_DIR/release/film" "target/lampway/$finish" masonry=$finish \
    take=prism/tools/lampway/takes/lamps.txt view=chase,contact,trackside \
    at=0,9,13.9,22.9,51.6 size=1280x720
done
```

[The UV stream](../../LAYERS.md#optional-texture-coordinates) holds metres
along and up the wall. The road still controls the slope of each course.
The game packs only the dressed faces, including the viaduct and slate roofs.
The 17,200 pairs add 137,600 bytes in retained CPU data and the same payload
in one GPU buffer shared by the views. The 179,528 built vertices stay at
48 bytes each. Plant instances stay at 32 bytes. Packing uses temporary
32-bit indices for the textured vertices and the part of the mesh built
before the lake. These figures exclude allocator padding and driver overhead.
The solid shader has one extra float2 varying and storage binding. Plain
materials skip the fetch. No extra draw or per-frame upload is required.

The release film on Metal matched all 60 default forward PNGs from
`8a120f0e` byte for byte across four takes, three cameras and the five
times above. In the `lamps` take, terracotta changed 12 of 15 stills.
The three opening views matched. At 13.9 s in Contact, 255,245 pixels
changed. For a moving comparison, use `view=contact` and
`at=13.65,13.70,13.75,13.80,13.85,13.90,13.95,14,14.05,14.10,14.15,14.20`.
All 12 default images matched, and tint changed all 12. The geometry
tests cover stone scale and sloped corner joins. This check covers
offscreen replay only, without timing or native window tests.

## Comparing camera depth

Both binaries accept `depth=reverse` or the default `depth=forward`. The sky,
runner marks and shutter projection follow the primary lens. The light map
keeps forward depth. See [Prism layer order](../../LAYERS.md).

From the repo root with Pillow and NumPy available, run this with a new output
directory. For a byte comparison with an archived release, append the path
to its film binary as the third argument.

```sh
python3 prism/tools/lampway/check-depth.py target/lampway/depth "$CARGO_TARGET_DIR/release/film"
```

The script reports reverse RGB differences for inspection. If you supplied a
reference, it also fails if any default PNG differs. The four rides, three views and five
times use about 630 MiB with references. Check the trackside view of the line
take at 22.9 seconds in particular. Compare with `without=blur` to isolate
the blur and glints pass. Differences between depth modes are still under
investigation. Keep the original take for comparison.

## Comparing motion paths

`play` and `film` accept the same motion options. All three feed Prism's HDR
motion filter. The scene owns its shutter poses, the choice of visible rider
from the original alpha mask, and the glints drawn after filtering.

* `motion=original` keeps the creator's camera calculation and remains the default.
* `motion=field` writes visible subject overrides, then lets Prism fill the
  rest from axial depth. Components can share a depth-tested override image.
  The current game supplies one rider. See the separate World GPU test
  `motion_test` for two subject velocities, a stationary override, a foreground
  occluder, a camera cut and an independent reverse-depth observer.
* `motion=fused` uses Prism's Slang function in the same pass that identifies
  the rider. It saves a full-size RGBA16Float buffer and one fullscreen pass
  when the scene already knows the frontmost subject. Keep the separate path
  for independent producers.

Add `--motion` to the depth comparison above. It requires field and fused
PNGs to agree in each depth mode and reports the difference between forward and reversed field output.
Allow about 1.5 GiB of temporary space. To exercise the actual window run

```sh
cargo build --release --locked --manifest-path prism/tools/lampway/Cargo.toml --features window --bin play
"$CARGO_TARGET_DIR/release/play" take=prism/tools/lampway/takes/line.txt \
    pad=off trial=6 from=20 size=1920x1080 view=trackside motion=fused
```

### Tripod cuts

At tick 3021 of `lamps.txt`, Trackside switches tripods during the shutter.
The original blur path now discards rider motion across the cut, as the
field and fused paths already do. The GPU test compares Trackside with
the fused path and checks that Contact still shows motion on the same tick.

```sh
cargo test --release --locked --manifest-path prism/tools/lampway/Cargo.toml --test lenses -- tripod_cut --ignored
```

### Mac replay observations

At 1280×720 all 60 default frames matched the rebuilt creator at 2687fff2.
The two new paths agreed in all 120 forward and reverse frames. Mean absolute
RGB difference across depth modes fell from 0.2607 to 0.0275 levels out of
255. Trackside at 22.9 seconds on the line take fell from 2.709 to 0.0643.
Reconstructing a point close to the eye and subtracting a distant camera
position in single precision was unstable. Holding the inverse matrix fixed
in the original blur reduced the difference to 0.0642, whereas holding axial
depth fixed left it at 2.709. World now composes a relative projection in
double precision once per pose using the lens X, Y and W rows. The default
still matches the reference. The new modes deliberately change motion.

Three 1080p runs per mode used original/field/fused, field/fused/original,
then fused/original/field. After warmup, intervals longer than 1.5 times the
median numbered 18/33/33 for original, 20/32/34 for field, and 28/31/31
for fused. All medians fell between 9.99 and 10.01 ms. The extra image
costs 15.82 MiB at 1080p. The timing ranges overlap. These short runs
measure application intervals, without hardware presentation stamps.

## Native trial costs

```sh
cargo build --locked --release --manifest-path prism/tools/lampway/Cargo.toml --features window --bin play
"$CARGO_TARGET_DIR/release/play" pad=off take=prism/tools/lampway/takes/line.txt \
  from=12 trial=3 motion=fused size=1280x720 profile=gpu observer=trackside
```

Compare the same ride without the observer. Set `observer_size=640x360`
to test a smaller view. The observer is a second offscreen target, submitted
after the primary using its prepared scene and the same renderer. This
measures rendering two views. The host presents only the primary. Both
submissions precede the present call. The observer keeps its initial extent
throughout the trial. Use fixed window sizes and leave adaptive budgets off.

* Omit both options for the ordinary path. `profile=cpu` adds phase counters.
  `step` includes stepping and window bookkeeping, `acquire` waits for the
  surface, `prepare` includes shared pose and shadow setup. Primary and
  observer each include submission. The present call can return well before
  the image becomes visible.
* `profile=gpu` also records timestamp boundaries. When raw encoder
  timestamps are unavailable, one compute thread marks each boundary.
  Empty passes gave zero counters on the test Mac. Start-to-start intervals
  include the marker and scheduling between passes. They exclude work
  before the first marker, including pending queue uploads. Intervals can
  overlap on hardware. Inspect the valid sample counts and compare against
  CPU-only runs for the cost of instrumentation.
* Profiling uses up to 819 frames (five slots per frame in one query set).
  The report prints the sample count and the total. The first second is
  excluded from quantiles. The ordinary callback summary covers the whole
  warm trial. Its relative gap count changes threshold with cadence, so
  compare actual intervals and frame counts across resolutions.

For image parity run the ignored `lenses` test in release mode. At two
instants of the line take it compares both lens orders, two primary-only
frames and the returning camera against separate preparations. The two
extents are 1280×720 and 640×360. It uses field and fused motion and runs
the sequence in both depth conventions.

On M4 Metal, two rounds of ordinary/cache/cache/ordinary used CPU counters,
a chase view and the smaller trackside camera in the above trial. Run medians
from drawable acquisition **completion** through the present call fell from
2.58–2.67 to 2.09–2.22 ms. Draw callbacks remained near 10 ms. Intervals
over 1.5 times the run median occurred 9 times without the cache and 6 with
it. These short runs do not establish a change in display smoothness.
