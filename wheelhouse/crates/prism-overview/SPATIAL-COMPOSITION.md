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
Native windows keep independent workers and target pools. With `WH_WORLD_SCENE=1`, compatible Scatter and Islands observers share CPU poses. Each window still uploads its own images.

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

Compared with main at 36629ea2. The revisions below identify local
rehearsals for maintainers who have the experimental branches. No build
depends on those branches.

| Capability | What the host uses | Remaining proof |
| --- | --- | --- |
| Grouping and profiles | Wheelhouse resolves Binnacle paths before projection. Profile controls without Prism are a separate change in [#5606](https://github.com/flotilla-org/flotilla/pull/5606). | Keep exercising both builds with the same saved profile. |
| Wrapped pages | This change extracts the retained surface, preview filtering, focus and hit testing from be393adc, 7fdb6962 and 747f088f. Wheelhouse draws the atlas mesh and globe in its native geometry pass. | Compare normal preview scheduling under load separately from the unbudgeted image check. |
| Shared world depth | The opt-in Mac Globe now lends the host atlas to Prism and picks the returned surface. See [foreground checks](../../tools/prism-overview/README.md#foreground-globe). | Additional objects need explicit interaction policy and visible coverage. The pin exercises solid and decorative behaviour. |
| Shared scene preparation | [#5621](https://github.com/flotilla-org/flotilla/pull/5621) shares compatible CPU poses across native windows. | Measure the cost of separate uploads before considering sharing GPU resources. The Globe page worker remains per window. |
| Passive instruments and retained scenery | The panel and backdrop bindings from aeea772f, eb2c0eb0 and 6311dd2e remain experimental. | Check that a light change leaves geometry alone and that hierarchy edits preserve unrelated scenery across windows. |

The combined rehearsal 747f088f also contains unrelated scheduling and
terminal work. Recover each experiment against the current crate layout
and preserve the existing late-frame fallback when changing rendering.

### Rehearsing an accent

Set WH_PRISM_RECIPE to the absolute path of a private copy of
[activity.json](../../../prism/examples/activity.json). The optional native
worker supplies validated colour mappings to the next shared pose update.
Available inputs are activity (working), attention and current per placement.
The body uses print.dye for strength and palette.cool for temperature.
Profile layout, picking and the status cap are independent. See the
[replay and limits](../../../prism/docs/live-contributions.md#first-result--one-data-document-in-two-hosts).

### Cueing an activity mapping

With the native rehearsal build, set WH_PRISM_RECIPE_POSE alongside
WH_PRISM_RECIPE to a positive decimal number. This counts shared spatial
preparations from one within a group. Camera-only changes and another window
observing the same preparation do not advance it. At that preparation the
group takes the ready mapping once. A missing or invalid candidate misses the
cue, even if the file is fixed later. Omit the pose to keep watching normally.
A new group starts again. This local counter cannot identify a revision across
processes or substitute for a source timestamp.

From wheelhouse with a signed Prism release built, run
`python3 tools/prism-overview/verify-cue.py /tmp/overview-cue` in a fresh
output directory. Pass --audit after the directory to recheck the recordings.
Two windows view a seeded hierarchy with different camera movements.
The check compares both images at eight phases against stock and an early
activation. It replaces a bad document after a missed cue in the fourth run.

On Apple M4 the second series matched all 16 view/phase comparisons for
both scheduled and late cases. After 100 startup frames, the next 700
frame_us samples had p99 of 12.62 ms stock, 11.95 early, 11.98 scheduled
and 12.52 late. These are host loop times from single runs, without
display timestamps. The separate Metal pressure test holds leases through
resize and validates stale picks with both shared and independent groups.

Run `python3 -B tools/prism-overview/verify-cue-pick.py /tmp/cue-pick`
from wheelhouse with a new directory and the same signed release.
One window holds a press while Binnacle regroups the seeded workspaces
and both observers adopt the mapping at pose 2. The pointer stays put.
Release must not activate the replacement cluster. A new click must
activate it. The parent project and producer generation stay the same.
This exercises occurrence identity separately from generation expiry.
Pass `--audit` to repeat the assertions against the saved log.
