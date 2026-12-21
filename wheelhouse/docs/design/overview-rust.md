# Overview navigation in portable Rust

Start with the [profile acceptance cases](overview-acceptance.md). A document supplies the levels and arrangements. Binnacle resolves memberships. A workspace can appear in several branches, so a workspace ID alone cannot identify a click.

## One state pair per window

1. Keep an `overview::spatial::SpatialInputs` and an `overview::navigation::Navigation` beside each `OverviewWindow`. Before updating the window, an additional lens can request detail with `set_detail_target(Some((group, cluster)))`. Clear it when the lens leaves. This spends the same item budget as the primary view.
2. Call `SpatialInputs::refresh(&window, use_depth)` after the update. Content version and depth choice determine whether the tile and branch arrays need rebuilding. Moving a camera alone reuses those arrays.
3. Call `Navigation::advance` with the scene, content revision, mode, fitted group, time in milliseconds and motion preference. Draw from the pose and arrays. On a revision change the path retains only its connected prefix. During an upward flight the departing branch must still belong to its original parent.
4. The host projects geometry and hit-tests it. Supply the actual `SpatialPick` at both press and release, including the producer generation, group, cluster and item. A drag, changed target or stale press cancels activation. Resolve a successful click against the current revision. `SpatialInputs::destination` descends one edge at a time even when a deeper item is visible. For keyboard movement pass the projected centres to `directional_focus`.

## Other consumers

`overview::summary::Layout` produces rows or discs for Index, Scatter and Bubbles. Hosts supply viewport dimensions and retain fonts, labels and painting. A host can use summaries without a spatial renderer. These modules add no native entry points.

## Checks

Run `cargo test --locked -p wheelhouse-core --lib overview` and
`cargo test --locked -p wheelhouse-core --test allocations -- --nocapture`.
The tests exercise independent windows, replacement during input and motion, detail budgets and camera movement. The [separate integration trial](https://github.com/flotilla-org/flotilla/blob/34ec7e5a0b1e0e291fb57efc52c48e85ae3aa89e/wheelhouse/docs/design/overview-stack.md) records host experiments on another branch. Those experiments require additional adapters.
