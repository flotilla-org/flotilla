# Moth

A little brass planetarium you can draw. The case is the circuit board.
Carve a crescent out of one wing while the other wing turns the planets.

![Moth on the bench](../../footage/moth.jpg)

## Play on macOS

From the Flotilla root, with the repository Rust toolchain and a Metal device, run

```sh
export CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/target"
cd prism/tools/moth
cargo run --locked --release
```

Try the long vertical fader below the left wing. Drag it up and press **S**.
The dial hand, meters and planets pick up speed. Press **E**, drag through
the opposite wing and press **Z**. The missing keys come back. Press **P**
and turn a dial by dragging around its centre. Press **T** to change the
inclination of the rings. Select a button, press **L**, then toggle it to
switch the sun between two intensities.

| Input | Result |
| --- | --- |
| 0 / 1 / 2 | Start fresh with a blank board, Moth or Relay. The central orrery stays. Blank starts in draw mode. |
| B / E / P | Paint with a round brush, carve, or play. Use the left mouse button. |
| [ / ] | Shrink or grow the brush. Wide strokes have room for larger controls. |
| Z | Undo the latest stroke, retaining performance settings. |
| S / T / L | Route the selected control to speed, tilt or light. Each output remembers one source. |
| Right drag / wheel / Space | Orbit, zoom, reset view. Dragging empty space in play mode also orbits. |
| F | Toggle extra shadow samples. |
| R | Reset to Moth and run the built-in performance at 24 ticks/s. Left click or a key interrupts it. |
| Escape | Quit. |

A lit border marks selection. An orange border marks a connected source.
The title lists the current outputs. Relay's running lights follow the
arcs through the handles. Try punching holes through the running lights.
For a custom panel press **0**, paint a broad stroke away from the centre,
press **P**, select a part and connect it. The instrument is silent by default.

## Reproduce

Run in the directory above, keeping the two environment variables set.
The generated WGSL ships alongside Slang. Only regeneration needs Slang
2026.24. FFmpeg is needed for the movie.

```sh
./compile.sh
cargo test --locked --release -- --nocapture
cargo build --locked --release
moth="$CARGO_TARGET_DIR/release/moth"
"$moth" smoke
"$moth" still "$CARGO_TARGET_DIR/moth.png"
"$moth" still "$CARGO_TARGET_DIR/macro.png" detail
"$moth" still "$CARGO_TARGET_DIR/relay.png" 2
"$moth" still "$CARGO_TARGET_DIR/fast.png" fast
"$moth" film "$CARGO_TARGET_DIR/moth-final.mp4"
"$moth" bench
```

The default pose uses yaw 0.12, elevation 1.06 and distance 18.
The macro uses −0.51, 0.63 and 9. Stills are 1440 × 900.
The 1280 × 800 film travels around the same 180 ticks as **R** with a
separate camera curve in src/lib.rs. Smoke presents the replay one tick per
redraw, then closes. Replay retraces the two edits under changing brush
pressure. Returning controls wait for enough supporting material and
keep their existing bindings. Interrupting a stroke leaves a single
undoable edit. Manual undo still restores immediately. See [handoff](HANDOFF.md) for results and limits.

Inspired by the drawing tools in Piers Cowburn’s [Gadget space](https://typo.toys/gadget/)
and [Typo Toys](https://typo.toys/) and his description of spatially
seeded subdivision. All shapes, mechanisms and shaders here are local.

## Pulse

Press **M** to toggle a silent musical response on your current drawing.
The camera pulls back slightly to make room. Bass swells the case and
sun, mids sweep a wave around the edge and tilt the orbits, and treble
lights the new growth. Seats stay anchored. You can keep drawing, undoing
and playing. Selecting a preset or starting the replay exits Pulse.

With the shell variable above, try the built-in envelope demo or supply
a local audio file you are authorised to use.

```sh
"$moth" pulse
"$moth" pulse-film "$CARGO_TARGET_DIR/pulse.mp4"
"$moth" pulse "/path/to/your.wav"
"$moth" pulse-film "$CARGO_TARGET_DIR/response.mp4" "/path/to/your.wav"
```

File mode uses FFmpeg to analyse the named file before the window opens.
It loops the envelopes silently from the beginning. M toggles restart
them. Export renders one pass at 24 fps without an audio stream. Pulse
doesn't access microphones, devices or music libraries. The built-in
eight-second film uses synthetic control values.

## Flight

![Four stages of Flight](../../footage/moth-flight.jpg)

Try `"$moth" flight` for a 12-second cycle with the silent Pulse fixture.
Use `"$moth" flight "/path/to/your.wav"` to drive the accents from a file.
In the regular viewer **G** takes off from whatever you drew, with your
current Pulse setting. The mechanism rotates, travels and changes scale
over a fixed brass dial. **G** again restores the exact drawing.

The camera pulls back before a big transformation, then follows the
shrinking case in. Auto reserves every original seat and subdivides the
surrounding space once. As the edge passes a seat, its control shrinks
into the surface or grows back in place. Bass can uncover more controls
on the larger forms. Press **H** during the bloom and toggle **M** to compare
the same pose with and without the musical response.

| Key | During Flight |
| --- | --- |
| N | Restart from the drawing with another symbol sequence. The first visits bloom, heart and star. The second visits infinity, bolt and moon. Later blooms and stars vary in count. |
| C | Replace the layout explicitly. Cycle Auto, mosaic of single keys, vertical fader banks and mixed controls. |
| V | Cycle automatic transition, horizontal sweep, radial ripple, uniform blend. |
| H | Hold or resume the journey. The orrery and Pulse keep running. |
| M | Toggle musical accents. Bass changes scale and mids change heading slightly. The underlying route follows a clock. |
| B / E / Z | Land first, then draw, carve or undo on the original board. |

**3–8** start editable copies of bloom, heart, star, infinity, bolt and
moon. Like 0–2, these replace the current drawing. Try **4**, carve a
hole through the heart, then **G**. Dragging a control holds the journey
until release. Seats that disappear have no active output until they
return. Matching spatial IDs recall their values, including changes made
during Flight. Keep an eye on the title for the active overrides.

```sh
"$moth" flight-film "$CARGO_TARGET_DIR/bloom.mp4"
"$moth" orbit-film "$CARGO_TARGET_DIR/crescent.mp4"
"$moth" flight-smoke
cargo test --locked --release --workspace --lib --bins
```

Both exporters accept an optional final audio path. The two standalone
packages here share a small workspace. The [outline library](outlines/README.md)
can also be consumed as a path dependency without Moth.

## Follow a playing Orbit deck

The temporary [Orbit host](orbit-host/README.md) runs Moth in its own
window using Nightbloom's existing timing feed. Orbit owns playback.
Select a live v1 journal and deck explicitly. With its path in TAKE,
run `orbit-host/run.sh "$TAKE" a`. The title shows the observed BPM,
pulse, phrase and proposed entry. **M** toggles the response. The link
doesn't read track files or receive audio.

## Mounting the instrument

The authoring view retains the workbench, sky and independent camera.
A host with a shared World device can construct `Mounted` on a worker,
call `update` once per input sample and pass `layer()` to every lens of
the prepared snapshot. Supply elapsed seconds, beats per second, three
normalized accents, world centre, a unit quaternion and a positive scale.
The board is authored in XZ, with the controls facing +Y. Reject an
invalid pose before drawing. Drop the layer from the slice on withdrawal
and reset its response before reusing it. The guest has no file, deck,
camera or device discovery logic.

The shell is an SDF and the moving mechanism is a triangle mesh. They
share the host camera, depth convention, direct sun and local enamel fill.
Only the instrument draws on a hit. The sun map uses the animated outline
on the plate centre plane plus the rotor triangles. It approximates the
thickness of the controls. Water draws use the World planar stage with
one sample, the mirrored shading eye, and per-fragment water clipping.
The shader now reads the matching full World frame for the waterline.
That layout coupling is still an obstacle to independent distribution.

Run from this directory with the matching World checkout on Metal.

```sh
mkdir -p /tmp/moth-proof
bash compile.sh
cargo run --release --locked --no-default-features --example receiver -- /tmp/moth-proof
cargo run --release --locked --no-default-features -- still /tmp/moth-proof/solo.png detail
```

The receiver test switches shadow casting while holding the direct view,
then enables only the water contribution over the same image. At 800×450
the matte receiver changed 21,065 pixels. Reflection changed 23,198
forward and 23,199 reversed. The submerged case changed 27,378 and
27,382. The solo detail comparison to f01961d8 at 1440×900 differed in
51 RGB channels, maximum 66. Do not claim exact parity. The Orbit study
has a much lower sun. No visible cast shadow was measured in its first
two dry road lenses. A generic receiver test alone cannot certify it.

### Linear output and warm rail reentry

Orbit is a separate consumer. Its Stage warms Wake banks before activation
(orbit/tools/prism/stage/src/lib.rs) and supplies the resolved primary to
the passage compositor (stage/study/passage.rs). Its score/motion.sh
requests the rail trace. The receiver example exercises these APIs without
Orbit. It blits linear colour into a diagnostic target, so linear.png clips
highlights. It compares cold, prebuilt and reattached banks in that same
space and requires the picture to change while both banks are absent.

On macOS, use a fresh absolute trace path. Each row records action, bank,
course and two host-clock times in seconds. Check that each bank adopted
twice after a single warmup. These are CPU intervals, not GPU timings.

```sh
out=$(mktemp -d)
PRISM_RAIL_TRACE="$out/rails.csv" cargo run --release --locked --no-default-features --example receiver -- "$out"
awk -F, '$1=="warm"{w++} $1=="cold"{c++} $1=="adopt"{a[$2]++}
  END{exit !(c==4 && w==1 && a[0]==2 && a[1]==2)}' "$out/rails.csv"
```


## Optional mechanical sound

Run these from prism/tools/moth. Offline export requires ffmpeg. The
native sound feature additionally needs SDL2 on the linker path.

```sh
cargo run --release --locked --no-default-features --bin moth -- film /tmp/moth.mp4 foley
MOTH_FOLEY=1 cargo run --release --locked --features foley --bin moth -- smoke
MOTH_FOLEY=1 cargo run --release --locked --features foley --bin moth
```

Edit the outline, slide a control or press R. Brush contact, travel and hub
rotation excite the stereo mechanism. Pulse, flight and Orbit observation
stay silent. Omit the final foley argument to export the original silent film.
