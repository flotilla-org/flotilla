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

### Next integration trial across the five waves

[Follow the Moth from Slipstream into its own world](scene-handover.md).
Use the same performer to connect two independently directed scenes.
Then leave it behind and continue through a third world. The
[onward route](scene-handover.md#the-onward-route) distinguishes a
camera exercise from a sequence with independently authored departures.
Change the order of the remaining work while keeping the
[original acceptance checks](#intake-and-remaining-work).

| Wave | Change to the next integration step |
| --- | --- |
| 1. Review and inventory | Record which placements offer close-up geometry, which can draw a requested lens and which only supply frames. Keep this in the existing review stack. |
| 2. Shared decisions | Record object lifetime separately from camera authority. Identify the affected view, deadline, committed tick, cancellation and return. Exercise a second observer that stays with the race. |
| 3. Native delivery | Measure warm overlap and last-reader retirement during a real switch. Keep the existing motion channel until a measured need for a richer representation appears. |
| 4. Spatial authorship | Prioritise a matched approach, change of environment and departure over another standalone scene. Prove it locally before changing process placement. |
| 5. Renderer convergence | Test two placements of one pose, independent lens history and lighting continuity. Continue Fathom and Resonance work in parallel as a separate test of shared simulation inputs. |

Keep transition policy in the composition. Avoid a universal scene format,
a required agent runtime or new requirements for Wheelhouse's ordinary
2D views. Revisit the shared API after a second independent pairing.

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

| Consumer | Starting capability | Acceptance check |
| --- | --- | --- |
| Wheelhouse overview | Optional activity tint via a private file. The host supplies placement identity. | Hold a validated alternative until a named overview revision. Prove two different observers adopt together and stale taps stay invalid. |
| Orbit Stage | The companion player has deck estimates, camera focus and a canvas mapping. Its next pin must explicitly enable the World rehearsal feature for native Stage. | In the redesigned signed player compare held and moving inputs. Check silence, seek and a real crossfade. Preserve the UI branch's placement of controls. |
| Helm and Shot Viewer | Local rendering with replaceable geometry, private pose pipe and recorded decisions in the scheduled host. | Record unscripted interactive edits, replay without the author, and hold the same visible object across a source restart. |
| Linked Nightbloom, Loom and Tide | Finished frames have their own delivery paths. Helm sends predictable pose blocks. | Feed unpredictable observations with source epoch and validity. Compare complete frames with local pose rendering under the same demand. |
| Shared renderer | Companion pipeline reuse and native window teardown are measured separately. | Trace the native close, failed acquisitions and duplicate startup stamps. Repeat on a quiet host with a slow second observer and repeated replacements. |
| Creative integration | Racing and the moth have separate authors. | Place a new moving object on either car by named anchor. Verify occlusion and reflected light from two lenses, then hand off one camera on sustained dominance. Exercise withdrawal mid-transition and loss of either input. |
| Cross-world direction (linked trial) | A signed Orbit study follows the Moth into the sanctuary and looks through an iris into a separate archipelago. The optional causeway arch reveals the continuing race before return. Four race monitors stay in the same canvas. | Verify separate windows, cold admission, independent retirement and another matched object. [Trial and evidence](scene-handover.md). |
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

## Five-wave integration review after #5682

The acceptance checks above remain the scope. A host result only covers
the named path. The original review stack merged into main. Each later host check
below records the tested boundary independently of publication.

1. **Review and inventory.** [#5680](https://github.com/flotilla-org/flotilla/pull/5680),
   [#5681](https://github.com/flotilla-org/flotilla/pull/5681) and
   [#5682](https://github.com/flotilla-org/flotilla/pull/5682) landed as
   5dec1a3d, 6c72272a and 8528f028. The final tree matches 57f361d4.
   No companion Orbit branch was merged by these PRs.
2. **Shared decisions.** The signed [Wheelhouse pair](../../wheelhouse/crates/prism-overview/SPATIAL-COMPOSITION.md#cueing-an-activity-mapping)
   adopts at a named local preparation. Both cameras match before and
   after. A late proposal misses. The pressure and stale pick tests also
   ran on Metal. The [signed input check](../../wheelhouse/tools/prism-overview/verify-cue-pick.py)
   held a press through a regroup while two observers adopted pose 2.
   The old release did nothing. A fresh click activated the new cluster.
   Group recreation resets numbering. Orbit's independent
   integration worktree at 7ad9996b exercised changes in a signed silent
   player. Orbit ec387dd8 fixes tracking a closed strip during the
   450 ms qualification interval. The redesigned signed client exercised
   seek, silence and moving decks with opposing simulated strip levels,
   an interrupted handover, a full transfer and manual takeover.
   A later signed run at d03b4791 included the 2f150695 drawer and loop
   updates. The original verifier accepted a loading image. Orbit d0254dd7
   checks the first race draw against the opening observation. Both cabin
   choices and the empty control passed with eight seconds of warm-up.
   All six endpoint images were inspected. Under load the viewer missed
   many refreshes even in the empty control. Across four trials 154 gaps
   over 15 ms fell between Prism callbacks and six inside them. These are
   CPU intervals and cannot assign blame for individual display stalls.
   Physical mixer motion remains untested. No UI owner branch edits.
3. **Delivery and lifetime.** [Helm](../tools/helm/SHOW.md#adoptions-with-no-advance-notice)
   records unscheduled edits in the moving show and in paired interactive
   rehearsal. A [paired re-entry test](../tools/helm/SHOW.md#re-entry-after-an-independent-author-quits)
   at 111c9d51 also matched 47 operator commands and 28 readbacks after
   two malformed restarts. It holds the revision across a pose child restart. The
   child computes predictable motion. A [separate live input](../tools/helm/SHOW.md#unknown-observations-and-retirement)
   replaced it with unknown panel samples. Two expiries and three source
   generations matched authorless replay and the neutral control. No equivalent result is claimed
   for arbitrary live input, free-running OS events or Shot Viewer.
   Native close diagnostics distinguish the drawable and owning window.
   Helm f461e476 survives loss of the second drawable. Replaying seven
   changes (including a rejected edit and two withdrawals) matched 24
   captures. Injected missing acquisitions left 19 comparable views, all
   matched. Delaying the observer by two refreshes blocked the next
   foreground turn by 22–25 ms. That injection cannot quantify real OS
   stalls. Repeat on a quiet desktop. The [native delivery comparison](../tools/helm/delivery/README.md)
   matched eight images and a common request prefix using recorded inputs
   and one queue. A [second queue](../tools/helm/delivery/README.md#independent-queue)
   also matched those exports. The viewer can reuse a completed image
   without waiting and clears on disconnect. The receiver observed 590
   distinct displayed replies in one run. A 650 ms producer stall with
   a 200 ms test validity cleared the image, rejected the overdue reply
   and recovered without closing the window. Separate runs showed 551
   distinct replies in 578 active presentations on the normal path and
   460 in 497 with the stall. Repeated presentations count separately.
   A [separate publisher](../tools/helm/delivery/README.md#a-separate-local-publisher)
   delivered the same eight exposures over local Jackstay XPC. One
   viewer retained its last image during publisher replacement with a
   30 ms interval to the next new picture. Source loss and expiry were
   tested independently. This uses a prepared successor, a private
   request socket, recorded controls and a reconstructible panel.
   In nine trials with the successor already running, connecting on
   demand cost three refreshes. Attaching and drawing a neutral frame in
   advance reduced the gap to one refresh for all three warm handovers.
   That work cost 25–41 ms upfront. General state migration, hardware
   input and cold process startup remain open.

   [Repeated replacement](../tools/helm/delivery/README.md#repeated-replacement-in-one-receiver)
   then exercised five publishers in one receiver. Twelve transitions
   retained a picture, with three or four refreshes between fresh ones.
   [Live delivery](../tools/helm/delivery/README.md#live-observations-and-independently-replaced-gpu-publishers)
   now shares the observation reader with Helm. In five live trials,
   55 source textures matched exports at the actual fractional camera
   times. A delayed reply from a retired generation was discarded before
   its timeout. Both asynchronous paths briefly cleared on changes in
   validity. The cases used independent windows in sequence, one Mac
   and a synthetic writer. A common wall-clock input across applications
   and arbitrary simulation state transfer remain unproven.
4. **Spatial authorship.** The [Moth guest](../tools/moth/HANDOFF.md)
   now borrows cabin placement, host lens and depth, projected sunlight
   and planar passes. Its own authoring path remains. Orbit 1c1e9eb1
   provides a disposable signed adapter in orbit/tools/prism/stage/study.
   Both placements, withdrawal, opposing levels and camera policy ran in
   the silent player. The second lens and both depth conventions ran
   offscreen. An isolated receiver proved shadow and water transfer.
   No shadow difference was visible on the filmed dry road. A second
   author at the same anchor could overlap. Registration is local and
   opt-in. No general external geometry transport is proven.
5. **Renderer convergence.** [Fathom](../crates/fathom/README.md#an-independently-clocked-layer)
   and Orbit's Black Tide (8cf1a0ab) shared a native offscreen pass in
   both depth modes with independent clocks. The unsubstituted film at
   5, 21, 46 and 95 seconds matched exactly in a repeat forward run.
   Across the first forward and repeat reverse comparisons the largest
   count of changed pixels was 29 of 230400, with a maximum channel
   difference across comparisons of 10. Keep this variability visible.
   The native Shot Viewer also ran both paths at 1280×720 in the Orbit
   study at 3ba22afc. Tide reached about 77 submissions per second versus
   84–89 stock. The later pair at Flotilla 228a7a07 and Orbit 245b515b
   adds field replay, a moving perimeter and three lights that enter and
   leave with the guest. Height and velocity matched after rewind in
   both depth modes. A separate earlier render had a 148-channel
   discrepancy. The lit viewer reached 80 vs 96–97 stock submissions
   per second. It withdraws the layer while rebuilding long jumps.
   The independent 1440×2560 Resonance references passed the existing
   checks for all nine combinations, with largest channel differences
   of 56 for Tide and 1 each for Glass and Forge. Orbit d6945836 tested 1920×1080 in both depth
   modes offscreen. Rebuilt fields matched exactly and one camera differed
   by three channels at one level on replay. An earlier held control
   differed by 30 summed levels. The side camera exposes the flat extent
   of the plume. At Orbit c13cd05f and Flotilla 09883fc3, a native
   1080p window showed 257–262 combined frames over five seconds versus
   302–314 stock. Moving the layer thirty seconds forward took 2.22–2.27 s
   at one batch per draw. Four batches took 0.79–0.80 s but raised
   foreground p95 intervals from 20 to 30–40 ms. Keep the default.
   The long runs verified the draw schedule and foreground receipts.
   They did not compare a thirty-second field against linear playback.
   The fish receive light but no new forces. The other two studies still
   run as full-screen effects. No existing renderer can be retired yet.

The shared [Metal receipts](../tools/shot-viewer/README.md#measure-display-intervals-on-metal)
now separate acquisition and display intervals. Across four seconds
starting two seconds after first presentation, the lit view showed
316 and 305 frames versus 384 and 365 stock. A separate cost sweep lost
frames with Tide alone. The lamps alone had no clear incremental cost.
See Orbit's resonance/layer/study/README.md for the input controls and
comparison. The 100 Hz target remains open.

Do not derive a release decision from a single combined score. Keep
identity, timing, visual differences and interaction failures separately
observable. A fallback can preserve the picture while hiding source loss.

### Cross-host recheck after the window loop changes

The four local review layers through 7fde6dcc reproduce the 17ca336b
tree. The separate test merge 3759afda includes Wheelhouse #5684 and
#5686 through a1d301e5. No PR publication is implied.

* A fresh signed release on M4 passed verify-cue.py. Both windows
  adopted at preparation 3 or 5 as requested. Neither adopted the
  missed cue. The 64 phase images across four runs matched the previous
  signed captures byte for byte. This compares prepared views, not
  simultaneous physical display. All-feature prism-overview passed 67
  ordinary tests, 13 serial graphics tests and the isolated control
  study with WH_CONTROL_STUDY=1 and again with lights.
* Orbit 924693f1 includes deck-local overviews through 15d20892.
  Three signed interrupted handover runs and one play, stop and seek
  run passed with the silent adapter. Both drivers now reject an
  opening observation earlier than the first race draw. The separate
  manual lens showed the live B guest. The two simultaneous lenses and
  isolated receivers remain fixture checks.
* Orbit ed51c531 adds the missing long field comparison. In each depth
  mode, all height and velocity bytes matched linear playback after
  jumping from tick 90 to 3690, including after abandoning a longer
  reconstruction. That readback ran separately from native timings.
  Recorded rehearsal controls do not recover unobserved input.

### Independent motion and underwater lighting follow-up

* [Moth's motion author](../tools/moth/HANDOFF.md) at 2b4b2ab2 and
  Orbit 328ff84f let a signed player replace an external author and
  resume from the last accepted animation state. The renderer still
  owns the installed geometry, shaders and placement. In two remote
  trials the signed player showed 550 frames each at 1135×464 versus
  544 and 540 locally. A median 31 µs worker round trip is not an
  end-to-end latency bound. These are simulated decks. The camera
  handover and the author replacement solve different problems.
* Orbit c6d2368e bounds Black Tide's caustic projection. The visible
  results matched all 132 field comparisons and nine standalone PNGs
  on M4. Orbit 34ee4e11 with Flotilla 119bd71a compares an optional
  [shaft filter](../crates/fathom/README.md) at 1080p in Shot Viewer.
  Four launches per arm gave 62 vs 66.75 median displayed fps over
  four seconds. Local pixel differences and a 20 ms p95 in both arms
  preclude treating it as a drop-in quality or 100 Hz solution.
  Neither the filter nor the timing study changes the player default.
  The shared sheet still lacks volumetric thickness and the fish do
  not respond physically to the field.

### What the follow-ups establish before a world change

These are local integration results, separate from the merged review stack.

* [Helm and Shot Viewer](../tools/helm/delivery/README.md#late-join-across-native-hosts)
  at 2889dd6b shared an observation origin on one Mac. Both primary
  views saw the same six transitions. A suspended observer missed the
  entire neutral interval. A common expiry clock does not imply
  simultaneous presentation or cross-machine synchronisation.
* Orbit c5d64747 exercised the signed study client 3902a80ebed5 with
  simulated returns. The Moth author stopped during the incoming move.
  The object vanished while the lens continued following valid music.
  Closing the strip reversed the move. The next activation began with
  fresh motion. The camera stayed within Slipstream throughout.
* [Fathom](../crates/fathom/README.md#moving-avoidance-sources) at
  a4855dc4 and Orbit f3b06c56 sampled the same rehearsed contacts for
  avoidance, light and wave generation. Native Shot Viewer exercised
  the combination. The fish still do not sample propagated wave heights
  or send wakes back. This proves a shared cause across simulations,
  leaving state migration and world handover open.

The [combined Mac trial](../tools/helm/delivery/README.md#concurrent-publisher-and-observer-failure)
changed publishers at source ticks 188 and 288. The viewer rejected the
reply issued at 156 when it arrived at 174, before timeout. Both primary
views displayed all six states. The secondary missed neutral and first
showed one state 460 ms later than primary. Nineteen surviving Helm
captures matched offline. This tests the delivery mechanism separately
from the linked [onward route](scene-handover.md#the-onward-route).

## Later experiment — programming the generator

[Latent Space Programming](https://latent-space-programming.github.io/#how-it-works)
shows an agent iterating on code that changes a frozen generator's internal
state. Its MiniMax-H3 walkthrough is a useful reference for directing a
journey. Playback of a generated walk gives no evidence of live inference
latency. Treat this as research. No model dependency belongs in Prism.

Try a single reversible gesture. A fader opens a passage through a surface.
Record the gesture once, including a stop, reversal and seek. Give a producer
the intended opening fraction, anchor, source timestamp and expiry. Keep the
same visible boundary and contact response in the native scene. Compare a
prepared clip, cached latent samples with local decoding and speculative
generation for the next phrase. See whether a learned interior can change
while the doorway stays fixed to the world through a camera move.

Measure time to first usable output, input-to-display p95, memory, transfer,
temporal consistency and how often the result survives a change of musical
direction. Include decoding and transport. Miss a deadline deliberately.
