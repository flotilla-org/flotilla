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

Run `cargo test --locked -p prism-dynamics` from the repository root.
The tests cover collision momentum, additional observers, independent
loads, and handle isolation across live and replaced worlds.
