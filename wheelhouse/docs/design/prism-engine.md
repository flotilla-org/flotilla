# Prism as a reusable scene engine

Design proposal from the Wheelhouse integration trial. Start with the [Rust overview and PR sequence](overview-rust.md). Keep the working renderers available while extracting the machinery that multiple hosts actually need.

## What should become easy

Place one live terminal on a convoy's bridge and in an inspector. Give each view its own camera, clipping and detail policy. Regroup the convoy while an agent changes status. One subscription supplies the two views where permissions and quality requirements allow. Release it when demand ends. Neither a new terminal image nor a camera move should rebuild the island.

The same machinery should let Orbit attach a visual effect to a posed mixer control, show a replay from several cameras and substitute a different vehicle. Use the second application to check proposed abstractions. Keep workspace and music semantics in their respective hosts.

## Current liabilities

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

| Cut | What to change | What to demonstrate |
|---|---|---|
| P7a after P2/P3 | Use two linked implementations of a single placement or appearance calculation. Select one per scene. The scene owns identity and time. | Switch individual and batched extraction for the same instances while two observers run. Delay one old result, reject a candidate and switch back. Compare poses, IDs, hits, draws and upload bytes. No simulation restart or extra tick. |
| P4 after P7a | Keep construction independent of enabled features. Start with contact storage and typed material packing. Keep the packed Slang layout private. | Exercise a minimal client, a CPU-only instrument and a combined equipment build. Then place an ordinary island alongside a mixer in one process. Measure ordinary placements in that mixed scene. |
| P5 with P7a | Give each submitted result a provider generation as well as a content revision. Keep presentation and retirement separate. | Replace a worker while two observers retain different images, resize and leave one observer stalled. Verify bounded resources and no resurfacing of old results. |
| P6 alongside P7a | Separate a logical display from its current texture. Commit a write or clear together with appearance invalidation for every observer. | Put one source on two meshes and a second independent source on a third. Revoke the first with stationary cameras. Only its placements clear. No stale resolves or unrelated geometry uploads. |
| P7b after P6 | Repeat replacement with a separately started producer using the same logical request and a different delivery path. | Exercise Tide and an unrelated Orbit visualiser. Compare action traces, failure recovery and measured cost before choosing a runtime. |

Two specific reasons for this order emerged in the trial.

* **Build features cannot select a provider per instance.** A local storage
  experiment reduced an ordinary Assembly from 240 to 48 bytes on arm64
  when panel contacts were compiled out. A unified equipment build still
  reserves 240 bytes for every placement. Compare an optional contact
  collection keyed by occurrence with the inline representation under mixed
  load. Check lookup cost, reuse and deletion before changing the layout.
  Keep the Orbit pin and bundled fallback in step when fields change.
* **A texture write can leave the picture unchanged.** The current
  [display API](../../../prism/crates/world/src/render.rs) accepts one view
  and relies on the caller to call `display_changed()`. Keep that working
  path during migration. A replacement producer should only need to commit
  or withdraw its own display revision. Prism owns cache invalidation.
  Jackstay delivery, grant checks and input policy stay outside the shader.

## Suggested engine PRs

| PR | Deliverable | Proof and dependency |
|---|---|---|
| P0 | Inventory ownership, feature flags and source pins. Record current baselines and add CI coverage for a minimal client. | Start now. Compare the shipped Orbit and trial Wheelhouse pictures and commands before moving code. |
| P1 | Intake the minimum reusable core and world dependencies, preserving the compatibility build. Split mechanical imports from behaviour changes. | Build a minimal host, Orbit's performance set and the optional Wheelhouse adapter. Check Cargo and Buck, generated shaders, source paths and portable core builds. No requirement to merge the full trial history. |
| P2 | Extract retained transforms, stable occurrence handles and bounds using the W3 snapshot contract. | Move a nested group with attached content. Compare visible pose and picking during motion. Share geometry between repeated occurrences. |
| P3 | Separate structural, appearance and surface updates. Introduce counters per update class. | Exercise the table above. Change status in Islands while terrain generation stays unchanged. Preserve output against a full rebuild. |
| P4 | Move specialist equipment, racing and terrain extraction into optional providers. Introduce typed material packing one family at a time. | Compare matching rig, water, lighting and reflection captures. Minimal Wheelhouse carries no unrelated per-scene equipment state. |
| P5 | Introduce bounded render-target reuse and explicit completion for the existing native host. | Resize, suspend, disconnect and recreate while two views retain different frames. Check memory, freshness and absence of corruption under load. |
| P6 | Attach an independently granted live surface to arbitrary geometry. Use Tide as a second consumer. | One terminal on two surfaces, two terminals with independent demand, identity replacement, denial, revocation and producer loss. No hidden input privileges. |
| P7a / P7b | Test linked replacement early, then replace a producer across a process boundary. Keep process placement independent of content definitions. | Swap or remove a provider without losing unrelated state. Test unavailable capabilities and late frames. Choose packaging after this proof. |

P0 and W0 share evidence. P1 can proceed while the upstream frame settles. Prototype P2 against fixtures before W3 lands. W5 joins the optional engine and controller. P5 can proceed with P7a. Use P7a to test the provider boundary before generalising P4. P6 needs a real grant path before becoming a default feature. Retire each old path separately after its callers and tests migrate.

## Keep the hosting options open

Support rendering into an existing device and encoder, publishing a native texture with explicit completion, or publishing to another process. Use a capability check for each path. Let the host own the window, input and final presentation. Keep Slang. This proposal requires no immediate choice between native graphics APIs and wgpu for the whole toolkit, no network transport change, and no commitment to WASM, native plugins or scripts.

For granted surfaces, the owner resolves identity and redaction, Jackstay carries samples and leases, and consumers report demand. Keep raw terminal and MIDI traffic outside the semantic overview. Local transport experiments can inform the contract without introducing a permanent launcher protocol.

## Evidence and release criteria

Record source revisions, hardware, build flags, backend, target format, backing scale, fixture, clock and camera poses. Keep functional runs separate from timing runs. Compare identical poses including moving and partially occluded selections. Use exact pixel comparisons where deterministic and inspect differences elsewhere.

Start with 111 subjects. Test 511, 512 and 513 entries, then thousands of logical items under bounded visible demand. Compare a single view with five observers sharing one performance. Measure CPU allocations, queries, geometry preparations, uploaded bytes, texture creations, GPU time, displayed intervals, input-to-visible latency and stale-frame age. Report distributions and worst gaps. Repeat with matched workloads before drawing performance conclusions.

The reference Wheelhouse replays cover synthetic scenes. The combined Orbit checkpoint `217d2a1` verifies Matter, XP1 pages and Lakeside with a silent adapter. Tide's separate local experiments cover granted scripted terminals. None establishes general provider permissions, continuous live performance, cross-device timing or production parity. Publish gaps alongside each PR and retain the previous path where evidence is missing.
