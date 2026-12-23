# Spatial overview in Prism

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

## Native adapter

Each Layer owns an independent worker. The host chooses target pooling
and model geometry through LayerOptions. It can replace motion using
the generation returned by requested_motion. A late result cannot
replace a newer generation. Worker notifications cover delivery,
disconnection and release of a busy target.

The five-camera comparison in [observers.rs](src/native/world/observers.rs)
uses one posed hierarchy. That fixture exercises shared geometry.
Two open native windows currently use independent workers and target pools.
