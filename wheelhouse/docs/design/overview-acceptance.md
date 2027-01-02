# From Presentations to a usable native overview

Working acceptance plan for [Wheelhouse #976](https://github.com/flotilla-org/wheelhouse/issues/976). Coordinate the picker and Adjust with that issue's existing owners. Use the [original prototype](presentations-prototype.html) as a behavioural reference. Record deliberate differences. A green structure test says nothing about the appearance or usability of a view.

## Run the grouping comparison

From wheelhouse with Chrome, uv and the workspace Rust toolchain installed, run

```sh
uv run --with playwright python tools/check-overview-structure.py
```

The script reads the prototype's 111 items, categorical facts, declared category orders and six named presentations from the page. Chrome resolves the expected groups. The Rust example independently constructs Binnacle Structures from those facts and follows narrowed queries to the leaves. Compare complete paths in order and every leaf's ordered item IDs, including copies. Also exercise every pair of distinct fields across project, convoy, kind, host, status and spend band with three multi-value and two missing-value policies. Both levels use the same policy in each of these 180 additional cases.

The original default parent-path trial matched 103 items. The six terminals have a host parent and a separate project, and Home and Settings have missing fields. With explicit source facts, the existing field policy matched one case exactly, differed on group order alone in 165, and differed on first-host selection in 20. With Binnacle category order all 186 matched. The default yielded 25 paths and 111 placements. This is a fixture in a Rust example. The fixture supplies pre-bucketed spend, convoy ancestry and sidebar order. It does not exercise live extraction, cross-host scope, alternative member sorts, aggregate values, editing, frame generation or a GPU.

## Review in small changes

1. **Binnacle membership and ordering.** Review the two changes separately. Preserve existing level behaviour. Check first, mixed, copies, hidden children, page boundaries and reverse order. The new enum variant affects exhaustive Rust matches. Review downstream consumers before merging.
2. **Real source and selection.** After the lazy and resolved-frame work lands, use stable IDs and explicit facts from the live subject source. Record missing facts. Test a terminal with both a host parent and a project. Use Binnacle membership to locate focus in closed groups. Keep occurrence paths distinct from activation IDs. Regroup, back out, then activate the original workspace.
3. **Recursive layout.** Consume Groups or Members at each depth. Page only visible branches. Preserve counts, attention and order under collapse, resize and navigation. Exercise one, two and three levels, multiple placements, empty results and budget pressure. Check the idle allocation test and actual frame costs.
4. **Profiles and inspector.** Use the existing Binnacle layout ladder where it applies. Keep Structure independent. For each scope show resolved values, inherited source, local edits and an explicit way back to inherited settings. Change a group, a member layout and a single item. Prove siblings stay unchanged. Save as, update, reset and reopen. Inspect a copied item from both paths. Preserve selection, stable controls and keyboard navigation.
5. **Native presentation review.** Capture Rows, Grid, Index, Wall, Globe, Bubbles and Scatter with matching population and camera. Include nested member layouts, readable detail thresholds, real previews, attention, opening, back, focus and inspector. Compare a sparse and dense scene. Distinguish physical touch tests from synthetic replay. Keep the standard renderer accessible.
6. **Prism and Orbit.** Isolate shared crates and their build inputs from optional Wheelhouse rendering. Compare the standard and Prism paths against identical resolved frames. Record device ownership, cold startup, input latency, memory and presented intervals. Only then update Orbit to one tested monorepo revision, check the locked dependency graph, and replay existing client scenes before retiring any duplicate code.

For each step attach commands, source revision, before and after evidence and unverified behaviour. Stage a separate PR per reviewable change. Keep the local rehearsal of unmerged upstream commits out of the PR history.

## Stacked comparison

The example follows Binnacle links three entries at a time at every depth. It checks every source ID against every leaf using independent membership lookups. This exhaustive comparison belongs in the fixture. In a running window, look up only the focus that changed.

## Saved document checkpoint

The six named cases read the trial's [saved book](../../crates/wheelhouse-core/examples/fourth.json), adapted from revision `2a103f7`. Agents by spend explicitly hides missing spend as in the HTML. The comparison checks each saved field, missing and multi-value policy, kind filter and category order against the page, even where the fixture has no missing data. The other 180 cases supply new combinations to the same Rust resolver.

Resolve a book when the presentation or source schema changes. The caller supplies categorical field keys and the source order key. Binnacle owns the resulting query, paging and focus lookup. The profile resolver, which cards share ([Cards](cards.md), "Profiles"), returns layout fields and their provenance separately. Only replace a previous resolution on success.

This checkpoint does not change the native window. Live facts, instance persistence by occurrence path, invalid document recovery in the host and comparison with the displayed frame remain to be verified.

## From experiment to integrated feature

Record each capability separately. A rehearsal can contain both useful
behaviour and measurements we would never enable for users. Before moving
on, give each useful result a destination in the application and a named
acceptance check. Keep proposed changes open until the check passes on a
build from merged main. For a rejected experiment, record why and which
existing behaviour wins. For a deferred experiment, preserve its source
and reproduction steps and state what would unblock it.

* At intake, save the reference input, capture, expected interactions and
  scope of the result. Include a way to obtain the implementation outside
  the author's worktree. A local SHA alone cannot be fetched by a reviewer.
* In the integration PR, identify the app call site and the user action or
  setting that reaches it. Include the check alongside the implementation.
  Distinguish ordinary use, opt-in use and scripted replay. Exercise the
  normal build with optional features disabled as well.
* After merge, repeat the scenario from a clean main checkout. Record
  the revision, build options, actual activation path and any remaining
  differences. Only then close the corresponding item. Retain the reference
  until this happens. When improving a visual, compare unchanged interactions
  and unaffected views separately from the intentional visual change.

### Outstanding native overview work

Baseline 36629ea2. See the [spatial audit](../../crates/prism-overview/SPATIAL-COMPOSITION.md#integration-audit)
for the experimental revisions. Each row can land independently once its
prerequisites are available. The old trial script names below identify
tests to recover alongside their callers.

| Status | Destination and next integration step | Evidence required on main |
| --- | --- | --- |
| [PR #5606](https://github.com/flotilla-org/flotilla/pull/5606) | Overview picker and Adjust in ordinary and Prism builds | Save, switch, reopen and revert a nested profile without a Prism flag. Repeat with Prism and compare occurrence identities. |
| [PR #5608](https://github.com/flotilla-org/flotilla/pull/5608) | Globe surface, preview demand and attachment in the Mac host | Run verify-chart.py, verify-mount.py and verify-preview-demand.py --reuse. Check a sparse and a dense profile interactively. Keep the remaining packing problem open. |
| Host check | Atlas delivery and freshness during live terminal updates | Run verify-live-pages.py with --transitions --screenshots --pool. Change a terminal while the camera is stationary, idle, then resize and close. Confirm the final update arrives without polling or a stuck loan. |
| Opt-in on Mac | Use the displayed frame for input when foreground objects share depth with pages | Run the [foreground checks](../../tools/prism-overview/README.md#foreground-globe). Prove actual world draws, foreground blocking, late-frame handling and safe return to native drawing. |
| [PR #5621](https://github.com/flotilla-org/flotilla/pull/5621) | Share compatible preparation between native windows | Run verify-observers.py. Check independent cameras, incompatible revisions, closing either window and measured preparation counts. A multi-camera example alone cannot close this. |
| Open | Bind passive controls and retained scenery to live observations | Repeat the instrument study from eb2c0eb0 with the current panel crate. Check a light update, a pick and a hierarchy change independently. Only affected resources should change. |
| Needs comparison | Terminal launch, font reuse and first-frame work | Compare 4542f660, 8924ceff and faa9010b to the current terminal owner before porting code. Exercise early input, cancellation, delayed shell output and first visible text. Retire superseded approaches with evidence. |
