# Building new capabilities inside running applications

**Cross-project proposal · December 2026 · suggested focus from mid-January to the end of February 2027**

[Track progress and attach evidence in Flotilla #5001](https://github.com/flotilla-org/flotilla/issues/5001).

How long does it take an agent inside a running application to make something useful appear there, let the user interact with it, and change it again without restarting the application?

Measure that whole journey. Include the cost of the experiment failing while someone is using the application. The most revealing moment may come when the user changes their mind halfway through.

## Two stories to design against

**A question inside Wheelhouse.** Several agents are working across projects. “Which groups have been waiting for me since I last looked?” The agent finds the available facts and builds a small compiled panel. The user can open a workspace from it. They ask for a second view grouped by host. During compilation they select a different workspace. The replacement must respect that newer choice. If the source lacks a last-seen timestamp, show that uncertainty and ask the source owner for the missing fact.

**A visual during a performance.** A DJ has three minutes before a likely transition. An agent reuses a water scene, adds geometry that responds to a fader and proposes a small touch control. It previews against recorded cues on spare compute. The DJ changes tracks. The director can keep the current scene, abandon the candidate or use it later. An approved switch takes effect on the performance clock. Audio continues through every outcome. This is a proposed Orbit and Prism exercise, with neither project required to build Wheelhouse.

```mermaid
sequenceDiagram
    actor User
    participant Host as Running host
    participant Agent
    participant Trial as Isolated candidate
    User->>Host: Ask a question in context
    Host->>Agent: Selected IDs, available facts, allowed actions
    Agent->>Trial: Build and launch with a budget
    Trial-->>Host: Preview and capability request
    User->>Host: Change selection while the build runs
    Host->>Trial: Supply current snapshot and recent changes
    alt Ready and allowed
        Host->>Host: Change active version at a known boundary
        Host-->>User: Interactive view with the new selection
    else Late, denied or failed
        Host-->>User: Keep current view and explain the gap
    end
```

## What already exists

Follow the project links before proposing new interfaces. Each row separates an existing starting point from a question for this campaign.

| Starting point | Question to test |
| --- | --- |
| [Binnacle Items and Structure](../binnacle/CONTEXT.md#items-and-structure) describe facts, relations, groups, paging and ordering. | Can a small view follow a selected item through several placements without opening every group? |
| [Wheelhouse](../wheelhouse/CONTEXT.md) owns workspace interactions and its native GUI. [Presentations](../wheelhouse/docs/design/presentations-prototype.html) explores alternative layouts. | Can a component join a real session and use normal focus and activation? The HTML is design evidence only. |
| [Jackstay](../jackstay/README.md) moves local buffers with leases and synchronization. [Publication discovery](../jackstay/docs/design/publication-registry-and-graphs.md) is a discussion. | Can a producer attach, resize, fall behind and disappear while the consumer stays responsive? |
| [Tender](../rigging/crates/tender/src/lib.rs) publishes services and carries streams. | Where should a component run and who selects the instance? Which traffic needs a different transport? |
| [Porthole](../porthole/README.md) exposes scoped desktop operations including capture. | When is an existing app surface sufficient? Can a user withdraw just one grant? |
| Orbit and Prism experiments outside this baseline include native scenes, timed replay and a Wheelhouse preview trial. | What belongs in a shared graphics library? What must remain an application decision? |

The rest of this note describes proposed behaviour. The diagrams express responsibilities. A box need not become a process, a crate or a new service.

## Compose at the appropriate level

```mermaid
flowchart TB
    App["Host owns intent, policy, clock and focus"]
    Source["Item source"] --> Group["Binnacle Structure"]
    Group --> UI["GUI toolkit and presentation"]
    Group --> Scene["Spatial layout and Prism scene"]
    App --> UI
    App --> Scene
    UI --> Draw["Shared drawing, typography and GPU resources"]
    Scene --> Draw
    Draw --> Display["Host presentation"]
    Producer["Independent component"] --> Surface["Surface or data publication"]
    Surface --> UI
    Surface --> Scene
    Producer -.-> Spatial["Proposed geometry or field contribution"]
    Spatial -.-> Scene
```

| Contribution | Smallest useful contract | What proves it works |
| --- | --- | --- |
| Facts and actions | Stable item IDs, source revision, fields, relations, permitted intents | Regroup and open the same underlying workspace from two placements |
| Surface | Format, size, colour, readiness, lifetime and optional input region | Resize a live panel and remove its producer without stale input or retained frames |
| Geometry | Asset identity, units, coordinate space, transforms, bounds and materials | Independent objects share a camera, occlusion and a moving shadow |
| Simulation | Tick, field access, authority, reset and contact events | One object displaces another component's water, including after a camera switch |
| Audio and controls | Source time, sample or event format, routing, discontinuities and deadlines | A short control edge survives a slow display, and a missing visual never blocks sound |

Use the shallowest integration that delivers the interaction. A surface is a useful permanent option for a foreign renderer. Geometry, fields and audio above are design questions. Verify available Jackstay track types before depending on them.

### One item, several presentations

```mermaid
flowchart LR
    W["Workspace 13"] --> P["Project membership"]
    W --> H["Host relation"]
    P --> A["Group by project"]
    H --> B["Group by host"]
    A --> L["Choose a layout per level"]
    B --> L
    L --> Wall["Wall with nested cards"]
    L --> Globe["Globe with project regions"]
    Wall --> Pick["Pick placement and item ID"]
    Globe --> Pick
    Pick --> Focus["Host resolves workspace 13"]
```

The source owns the facts. Binnacle owns the Structure, including missing values, copies and aggregate counts. Follow each group's narrowed query as far as needed. Keep the selected item ID distinct from the path the user entered. A Profile changes appearance and layout. Changing the grouping changes the Structure. Fix deficiencies in the shared grouping engine there. Keep workspace activation in Wheelhouse.

A sparse globe with four flat panels exposed a limit of the first experiment. Try placing projects as regions, their convoys within them and previews only where readable. Check the same ordered IDs against a conventional view and a second dataset such as music crates. Avoid a special grouping algorithm for each projection.

## Separate execution from communication

```mermaid
flowchart TB
    Contract["Component inputs, outputs, versions and requested rights"]
    Contract --> Local["In process"]
    Contract --> Guest["Wasm guest"]
    Contract --> Child["Separate local process"]
    Contract --> Peer["Remote worker"]
    Local --> Borrow["Borrowed data or shared GPU resources"]
    Guest --> Imports["Explicit host imports"]
    Child --> Lease["Local publication and leases"]
    Peer --> Route["Service route and negotiated transport"]
    Borrow --> Host["Host validates and schedules the contribution"]
    Imports --> Host
    Lease --> Host
    Route --> Host
```

Start with an ordinary compiled child process and one local publication. Keep transport choices out of authored scene logic. An in-process implementation can use ordinary function calls. A Wasm experiment must name the permitted imports and resource limits. Native libraries share the host's trust and failure domain. A remote worker needs its own resource ownership and clock mapping. A pointer or native texture handle cannot identify a resource on another machine.

Separate low-rate control messages such as discovery, capability negotiation and activation from high-rate data such as frames or samples. Retain the producer's representation where practical. Check the existing [Jackstay bridge](../jackstay/docs/design/bridge.md) and [presentation demand proposal](../wheelhouse/docs/design/jackstay-presentation-demand.md) before extending either side. Investigate Tender for endpoint access and placement coordination. Leave transport, registry ownership and packaging open until two placements expose the differences.

### Minimum information to exchange

- **Identity.** Stable component and instance IDs, build digest, schema version and generation. Keep user settings outside transient process state.
- **Resources.** Required and optional inputs, output formats, clock domain, useful size and update rate, maximum queue and memory budgets, and a cheaper fallback.
- **Authority.** The host grants only the named operations. A preview can read a recorded or scoped input. Launching it grants no desktop capture, keyboard injection, audio output or mixer control. A child process alone provides no security boundary.
- **Lifecycle.** Ready signal, snapshot version, accepted changes, cancellation, drain and release. Explicitly declare what can be replayed and what must never run twice.

These are questions for the first two consumers. Prefer existing project types over introducing a universal manifest up front.

## Replace a component without losing the user's place

```mermaid
stateDiagram-v2
    [*] --> Current
    Current --> Preview: Build candidate alongside current
    Preview --> Current: Cancel or exceed budget
    Preview --> Ready: Catch up to source revision
    Ready --> Current: Grant revoked or intent changed
    Ready --> Switched: Commit generation and input owner together
    Switched --> Recover: New owner fails
    Recover --> Current: Restore compatible state or host fallback
    Switched --> Stable: Confirm output and retire previous leases
    Stable --> [*]
```

1. Capture a small snapshot and a cursor into ordered changes. Keep the original implementation serving the user. Bound compilation and preview work separately from the active scene.
2. Warm the candidate on a fixture or a read-only feed. Replay changes since the snapshot. On a gap, re-snapshot or abandon it. A fader briefly cut and restored must survive even if both display samples show the same value.
3. At a named boundary check current intent, grants and resource budgets again. Atomically change which generation may issue effects. A visual crossfade can show two outputs while only one owns input. Cancel any outstanding pointer captures that cannot transfer.
4. Reject delayed messages from retired generations. Stop further access on revocation. Release resources after outstanding readers finish. Rollback restores a working implementation with current state and current permissions. Never replay an external action to reconstruct a picture.
5. Log the build, input revision, proposed action, actual commit time, generation, outcome and reason. Retain an authorised fixture or digest appropriate to the data. Replay the decision without an agent or access to the original devices.

## Graphics and input choices we can defer

Keep Slang as shader source. Keep working native paths available. Let the GUI toolkit and Prism consume shared text and drawing services independently. Evaluate shared frame planning separately from choosing a GPU API.

A useful comparison is the same mesh and text through Wheelhouse's native renderer and a Rust wgpu implementation. Compare bindings, colour, glyph coverage, cold compilation, CPU encoding, GPU work, presentation intervals and input latency. Preserve native texture import, synchronization and display timing where needed. Shader translation alone proves none of the display behaviour. Test small text at normal scale and on a rotating panel before choosing raster atlases or vector rendering for each use.

For touch, trace physical contacts into the platform adapter before relying on injected events. Preserve contact identity, timestamp, capture and cancellation through the portable interface. Check that a two-finger gesture cannot finish as a workspace activation. Host input, rendering and process boundaries can evolve separately.

## Suggested campaign

```mermaid
flowchart TD
    Baseline["Mid January · baseline and starter"]
    Baseline --> View["Local compiled panel"]
    Baseline --> Identity["Binnacle focus and placement"]
    Baseline --> Budget["Replay, grants and budgets"]
    View --> Replace["Early February · live replacement and rollback"]
    Identity --> Replace
    Budget --> Replace
    Replace --> Location["Second host or execution location"]
    Replace --> World["Shared geometry and interaction"]
    Location --> Review["Late February · compare evidence and decide"]
    World --> Review
```

These windows are provisional. Move them as evidence arrives. A useful first result is a complete local replacement even if the distributed work takes longer.

| Window in 2027 | Deliverable | Evidence to attach to the tracker |
| --- | --- | --- |
| 18–24 January | Record a baseline. Make the smallest useful compiled component easy to build, launch and remove from a clean checkout. | Commands, source revision, dependencies, idle cost, cold and warm time to first useful output |
| 25–31 January | Attach the panel, use real host focus, switch grouping and keep an independent view working. | Record a running-host interaction and the same actions against a deterministic fixture |
| 1–7 February | Replace a component while work continues. Exercise cancellation, failure and rollback. | Timeline of generation, selection, input owner, late messages and outstanding leases |
| 8–21 February | Try another execution location and a second consumer. In parallel try geometry sharing with a simple surface fallback. | Compare changed code, bytes transferred, latency, memory and which features survive. Show real occlusion or physical interaction |
| 22–28 February | Reproduce from a clean environment with a fresh agent. Review where effort was spent. | Link evidence and remaining gaps. Decide what to share, defer or remove |

### Review checklist

- What did the agent have to learn, write or rebuild? Could a second agent reproduce the result using the checked-in instructions?
- Compare the unchanged host, preview, active replacement and recovery on the same input. Include missed presentations, p95 and p99 latency, worst stalls and retained memory after repeated swaps.
- Force an invalid build, slow producer, lost peer, stale change, duplicate input, denial and removal during interaction. Which component owns recovery? Is the user still in control?
- Show what an actual user saw. Label synthetic data, simulated timing, standalone renders and physical device evidence separately.
- Record limitations in the owning project. Keep a workaround in the experiment only long enough to establish what the shared component needs.

### Coordination

Start with [service distribution and selection](https://github.com/flotilla-org/flotilla/issues/4715), [Jackstay integration](https://github.com/flotilla-org/flotilla/issues/1006), [network publications](https://github.com/flotilla-org/jackstay/issues/140), [publication tracks and audio](https://github.com/flotilla-org/jackstay/issues/108), [Wheelhouse presentations](https://github.com/flotilla-org/wheelhouse/issues/978) and [the overview](https://github.com/flotilla-org/wheelhouse/issues/976). Keep implementation decisions in the relevant projects. Use the cross-project tracker for dependencies, shared demonstrations and unresolved trade-offs.
