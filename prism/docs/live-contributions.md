# Adding to a running world

Proposal and roadmap review against Flotilla `3255762c`. The audience scenario
is a long-term design test. The first experiment uses trusted local content.

**Can someone who did not write the host invent a new relationship between
two things on stage, rehearse it offscreen, bring it in on cue and withdraw it
without rebuilding the host or interrupting the performance?**

## A performance with several possible futures

A DJ might play a track with a space-travel vocal twelve minutes from now.
The director has two plausible routes through the set. Both use racing cars.
An agent proposes a moth that flies over the incoming car. Its wings respond
to that deck's bass. As the deck takes over the mix the audience camera
approaches the moth until the pattern on its wings becomes the next world.

The new work might consist entirely of placement, signal bindings and a
camera move. The car author need never anticipate a moth. The moth author
need never understand a DJ mixer. The composition author needs to understand
enough of both to decide what the relationship means.

The DJ loops, changes track or takes manual control. The performance must
continue even if every proposal misses its cue. A useful wing effect can
survive in the library without the original track or camera move.

## Who integrates the pieces?

| Responsibility | Decision |
| --- | --- |
| Producer | Owns its observations or simulation, local coordinates, named anchors and offered representations. |
| Composition author, human or agent | Binds specific occurrences, translates units and meanings, and specifies behaviour when an input disappears. |
| Director | Chooses among rehearsed alternatives under the current budget and intent. Can delegate a camera for one shot while the rest of the world continues. |
| Host | Authorises access, validates the composition, runs its bindings, commits changes at a named tick and can revoke them. The current show can run with the director offline. |
| Prism | Prepares shared state and renders each observer with its own lens, history and detail budget. |
| Jackstay, where needed | Could convey resources and updates across a boundary with explicit lifetime and completion. The meaning of a landing or a musical drop belongs with the participants. |

A remote simulation could supply poses to a local renderer with its own
material code. The same binding should also work with a local source. Avoid
one network call per object, per draw or per observer. Send reusable resources
once per revision and publish bounded updates against them.

### Share only what the interaction requires

| Promise | Minimum agreement | What remains outside it |
| --- | --- | --- |
| Show a monitor | Frame, colour interpretation, timestamp and retirement | No scene geometry |
| Hover over a car | Stable occurrence and generation, local pose, axes, units, clock and validity | No shared physics |
| Pass behind the windscreen | Common lens, depth convention and pass order, including transparency | No automatic shadow, reflection or collision |
| Cast a shadow or appear in water | Stock geometry or corresponding light and capture passes | No need for identical surface shaders |
| Land on the roof | Contact surface, relative velocity, fixed step and one authority for each body | Two independent writers cannot both decide the final pose |
| Flee a crash | Agreed event or adapter that infers one, with provenance | No universal definition of a crash |

Custom shaders can coexist. A procedural surface must project its hits into
the host depth range, leave misses alone and relinquish any sky it does not
own. A finished colour image with depth can help occlusion from that lens.
It cannot reveal the hidden side on a new camera move. Offer a screen,
an authored transition or decline the shot if that is all the source can
supply. Reserve exclusive roles such as sky and final grade explicitly.
Transferring a lens does not transfer simulation, input or presentation.

## What crosses the creative boundary?

Keep five records distinct. The fields below are questions for a trial,
not a stable wire format.

1. **Brief.** What might happen, when is the last useful delivery time,
   what inputs and assets may be shared, and what time, memory and visual
   constraints apply? Include a short replay, an alternative and a cancellation.
2. **Proposal.** Which versioned assets, mappings, seeds and optional code
   implement it? Declare inputs, outputs, requested roles, fallback and
   author or licence information. Give each placement a separate identity.
3. **Rehearsal.** Which exact revision, input trace, device, resolution and
   cameras produced the preview? Retain measured costs and failure results.
   A preview can be attractive and still fail the host budget.
4. **Admission.** Which revision may run here, with what capabilities,
   expiry, resource limits and fallback? Recheck on device or policy change.
5. **Committed cue.** What actually entered, at which source tick and epoch,
   under whose authority, and when was it replaced or withdrawn? Record
   overrides and the chosen fallback so replay needs no agent or live vote.

```mermaid
flowchart LR
  B[Brief and replay] --> P[Candidate revisions]
  P --> R[Isolated rehearsal]
  R --> H[Host validation]
  H --> A[Eligible choices]
  A --> D[Director or operator]
  V[Audience preference] --> D
  D --> C[Commit on cue]
  C --> W[Running world]
  W --> L[Record actual outcomes]
  H -->|late or rejected| K[Keep current show]
  W -->|revoke| K
```

Budget generation separately from running the result. A contributor can
spend minutes on a powerful machine and produce a cheap local effect.
Measure the combined show, including overlap during transitions, uploads,
cold compilation, GPU memory and frame-time tails. Bound speculative work
and cancel it before sacrificing the live frame. Never wait for an agent,
a remote producer or a vote on an audio or presentation deadline.

## Roadmap changes

The earlier engine waves put evaluation, fields and lighting first, followed
by animation, temporal rendering and environment work, then scale and
composition. Keep those investigations. Move a small composition test and
its resource limits to the front so they guide what we extract.

### 1. Make a relationship authorable and replayable

Start with [Helm's two placements](../tools/helm/README.md) and the
[scalar graph](../crates/core/src/signal.rs). Give a second author a short
inventory of anchors, signals, units, permitted roles, example bindings and
a replay. Have them use the same source twice, change only one occurrence,
and switch between two interpretations without a new host mode. Replace
the source while the old occurrence still has a pending pick. Reject stale
input. Repeat with an unrelated object before promoting shared machinery.

Keep observations separate from derived estimates and artistic choices.
For Orbit, publish independent deck positions, grid confidence, band energy
and known mixer state. Label estimated contribution and unknown faders.
Use fast energy for wings and sustained dominance with hysteresis for a
camera. Replaying a seek must not invent a new attack. A composition can
choose to hold on silence. These policies belong outside Prism Core.

### 2. Rehearse and replace during the same performance

Run the candidate on an isolated replay through the same implementation
used live. Start with an existing trusted layer and a replaceable recipe.
Use [pending pipeline jobs](../README.md#preparing-a-later-scene) for warmup.
Prove one simulation with two independently paced views. Compare the live
baseline with rehearsal running and with both alternatives resident.
Exercise late readiness, a loop, a lost source, manual camera takeover,
a dropped viewer and a failed replacement. Keep the old route available
until the new one is ready. Retire resources after their last consumer.

Require a normal-speed take, a trace of decisions and displayed frames,
and replay without the authoring process. Check unchanged paths for
regressions. Judge intentional visual changes in motion. Measure displayed
gaps, input latency, peak residency and recovery time on the target host.

### 3. Change delivery while preserving the relationship

Move only the pose producer to another process. Keep geometry and shading
local. Repeat with a second host and a different clock rate. Compare
against the local run and the [Loom surface path](../tools/ambient/README.md).
Add geometry or field transport only when the pose experiment demonstrates
what cannot be expressed. Use [Prism layers](../LAYERS.md) to test a custom
depth-writing object under two cameras before promising arbitrary shaders.
Keep runtime choice, including native, WASM or script, open.

Continue contact, lighting, character work and weaker-device trials alongside
these steps. Use each new authored scene to expose missing common operations.
Keep [scene quality](https://github.com/flotilla-org/flotilla/issues/5562)
and [platform work](https://github.com/flotilla-org/flotilla/issues/5467)
independently reviewable. Avoid requiring a full game engine in every host.

### Later. Audience agents and distributed creation

A livestream could publish a bounded brief to audience agents. They spend
their own compute and return alternatives, or collaborate on characters,
behaviour and scenery. Viewers could rank eligible previews. The performer
can veto any choice. A winning motif might recur in later shows or each
viewer might choose a private lens on the same performance.

Start with curated assets and restricted recipes. Share only released or
synthetic inputs. Keep private libraries, workstation data, credentials and
unannounced set choices out of public briefs. Treat submitted previews and
code as untrusted. Require independent validation, moderation, attribution,
resource limits and revocation before public trials. A vote confers no
execution rights. Open questions include isolating GPU work, verifying that
a preview represents the delivered behaviour, and deciding what a replay
may retain when a contribution is withdrawn.

## First result · one data document in two hosts

[Activity](../examples/activity.json) applies a weighted blue tint. The author
sets the response curve and strength. Each host supplies the meaning and
scope of activity. The [compiler](../crates/core/src/mapping.rs) resolves
named inputs, units, destinations and weighted pages without a GPU. The
[native rehearsal worker](../crates/world/src/rehearsal.rs) reads a trusted
local file of up to 64 KiB at startup and on directory events. Enable the native `rehearsal` feature and publish by atomic rename. The host
tries to take a complete mapping at its next evaluation. Invalid edits and
missing files leave the last accepted one running. Publish
`{"bindings":{}}` to withdraw the tint. An idle view can wait until its next
projection. This path neither wakes the host nor schedules a musical cue.

| Signed macOS host | Input and output | Replay evidence |
| --- | --- | --- |
| Orbit with ORBIT_PRISM_RECIPE | Reference beat phase drives full canvas dye. This is a periodic control, independent of audibility. | At held phase zero, rejection and restoration matched the active 1160×576 canvas exactly. Neutral differed by mean absolute RGB 74.8, 21.4, 29.6. Separate linked Nightbloom regression exercised silence, A, A+B and B. |
| Wheelhouse with WH_PRISM_RECIPE | Working status drives each spatial beacon body. The host retains grouping, hit tests and status markings. | Native scripted 3D Scatter matched active after a bad destination and stock after withdrawal and resize. With the option unset all eight sampled overview regions matched the previous build. |

Both variables take a local file path. Leave them unset for normal use.
From wheelhouse run `python3 -B tools/prism-overview/verify-recipe.py "$(mktemp -d)"`
with the Prism-enabled binary built. Orbit's MAPPINGS.md documents the
signed replay. The Wheelhouse occurrence test repeats a workspace on two
branches, changes one appearance and checks the hit map. The default
wheelhouse-ffi tree without features excludes Prism and wgpu. Prism Core
also checked for wasm32-unknown-unknown.

The scalar recipe covers values. Helm supplies placement identity, named
anchors and source replacement separately. Keeping these responsibilities
apart let the application trials reuse the scalar graph without inheriting
a boat, a mixer, a shader or a transport.

## Evidence against the three stages

| Stage | What ran | Boundary |
| --- | --- | --- |
| 1 · Author | [Helm Pool](../tools/helm/AUTHORING.md) exercised two separately authored pairs, repeated sources, replacement under pending picks and rewind. All 24 local and child captures matched. The fixed half stayed unchanged. | The host supplies the glider and validates its anchor vocabulary. Wheelhouse beacons above exercise unrelated objects. |
| 1 · Interpret | Orbit companion commit 8e72c5c0 in orbit/tools/prism/MAPPINGS.md records four signed synthetic runs. Slipstream wings use fast attack. Camera bias waits for sustained contribution. Nightbloom held focus through silence. A seek produced zero attack. | Mixer contribution is an estimate. Grid support is diagnostic. Real hardware calibration and the cropped wing tips in Mix remain open. |
| 2 · Replace | [Native Helm show](../tools/helm/SHOW.md) rehearsed on the GPU while the original continued. The host held A past B’s missed cue, rejected invalid and over-budget input, changed lens manually, looped, lost and restarted the source, retired a viewer and withdrew. Recorded decisions replayed without proposals. | Twenty launches measured the cost. Four failed strict display timestamp ordering. Native view teardown exceeds a frame. The trusted local worker has no isolation against malicious code. |
| 3 · Deliver | [Pose transport and Loom comparison](../tools/helm/TRANSPORT.md) exercised a separate producer and a 24 fps film host. [Depth experiment](../tools/helm/SHOW.md) tested analytic geometry under two cameras and four depth configurations. | Shared model knowledge enables local relighting. Loom supplies a finished surface. The analytic object still lacks shadow and reflection passes. |

Keep timing and interaction as release gates. First investigate view
teardown and display ordering, then reduce preview residency and repeat
under prolonged load. Keep broader lighting, character and device work
independent. These experiments require neither a plugin runtime decision
nor changes to the public Jackstay protocol.

## Integrated wave review

This local stack starts at Flotilla 711a591b. Orbit b9267ef3 pins the
four crate trees at b4d75ee6. Run Orbit's
`python3 orbit/tools/prism/flotilla.py --check --checkout /path/to/flotilla`
to verify those trees and the packaged snapshot. The remaining Helm work
changes neither engine trees nor the Orbit pin. Wheelhouse without the
optional renderer has no Prism or wgpu in its wheelhouse-ffi dependency
tree. The mapping code also checks on wasm32-unknown-unknown.

### A · Host integration

* Signed macOS Wheelhouse ran the 111-row 3D Scatter fixture in stock,
  recipe, recipe, stock order. Of 630 warm host iterations per run, none
  exceeded 16.67 ms. The four p95 times were 11.31, 11.37, 11.21 and
  11.23 ms. Subtracting each event wait before computing p95 gave 3.35,
  3.40, 3.29 and 3.34 ms. These are host loop measurements. Cold phase
  peaks reached 180 ms. The first comparison with the previous release
  missed one of eight frames while the older scene was starting. The
  repeat matched all eight full frames. Invalid replacement retained the
  active recipe and withdrawal restored stock.
* Signed Orbit ran silent synthetic two-deck trials at 1135×464 on a
  100 Hz display. Four held views matched. Moving comparisons were at
  different source times. Stock/music/music/stock p99 positive display
  intervals were 80/80/70/50 ms and 70/100/60/80 ms on repeat. Peak was
  170 ms. The VM remained busy even with project builds paused. Keep
  the toggle experimental and repeat on a quiet host. Orbit 933eb73f,
  orbit/tools/prism/MAPPINGS.md, records counts including zero stamps.
  The Mix crop and physical mixer calibration remain unresolved.

### B–D · What a third author can actually supply

[Helm's timed run](../tools/helm/SHOW.md#live-file-offers-in-the-scheduled-host)
uses the interactive rehearsal checks. A file created after launch
supplied new geometry. Recorded commits replayed without the author,
matching all 24 sampled views. A zero time allowance kept the original.
All 23 earlier reference captures matched the new binary. A separate
concurrent run failed to acquire a drawable. The serial rerun passed.
A disappearing surface still needs a recovery test.

The [cost comparison](../tools/helm/SHOW.md#repeated-native-measurements-on-m4)
supports reusing compiled work for rehearsal. It leaves startup ordering
and window destruction open. Keep both experiments opt-in.

[Independent objects](../tools/helm/SPATIAL.md) use the host's moving
mount, shared mesh lighting, depth and picking. They passed two-lens
interaction and cover checks. Shot Viewer reproduced ten sampled views
across two cameras with local and child poses. The host still knows the
model and material vocabulary. No arbitrary shader or plugin crosses
a process boundary. Shadow and reflection quality need dedicated image
tests. Wheelhouse and Orbit exercise their own mappings. Neither imports
Helm's scene or its scheduled director.

## Intake and remaining work

Record an experiment's consumer, replacement boundary and acceptance
check before considering it integrated. These are separate decisions.

| Consumer | Usable today on this branch | Next acceptance check |
| --- | --- | --- |
| Wheelhouse overview | Optional activity tint via a private file. The host supplies placement identity. | Hold a validated alternative until a named overview revision. Prove two different observers adopt together and stale taps stay invalid. |
| Orbit Stage | The companion player has deck estimates, camera focus and a canvas mapping. Its next pin must explicitly enable the World rehearsal feature for native Stage. | In the redesigned signed player compare held and moving inputs. Check silence, seek and a real crossfade. Preserve the UI branch's placement of controls. |
| Helm and Shot Viewer | Local rendering with replaceable geometry, private pose pipe and recorded decisions in the scheduled host. | Record unscripted interactive edits, replay without the author, and hold the same visible object across a source restart. |
| Linked Nightbloom, Loom and Tide | Finished frames have their own delivery paths. Helm sends predictable pose blocks. | Feed unpredictable observations with source epoch and validity. Compare complete frames with local pose rendering under the same demand. |
| Shared renderer | Companion pipeline reuse and native window teardown are measured separately. | Trace the native close, failed acquisitions and duplicate startup stamps. Repeat on a quiet host with a slow second observer and repeated replacements. |
| Creative integration | Racing and the moth have separate authors. | Place a new moving object on either car by named anchor. Verify occlusion and reflected light from two lenses, then hand off one camera on sustained dominance. Exercise withdrawal mid-transition and loss of either input. |
| Renderer programme | Prior scenes and isolated extensions remain available. | Try Fathom and Resonance through one pass contract. Document depth, sky, history and lighting ownership. Recheck the empty path and evaluate intentional changes in motion. |

The shared worker now watches a directory and rechecks the candidate
after preparation. A newer observed revision invalidates pending work,
including when its replacement fails. Active state belongs to the host.
An edit is a replacement request, not proof that a cue fired. Only the
host can record that. Keep replayable decisions separate from file events.

For a future spatial trial, first share just one epoch, a local transform,
a stable occurrence and its validity. The producer owns motion and the host
owns placement, input and optional camera direction. Request a richer
representation only when the shot needs one. Do not make every background
depend on a physics solver or every host on Prism.
