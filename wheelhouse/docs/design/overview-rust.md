# Move overview decisions into Rust

See the [integration log](overview-stack.md) for current stack bases, signed replay evidence and remaining gaps.

Proposal for [Wheelhouse #976](https://github.com/flotilla-org/wheelhouse/issues/976). This is the landing order for the [overview scene](overview-scene.md) and the [Prism engine plan](prism-engine.md). The working trial lives on a separate branch. Main can accept the first steps without shipping a GPU dependency.

## A user-visible test

Open a saved presentation. Select the same agent under two different parents. Enter one convoy, adjust only that convoy, switch the enclosing placement from Scatter to Islands and go Up. Keep the selected occurrence, the edited branch and the camera destination coherent. A disappearing agent must never turn a click on an old frame into a click on its replacement.

This test should pass with the native controls, scripted inputs and later touch input. The controller decides what the action means. The toolkit supplies gestures, text metrics and widgets.

## What to integrate first

Snapshot taken against Flotilla main `c068b70` on 21 December 2026. Recheck the PR heads before starting a dependent change.

| Work | Disposition |
|---|---|
| [Binnacle #4948](https://github.com/flotilla-org/flotilla/pull/4948) and [Wheelhouse #4952](https://github.com/flotilla-org/flotilla/pull/4952) | Already landed as `e231779` and `247635b`. Start from these versions. |
| [Lazy groups #4955](https://github.com/flotilla-org/flotilla/pull/4955) and [resolved Item View frame #4973](https://github.com/flotilla-org/flotilla/pull/4973) | Both landed as `d0ca149` and `dc23312`. The integration stack reconciles the frame squash at `5de3d36`. Keep the upstream frame and budget intact when cutting reviews. |
| Binnacle [membership](https://github.com/flotilla-org/flotilla/commit/f1cf400) and [category ordering](https://github.com/flotilla-org/flotilla/commit/883a1cb) | The stack carries `190a782` and `f276f9a` in that order. Compare against the latest Binnacle before submitting. Keep the 186 grouping comparisons independent of renderer choice. |
| [Fourth-pass comparison](https://github.com/flotilla-org/flotilla/commit/318f86d) and [spatial trial](https://github.com/flotilla-org/flotilla/commit/2a103f7) | Use as evidence and sources of small patches. A trial-to-main merge simulation reported ten conflicts including both grouping and allocation tests. Preserve the trial as a runnable reference. |
| Tide native publication | Review demand, grant lifetime and revocation with the Jackstay and Wheelhouse owners. No dependency for the controller. Keep the private launcher and C publisher experimental. |

Review the individual changes against their intended parents. Squashed commits have different identities on main. Use patch comparisons and behaviour tests before taking any code. Check `git merge-tree --write-tree origin/main <trial>` in a clean checkout. Re-run on the planned PR base. A clean merge alone proves no semantic compatibility.

## Remove the round trip

The [trial shell](https://github.com/flotilla-org/flotilla/blob/2a103f7/wheelhouse/native/src/uishell/uishell_world.c) rebuilds parent links, interprets status strings and packs tiles after Rust has already resolved membership. The [overview FFI](https://github.com/flotilla-org/flotilla/blob/2a103f7/wheelhouse/crates/wheelhouse-ffi/src/overview.rs) also materialises arrays for native consumers. The [Rust adapter](https://github.com/flotilla-org/flotilla/blob/2a103f7/wheelhouse/tools/prism-overview/src/native.rs) then takes another owned copy. Caption searches can cross the ABI once per candidate.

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

**Linkage matters.** The trial builds wheelhouse-ffi and prism-overview as separate dynamic libraries. Put the adapter behind an optional Rust dependency composed into the same library as the Wheelhouse owner. Keep the controller host-independent and the GPU dependency out of wheelhouse-core. The adapter depends on a read model, never on wheelhouse-ffi. Keep a single C facade for the host. Do not pass Rust references, trait objects or allocator ownership between independently compiled libraries. If a separate producer becomes necessary, agree an explicit versioned representation.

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
checks mode, extent and source revision. The [native shell](../../native/src/uishell/uishell_world.c)
also uses the requested branch to filter labels. A valid source revision
alone does not tell us which branch was visible at pointer down.

Keep accepting usable intermediate camera frames. Requiring the newest
request on every draw risks starving an animated view. Instead, carry the
presented branch, occurrence mapping and provider generation with the
frame. Resolve labels, accessibility targets and picks against that same
presentation. At press remember its target and generation. At release
validate identity and membership, then dispatch once or cancel. Never
reinterpret a held press on a replacement that inherited its coordinates.

Exercise this with an intentionally delayed worker, independently of CPU
load. Enter a subgroup during approach, hold while the layout changes,
remove the subject, switch renderer and release. Repeat with an unchanged
target and with a duplicate occurrence under another parent. Record
requested and presented frame IDs, branch, target and dispatch on both
edges. Keep the mid-motion test alongside a settled test. A longer sleep
would hide the problem. The trial missed a label once during compilation.
A repeated run succeeded. This is a risk to investigate, not a diagnosis.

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

Each row is a reviewable behaviour change. Split by subsystem when needed. Keep the working path selectable until the replacement passes its comparison.

| PR | Scope and dependencies | Acceptance |
|---|---|---|
| W0 | Reproduce the trial and upstream fixtures. Record exact revisions, profiles, screenshots, interactions and costs. Can start now. | Compare repeated membership, lazy opening and allocation counts. Include default builds without Prism. |
| W1 | Land missing Binnacle capabilities independently. Reconcile the source and frame contracts above. | Ordered groups, membership lookup, repeated placements, paging and budget tests pass without a Wheelhouse-specific grouping algorithm. |
| W2 | Port profile documents and resolution onto the upstream frame. Keep UI changes separate. | Six reference queries agree. Save, reload, revert, local override and a new document with unfamiliar nesting work. Invalid profiles keep the previous usable state. |
| W3 | Extract one typed Rust snapshot from W2. Compare with the existing adapter in the trial. | Same identities, order, measurements, validity, visibility, status and child layouts. No new per-item ABI calls. Account for idle and busy allocations. |
| W4 | Move navigation, inspection, camera targets and hit reconciliation into a Rust controller. | Drive the opening scenario without a GPU. Cover drag cancellation, removed targets, a layout swap during flight and two windows with different profiles. |
| W5 | Join W3 and W4 to the optional engine intake. Keep the native shell and old rendering routes. | Replay Expedition and Orrery in signed Wheelhouse. Verify same visible selection, labels, inspector scope, Up and activation at the displayed pose. |
| W6 | Migrate remaining Flat, Globe, Wall and summary callers individually. Remove superseded translations only after parity. | Verify the two substitution checks above plus live preview, keyboard focus, reduced motion, accessibility, resize, fallback, selection and performance per route. Document any intentional difference. |

The controller can be developed against fixtures while the frame PRs move. Engine intake, benchmarks and host API research can proceed alongside it. W5 is the first join. An iOS port, toolkit rewrite, GPU backend decision and general plugin loader are separate decisions.

## Review evidence

Follow [Wheelhouse's allocation and build rules](../../AGENTS.md). Count idle and busy allocations including FFI conversion. Report crossings, copied bytes, worker submissions and produced images separately. A motionless idle frame must allocate nothing in Rust. Check the independent core and wasm target. Regenerate the C header and Buck files when their inputs change.

Use [the native trial replays](https://github.com/flotilla-org/flotilla/tree/2a103f7665226d0768b2a52355c393b959718f2f/wheelhouse/tools/prism-overview) as initial evidence. Run verify-tree.py and verify-world.py with separate fresh directories. Their fixture coordinates depend on window size. Add identity-based interaction checks alongside the pixel comparisons. Capture at least one genuine provider update before claiming live parity.
