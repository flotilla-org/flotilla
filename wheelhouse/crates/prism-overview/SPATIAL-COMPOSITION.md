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

- Wheelhouse resolves the document and Binnacle paths. Publish stable subject identity separately from placement identity, parent, order, facts and validity. Reuse the tree before [flat placement](../wheelhouse-core/src/overview/document.rs). Keep semantic grouping independent of spatial proximity. A view may cluster nearby objects without changing membership or counts.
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

The five-camera comparison in [observers.rs](src/world/observers.rs)
uses one posed hierarchy. That fixture exercises shared geometry.
Two open native windows currently use independent workers and target pools.

## Globe in the Mac client

The layout still owns a two-dimensional rectangle per group. Globe
maps that rectangle, including the nested layout, onto a unit sphere.
[Page](src/surface/space.rs) supplies the mapping and the local frame
for rigid attachments. [Chart](src/surface/chart.rs) subdivides it,
culls back-facing and off-screen triangles and retains the result per observer.
The native adapter uses those same triangles for atlas placement, pointer
hits, keyboard navigation and preview demand. Updating terminal pixels
alone leaves the mesh revision unchanged. Closing the overview, changing
lens or closing the window releases the retained resources.

This still leaves gaps between groups. A sparse top level can look like
a few curved rectangles on a large sphere. The next layout experiment
should vary the area allocated per group and compare both a sparse and
a dense hierarchy. Preserve group identity and test selection across the
rim before deciding on a packing rule.

## Integration audit

Compared with main at d6521cf6. The revisions below identify local
rehearsals for maintainers who have the experimental branches. No build
depends on those branches.

| Capability | What the host uses | Remaining proof |
| --- | --- | --- |
| Grouping and profiles | Wheelhouse resolves Binnacle paths before projection. Profile controls without Prism are a separate change in [#5606](https://github.com/flotilla-org/flotilla/pull/5606). | Keep exercising both builds with the same saved profile. |
| Wrapped pages | This change extracts the retained surface, preview filtering, focus and hit testing from be393adc, 7fdb6962 and 747f088f. Wheelhouse draws the atlas mesh and globe in its native geometry pass. | Compare normal preview scheduling under load separately from the unbudgeted image check. |
| Shared world depth | The native pass cannot resolve hits through arbitrary foreground Prism objects. The world page trial spans f7f360a1 through 2ddcac84. | Port atlas ownership and frame identity together. Repeat verify-page-pick.py and verify-live-pages.py with foreground occlusion, resize, late frames and source replacement. |
| Shared scene preparation | The five-observer fixture above is separate from window integration. See 36d42666, 99cc3e97 and acded456 for the opt-in native worker trial. | Show one preparation per compatible revision, isolation across incompatible devices, independent navigation and safe window teardown. |
| Passive instruments and retained scenery | The panel and backdrop bindings from aeea772f, eb2c0eb0 and 6311dd2e remain experimental. | Check that a light change leaves geometry alone and that hierarchy edits preserve unrelated scenery across windows. |

The combined rehearsal 747f088f also contains unrelated scheduling and
terminal work. Recover each experiment against the current crate layout
and preserve the existing late-frame fallback when changing rendering.
