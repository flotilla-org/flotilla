# Spatial overview in Prism

Design target for the next native trial. The current [native bridge](src/native.rs) receives normalised tile rectangles and returns a Metal texture. [Scatter](../../native/src/uishell/uishell_presentation.c) bypasses it. [Globe and Wall](../../native/src/uishell/uishell_spatial.c) project atlas patches in the shell. Keep those paths available for comparison while proving a shared scene.

## First test

Open Overview, choose Scatter and pick flotilla. While moving the camera, keep the project, its subgroups and their members visible as the same objects. A count can remain alongside detail. Back should recover the previous view, including its axes, framing and selection. No frame should reveal an unrelated grid behind the chart.

Repeat in perspective. Map the third axis to a named measure, retain size as an independent encoding and show the axis units. With no third measure the points lie on a plane. Keep missing values distinct from zero. Orbit the points, then focus one from an oblique angle. Pick the nearest visible subject at the displayed pose. Check occlusion and overlapping points using the same subject in two placements.

## What crosses the boundary

```mermaid
flowchart LR
  B[Binnacle membership and facts] --> P[Placement tree]
  D[Presentation document] --> P
  P --> L[Local transforms and bounds]
  P --> V[Geometry and appearance]
  L --> W[Prism world]
  V --> W
  W --> C[Observer camera and detail]
  C --> F[Displayed frame and pick data]
  F --> H[Wheelhouse selection and actions]
```

- Wheelhouse resolves the document and Binnacle paths. Publish stable subject identity separately from placement identity, parent, order, facts and validity. Reuse the tree before [flat placement](../../crates/wheelhouse-core/src/overview/document.rs). Keep semantic grouping independent of spatial proximity. A view may cluster nearby objects without changing membership or counts.
- A layout assigns child frames in parent coordinates. A chart uses axis scales. A landscape can sample a surface position and tangent frame. A child supplies local bounds, geometry, anchors and possible detail levels. A parent can fit those bounds without knowing the child's type. Resolve intrinsic bounds upwards and world transforms downwards. Keep projected label size out of layout feedback.
- A representation may contribute meshes, instances, live surfaces, labels, particles or a simulation. The same placement can bind different representations. A flat live preview remains useful on a screen in the world. Keep geometry available to depth, shadows and picking until rendering.
- Use Prism's existing instance handles for local lifetime and anchors for attachments. Keep durable paths across rebuilds. Share updates and simulation across cameras. Recompute placements on membership or layout changes, update only affected bindings on activity changes. Camera motion alone requires no Binnacle query. Measure idle allocations, changed bytes and frame intervals.
- The host owns navigation intent, inspectors and activation. The renderer should return a displayed frame identifier and a mapping from visible primitives to placements. Resolve picks against that frame, discard stale targets and retain an explicit way to select a parent. Camera focus and a local layout override are separate actions.
- Prefer readable nested detail. Use projected space, occlusion and measured cost per observer. Thin text before losing group boundaries or activity. Add hysteresis. A distant cluster can show counts and motion together. Keep terrain detail demand in world units separate from text legibility in pixels.

## Check independence by swapping one thing at a time

| Change | Must survive |
| --- | --- |
| Orthographic Scatter to perspective, then bind Z | Stable X/Y, facts, IDs, selection and nested contents |
| Scatter to island anchors with the same child geometry | Focus path, live updates and activation |
| Swap one group's geometry for a vessel with crew | Same parent layout code, shared depth, lighting, motion and picking |
| Attach a second camera during an activity burst | One simulation, independent framing and readable detail |
| Replace Wheelhouse facts with an Orbit crate fixture | No Wheelhouse field names in the shared renderer |

Use the island and vehicle studies as candidate sources of assets and surface queries. Check their dependencies before promising reuse. Start with one terrain patch and one moving object. A new parent and child combination should require only a document change once both components exist.

Capture the signed native client at matched dimensions and backing scale. Include motion through the transition, live changes, a removed target, narrow windows and reduced motion. Compare IDs, pick results, CPU/GPU cost and actual presented intervals against the existing trial. Retain the current flat path until its interactions and legibility are covered.

## Native implementation checkpoint

The two trial profiles live in [world-profiles.json](world-profiles.json). The launcher adds them to each document's catalogue and keeps existing definitions. From the Wheelhouse directory run

```sh
WHEELHOUSE_FLEET_BUILD=1 WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh wheelhouse release
python3 tools/prism-overview/demo.py "$(mktemp -d)" --interactive --add tools/prism-overview/expedition.json
```

The [Expedition profile](expedition.json) groups by project, convoy and kind. The launcher keeps this trial separate from saved personal presentations. Drag to orbit and scroll to zoom. Click a platform or its label to enter one level. Clicking a deep marker also enters its immediate containing branch one level at a time. Once inside a terminal group, hover over an item to read its status. Escape or the bottom control goes up one level. Switch **Layout** to **Islands** while focused to compare placements.

Open **Adjust** to inspect the next group you pick. Change the child layout for that branch with Grid or Strip. Use default restores the inherited arrangement. Both placements use the same parent links, stable IDs and resolved layouts. Each child platform fits into its parent’s local space. A single-level presentation places items directly on the project platform.

| Data | Visible result |
| --- | --- |
| X, Y and Z resolved group measures | Scatter uses PR total, spend and item count by default. The stem locates the measurement. A short elbow connects an offset platform when neighbours overlap. |
| X and Y | Islands maps the same two measures onto the water plane and reserves space around each foundation. |
| Group, cluster, item | Main platform, smaller platform, individual marker. Closed clusters have stacked tiers. |
| Working, waiting, failed, idle | Mint, amber, red and muted marker finishes. |

[Scene adapter](../../native/src/uishell/uishell_world.c) sends owned numeric values into the existing [Metal worker](src/native.rs). [Placement](src/native/world.rs) changes the transforms and environment. [Contents](src/native/cast.rs) produces the same meshes and hit volumes in both views. [Camera and picking](src/native/view.rs) use the same snapshot as the published texture. The worker reuses prepared geometry for a camera change. Changes to geometry or activity currently rebuild the mesh, including terrain. The shell retains labels and interaction.

This is a partial scene integration. Both worlds retain intermediate ancestors. Nested Wall uses curved, inclined rows. Nested Globe uses the accessible upper cap of a sphere so the parent deck remains clear. Neither reproduces the full top-level lens. Nested Scatter and Bubbles still use grid placement. Repeated subdivisions eventually reach the minimum component size and can overlap. Other lenses retain their previous implementation. The current worker accepts at most 512 entries and a 2048-pixel long edge. Dense layouts can run out of space. Missing measurements currently land at the axis floor. The sea is opaque. There is no water simulation. Tilted item labels check a sight line against oriented boxes and cap proxies. Group labels may still overlap their own descendants. Picks use these same volumes and can differ from individual triangles. Test with the synthetic source before relying on a provider.

Run `python3 tools/prism-overview/verify-world.py "$(mktemp -d)"` from Wheelhouse after building. The script uses the signed app with the 111-subject fixture, checks drag, zoom, picks and a timed status stream, and compares settled scene crops for direct entry versus changing placement while focused. Run `--audit` with the same directory to recheck the evidence without relaunching. Pixel equality assumes the same machine, scale and window size.

For the deeper Expedition profile, run `python3 tools/prism-overview/demo.py "$(mktemp -d)" --interactive --add tools/prism-overview/expedition.json`. Follow **flotilla → inbox-4716 → agent → pill bar**. Use Up before entering a workspace to return one level. Displaced labels retain their own item IDs. When no label fits, the marker remains pickable where visible.

Run `python3 tools/prism-overview/verify-tree.py "$(mktemp -d)"` to exercise the same branch in the signed app. This checks the fixture IDs on descent and return, a local layout edit, and a marker versus label pick at two camera poses. It assumes the default window size and fixture. The replay uses a synthetic workspace.

### Orrery

Run `python3 tools/prism-overview/demo.py "$(mktemp -d)" --interactive --add tools/prism-overview/orrery.json` for a curved convoy wall, spherical kind groups and gridded members. Try **flotilla → inbox-4716 → agent**, then change the top placement to Islands. The position and rotation of each child are relative to the parent. Mesh vertices, normals, hit tests, label anchors and focus share that frame. The wall and cap work at any supported level in either world. The shell supplies Wall as a shared member profile in the trial catalogue.

The replay in `verify-tree.py` checks the curved layout against Expedition's group IDs. Orbit the camera to investigate crowding. This is a synthetic source and does not establish provider freshness, readability at extreme density or frame pacing.
