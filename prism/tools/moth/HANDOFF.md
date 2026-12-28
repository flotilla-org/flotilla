# Moth handoff

Standalone Prism experiment based on Flotilla 8194ef65. No engine, Orbit,
audio or device integration is needed. The native viewer and offline
capture use the same Stagecraft, Instrument and Prism camera.

## How a stroke becomes playable

* shape.rs stores a truncated signed field at 64 samples per unit on a
  1024 × 768 board. A gesture unions or subtracts capsules in their
  expanded bounds. Undo rebuilds the field from the preset and retained
  strokes. The central mechanism has its own permanent seat.
* layout.rs divides the seating area into 24 roots of four by four units
  of keyboard pitch. Each candidate samples the interior as well as the
  edges, with clearance greater than the diagonal sampling error. A failed
  fit splits until a single key, which can drop out. Refits visit roots
  intersecting the edit plus clearance. Mirrored seeds give paired wings
  the same hardware, while signed origin and span keep their IDs distinct.
* instrument.rs maps each ID to a setting and routes three outputs by ID.
  Losing a source temporarily selects a default. If the seat comes back
  its old setting and connections work again. Changing a parent fit can
  replace children within that root. There is no global packing step.
* render.rs uploads the field on shape revisions and a 24 × 16 lookup
  table every frame. moth.slang traces a primary ray through a rounded
  extrusion and local control solids. Each step stops near the next cell
  boundary so taller neighbours stay visible. The fragment writes
  projected depth. rotor.rs tessellates the moving rings and planets as
  triangles, depth tested in the same Prism World pass. Prism develops
  the result. The desk shadow samples the field, reflections are analytic
  studio lights, and rich mode marches towards the key light for contact
  shadows. Relay uses an authored stadium centreline clipped by the field.

## Checks on Apple M4, Metal

Four release tests passed. The 512-sample right-side stress gesture
produced 281 additions plus removals across 15,762 prior control
observations, peak 12 in one sample. Zero left-side changes. Each local
update matched a full fit. The bound left fader retained its setting and
route. The film starts with 42 parts, reaches 35 at tick 81, returns to
42 at 96, reaches 47 at 140 (41 original IDs), and restores the field
and all 42 IDs at 159. Speed stayed at 0.99139476 after the opening sweep.
Other tests cover blank drawing, deleting and restoring a routed seat,
repeatability and projected picks at nine camera/aspect combinations.

Native smoke presented 180 frames and finished with 42 controls.
Reviewed captured Metal stills and sampled the exported 7.5 s film.
The first pass skipped lips at cell crossings and had washed-out dial
faces. Bounded stepping and darker studio lighting improved both. Widened
the film camera after a wingtip crossed the crop. The initial fast pass
and richer pass both use the same geometry.

Release bench, 1440 × 900, 5 warmups then 60 animated frames per mode.
Times are host wall-clock milliseconds, median / p95 per column.

| Lighting | Build geometry, upload, encode and submit | Wait and read back | Total |
| --- | ---: | ---: | ---: |
| Fast | 0.494 / 0.888 | 2.963 / 4.036 | 3.505 / 5.030 |
| Rich | 0.468 / 0.863 | 3.346 / 4.448 | 3.863 / 5.187 |

Mean CPU time for 512 individual radius 0.84 dabs was 60.3 µs for
the field and 2.8 µs for local layout. The animated render benchmark
holds the outline fixed. Readback includes queue completion and copying.
These measurements do not isolate GPU time or measure window latency.

## Boundaries and next steps

The board is finite and edits upload the full 3 MiB field. Undo cost
grows with history. The play picker intersects the seat plane at height
0.19 and uses rectangular bounds. Low views can select behind the rotor.
The native smoke uses scripted state, and pointer tests use synthetic
coordinates. Manual pointer feel and other GPUs remain unverified.
The thin markings can shimmer in motion. Secondary shadows approximate
neighbouring cells and omit mesh casters. There is no path tracing,
general skeleton extraction, save file or recording of arbitrary input.
R plays the fixed demonstration. The native build targets macOS.

Keep this art direction, seed policy, seat vocabulary, routing, replay
and shader private to Moth. A second consumer could justify extracting
the CPU capsule field, dirty-region queries and conservative rectangle
fit into a small optional module. Prism already supplies the right
camera, layer, depth, presentation and capture boundaries. A next
experiment could compare partial uploads and a depth-aware picker at
the macro pose before generalising either.

## Pulse follow-up

The musical input boundary is a normalised Vec3 of low, mid and high
energy. pulse.rs converts a file to mono 24 kHz floating point PCM through
a pipe, then computes approximate band RMS in non-overlapping 400-sample
windows. Each band uses its track peak with a quiet floor and a separate
release. The viewer interpolates 60 Hz samples. The final partial window
is discarded. This is energy following, without beat tracking. The
viewer clock can lag under load. There is no realtime audio sync.

moth.slang offsets the truncated distance field outward by at most 0.89
units and limits growth near the board edge. The moving shell and its
desk shadow share this field. The static authored field still decides
which seats fit, so transient growth cannot create a control or swallow
a binding. rotor.rs reads the same envelopes. Future hosts can supply
their own energy stream without moving decoding into Prism.

Six release tests passed including a signal burst and release, loop
boundary, reactive pick, mesh change and return, and undo. Pulse smoke
presented 180 Metal frames. Reviewed four frames of the 1280 × 800 demo.
A synthetic one-second WAV of seeded noise produced 24 silent frames
through the file path. No personal audio was used. The standard still
with Pulse disabled differed from the previous capture by one code value
in two RGB components. The timings above predate Pulse.

One unrestricted smoke run ended with 35 seats. The cause was not
confirmed. Smoke now ignores interactive input and asserts the entire
ending layout against a fresh preset. Both smoke and pulse-smoke
then passed at 42 seats. Normal play remains interactive.

## First Flight pass (superseded by the scale study below)

The standalone prism-outlines package in outlines/ is shared by preset
drawing, brush editing and Flight. Moth still owns the butterfly and
Relay strokes. The six extra symbols are procedural curves, capsules and
contours, with no font dependency. No typeface importer is implemented.
To preserve the original 42 seats instead of 40 after rasterisation,
Flight keeps measured brush samples and extends only the missing outer
band before morphing. It restores the original buffer when landing.

Flight changes the actual field, recomputes layout and uploads a full
board per active frame. The CPU and GPU apply inverse planar transforms
for picking and raymarching and a forward transform for geometry and
depth. The floor is stationary. The pose and morph run on a fixed
12-second clock. Musical envelopes modulate scale, heading, edge growth,
light and orbits. Both clips use the synthetic envelopes. Motion can
produce temporary islands. Parts switch discretely as rectangles begin
or cease to fit, and the automatic fill changes at three-second marks.
A removed source falls back to the channel default. There is no mapping
of semantic roles between unrelated seats. H holds travel while letting
musical accents continue. Drag capture freezes the pose and shape.

Release verification on Apple M4 Metal covered two 288-frame films,
ten passing tests in the two packages, strict Clippy, shader regeneration
and a 288-frame native smoke run returning to 42 seats. Sample counts
at 0, 3, 6 and 9 s were 42/68/30/16 and 42/80/23/25. Tests exercise
all projected seat centres at 97 times in each sequence, nested contours,
three transition paths, symbol edits and return of settings and routes.
Manual gesture feel during travel remains unverified. The ordinary still
differs from the pre-Flight capture by one level in eight RGB components.
Earlier timing figures do not cover continuous morphing.

## Flight scale study

The camera now starts pulling out 0.81 seconds before growth and moves
in 0.66 seconds after contraction starts. The size factors are 1, 1.86,
0.59 and 1.68. Scale acts on the outline, leaving pitch constant.
Pulse adds up to 0.19 units of local dilation to the larger forms.
A radial bass scale could remove seats from a concavity, which the
bass regression caught. The shader adds a separate luminous margin.

Each fill has a fixed 48 × 40 grid of possible seats. Auto reserves the
authored controls and packs the rest against the two large destinations
once. The minimum sampled clearance across a rectangle controls the
size of its raised geometry, markings and pick bounds. The warm seam
marks a part emerging or receding. The effect is geometric shrinkage,
without particles or fluid simulation. Fill overrides are deliberate
replacements. Ordinary brush edits outside Flight still use local refits.
The moving picker still approximates height with the seat plane.

Checked two 288-frame exports on Apple M4 Metal at 1280 × 800, 24 fps.
The first trip had 42, 179, 4 and 54 occupied seats at three-second
intervals. The second had 42, 217, 3 and 99. Counts include partially
grown hardware. The full-frame sweep saw 156 and 217 reappearances,
respectively, with no grid coordinate reassigned to another ID. The
native run returned to 42 seats. All 12 tests and strict Clippy passed.
Four RGB components changed by one level in the ordinary still compared
with the preceding Flight build. These exports use the silent fixture.
No familiar track or live audio was used.

### Later single-track player

Explore extracting Orbit's one-track transport and analysis clock into
a small native host. Feed the current playback position and envelopes
to Flight. Test pause, seek and repeat against a familiar user-supplied
track. This remains a follow-up. Moth currently only analyses a file
offline or runs the fixture, with no audio playback.

## Orbit observation follow-up

Coordinated with the main Orbit session. Reused the existing running
player, Nightbloom Feed and Transport, and the Orbit event selector.
See orbit-host/README.md for the separate window and embedded entry
points. No new player, library scanner, playback routing or wire format.
The standalone player extraction described above remains future work.

A live Deck A interval produced 470 valid samples out of 480 and 19
pulse rises. An earlier moving interval replayed from journal time gave
454/480 and 19 rises. With both decks stopped, separate five-second
probes gave zero. The live phrase and proposed bass entry channels
were zero in the measured probe. Reviewed both silent Metal exports.
These samples count observer reads, not unique journal rows. No audio
alignment, track identity or mixer contribution was verified. The
viewer is tested separately from Orbit. Twelve Moth tests, two outline
tests and the two original Nightbloom transport tests passed.

## Independent motion study

Build the Unix example with
`cargo build --locked --release --no-default-features --example motion`.
Run `motion /private/path/author.sock` in a fresh owner-only directory.
The example handles one trusted local connection at a time. Only the
launcher owns the socket path and removes it after the process exits.
The worker never opens an audio device, window or graphics adapter.

The same CPU Author now drives Mounted locally or across a process
boundary. One MOT1 request carries an occurrence, epoch and source
microseconds, then the last committed time, rotor phase, filtered speed,
three accent bands, elapsed seconds and four music values. The reply
echoes the key and supplies just the new state. Fields use little endian
u64 and f32 after the four byte tag. One request is 72 bytes and a reply
is 52. There is only one outstanding transaction per connection.
Close the stream after any protocol error. The caller owns expiration,
placement and withdrawal. A replacement can resume motion without the
old process because all the filter state crosses with the request.
The caller must use the same instrument preset and version. Neither
an editable layout nor its interaction history is transferred.

The tests exchange 300 updates across six Unix streams with a reset,
check exact local equivalence and reject wrong keys and invalid poses.
Orbit's companion study uses a real replacement executable. This is
an experiment in distributing animation for an installed asset. It
does not transport geometry, deliver shaders, authenticate arbitrary
applications or specify a general Jackstay channel.

## Framing a mounted instrument

After an accepted update or upload, copy `Mounted::landmarks()` once
for all observers. The housing centre and two brass graduations give
a fixed frame. For a front view with Prism's left-handed projection,
right follows local +X, top follows +Z, and normal points out along +Y.
The rotor centre is the zoom target. The red bead is a moving check
on phase and tilt and may disappear behind other parts. Its centre
comes from the same calculation that places the sphere in the mesh.

The snapshot includes local motion. Upload that value into a separate
mount when placing the same instrument in another space. A mount owns
mutable GPU buffers. Prepare it once before the lenses and submit them
before changing it again. Reset and invalid updates clear the references.
A host must still check the occurrence and lease if the worker goes quiet.

The CPU test `dial_and_moving_bead_match_across_placements` compares
projected points at two scales and orientations and checks against the
red bead vertices. Run `cargo test --locked --release --lib --no-default-features`.
The [handover trial](../../docs/scene-handover.md) also requires visible
evidence across the transition.
