# Following one object between worlds

Linked experiment for the [composition roadmap](live-contributions.md).
A successful approach alone is ambiguous. The viewer needs to see the
performer in a new place, watch it leave the frame and see the receiving
world continue independently.

## The shot

In Slipstream, a mechanical moth flies over the incoming car. As that
track takes the lead, follow the moth until the dial and its moving
beads occupy the frame.
The rotor keeps turning through the next beat. Pull back to reveal the
Moth author's own world. Its camera now leads. The race is still running
in a second window. Fly back to the **current** race, or use a different
anchor to continue the journey.

The telling frame is the first one in which the audience can see past
the rotor again. The surroundings should be surprising. The rotation,
motion and response to the music should make the object unmistakably
the same one. Watch the shot at speed in both directions.

## The onward route

Keep the short out-and-back route as a registration control. It tests
whether a pose survives crossing in both directions. It cannot establish
that another author can lead a sequence of shots.

| Audience shot | Who draws it | What should remain visible |
| --- | --- | --- |
| Approach above the car | Slipstream | The dial, moving rotor and asymmetric controls. A featureless gold frame would hide registration errors. |
| Pull back inside the clockwork sanctuary | Sanctuary | The same pose on a second placement, then the rotating architecture and lights as the Moth leaves the camera's path. |
| Pass through the iris into daylight | Archipelago | Independent boat motion, reflections, a climbing flight over the islands and a descent to a causeway. The scene requires no Moth geometry. |
| Cross the gate and return | Slipstream | The race at its current tick. Keep another race lens visible throughout the trial. |

Score each join separately. The first matches a moving object. The
original study cuts at both later joins. Keep that as a control. In the
iris variant the audience sees the destination moving before the second
join. The gate variant returns through a second opening onto the running
race. Its two roads have distinct geometry. The sightline survives,
but the roads are not physically joined.

### Evidence for the second join

From 11 to 13 seconds, the islands render from the incoming camera
mapped through the aperture. The chamber samples that resolved linear
colour on a depth-tested disk behind the blades. Its lens owns the
display transform during overlap. The two scenes retain separate depth,
lighting and simulation. This gives the viewer a continuous sightline.
It does not let a hull intersect the blades or cast shadows across worlds.

Match vertical field of view, aspect, outgoing pose and velocity. The
incoming lens takes over just before near clipping, once the opening
covers the view. At 13 seconds its path continues above the water.
Inspect consecutive frames around that instant as well as the full
approach. In signed Orbit the sea was visible through the aperture at
11.75 s, the transfer was recorded at 13.008 s, and the sea occupied
the full audience lens at 13.16 s. The race continued in four monitors
in the same window. This is an opt-in linked study with synthetic decks.

### Through the causeway

At 18.5 s the arch opens onto the source camera, including its mounted
performer if active. The source world draws once on the existing encoder.
The island view sees that image through an arch fitted to the 42 facets
of the gate. As the lens approaches the plane, the entire field is
covered before returning authority to the current source camera. Other
observers can keep using the same race preparation throughout.

Two signed 1135×464 runs used an independent motion author. Both had
10 ms maximum displayed intervals around 22 s (±250 ms), with no missing
timestamps there. The wider 18.5–22 s approaches had two and one missing
timestamps. Worst gaps across the full journeys reached 50 ms. No
guarantee follows for other observer arrangements or device budgets.

The offline study captures the accepted poses and missing observations.
The fixture journals the accepted begin, commit, crossing and release
with source times and observation ordinals for one fixed route revision.
With the author stopped and nomination disabled, replay reproduced both
lenses at 51 times and the cue log. The host still checks eligibility.
This does not cover policy migration, arbitrary decisions or signed takes.

The signed study uses three World renderers on one device. Its race
monitors share one window with the audience. The guest owns motion
locally or in a separate process. All worlds remain linked. A separate
native fixture with two windows submitted 215 audience and 194 observer
views in 231 ticks. During the 15 ticks with the audience hidden, the
observer kept all 15 submissions. These counts measure submission.
Displayed synchrony in separate Orbit windows, independent scene
processes, simulation migration and unscripted choices remain open.

The 22-second rehearsal uses source-relative times. The first cue
commits near 3.5 s after an accepted pose. At 13 s the next author takes
the view. At 22 s the host releases it. These values describe one
composition. They do not belong in a Prism contract. A director should
choose a chain of eligible entrances and exits with a time window, the
cost of keeping the return route alive, and a way out when a producer
disappears. A shot should declare which inputs it still needs.
Once the view has left the performer behind, that performer's absence
alone should no longer end the shot.

### Remove the dependency to test the crossing

Stop the separate motion process once during the chamber shot and once
after the crossing. The signed trial used an unchanged 150 ms freshness
limit. During the chamber shot, the host returned to the current race
142 ms after commitment. On the island leg, it crossed at 13.001 s,
observed loss at 13.161 s and released the camera at 22.025 s. The
remaining 8.86 seconds used the continuing performance clock without
the Moth pose. A paused transport or operator override may still revoke
the view. These are host decisions. Measure display delivery separately.

The camera and the old object have distinct lifetimes. Tracking this
per shot avoids either retaining stale geometry or cascading an
unrelated failure into the next scene. The original trial held both scene allocations until teardown. The
new trial registers a reader per submitted view, including the embedded
view. A worker waits for the last reader before dropping a retired world.
Measure process footprint and Metal allocation separately. Destruction
time alone cannot establish how many bytes became reusable.

## What actually changes hands?

Start by transferring direction of **one view**. The host grants a
particular camera and environment to a rehearsed destination for a
bounded shot. The operator can reclaim it. Keep the same motion author,
source clock and object instance through the change. A world can lead
the shot without acquiring the audio device, transport, input permissions
or other cameras.

| Participant | Responsibility during the overlap |
| --- | --- |
| Motion author | Advance once per source step. Supply one pose, including rotor phase and response filters, for every interested view. |
| Scene authors | Offer a named local frame, an entry or exit view and the representations each can actually draw. Each owns its environment and simulation. |
| Composition author | Pair the two anchors, map space and time, choose what persists, and define the escape shot. |
| Director | Choose an eligible route, cue window and budget. A recorded choice or human can fill this role. |
| Host | Check readiness and authority, commit at most once for that cue and view, record the result, and retire resources after the last reader. |
| Renderer | Project each placement from the shared pose. Keep depth, exposure, motion history and visibility local to each view. |

A subsequent experiment can move the simulation itself. That requires a
compatible checkpoint, a last accepted step and a single writer on each
side of the cut. Test it separately so camera mistakes and simulation
mistakes can be told apart.

## Rechecking authority and observer cost

The companion study in Orbit 4825ea71 and 1af67b71 exercises signed
platform taps with two playing synthetic decks. Jumping A withdrew the
shot at 5.065 s. A loop withdrew it on wrap at 6.894 s. A pause at
2.183 s prevented commitment. After the island crossing, an operator
camera change reclaimed direction at 14.233 s. B advanced throughout.
Each transport change retired the prior pending reply. Camera selection
left motion in the same epoch. This is not a physical crossfade.

The independent gauge fixture exercises a different subject. The
dashboard and a clock at four times the scale submitted separate geometry
and camera transforms to World. The same registration check as the
Moth measured at most 0.000107 px error across four moving readings.
Advancing the second pointer by 0.35 radians missed by at least 60 px.
The rendered tips were checked in both worlds. A full second journey
with independent camera authority is still open.

Observer cost can invalidate the rehearsal. In a 23 s live signed
1143×464 trial at 100 Hz, adding four retained views reduced confirmed
audience presentations from 2,288 to 1,026. Only one of 28 requests
at rejoin had a timestamp. The acquisition-to-GPU-end p99 went from
16.20 to 32.87 ms even though the presenting buffer alone got slightly
cheaper. A second pair in reverse order with staggered deadlines still
lost many timestamps. The application ran on a shared desktop.

An opt-in schedule keeps only the oldest pending demand per lens and
returns a batch credit when the command buffer completes. One credit
yielded 2,099 stamped presentations but reduced the fastest monitor
to about 17 Hz. No scene geometry or output resolution changed.
Keep the existing default. Compare against a control at the same
observer freshness before claiming an improvement. See the companion
study README for commands, registration controls and limitations.

## First implementation

1. **Frame the object in the current scene.** Use the existing
   [mounted Moth](../tools/moth/src/score.rs). Pick a fixed point on the
   housing, two off-axis landmarks and a moving rotor mark. Expose their
   posed transforms from the author. Record a close approach, hold and
   retreat in the signed Orbit study. Confirm the instrument actually
   survives that magnification before designing another representation.
2. **Prepare both views.** Keep the destination local initially. Let it
   draw the same installed instrument with its own surroundings. Share
   the immutable pose and give each placement its own transform. Check
   whether the existing mutable layer can support two placements before
   reusing it. Never overwrite placement uniforms still needed by an
   earlier draw. Rehearse both lenses at the same source times offscreen.
3. **Match the projected motion.** Begin with rigid frames, positive
   uniform scale and equal lens settings. Express the outgoing camera in
   the object's frame and carry that relative pose into the incoming
   frame. Scale distances with the object. Project the landmarks through
   both actual viewports, accounting for crop and aspect. Compare screen
   positions, apparent size, roll and velocity over several frames on
   either side. A centred pivot alone can hide a mirrored or spinning jump.
4. **Delegate the audience shot.** On a valid cue, begin the receiving
   camera path with that matched motion and ease into its authored move.
   Explicitly choose which lighting and exposure to carry through the
   close-up. Reset incompatible temporal history per lens. Keep the
   independent race view alive. Prove return, then try the same operation
   with an unrelated pair before promoting an engine interface.

The first trial can use an opaque close-up to hide a background change.
If the silhouette has gaps, show the gaps during rehearsal. Match the
background, use an authored mask or decline that route. A fallback cut
is a useful outcome to log, but cannot pass the continuity test.

### Choosing the instant

Let the musical policy nominate a window, for example a phrase boundary
after sustained dominance. Let the two scene authors describe when the
anchor is visible and the receiving view can be matched. The host chooses
a source tick inside the intersection, provided both revisions are ready.
If the windows never overlap, continue the current shot. Preparing a new
candidate or receiving a late frame cannot retroactively fire the cue.

On the last outgoing sample and first incoming sample, evaluate motion
at their respective exposure times. Matching the two views at the same
instant is a rehearsal check. Showing that instant twice during playback
would introduce a hitch. A receiving scene with its own timeline needs
an explicit mapping from performance time to local time.

## Source time, failure and cost

Use the roadmap's existing brief, proposal, rehearsal, admission and
committed cue. The following describes decisions to record, without
fixing a transport or file format.

```mermaid
stateDiagram-v2
    [*] --> Following
    Following --> Preparing: likely route
    Preparing --> Armed: destination warm and match verified
    Preparing --> Following: late or over budget
    Armed --> Following: invalid anchor or cancelled cue
    Armed --> Receiving: host commits on source tick
    Receiving --> Following: return to current source pose
    Receiving --> Escape: destination lost
    Escape --> Following: source ready
    Receiving --> Manual: operator takes lens
    Armed --> Manual: operator takes lens
```

* Identify the performance epoch, cue occurrence, object occurrence,
  source and destination revisions, view and valid time window. Preserve
  the object across a camera change. A new deck load or a fresh occurrence
  can invalidate it. A loop must not quietly refire a spent cue.
* Separate readiness, the host's committed tick and each actual displayed
  frame. A stalled or hidden observer rejoins the current shot. It must
  never advance the author to catch up or replay a missed transition.
* Before commitment, a failed candidate leaves the outgoing shot in
  control. During the approach, distinguish losing the object from losing
  the musical cue. An invalid object cancels an object-dependent move.
  A valid deck can still justify following the car. After commitment,
  use a prepared fallback camera if the receiving scene fails. Manual
  takeover wins from every state, including preparation and recovery.
* Budget the overlap, including both environments, warm-up work, history
  buffers and any hidden rehearsal views. Keep a return route for the
  agreed interval. Record when it becomes unaffordable. Do not block the
  UI or audio thread while creating a pipeline, waiting for another
  process or retiring a texture.

## Evidence to collect

| Trial | What would establish it |
| --- | --- |
| Same performer | Log pose identity, source step and rotor phase. Compare one observer with two at different cadences. Check that the second view never doubles motion or changes simulation state. |
| Seam | Capture both projections around the proposed tick and the actual displayed sequence. Review normal-speed video, landmark error in output pixels and velocity, silhouette, occlusion, lighting and temporal trails. Establish tolerances from a same-world control at the same scale. |
| Live authority | In signed Orbit, exercise a sustained takeover, reversal before commitment, seek, loop, late readiness, author loss on both sides, manual override and return. Keep both decks and the other view responsive. Record the chosen route and failure reason. |
| Delivery | Repeat with the [independent motion author](../tools/moth/HANDOFF.md#independent-motion-study). Replay the accepted inputs and decisions without the authoring agent. Verify expiry and late replies. |
| Cost | Compare ordinary playback, warming, overlap, transfer and retirement on the same device and output size. Report displayed intervals, missing stamps, input latency, simulation steps, CPU and GPU time and peak residency. Keep proof readbacks out of timing runs. |
| Reuse | Repeat with an unrelated anchor such as a vehicle instrument or a Wheelhouse object. A host with a flat preview must be able to decline the spatial route and keep its ordinary controls. |

## What the director can learn later

Treat an approach, a departure and the rule for joining them as separate
choices. A destination might accept a shared object, a matched projection
of another representation, an occluding shape, a portal, an authored
transformation or a change of scale. A finished image supports some of
these. Revealing the far side of an object requires geometry or a producer
that can render the requested view. Different shaders are compatible if
the shot's actual depth, colour and visibility requirements can be met.

An agent can explore several routes ahead of a likely breakdown, preview
the alternatives, commission a missing passage and nominate a fallback.
For example, it could propose leaving the Moth world through a glint on
a wing and emerging above Fathom's sea. The host admits only rehearsed
revisions it can afford. Test the first route with a scripted decision,
then swap in a planner without changing who can commit or revoke it.
