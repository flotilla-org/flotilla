# Writing a Prism layer

Pass an ordered slice of `&mut dyn Layer` to `Renderer::compose_layered`.
**Prism runs each pass across the stack.** All `world` draws finish before
the first `resolve`, even if a resolving layer comes first in the slice.
[`gpu::Stage`](crates/world/src/gpu.rs) selects pipeline state. Your choice
of [`Layer` callback](crates/world/src/render/layer.rs) schedules the draw.

## One snapshot, then one or more lenses

Keep the same stack attached across observers. `snapshot` runs once per
preparation for shared work. Here is the [order](crates/world/src/render/plan.rs)
for a fresh lens, skipping captures the scene doesn't need.

| Callback | Inputs and output |
| --- | --- |
| `aim`, then `compute` | The first layer accepting a reveal anchor can correct the GPU camera. Every layer can then prepare per-lens buffers. |
| `shadow` | Use `lens.frame` at group 0 and `Stage::Sun(gpu::SUN_BIAS)` for depth-only casters. Keep them independent of the viewer so lenses can share the sun map. |
| `facing` | Opt in with `casts_facing` for vehicle flanks. Use the supplied pair, lane and projection, forward depth and alpha `4 * (1 - fragment depth)`. |
| `planar` | Water reflection then refraction, single sample. Clip original positions with `capture.clip_plane()`. Mirror Y and the eye for reflection, write opaque alpha. For refraction write `level - world_y` in alpha. |
| `world` | Draw after stock solids into linear HDR and depth. Bind `lens.lit` for the [frame](crates/world/src/shaders/frame.slang), sun map and comparison sampler. Stock sky and glass follow. Return `fills_sky() == true` only if you fill every background sample. |
| `resolve` | Return true from `resolves()`. Read the single-sample lit image or the previous resolve's output. Write a **complete** replacement to the other target. Prism swaps the two after each layer. |
| [Develop](crates/world/src/world.slang) | Prism finishes the last image for presentation. Only the last active resolve can request `display_linear_output()` to bypass stock effects, grade and tone mapping. Crop, aperture and output encoding still apply. |

Use `lens.size` for scratch images. A budget can shrink the internal image.
For two shots in one submission use `lens.stage_uniform` with a `COPY_DST`
buffer in `compute` or `resolve`. Queue writes precede both shots. If every
layer supplies a `generation()`, a held view can skip compute through resolve.
Advance the token before composition whenever output changes.

## Choosing a draw

* **Stock material** — Return indexed `Solid` from `solid()`, or submit
  batches from `instances()` with a [13-float pose](crates/world/src/render/parts.rs)
  per instance and an instance range. Prism handles shadows and water captures.
* **Custom material** — `gpu::draw` accepts one optional vertex layout.
  `gpu::VERTICES` exposes only position and normal. For a full Prism `Vertex`
  add a third `Float32x4` at byte 32, stride 48. For repeated grass or trees,
  index a storage buffer by instance ID and draw an instance range.
* **Opaque or translucent** — Match `LAYER_FORMATS`. `Stage::World` tests and
  writes depth. `Stage::Glaze` tests depth and blends premultiplied RGB,
  preserving destination alpha and depth. Both helpers use forward
  `LessEqual`. For a reversed lens supply matching world pipelines with
  `GreaterEqual`. The sun map stays forward.
* **Post effects** — `Stage::Cover` replaces a single-sample HDR image.
  `CoverTo(format)` writes a data image. To draw sparks after a blur,
  write the blurred target first, then load it with `e.draw(label, target, None)`
  and draw premultiplied `Stage::Over`. It preserves alpha and has no depth
  test. Sample depth yourself for occlusion. A `Glaze` draw would already
  be in the blur input.

## Depth, motion and optics

In ordinary stock world shading **alpha carries motion or depth information**.
Trackside writes positive reciprocal clip W. Other stock solids normally
write zero, or negative reciprocal W for submerged or contour depth.
Preserve alpha through colour edits. A private object mask in alpha requires
control over every consumer, including develop.

For scene depth return true from `axial_depth()` and read `lens.samples.axial`
in `resolve`. This RG16Float image stores reciprocal axial distance, nearest
in red and mean across samples in green. Clear contributes zero. Fragments
without depth writes contribute nothing. For original multisample colour
or depth request `SampleInputs` via `sample_inputs()`. These cost attachment
stores, precede all resolves and are absent at one sample. Raw depth clears
to 1 forward or 0 reversed.

Stock develop projects course travel over 1/120 s where alpha and `Sun.speed`
are positive. For a custom scene with a moving camera and rider,
set speed to zero to avoid a second blur if you can also forgo stock
speed-driven material effects. Reproject with axial depth and the previous
camera, tracking the rider's transform separately. Keep history per view and reset on cuts.
For an explicit world clip range use `ClipRange::matrix(camera, aspect, roll, reversed)`
with the earlier shot's values. `Renderer::roll` is clockwise radians by
composition slot, starting at zero.

For bloom after motion, append [`HdrOptics::new(device, &settings)`](crates/world/src/hdr.rs)
as the last HDR resolve. Set exposure, bloom and vignette with
`HdrSettings::update`. Bloom starts at zero. `RendererOptions::host_halo = true`
only disables stock glow. Set it when supplying your own halo.
