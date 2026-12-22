# Move overview decisions into Rust

[Current base and review order](overview-stack.md#current-base) · [Phase status](#review-sequence) · [Acceptance checks](overview-acceptance.md)

Proposal for [Wheelhouse #976](https://github.com/flotilla-org/wheelhouse/issues/976). This is the landing order for the [overview scene](overview-scene.md) and the [Prism engine plan](prism-engine.md). The working trial lives on a separate branch. Main can accept the first steps without shipping a GPU dependency.

## A user-visible test

Open a saved presentation. Select the same agent under two different parents. Enter one convoy, adjust only that convoy, switch the enclosing placement from Scatter to Islands and go Up. Keep the selected occurrence, the edited branch and the camera destination coherent. A disappearing agent must never turn a click on an old frame into a click on its replacement.

This test should pass with the native controls, scripted inputs and later touch input. The controller decides what the action means. The toolkit supplies gestures, text metrics and widgets.

## What to integrate first

Land the Binnacle and portable controller line independently of the engine.
Join them at the optional host. The [review rehearsal](overview-stack.md#reassembly-rehearsal-on-a2707ae)
records the extracted commits. Follow the [new base checks](overview-stack.md#current-base)
before submitting them. These status labels describe branch evidence only.

Already upstream are [grouping](https://github.com/flotilla-org/flotilla/pull/4948),
[Wheelhouse integration](https://github.com/flotilla-org/flotilla/pull/4952),
[lazy groups](https://github.com/flotilla-org/flotilla/pull/4955) and the
[resolved frame](https://github.com/flotilla-org/flotilla/pull/4973).
Keep the upstream budget and frame. Exclude their earlier trial equivalents.
Review the [three portable drafts](overview-stack.md#current-base) before the host adapter. Keep the private Tide launcher out of this line.

## Ownership after the Rust migration

The original [trial shell](https://github.com/flotilla-org/flotilla/blob/2a103f7/wheelhouse/native/src/uishell/uishell_world.c) rebuilds parent links, interprets status strings and packs tiles after Rust has already resolved membership. The [overview FFI](https://github.com/flotilla-org/flotilla/blob/2a103f7/wheelhouse/crates/wheelhouse-ffi/src/overview.rs) also materialises arrays for native consumers. The [Rust adapter](https://github.com/flotilla-org/flotilla/blob/2a103f7/wheelhouse/tools/prism-overview/src/native.rs) then takes another owned copy. Caption searches can cross the ABI once per candidate.

```mermaid
flowchart LR
  subgraph Rust
    B[Binnacle queries] --> W[Wheelhouse logical layout and visible frame]
    D[Presentation document] --> W
    W --> C[Per-window controller]
    C --> S[Immutable presentation snapshot]
    S --> H[Native chrome and accessibility model]
    S --> A[Optional Wheelhouse Prism adapter]
    A --> R[Prism worker]
    R --> P[Presented image and hit map]
    P --> C
  end
  N[Native host] -->|viewport, input, measured text| C
  H --> N
  P -->|leased texture| N
```

The stack now connects the spatial adapter directly to Rust in wheelhouse-ffi.
[Panel and summary projection](overview-stack.md#panel-and-summary-migration)
also moved forward. The shell still owns widgets, measured labels, gestures,
Metal atlas composition and final panel hit testing.

**Linkage matters.** Keep the adapter as an optional Rust dependency inside
the same library as the Wheelhouse owner. Keep the controller host-independent and the GPU dependency out of wheelhouse-core. The adapter depends on a read model, never on wheelhouse-ffi. Keep a single C facade for the host. Do not pass Rust references, trait objects or allocator ownership between independently compiled libraries. If a separate producer becomes necessary, agree an explicit versioned representation.

**Ownership matters.** Borrow the resolved layout on the owning thread. Freeze only the data the worker needs, retaining shared immutable buffers between updates. Never enqueue a borrowed text pointer, a C arena slice or a live core handle. Keep the existing native frame for consumers that still need it. Remove its redundant construction from the spatial path after measuring the remaining consumers.

**Input has a time.** Use the presented revision for projection, picking, labels and focus. Include the occurrence key and the underlying subject ID in a selection intent. Validate both against current membership before activation. Resolve a missing branch to the closest surviving ancestor for navigation. Reject stale activation. Keep the old image and its matching hit map together until a replacement is ready. A new layout or viewport invalidates incompatible pending results. Camera motion alone may reuse the prepared world.

## Review for substitution

Keep W1–W5 independent of service activation and plugin loading. The
[composition proposal](../../../COMPOSITION.md) adds two checks to the host
and interaction cuts before retiring any W6 route.

### A presentation can lag behind its controller

The [worker](../../tools/prism-overview/src/native.rs) may deliver a
[compatible snapshot](../../tools/prism-overview/src/native/world.rs) from
an earlier camera step. Its camera and boxes travel together. Compatibility
checks generation, target, branch, mode, extent and source revision. The [native shell](../../native/src/uishell/uishell_world.c)
also uses the requested branch to filter labels. A valid source revision
alone does not tell us which branch was visible at pointer down.

Keep accepting usable intermediate camera frames. Requiring the newest
request on every draw risks starving an animated view. Instead, carry the
presented branch, occurrence mapping and provider generation with the
frame. Resolve labels, accessibility targets and picks against that same
presentation. At press remember its target and generation. At release
validate identity and membership, then dispatch once or cancel. Never
reinterpret a held press on a replacement that inherited its coordinates.

While the first pipelines compile, the same worker can present a
[caption-only projection](overview-stack.md#navigation-during-pipeline-compilation)
in the native shell. It uses the same pose, labels and visibility tests.
Only a visible label can receive a click at this stage. A mesh hit
requires the first displayed texture. The first upload must include the
complete mesh even when the CPU pose has stopped changing. A caption
snapshot grants neither a GPU lease nor a renderer commit.

Exercise this with an intentionally delayed worker, independently of CPU
load. Enter a subgroup during approach, hold while the layout changes,
remove the subject, switch renderer and release. Repeat with an unchanged
target and with a duplicate occurrence under another parent. Record
requested and presented frame IDs, branch, target and dispatch on both
edges. Keep the mid-motion test alongside a settled test. A longer sleep
would hide the problem. The first cold trial missed a label. The signed
[startup replay](overview-stack.md#navigation-during-pipeline-compilation)
now exercises a delayed first image and checks label identity across
the handoff. Earlier delays during device acquisition remain untested.

### A saved view should survive a renderer change

Keep Binnacle membership, profile documents and inspector edits independent
of renderer, endpoint and grant. Persist the user's requested layout.
Resolve available implementations separately for each window. If a layout
is unavailable, retain its definition, show the fallback and explain why.
Do not save the fallback over the request. On recovery, restore the requested
layout with the same occurrence and nearest valid camera destination.

Open the same document in two windows. Remove optional rendering from one,
edit a supported level there, then restore it. Check unknown definitions,
overrides, selections, accessibility order and concurrent save handling.
Preview admission is a separate operation. Loading a document must never
start a remote process or grant terminal access.

## Review sequence

| Phase | Evidence on the stack | Remaining acceptance work |
|---|---|---|
| W0 · Baselines established | Fourth-pass HTML, native ordinary and optional builds, signed replay scripts and camera fixtures exist. | See the [refreshed base](overview-stack.md#current-base). Retain sparse and dense views, backing scale, title-bar differences, input traces and costs. |
| W1 · Binnacle cut tested | 67 grouping tests and [186 fixture comparisons](overview-acceptance.md#run-the-grouping-comparison) passed. | [All ten direct consumers and closed-copy focus](overview-stack.md#closed-copies-and-downstream-consumers) passed on the portable merge. [Live project and host routes](overview-stack.md#live-membership-over-the-native-socket) and missing values passed with a scripted provider. Verify deployed pane joins and repeated copies fed by live panes. |
| W2 · Documents working | Six profiles, nested edits, copy, update, revert, restart, conflicting same-process saves and preservation of unfamiliar layouts passed scoped trials. | A [truncated store](overview-stack.md#saved-profiles-and-changing-membership-on-the-refreshed-host) survived fallback and explicit repair. [Two windows with different capabilities](overview-stack.md#mixed-window-capabilities) preserved a peer edit and the plain view through restart. [Inherited and local profiles](overview-stack.md#group-layout-source) are distinguished in the signed inspector. Sibling resolution passed the fourth-pass fixture. [Clean windows follow saves](overview-stack.md#following-saves-in-an-idle-window) in one process. Cross-process editing remains open. |
| W3 · Direct spatial path working | Rust supplies the worker snapshot. Shared payloads replaced the inline tile array. Panel demand and drawing share a projection. | [Indexed branch captions](overview-stack.md#caption-lookup) passed signed parity. Trace ordinary branches, item titles and native copies. Check occurrence IDs, ordering, measurements and allocations across ordinary and optional builds before deleting any translation. |
| W4 · Controller working, timing open | Per-window camera, branch removal and reparenting, drag cancellation and reduced motion have coverage. | The [signed crossing check](overview-stack.md#moving-targets-and-linked-replacement) passed. [A press spanning worker replacement](overview-stack.md#worker-loss-during-a-press) was cancelled with the original target under the pointer. The [sibling activation and resize replay](overview-stack.md#repeated-workspaces-and-clipping) passed. An [externally released change during a held press](overview-stack.md#held-clicks-during-independent-membership-delivery) passed in the signed host. The [native socket check with a held press](overview-stack.md#live-membership-over-the-native-socket) passed for project and host. Verify physical input. |
| W5 · Optional host tested | The signed host cut matched the complete stack in [40 spatial frames](overview-stack.md#spatial-parity-at-the-host-cut). Expedition and Orrery exercise nested layouts. | Feature checks restored on 095454d. All three suites passed on the linked trial with matching inputs. [Disabling and restoring Prism across launches](overview-stack.md#interrupted-access-to-prism) preserved the document and 16 frames. [Worker replacement](overview-stack.md#worker-loss-during-a-press) passed in an open window. Test real device loss and sleep. |
| W6 · Route migration partial | Panel projection, summary marks, world navigation, keyboard and AccessKit actions have signed fixture coverage. | Check [projected preview demand](overview-stack.md#w6-projected-preview-demand) and close the route checklist below before retiring each old path. |

### Remaining route checks

* **Rows, Grid and live previews.** The [four-size check](overview-stack.md#live-terminal-demand)
  recovered 48 terminals, final markers and idle in the same window.
  Three 16-terminal runs passed. Rapid screenshots missed teal once.
  Test freshness per visible occurrence through promotion, repeated
  placements and denial. Preserve the 50 ms active-frame budget.
* **Flat, Wall and Globe.** Trace demand, hit testing, keyboard focus,
  clipping and occlusion against the same displayed placements. Include a
  hidden selection. [Clipping on Wall and Globe](overview-stack.md#repeated-workspaces-and-clipping)
  clears keyboard focus until a fresh direction. [Signed picks](overview-stack.md#check-requests-against-picking) confirm
  demand on partially visible tiles. [Synthetic poses](overview-stack.md#opaque-panel-occlusion)
  cover a single opaque blocker in both draw orders. [Curved Globe pages](overview-stack.md#curved-globe-pages) passed native motion and clipping checks. Recheck deliberately overlapping curved pages and independent local cameras.
* **Index, Bubbles, Cost vs revenue, Scatter and Islands.** Check repeated
  occurrences, descent, Up, collapsed branches and removal. The
  [signed resize replay](overview-stack.md#holding-one-label-through-resize)
  now follows a single selection. The [cropped item replay](overview-stack.md#cropped-workspace-labels) kept a dense host selection through resize. Check a fully occluded target, a
  disappearing branch and repeated copies in the live host. The [placement boundary](overview-stack.md#spatial-placement-capacity)
  passed in the signed app. Check keyboard access to collapsed copies in
  fallback and the 2048-pixel boundary in the actual host.
* **Every route.** Check physical touch, keyboard and VoiceOver, reduced
  motion, live facts and preview denial. Separate synthetic AccessKit
  actions from system delivery. Compare the inspector, overlays and
  detail density with the [fourth-pass reference](presentations-prototype.html).
  Record intentional differences. Preserve native fallback.

Keep the current toolkit and platform event handling. A general loader,
iOS port, remote terminal grants and a graphics backend decision can proceed
independently of these reviews.

## Review evidence

Follow [Wheelhouse's allocation and build rules](../../AGENTS.md). Count idle and busy allocations including FFI conversion. Report crossings, copied bytes, worker submissions and produced images separately. A motionless idle frame must allocate nothing in Rust. Check the independent core and wasm target. Regenerate the C header and Buck files when their inputs change.

Use [the native trial replays](https://github.com/flotilla-org/flotilla/tree/2a103f7665226d0768b2a52355c393b959718f2f/wheelhouse/tools/prism-overview) as initial evidence. Run verify-tree.py and verify-world.py with separate fresh directories. Their fixture coordinates depend on window size. Add identity-based interaction checks alongside the pixel comparisons. Capture at least one genuine provider update before claiming live parity.
