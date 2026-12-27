# Fixed-step dynamics

Use one simulation for bodies that should collide. A route, performance or
other producer owns its clock. Give observers sampled transforms, never
a mutable simulation. An extra camera must not supply an extra step.

The adapter uses Box3D 0.5 on the CPU and exposes only its own handles
and glam values. Coordinates and full cuboid dimensions are in metres,
mass in kilograms and time in seconds. The host chooses gravity, the tick
rate and the frame of reference. There is no renderer or window dependency.

## One tick

1. Apply any launch or impact impulses once, in newton seconds. An impulse
   immediately changes the velocity read by subsequent contributors.
2. Each contributor reads a local attachment with `point`. This returns
   its world position and velocity including rotation. Apply a force in
   newtons at the world point. Forces accumulate until the step, so each
   contributor still observes the same pre-step velocity.
3. The owner calls `step` once, then publishes poses. Apply persistent
   loads again for the next tick. A case resting on a hull transmits its
   weight through contact. Do not also add the case weight to the hull.

Handles are local to a single simulation. Check `owns` for stale input.
Passing another simulation's handle to a body operation panics. Retire
handles when replacing the simulation. Replay uses host-owned identities.

## Scope and checks

Only dynamic, always-awake cuboids are currently needed. The scene owns
collider dimensions, attachments, buoyancy, performance cues, snapshot
history and withdrawal. Keep collision shapes independent of render detail.
The adapter does not promise cross-platform bit identity or expose a
portable solver checkpoint.

Run `buck2 test //prism:prism-dynamics-unittest` from the repository root.
The tests cover collision momentum, additional observers, independent
loads, and handle isolation across live and replaced worlds.

## Reading support reactions

After stepping, iterate `sim.contacts(body)` once for each body of interest.
Each item identifies the other body and the summed normal impulse in N·s
for one touching shape pair. A pair can touch with zero impulse. Count a
pair only once when sampling both bodies. For an average compressive force
sum the impulses over the measurement interval and divide by elapsed
seconds, including steps with no contact.

A contact is evidence from one interval. It does not identify a new
impact, provide a point to place a boot or measure tangential slip.
Keep those observations separate. Box3D copies manifolds for queried
bodies, so sample at the simulation boundary and share the observations
with consumers. Rendering a second view should do no additional queries.

The bridge test checks attribution against the independent momentum
changes of two moving supports. A separate zero-gravity case checks
touch without load. These checks exercise a single solver substep.

Use `normal_impulse` for scalar compression. For weight on a deck, project
`impulse` on the deck up axis. This vector includes friction and acts on
the queried body. The opposite observer gets the opposite sign. Helm's
[suspension study](../../tools/helm/README.md#panel-suspension) checks
both bearers against the panel's change in vertical momentum.
