# Prism as a reusable scene engine

[Current base and work order](overview-stack.md#current-base) · [Phase status](#suggested-engine-prs) · [Wheelhouse dependencies](overview-rust.md#review-sequence)

The engine import and the optional host can be reviewed before the runtime
experiments. Keep the working renderers available until each replacement
passes its own comparison. Status refers to the trial stack or the named
local experiment. No new engine default is proposed.

## What should become easy

Place one live terminal on a convoy's bridge and in an inspector. Give each view its own camera, clipping and detail policy. Regroup the convoy while an agent changes status. One subscription supplies the two views where permissions and quality requirements allow. Release it when demand ends. Neither a new terminal image nor a camera move should rebuild the island.

The same machinery should let Orbit attach a visual effect to a posed mixer control, show a replay from several cameras and substitute a different vehicle. Use the second application to check proposed abstractions. Keep workspace and music semantics in their respective hosts.

## Liabilities at the original baseline

This assessment describes [Prism at 9cb37f0](https://github.com/flotilla-org/flotilla/tree/9cb37f0/prism) and [Wheelhouse at 2a103f7](https://github.com/flotilla-org/flotilla/tree/2a103f7/wheelhouse/tools/prism-overview). Both are trial snapshots.

| Observation | Consequence |
|---|---|
| Core provides instance identity, signals, anchors, scheduling, detail selection and camera math. World separates preparation and redraw. | Preserve those useful interfaces. Test multiple observers of one simulation before and after each extraction. |
| World Mesh carries equipment contacts, moving vehicles, gravel, lights, water and reflection rules. Vertex components encode several unrelated meanings. | A new kind of content can require changes throughout the renderer. Keep efficient packed formats private to the GPU implementation. |
| The adapter bakes nested rotations into vertices. A tile change can rebuild and sort every group, recreate hit volumes and regenerate terrain. | Changes lose their locality. Measure preparation and upload work even if FPS looks acceptable. |
| Native and Prism views calculate related placements differently. Native labels can be resolved against newer data than the displayed texture. | Navigation can change meaning across layouts. A delayed pick can refer to a different occurrence. |
| A worker creates a device and a fresh texture per rendered result, then waits for completion before publication. | Safe initial ownership, limited overlap. The wait runs on the worker. Measure before attributing a display hitch to it. |
| The trial caps submissions at 512 entries and the long edge at 2048 pixels. Label collision and pick tests are approximate. | Busy scenes can fall back to another path. Treat the caps as adapter limits. Test what a user sees across each boundary. |

## Ownership and update model

```mermaid
flowchart TB
    W[Wheelhouse controller] --> A[Domain adapters]
    O[Orbit performance] --> A
    A --> S[Retained scene]
    S --> T[Transforms and bounds]
    S --> M[Materials and instances]
    S --> L[Surface attachments and demand]
    T --> X[Incremental extraction]
    M --> X
    L --> X
    X --> P[Prepared resources]
    P --> V1[Overview observer]
    P --> V2[Detail observer]
    P --> VN[Other observers]
    V1 --> H[Presented snapshot and resource leases]
    V2 --> H
    VN --> H
```

- **Identity.** Separate a domain subject, its occurrence in a presentation, a local generation-checked handle and a shared asset. A subject may appear under several parents. Reparenting must specify which occurrence moves. Reject cycles. Reuse the existing identity facilities where their lifetime fits. Never export a process-local handle as a durable identifier.
- **State.** Store local transforms and parent links, world transforms, bounds, renderable assets, material parameters, interaction targets and optional surface attachments in independently updatable collections. Keep relationships explicit. Choose an ECS library only if it improves the measured behaviour and ownership model.
- **Time.** Sample one source clock and advance world state once per tick. Derive view-dependent visibility, detail demand, labels and post-processing separately. Reset history on seek or clock replacement. Changing a lens must preserve simulation history.
- **Lifetime.** Publish complete snapshots with resource leases. Release only after the last consumer and GPU use finish. Bound queues and discard superseded samples. Preserve edges such as a trigger or revocation before conflating state. Revocation must prevent a queued old image from reappearing.
- **Materials.** Give host authors typed parameters, defaults, units and validity. Resolve bindings at setup. Pack GPU data in a single tested implementation with matching Slang and host definitions. Keep shader source and generated artifacts reproducible.

| Change | Expected work | Regression signal |
|---|---|---|
| Idle | Reuse everything | Rust allocation, new submission or texture |
| Orbit camera | View constants, visibility, projected labels and picks | New terrain, simulation tick or full geometry upload |
| Status change | Update one appearance or local shape range | Unrelated branches rebuilt |
| Reparent | Update the affected subtree, ancestor bounds and any displaced siblings | Unrelated asset reload or lost subject identity |
| Surface frame | Advance one leased image, redraw interested observers | Grouping query, mesh preparation or duplicate producer |
| Presentation edit | Recompute affected membership and placement | Duplicate simulation or invalid selection |
| New observer | Reuse shared assets and world state, allocate view resources | Additional simulation or different source time |

The overview's content version can skip redundant work. It does not describe every camera, preview or visibility change. Track those revisions separately. A renderer may require full preparation when topology, lighting or bounds change. Count and report that fallback.

## Review for substitution

Apply the [composition review](../../../COMPOSITION.md) to the current
[review cuts](overview-stack.md#reassembly-rehearsal-on-a2707ae). Keep
P0–P3 and the optional host split. Bring one replacement test forward
before adding more providers. The labels below describe follow-up work,
not prerequisites for Binnacle or the independent engine import.

P7a uses two linked implementations of hierarchy posing, CPU and resident GPU.
Use a scene-local choice. Build both into the same executable. The scene
owns the clock and identities. The host alone dispatches actions.

1. Render the same moving occurrence under two observers. Hold the last
   frame on one observer. Record IDs, poses, bounds, picks, draws, bytes
   uploaded and presentation times.
2. Prepare a replacement from the current snapshot. Reject an incompatible
   candidate, then accept a compatible one at a frame boundary. Delay an
   old result until after the switch. Repeat during resize and a held press.
3. Switch back. Verify one simulation step per tick, one dispatch per action,
   no stale image, no loss of unrelated state and eventual lease retirement.
   Compare the same framing and time against the unchanged implementation.
   Report any visual differences and worst stalls separately from medians.

Two specific reasons for this order emerged in the trial.

* **Build features cannot select a provider per instance.** A local storage
  experiment reduced an ordinary Assembly from 240 to 48 bytes on arm64
  when panel contacts were compiled out. A unified equipment build still
  reserves 240 bytes for every placement. The [mixed trial](../../../prism/README.md#mixed-placement-and-panel-receiver-measurements)
  found higher packing costs with a box or a lifetime ID lookup. Preserve
  the inline layout for now and measure total storage on real scenes.
  Keep the Orbit pin and bundled fallback in step when fields change.
* **A texture write can leave the picture unchanged.** The current
  [display API](../../../prism/crates/world/src/render.rs) accepts one view
  and relies on the caller to call `display_changed()`. Keep that working
  path during migration. A replacement producer should only need to commit
  or withdraw its own display revision. Prism owns cache invalidation.
  Jackstay delivery, grant checks and input policy stay outside the shader.

## Suggested engine PRs

Use these IDs to track behaviours across the [existing review cuts](overview-stack.md#reassembly-rehearsal-on-a2707ae).
They do not imply a separate PR per row. P7a tests the boundary early.
P7b tests whether it works across processes.

| Phase | Evidence so far | Remaining acceptance work |
|---|---|---|
| P0 · Baselines recorded | [Signed comparisons](overview-stack.md#baselines-and-comparisons) and [feature checks](overview-stack.md#feature-boundaries) exist. | Verify hosted CI after local gate checks. Record one revision per client, enabled features, sources, device, scale, poses, memory and timings. |
| P1 · Shared intake tested | The independent engine cut built minimal and performance variants. [Orbit intake](overview-stack.md#orbit-consumer-checkpoint) at ffba2c3 matched 26 complete signed views at common deadlines across old, shared and bundled players. Slang regeneration, portable cores and focused Buck checks passed. | Live intervals still sample different instants. Keep the strict live comparison and matched-time check. Reconcile the intake with Orbit main and verify hosted CI. |
| P2 · Retained geometry working in selected paths | [Shared platform models](overview-stack.md#shared-platform-models) and [GPU motion](overview-stack.md#gpu-motion-in-the-signed-window) ran in signed nested views. | [Regrouping](overview-stack.md#regrouping-and-terrain-lifetime) matched cold geometry, bounds and focused picks. [Native ingress](overview-stack.md#live-membership-over-the-native-socket) changed grouping keys and restored mark identity. Exercise that same service path under held input. |
| P3 · Partial updates working for selected edits | [The spatial worker](overview-stack.md#partial-updates-in-the-spatial-worker) updates selected colour and rail ranges. Marker height, membership and projection can still trigger full preparation. | Check each change in the update table above against a full rebuild. Report full fallbacks and their causes. [Coast identity](overview-stack.md#regrouping-and-terrain-lifetime) survives status edits after lift. Measure immutable buffer uploads and reduce foreground rebuilds. |
| P7a · Linked trial | [Signed navigation](overview-stack.md#moving-targets-and-linked-replacement) matched 48 frames through CPU and resident posing. | The [five-view fixture](overview-stack.md#five-views-of-a-moving-hierarchy) shares one posed frame. The [linked signed replay](overview-stack.md#linked-windows-in-signed-wheelhouse) shares one worker and checks W4 input. [Signed late-reader trials](overview-stack.md#source-ticks-and-late-readers) cover one branch at unequal rates and six retained textures through replacement. Measure actual presentation and repeat with independent live sources. |
| P5 · Pool tested behind an option | [Metal exhaustion and resize](overview-stack.md#native-fallback-and-metal-target-lifetime) passed with retained frames. Six 2048² RGBA targets can cost 96 MiB per worker before other resources. | The [signed resize pair](overview-stack.md#two-observers-under-pressure) measures target payloads. [Two live windows](overview-stack.md#worker-loss-during-a-press) exercised disconnect, bounded restart and stale input. A [300 ms worker hold](overview-stack.md#holding-the-worker-during-resize) passed during resize. A [parked worker and delayed recovery](overview-stack.md#unresponsive-renderer-in-a-signed-window) passed on 3D Scatter. [Flat recovery and retirement](overview-stack.md#flat-recovery-and-idle-target-retirement) passed. Verify suspend, system memory pressure and device loss. |
| P4 · Storage experiment only | Local provider branch at 2209e83 removed contact storage in minimal builds. Forty spatial frames matched. The completed navigation replay matched 47 of 48 frames. Four isolated repeats matched the return case. A loaded run missed a label. | Mixed storage and Metal buffer parity are covered. [Signed upload measurements](overview-stack.md#panel-contact-upload-measurements) cover one to three slots. Extract equipment, racing and terrain separately. Introduce typed material packing one family at a time. Replay rig, water, reflection and lighting in the packaged Orbit client with matching shared and bundled sources. |
| P6 · Fixture integration only | [Tide](overview-stack.md#p6--tide-on-the-stacked-wheelhouse-host) exercised two approved sources through a private launcher. The shared engine reproduced 56 JPEGs. One display texture can cover several meshes. | The [local bootstrap trial](overview-stack.md#tide-startup-and-display-ownership) exercises both launch orders and a separately granted native return tab. The [continuous camera trial](../../tools/prism-overview/CAMERA.md) removes the launcher from the frame path. Verify per-placement age and cache retirement with sustained mixed demand. Review consent and revocation with the resource owner before ordinary-session publication. |
| P7b · Local process trial | The [signed tab](overview-stack.md#continuous-producer-replacement) switches between Tide and Orbit Stage, including a mid-phrase handoff, lost source and terminal changes. | [Drawable receipts](overview-stack.md#camera-timing-through-drawable-presentation) cover synthetic command and publication age. Try source-clock continuity with independent live performance data. Host discovery, ordinary grants and a general loader remain open. |

### P6 has two independent tests

**Session bootstrap.** Follow the [proposed exchange](../../../COMPOSITION.md#how-two-participants-meet).
Start either peer first. Resolve outputs without starting work on discovery.
Request the return scene independently of terminal subscriptions. Attach a
second viewer, vary demand and revoke one source. Restart a different
terminal under the same address. Require a new grant. Reject a recursive
capture of the hosting tab. Verify unrelated outputs survive. Keep input
separately authorised. The fixture launcher remains the control case.

**Display replacement.** Bind one logical source to two meshes and another
to a third. Hold both cameras still. Write, clear and replace the first
source with an old upload still queued. Check both placements, all cached
views and the unaffected third mesh. Count geometry uploads, resource
leases and image age. Run this with synthetic providers before coupling it
to the session trial.

### Decisions that can wait

Choose the runtime owner, native library ABI, Wasm host, remote placement
and provisioning policy after the second consumer trial. Tender binding
must still work without activating a provider. Keep privilege decisions
with the resource owner. Any simulation that cannot resume from a checkpoint
or replay must report a reset or decline a seamless switch.
