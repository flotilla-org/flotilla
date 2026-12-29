# Overview navigation in portable Rust

Start with the [profile acceptance cases](overview-acceptance.md). A document supplies the levels and arrangements. Binnacle resolves memberships. A workspace can appear in several branches, so a workspace ID alone cannot identify a click.

## One state pair per window

1. Keep an `overview::spatial::SpatialInputs` and an `overview::navigation::Navigation` beside each `OverviewWindow`. Before updating the window, an additional lens can request detail with `set_detail_target(Some((group, cluster)))`. Clear it when the lens leaves. This spends the same item budget as the primary view.
2. Call `SpatialInputs::refresh(&window)` after the update. Content version determines whether the tile and branch arrays need rebuilding. Moving a camera alone reuses those arrays.
3. Call `Navigation::advance` with the scene, content revision, mode, fitted group, time in milliseconds and motion preference. Draw from the pose and arrays. On a revision change the path retains only its connected prefix. During an upward flight the departing branch must still belong to its original parent.
4. The host projects geometry and hit-tests it. Supply the actual `SpatialPick` at both press and release, including the producer generation, group, cluster and item. A drag, changed target or stale press cancels activation. Resolve a successful click against the current revision. `SpatialInputs::destination` descends one edge at a time even when a deeper item is visible. For keyboard movement pass the projected centres to `directional_focus`.

## Host boundary

The [host adapter](../../crates/wheelhouse-ffi/src/overview/navigation.rs) owns
the input protocol. Each handle has its own navigation state and scene cache.
An ordinary overview update requests detail only while a branch is open.

* After updating the window, call `wheelhouse_navigation_prepare` and check the returned revision against the frame before using counts.
  The branch and tile arrays stay in Rust.
* Call `wheelhouse_spatial_camera` before resolving a target. Pass zero for
  the root group. A result of 2 requests another frame. Both the prepared
  scene and the advanced camera must match the activation revision.
* Pass the producer generation and exact occurrence to begin and finish.
  Only a successful finish can authorize a pointer activation. A keyboard
  activation uses the current visible occurrence. A zero direction in
  `wheelhouse_overview_focus` reconciles a cursor without choosing a new one.
  Give it empty rectangles for hidden targets.
* Reset when the view closes. The optional renderer owns texture leases and
  projection. None of its handles cross this adapter.

This cut adds the host bindings. The native controls and the renderer that
call them ship separately. No new view or preference is enabled here.

## Checks

Run these from the repository root.

```sh
buck2 run //wheelhouse:wheelhouse-core-unittest -- overview
buck2 run //wheelhouse:wheelhouse-core-test-allocations -- --nocapture
buck2 run //wheelhouse:wheelhouse-ffi-test-overview_allocations -- --nocapture
```

The adapter test uses a two-workspace sidebar and the ordinary frame API.
It checks input before preparation, stale activation, replacement during a
press, drag cancellation, descent, return, clipping and idle allocations.
The [combined trial](https://github.com/flotilla-org/flotilla/tree/codex/overview-976-stack/wheelhouse)
uses a larger adapter in the signed client. Its separate preparation
entry point also binds depth and visual attributes. Keep the two headers
paired with their own libraries. The signed evidence applies to that build.
