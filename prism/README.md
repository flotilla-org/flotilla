# Prism

Prism provides reusable scene data and a renderer for Metal and Vulkan. This intake
has no dependency on Wheelhouse or Orbit. The caller owns its data, camera,
input and presentation targets.

* `prism-core` owns handles, transforms and signals. It builds for wasm
  without wgpu. [Geometry](crates/core/src/geometry.rs) includes triangle
  streams, typed vertices and stock material tags. Use the default Cargo
  dependency or `//prism:prism-core--cpu` for a standalone CPU tool.
  Enable `resident` for GPU buffers. Inside a Buck renderer graph use
  `//prism:prism-core` throughout so World and its producers share types.
  Cargo unifies features automatically. World accepts the CPU result via
  `Mesh::from(geometry)` without copying vertex or index data.
* [`prism-dynamics`](crates/dynamics/README.md) is an optional CPU physics
  adapter. The simulation owner steps it independently of rendering.
  Core, World and the panels do not depend on it.
* `prism-world` enables residency. It provides meshes, lights and rendering.
  The default feature set is empty. Orbit enables `performance` to add
  equipment, racing, boats, bells, soundstage and clay. Keep feature checks
  in separate Cargo invocations so one client's requirements cannot silently
  supply another's.
* [`prism-panels`](crates/panels/README.md) models controls and observations
  independently of device access. Enable `render` for World geometry or
  `study` for the example layout. The host validates a picked occurrence
  against the current frame before routing any action.
* [`prism-capture`](crates/capture/src/lib.rs) reads back offline RGBA
  frames and pipes stills or films to FFmpeg. Readback blocks until the
  device finishes, so keep it off the live presentation path.
* [`prism-loom`](crates/loom/README.md) follows a shuttle through a
  working jacquard loom. The film example combines multiple exposures
  for motion blur.
* [`prism-fathom`](crates/fathom/README.md) renders an ocean dive with
  a simulated school and multiple lenses. See the [pod study](docs/pod.md)
  for a moving camera and a seek through a mesh detail change.
* [Vesper](tools/vesper/README.md) follows a flower through pollen release
  and flight. Its viewer and film exporter share the same camera and
  support three [focus treatments](docs/vesper.md).
* [Small Hours](tools/small-hours/README.md) animates five nested worlds
  in a single layer. The [film viewer](tools/shot-viewer/README.md)
  and offline exporter use the same scene and camera. Window dependencies
  stay in the standalone tool workspace.
* [Lampway](tools/lampway/README.md) is a playable descent in a separate
  Cargo workspace. Replay the same steering inputs in a window or render
  them offline from three cameras. Only the window build needs SDL3.
* [Bellwake](tools/bellwake/README.md) is a playable paper boat journey.
  Replay a steering tape in a window or render it offline. SDL2 is only
  required for the live build.

See [Adding to a running world](docs/live-contributions.md) for the proposed
composition roadmap, from a local rehearsal to audience contributions.
The next [scene handover trial](docs/scene-handover.md) follows one moving
object between worlds while another observer stays behind.

## Verify from the repository root

```sh
buck2 build //prism:
buck2/lint.py clippy //prism:
buck2 test //prism:
SLANGC=/path/to/slangc bash prism/crates/world/compile.sh
git diff --exit-code -- prism/crates/world/src
```

The initial source matches the Prism crates used for Orbit’s signed
Lakeside replay, including the optional terrain and water specializations.
The renderer accepts indexed meshes and retained assemblies. Callers own
their lifetime and the input clock. Build the optional scene families
explicitly. The default feature set excludes them.

The generated WGSL travels with the Slang sources. Run hardware-dependent
checks separately on a machine with a graphics adapter, including the
optional display and equipment bindings together.

```sh
buck2 run //prism:prism-world-unittest -- render:: meter::gpu_meter --ignored --test-threads=1
```

They need no window or display server, and fail when there is no adapter. On
Linux they use Vulkan. A machine without a graphics card can use Mesa's
software driver, lavapipe (Debian and Ubuntu package `mesa-vulkan-drivers`).
To choose lavapipe on a machine that also has a card, set `VK_DRIVER_FILES`
to its `lvp_icd` file under `/usr/share/vulkan/icd.d`. Add `--release` there.
Most checks then take under 30 seconds each. The two `render::race_test::`
checks took 14 and 20 minutes on two threads each.

To see what the renderer draws, and compare it with a reference set, run the
[visual fixtures](crates/world/examples/visual/README.md).

```sh
buck2 run -c flotilla.release=true //prism:prism-world--performance-example-visual -- /tmp/prism-visual
```

## Host ownership

For custom draws and post effects, see [Writing a Prism layer](LAYERS.md)
for pass order, depth, motion, instancing and optics.

Use `Renderer::new` for stock rendering. Use `Renderer::with_options`
for explicit depth, geometry selection, diagnostic scope, optics and
index retention. A display producer can pass the same options to
`Renderer::with_display_options`. Set a validated refresh target with
`set_budget` when the host has a queue. Neither crate reads application
environment switches. Renderers on one device can use distinct policies.
The optional optics comparison reads external clay.rgba and lattice.rgba
from PRISM_REFERENCE_DIR. Each file contains nine frames of 576 × 1024
RGBA8 in order, sampled at beats 7.5 through 9.5 in quarter-beat steps.

The out-of-tree Orbit application consumes the core camera, detail,
signal, spatial, scheduling and object APIs. Keep the CPU-only parts
available to consumers without a rendering device.

Equipment geometry may be consumed by renderers on different devices.
The default retains an upload per resident model in each renderer.
Set RendererOptions.single_device_models only when every clone of a
model stays on one device. This lets multiple passes reuse the same
model buffer, including a separate Studio pass using Geometry::buffer.
A second device must leave the option off or use fresh model data.
Device IDs can repeat across independent wgpu instances.

### Live displays

With `surface-map`, create the renderer using `Renderer::with_display`
or `Renderer::with_display_options`. The host supplies a filterable 2D
colour texture view on the renderer's device. After writing new pixels
to the same resource, call `display_changed()` once before drawing the
next view. For a resized or replaced texture call
`replace_display(device, view)` between frames instead. This refreshes
sampling bindings and invalidates previously resolved images for all
observers. It preserves geometry, pipelines and shadow depth.

A host withdrawing a source must supply cleared pixels or a replacement
view. It still owns authorisation, producer completion and texture reuse.

### First-use compilation

`Renderer::new` and `Renderer::with_options` build their standard passes
up front with default options. Keep this policy for a live performance that can switch scenes
abruptly. For predominantly dry scenes, set
`RendererOptions.defer_effects` before calling `Renderer::with_options`
or `Renderer::with_display_options`. Both create lighting layouts and
groups immediately, including for passes whose pipeline hasn't been used.
Replacing a surface or updating a light before
first use therefore takes the normal binding path.

The same pass recipe builds both variants. Only selected single-group
passes defer compilation, and paired depth variants remain eager.
A deferred pass keeps its device, shader handles, layout and recipe
for the renderer's lifetime. The first pipeline access compiles it
synchronously and subsequent accesses reuse it. Plan for this cost when
choosing the policy. This doesn't change shader fidelity, resolution,
or the passes a scene may use.

Run the first-use and race image comparisons with

```sh
buck2 run //prism:prism-world-unittest -- render::pipeline:: render::race_test:: --ignored --test-threads=1
```

### Preparing a later scene

A host that knows the next scene can take individual jobs from a
deferred renderer. For example, an upcoming glass object above water
can request the following work.

```rust
use prism_world::Effect;

let upcoming = [Effect::Water, Effect::Glass, Effect::ReflectedGlass];
let jobs: Vec<_> = upcoming.into_iter()
    .flat_map(|effect| renderer.pending_pipelines(effect))
    .collect();
```

Schedule each job's `prepare()` on the host's existing worker, outside
render and audio callbacks. Each is one pipeline. This lets the host
budget work and discard a speculative branch by dropping its remaining
jobs. Queued jobs hold weak references. A job whose owner disappeared
returns false. A running job can finish after retirement. Duplicate
requests share compilation with each other and with drawing. A draw
that arrives before completion can still wait. Readiness covers the
pipeline only, excluding textures, uploads and GPU execution.

The race test records which groups were first used during a
visit, then requests those groups on a fresh renderer before replaying
the same camera schedule. The host controls ordering and prediction.
The separate Wheelhouse trial limits speculative scheduling to its replay.

In a local debug Metal run at 1280×720, both camera schedules observed
facing surfaces, glass, water and reflected glass. Seven pipelines were
prepared, leaving guide and study untouched. First-frame wall time
included encoding, submission and waiting for GPU completion.

| Schedule | First use during draw | Worker before draw | First draw after preparation |
| --- | ---: | ---: | ---: |
| Single camera | 133.373 ms | 111.045 ms | 21.691 ms |
| Interleaved cameras | 146.832 ms | 110.978 ms | 33.074 ms |

The host joined the worker before the cut. These isolated timings
show where the work ran. They do not measure concurrent playback,
production latency or display intervals. Program and master captures
on ticks 0, 12, 41 and 69 matched the eager reference byte for byte
in both modes. Add `--nocapture` to the race command above to see
the first-frame and worker times.

## Mixed camera sizes

Use `gpu::LensScratch<T>` for transient images that a pass fully overwrites.
Key each access by `lens.first` and the exact extent. A single view that
resizes keeps one allocation. A second size in the same frame gets another
slot. Once the pass observes a full primary-only frame, the next first
access releases its spare. Use distinct storage for history or any result
consumed by a later lens.

When a host knows only one size will remain, it can release the rest
immediately after submission, before preparing the next frame. Pass the
surviving internal size to `Renderer::retain_observer` and to
`retain_extent` on each effect owner, including skipped passes. This also
works when the survivor drew last. Lampway bundles both steps in
`Scene::retain_observer`. The host still owns output and readback buffers.
Drop the owners if all views close. Run the ignored Lampway test
`retire_mixed_lenses_before_another_draw` to check the surviving size.

## Optional motion

A perspective layer can supply a velocity field, consume it as HDR blur,
or do both. Ordinary renderers allocate neither. For a resolving layer that
requests axial depth, create `motion::MotionField` and `motion::MotionBlur`
once. In its resolve method use the camera pose at shutter open.

```rust,ignore
let moves = self.field.encode(lens, encoder, previous, overrides);
self.blur.apply(lens, encoder, source, moves, target);
```

* `previous` is an optional world-to-clip matrix for this camera. Use the
  same shutter on held redraws. Pass None after a cut, seek or lost history
  to zero the field for this lens. The host owns the timeline.
* `overrides` can be absent. Independent authors can supply a single
  depth-tested RGBA16Float image at lens resolution. XY is displacement
  in pixels since the shutter opened, positive down and right. Z is
  reciprocal axial distance, zero for no contribution. W controls edge
  isolation in the blur. A stationary object can override a moving camera.
  Draw the nearest subject at each pixel. Match visible depth within one
  half-float step. Surfaces closer than this tolerance need a separate
  visibility mask. Transparent depth-free surfaces need authored handling.
* For opaque rigid bodies create a reusable `motion::SubjectPass`. Collect
  `RigidSubject` entries from each contributor with the current world-space
  Vertex buffer slice, local u32 triangle indices, transform back to shutter
  open and isolation. Use `self.subjects.encode(lens, encoder, previous, &bodies)`
  as the overrides above. A cut or empty list skips the pass. Share the same
  poses between views. The pass uses pixel centres and two-sided triangles.
  It adds one RGBA16Float and one Depth32Float attachment per active extent
  (23.7 MiB at 1080p), plus one pose upload per nonempty view. The scratch
  images can retain two extents for mixed-size views. Use a custom writer for coverage,
  displaced vertices or skinning. See `independent_meshes_cross_behind_a_post`.
* When one shader knows the visible subject at each pixel, use
  [reprojection](crates/world/src/motion.rs) and
  [prismMotion](crates/world/src/shaders/motion.slang) there to emit the
  field directly. Pass the result straight to the filter. Each full-size
  RGBA16Float buffer costs eight bytes per internal pixel before alignment.
* Consume the field before encoding another lens into the same storage.
  The filter keeps HDR alpha and uses two smaller tile images. Avoid also
  applying the stock course shutter. Draw pre-streaked particles afterwards.

Run the Metal or Vulkan overlap and camera test with
`buck2 run //prism:prism-world-unittest -- motion_test --ignored`.
It reads field values. Check final filtered pixels in the consuming scene.

## Local point lights

Use `LocalLight::point(position, radius, intensity)?` alongside
`StripLight::new(...)?` and the existing sun. Pass world metres and linear
RGB intensity. The inverse-square falloff is bounded by the source radius
and fades out between 8 and 12 m. Lights are unshadowed. They share the
strip material response, including diffuse colour and a blurred highlight.
Specialized passes such as water, spray and fibre have no point response.

Use `mesh.add_light(lamp)` during extraction or `mesh.set_lights(&[strip, lamp])`
to replace the entire local list on retained geometry. Remove the lamp with
`mesh.set_lights(&[strip])`. Submit changed lights with `SceneUpdate::Rebuild`.
The performance world also accepts persistent named lights in `world.emitters`.
No extra binding or default lamp is required.

The GPU test compares direct green sunlight, a blue strip and a moving red
point on a single opaque rectangle. Set `PRISM_OPTICS_DIR` to an existing
directory to save five 512 × 256 RGBA8 sRGB frames.

```sh
buck2 run //prism:prism-world-unittest -- point_strip_and_sun named_strip_lights --ignored --nocapture --test-threads=1
```

See [Pictures in a custom material](LAYERS.md#pictures-in-a-custom-material) for texture arrays and cut-out coverage.

## Sloping shadow receivers

Set `RendererOptions::receiver_plane_shadows` when building a renderer for
thin surfaces with reliable world normals. Each tap of the sun filter
compares against the estimated receiver depth at that texel. This reduces
false stripes on oblique fabric and walls, especially at smaller map sizes.
The estimate assumes an orthographic light and may be inaccurate at a crease
or on strongly perturbed normals. The default retains fixed comparisons.
Custom layers calling `filteredVisibility` still use their own filter.
The option uses the fourth lane of the direct light uniform. No new map,
bind group, draw or extra depth sample is required.

The ordinary World test target includes the two GPU lighting tests even
without the performance scene features. On a graphics host run

```sh
buck2 run //prism:prism-world-unittest -- receiver_plane_rejects point_strip_and_sun --ignored --nocapture --test-threads=1
```
