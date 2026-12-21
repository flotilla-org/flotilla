# Keeping a running composition replaceable

Design proposal for Flotilla contributors. The first experiments live in
[Wheelhouse](wheelhouse/docs/design/overview-rust.md) and
[Prism](wheelhouse/docs/design/prism-engine.md). This document proposes
review criteria. It introduces no service, wire format or plugin ABI.

> What future substitutions does this implementation make unnecessarily
> difficult or impossible?

Imagine an agent writing a better overview while someone is using the old
one. The agent should be able to try it on the same permitted inputs, compare
the two, then offer a switch without losing focus, restarting a terminal or
rebuilding the workspace. A failed experiment should be cheap to discard.

The unit someone authors, the unit we deploy, the unit we can replace, the
trust boundary and the unit we optimise can all differ. Two stages may fuse
into one GPU pass. A single logical view may use a remote simulator and a
local renderer. Preserve the meaning of the connections across those choices.
Only pay for a boundary when we need it.

## One composition, several ways to run it

```mermaid
flowchart TB
  subgraph Logical
    A[Terminal view] -->|permitted image| B[Boat display]
    A -->|same source| C[Inspector]
    B --> D[Fleet camera]
    D --> E[Wheelhouse tab]
  end
  subgraph Execution
    F[Local producer] -->|leased frame| G[Local scene and inspector]
    H[Remote producer] -->|encoded stream| I[Local decoder]
    I -->|leased frame| G
    G -->|texture| J[Window]
  end
```

For example, an agent might observe a remote decoder delivering large frames
to one GPU. It can propose moving the decode step next to that GPU, try it on
the same source timestamps, and compare displayed age and bandwidth. A plan
that saves bytes but delays input beyond the agreed budget loses. Keep a
manual placement pin and a record of why a change was accepted or reversed.

A host chooses one suitable delivery path per use. A consumer can ask for
the freshest usable frame within a budget without naming a machine. A user
can still require execution on a particular GPU, offline operation, or
isolation from the host. Report placement, age, copies, conversion, queue
depth, drops, cost and the reason for fallback in diagnostics. If no path
meets a required property, say which requirement failed. Never silently
degrade an edit into a best-effort message or send local-only data away.

A transform stream may tolerate skipped samples. A four-millisecond fader
cut, key release or cancellation can disappear entirely under that policy.
Extract events before coalescing state. Specify units, clock, ordering,
loss tolerance, freshness, ownership and recovery where they affect the
consumer. Batch queries such as visible transforms. Keep a direct local
call or borrowed slice when that satisfies the contract.

## What can exist before a connection?

An offer describes a possible output, the inputs it requires, optional
capabilities and constraints. An existing instance can offer additional
interfaces such as geometry, camera control or semantic actions. Asking
what is possible must neither start work nor grant access.

| Question | Existing starting point | Decision to keep separate |
|---|---|---|
| What could run here? | Host catalogue or a direct reference. Jackstay discusses [latent sources](jackstay/docs/design/publication-registry-and-graphs.md). | A latent offer might require provisioning. It is not a live endpoint. |
| Who may start it and pay for it? | A host can load trusted code or launch a process. [Drydock](drydock/README.md) can provision an environment. | Explicit activation, placement, budget and ownership of shutdown. |
| How do peers reach a service? | [Tender](rigging/crates/tender/README.md) publishes and binds services. Binding starts nothing. | Local callers may already have a reference. A running service may advertise several outputs. |
| Which outputs may this caller use? | The resource owner decides. A session coordinates requests and grants. | Visibility, export, input and onward sharing are distinct permissions. |
| How does data move? | [Jackstay v3](jackstay/docs/design/track-handshake.md) negotiates tracks for a selected publication. | Choose delivery and lifetime per attachment. A grant can outlive a transport failure or expire while the transport is healthy. |

A Cleat session illustrates why this matters. Its daemon can survive a
viewer, a Tender reconnect and an overview replacement. Closing the last
thumbnail should release preview work. It should not kill the shell.
Starting a new shell at the same address must not inherit the old shell's
input authority. See [Cleat's output admission rules](cleat/docs/output-cycle-admission.md).

## How two participants meet

The [Tide experiments](wheelhouse/docs/design/overview-stack.md#p6--tide-on-the-stacked-wheelhouse-host)
use a trusted launcher and disposable workspaces. It knows the slots,
passes descriptors and controls grants. The [local session trial](wheelhouse/docs/design/overview-stack.md#tide-startup-and-display-ownership)
now exercises both startup orders, fan-out, revocation and a fresh grant
after restart. A separate camera grant feeds a native Wheelhouse tab.
The initial launcher relays requested frames to a private Jackstay
publisher. In the [continuous trial](wheelhouse/tools/prism-overview/CAMERA.md)
the launcher hands over a descriptor. The producer owns rendering and
a stable publisher owns the tab connection through replacements.
This lets a new renderer start while the previous one is still useful.
A partial frame cannot commit a change. Revoking the live source
clears its image even if the replacement has yet to deliver.
A normal session cannot yet
perform the following exchange unaided.

```mermaid
sequenceDiagram
    participant W as Wheelhouse
    participant S as Session coordinator
    participant T as Tide
    W->>S: Offer selected terminal views and request a fleet view
    T->>S: Join with scoped invitation or existing connection
    T->>S: Offer fleet view and request permitted display sources
    S->>W: Resolve and authorise specific terminal incarnations
    S->>T: Request fleet output for this viewer
    W-->>T: Granted terminal frames
    T-->>W: Fleet frames on an independent publication
    T->>S: Change desired size and cadence
    W->>S: Revoke one terminal
    S-->>T: Invalidate that binding and clear every placement
```

The coordinator is a role. It can live in either host or a separate
process. Supply the first contact through a direct object, inherited
channel or existing service binding. Authenticate the joining peer and
limit its invitation. Either side may join first. Exchange offers before
waiting for data so two consumers cannot deadlock waiting for the other's
first frame. A missing optional input gets an empty placement. Report
unsatisfied mandatory dependencies before launch.

Track dependencies between **outputs**. Terminal → fleet camera → host tab
is useful. Feeding the tab back into that camera would recurse. Resolve
aliases and validate the proposed graph as one change, including concurrent
rebinds. When ancestry is unknown, restrict composition to verified leaves.
Keep deliberate delayed feedback outside the first experiment.

A source may appear twice in one view. Share a subscription only when
identity, grants and requirements allow. Aggregate demand across visible
placements and observers. Closing one inspector must not starve another.
Viewport hints back to the producer, a separate video publication in the
opposite direction and the right to inject input are three different things.

## Replace one implementation while the rest runs

1. Keep the subject, occurrence, selected branch and clock in their owners.
   Give every running provider and attachment a generation. A reused name
   cannot make an old frame current.
2. Prepare a candidate on a permitted snapshot within a bounded budget.
   Keep it read-only. Compare output, intent and cost. Never duplicate a
   side effect during shadow execution.
3. Revalidate grants and dependencies. At a frame boundary switch the
   output, hit map, labels and action routing together. Give only one
   implementation authority to commit actions. Cancel outstanding gestures
   if their targets cannot survive the switch.
4. Reject late results from the old generation. Retire leases after readers
   and GPU work finish. On failure retain the old implementation only while
   still authorised. Revocation clears cached images and pending input
   immediately, even during rollback.
5. A stateless renderer can rebuild from the latest snapshot. A simulation
   needs a versioned checkpoint, replay or an explicitly visible reset.
   Decline a seamless switch if none is safe.

Native code linked into a process shares its privileges and fate. Trial
untrusted generated code in an appropriately restricted environment. A
future native loader or Wasm host could serve several applications. Leave
its home open until two consumers need the same loading, versioning and
cleanup behaviour. Do not require a loader, registry, network hop or
serialization for an ordinary in-process view.

## What would convince us?

| Trial | Change one variable | Failure to look for |
|---|---|---|
| Wheelhouse overview | Replace the renderer during descent with a delayed candidate. Repeat with the same subject under two parents. | A label activates a different occurrence, selection resets or both implementations handle a click. |
| Tide | Start either peer first, attach a second viewer, revoke a source and restart it under the same name. | Private slot assignments leak into the common API, cached pixels return or the unrelated view stops. |
| Orbit | Use the same session operations for a performance source and a visualiser. Return a scene, request a second signal and change implementation mid-phrase. | A terminal or window ID is required, a transient disappears, the clock restarts or simulation advances twice. |

Run the same action trace first in process, then over a local process
boundary where useful. Include failed admission, cancellation, producer
death and a slow consumer. Compare semantic results and matched captures,
then measure startup, idle allocations, bytes moved, retained memory and
tail latency. Record deliberate differences. The trials can falsify the
design before we commit to a general runtime or automatic placement policy.
