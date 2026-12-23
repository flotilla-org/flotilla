# Passive instruments

Can an author supply a new arrangement of controls without shipping another renderer, driver or app? This is an opt-in experiment. The part library is deliberately small.

| Unit | Owns | Can change independently |
|---|---|---|
| Layout document | Local part IDs, positions in millimetres, tint, plate | Replace a layout or show several with different bindings |
| Panel vocabulary | Supported shapes, dimensions, pose functions, lens and marking geometry | Add another shape in Rust, preserving old documents |
| World | Mesh storage, contact footprints, material encoding, light and camera | Change GPU packing without updating a document |
| Host | Clock, observations, permissions, meaning of an input, camera policy | Bind the same strip to a group or a physical level |

The default crate reads and serializes a layout with Serde. It needs no GPU. Feature `render` adds the geometry builder. Feature `study` embeds [one layout](src/study.json) and a convenience binding for six levels and fifteen pads. Neither host needs the other's app, drivers, assets or domain vocabulary. Wheelhouse opts in with `wheelhouse-ffi/control-study` and `WH_CONTROL_STUDY=1` in 3D Scatter. Orbit uses its own trial adapter.

## What can be replaced now?

Parse with `Layout::parse` outside the draw loop. Share the immutable layout with `Arc`. `Binding::new` resolves each ID and part kind to a host port once. An unsupported binding rejects the candidate. Two occurrences can share a layout while using different port maps.

On the producer tick, `Binding::sample` reads independent optional position and light values. The resulting `Frame` retains its layout without borrowing the device. Missing and non-finite observations stay unknown until extraction. The renderer parks them at zero. A frame can serve more than one view via `Frame::append`. The origin is the centre of the top face and positive Z increases the strip value.

The study deliberately couples movement and light with `Reading::linked` for compatibility. It still samples and appends in one call. The host adapters currently collapse some missing input to zero upstream. No physical key press can be inferred from a lit key.

## Another appearance from the same observation

Call `let view = frame.projection(layout)?` once when attaching a view.
A view can hide, reorder, reposition and recolour controls. Preparation
matches each local ID and part kind against the source layout. Unknown
IDs and part changes require an explicit new host binding.

On subsequent ticks, `view.apply(&frame)` copies the selected observations
into a new frame without calling the input source. The old frame can stay
on screen. Missing position and missing light remain independent. Dropping
the view leaves the source untouched. A different source layout allocation
returns `None`, even after parsing identical JSON. Prepare a new projection
for that layout. Two devices can share a layout, so the host still chooses
which device and tick to display.

The [substitution test](src/binding/tests.rs) switches from a synthetic
port reader to replay keyed by name, crosses an unknown tick while
unmounted and compares the remounted geometry with a direct build.
Run it headless and with CPU mesh extraction separately.

```sh
cargo test --locked -p prism-panels change_appearance_and_source
cargo test --locked -p prism-panels --features render change_appearance_and_source
```

## Architectural review after replacement

The Overview test `replace_one_panel_while_an_observer_holds_the_old_layout` uses Prism Core's existing `Instances::replace`. The host name survives replacement. The old local handle expires. Another occurrence keeps its bindings. A held CPU frame reproduces the original geometry after replacement. Rejecting an incompatible binding leaves the old occurrence usable. A light-only update changes the appearance with identical vertex positions and indices.

The test covers CPU extraction. It does not exercise GPU resource retirement, file watching, remote replacement or input capture during replacement. Production picking must use the displayed generation. Keep the instance store and source clock with the host. Do not add a panel-specific instance registry.

## Retained material updates

A producer can publish one captured frame to several observers. For a
different feedback rule, call `map_lights` on that frame before projecting
into a view. The callback runs for each known light. It receives the source
ID, part and current value. The derived frame keeps all positions, including
unknown ones. The source remains available for another rule or a delayed view.
Keep time, state and device permissions in the host.

For a static or short-lived object, use `Frame::append`. For repeated observations use `Frame::retain` and keep its result with that mesh build. `Retained::refresh` checks all positions before changing any colour. A different layout can reuse the mesh if the divider, ordered IDs, part kinds and coordinates match. Tints may differ. If a check fails, keep displaying the old panel until its replacement is ready. A retained handle belongs to one mesh build. Appending another panel and moving the mesh are safe. Rewinding any geometry or replacing the material table invalidates every handle from that build. Direct edits to public vertex and index arrays remain the caller's responsibility, including same-size reorders.

After submitting the preceding frame, call `Renderer::update`. Report `SceneUpdate::Fixed(&ranges)` only when topology, placement, bounds, lights and pass inputs stay fixed. Supply every changed vertex range, or an empty slice for a material-only edit. The renderer checks the batch before writing, falls back to full preparation on incompatibility and uploads the changed span of material rows. Two separated changes can include intermediate rows. Use `SceneUpdate::Rebuild` for any structural change. Counts alone cannot detect a reordered index buffer.

Wheelhouse `WH_CONTROL_STUDY=1` keeps the linked pose and light reference. `WH_CONTROL_STUDY=lights` keeps keys raised and conveys workspace status through illumination. The strips still move. A status change that changes beacon bounds or key position may require full preparation. Orbit still uses direct extraction. Neither host watches files.

`study::Prepared::parse` accepts a host-supplied document without the rendering feature. `Prepared::bind` supports renamed controls via an explicit mapping. Removed ports are allowed. Reject unknown names, duplicates and incompatible types before replacing the previous binding. The host is responsible for revision identity and timing.

The ignored Metal test `panel_lamp_upload` checks one key, one alternate camera, an unchanged held output and a repeated update. The initial dynamic mesh upload was 227,448 bytes. The lamp edit queued one 192-byte material row and zero dynamic geometry bytes. The 512×256 sRGB image matched a full direct rebuild exactly on the trial Mac. A malformed second range costs the same dynamic mesh traffic as one rebuild. The test also submits a single key followed by the full deck on one renderer, drops the renderer and compares both images with sequential references. There is no CPU readback or poll between submissions. This checks resource lifetime without assuming concurrent GPU execution. It does not measure app throughput or exercise a runtime loader.

## Changing one component at a time

Wheelhouse's offscreen Metal test now queues six outputs without reading
back between changes. It starts with a strip and a key, recolours both,
inverts the key light, moves the strip, switches camera and advances the
input under the new rule. After dropping the retained meshes it compares
each output with a fresh direct draw. All six matched exactly on the M4.
The tint edit uploaded 384 material bytes, the feedback edit 192. Neither
uploaded geometry. Both edits and an idle refresh allocated zero times on
the measured thread once the projections were prepared. Moving the strip
required rebuilding the panel. The separate full Scatter test recorded
zero allocations idle and 15 when a status changed.

This checks submitted image lifetime. It does not guarantee concurrent GPU
execution or independent residency of two versions of a mesh.

## Next boundary

Move the remaining patch-versus-rebuild decision from Overview to the retained scene. Exercise a topology swap while a previous GPU submission is still in flight and verify picking with a delayed observer. Keep the simple path for transient scenes.

## Document limits

Version 1 accepts one 360×216 plate, an optional divider and 1–64 strips or keys. Documents are bounded to 16 KiB. Unknown fields, unsupported parts, invalid positions and duplicate IDs fail before drawing. The parser doesn't check part collisions. A local editor can round-trip a document. The study loads a built-in instance once. It has no remote loader or persistent editing UI.

## A delivery boundary to test next

1. Give an occurrence a stable ID independent of the revision of its layout. Address parts within that occurrence. Identify content by revision, with optional references to shared geometry, materials and fonts. Cache shared dependencies once. A document must declare the vocabulary it needs.
2. Separate observed facts, a proposed device description, a behaviour definition and a host binding. An agent can propose new documents from observations with source, confidence and examples. Preserve uncertainty. Replaying examples should identify contradictions before adoption. A proposal carries no authority to read a device or send actions.
3. Resolve a candidate outside the frame loop. Validate IDs, units, bounds, byte and geometry budgets and capabilities. Bind by name once. Stage resources and switch at a frame boundary. Retain the last good revision on failure and release old resources after the last observer. Preserve state only across explicitly compatible ports. Record the revision and adoption tick for replay.
4. Prove a local file swap first. Try replacing a layout while two instances share its parts, removing a control during a gesture, reordering IDs, delaying a resource, and rejecting an unsupported behaviour. Check old frames, picking, state and memory. Then consider transport and execution placement. A script, WASM module or service can implement a behaviour later. Geometry does not require executable code.

## Limits to keep visible

The original equipment adapter still packs fixed slots. Generic receivers currently share its GPU binding and use a variable tail. Mesh handles are ephemeral. The tail belongs to the originating mesh, so a caller merging independently built meshes must relocate references first. The current hosts append into the destination directly. Contact falloff is approximate and the shader visits every footprint per plate fragment. Measure close views with several plates before scaling that up. The full mixer material set and legacy contact packing remain separate.

Run separate Cargo invocations to avoid feature unification.

```sh
cargo tree --locked -p prism-panels -e normal
cargo test --locked -p prism-panels
cargo test --locked -p prism-panels --features study
cargo test --locked -p prism-world --features performance --lib dense_reference_matches_resident_table_after_edits -- --ignored
cargo test --locked -p prism-overview --features control-study,world-pages --lib replace_one_panel
cargo test --locked -p prism-overview --features control-study,world-pages --lib panel_lamp_upload -- --ignored --nocapture
WH_CONTROL_STUDY=lights cargo test --locked -p prism-overview --features control-study,world-pages --lib control_study_refresh_matches_a_fresh_scatter -- --ignored --nocapture
```

## One extraction, multiple observers

An owner can keep `Instances<Binding<K>>` and project its readings into a spare `Instances<Frame>` with `project_from`. Publish that buffer only when complete. Lend it to every observer of the tick. Keep the displayed buffer alive until its observers finish. A pick resolves to an ID in the displayed buffer. Check that ID against the current owner before dispatch. Looking up a name again can quietly redirect an old press to a new device.

The replacement test above covers this handoff with two slots. Projecting a prepared substitution into the warmed buffer and then projecting a steady update each allocated zero times. Parsing, binding, different cardinality and growing names can allocate. The Metal fixture submits two revisions through two lenses each. Four images matched separate sequential renders. Total dynamic geometry was 55,104 bytes and material writes were 576 bytes. The second lens added zero to both counters. Each revision still rebuilt the combined mesh. Per-occurrence GPU residency and live input transfer are separate work.

## Following a control

Resolve `frame.anchor("level")` once against the displayed layout.
`anchor.cap_mm(&frame)` returns the centre of the nominal cap top in
panel-local millimetres, excluding ridges and markings. For the horizontal
mesh produced by `append`, multiply by width / 360 and add the panel centre.
For a mounted panel, apply its occurrence transform too.

The host supplies the occurrence and tick. Two panels sharing one layout
may have different observations, so keep the anchor paired with its source.
A stale layout or missing position gives no point. A parked mesh or lamp
does not imply a control movement. Rebind to a projected frame to follow
a control in a different position. Reset motion history across source
gaps, replacements and seeks before deriving an impulse.

## Independent feedback on mounted instances

Build a `MountedPanel::new(frame, center, width)` for fixed placement.
Use its `source().clone()` as the World assembly source. Once mounted,
call `mesh.set_mounted_materials(id, Some(panel.materials()))` on the
destination mesh. Apply this binding to each new world snapshot. Cloning
the panel initially shares both geometry and material rows. Calling
`panel.refresh(&next)` changes the local colours with copy-on-write. Bind
the new table before preparing the next frame. A still-held frame keeps
its own colours. Refresh returns false for a changed pose or footprint.
Build a fresh panel then. Passing None to the binding restores the original
mesh colours. Clear contact surfaces when recycling an entire output.

An occurrence can be reordered without changing its binding. A replacement
gets a new ID. The renderer also checks the source generation and row count
before packing, so it cannot reuse an old palette for an equal-length
replacement. The source material table includes local contact rows. Avoid
treating a material edit as a change to contact shape.

## Moving controls without replacing geometry

Use `MountedPanel::articulated` in place of `MountedPanel::new`. Copy
`panel.poses()` into the assembly palette and bind `panel.materials()`
after every accepted refresh. Keep both in the same world snapshot.
Fader caps slide, pad crowns travel vertically, and the lower pad skirt
stays attached to the deck. Contact rectangles and heights use the same
local position as the moving part. A changed layout still needs a rebuild.

The renderer retains each mounted occurrence's last joint palette and
deformed vertices. Submit the prepared frame before preparing another.
`Renderer::assembly_pose_bytes()` counts the palette writes separately
from static assembly geometry and contact rows. The static counter excludes
initial moving-part storage. Neither counter measures GPU execution time.

## Pick a displayed control

Retain the frame and camera that produced the displayed view. Transform
the eye and ray into panel-local millimetres and call
`displayed.pick_cap_mm(generation, eye, direction)`. Use the same affine
ray parameter for each placement. Choose the nearest hit by `t()` after
checking the host scene for occlusion. The rectangles match the nominal
top contacts, excluding legends, bevels and sides. A parked unknown cap
can block a known control. Equal-depth overlaps have no winner.

Supply a distinct host key for each occurrence and renew it when replacing
its input binding or reusing a slot. Resolve a retained hit against the
current key and current frame to follow the local name and cap centre
through motion. A stale key, new layout allocation or missing observation
yields None. Drop the selection on removal, disconnection or loss of
authority. A hit alone grants no input rights.

Run `cargo run --release --locked -p prism-panels --example pick_cost`
for the CPU cost of sampling the 21-control study, picking a prior frame
and resolving the result against two occurrence keys. It excludes layout
preparation, rendering, world occlusion and any host event handling.
