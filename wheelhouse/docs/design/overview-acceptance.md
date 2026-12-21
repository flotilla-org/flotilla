# From Presentations to a usable native overview

Working acceptance plan for [Wheelhouse #976](https://github.com/flotilla-org/wheelhouse/issues/976). Coordinate the picker and Adjust with that issue's existing owners. Use the [original prototype](presentations-prototype.html) as a behavioural reference. Record deliberate differences. A green structure test says nothing about the appearance or usability of a view.

Use the [current status and integration order](overview-stack.md#current-base)
before repeating these checks. This page preserves the original acceptance
criteria. Follow [Wheelhouse](overview-rust.md#review-sequence) and
[Prism](prism-engine.md#suggested-engine-prs) for the remaining work.

## Run the grouping comparison

From wheelhouse with Chrome, uv and the workspace Rust toolchain installed, run

```sh
uv run --with playwright python tools/check-overview-structure.py
```

The script reads the prototype's 111 items, categorical facts, declared category orders and six named presentations from the page. Chrome resolves the expected groups. The Rust example independently constructs Binnacle Structures from those facts and follows narrowed queries to the leaves. Compare complete paths in order and every leaf's ordered item IDs, including copies. Also exercise every pair of distinct fields across project, convoy, kind, host, status and spend band with three multi-value and two missing-value policies. Both levels use the same policy in each of these 180 additional cases.

The original default parent-path trial matched 103 items. The six terminals have a host parent and a separate project, and Home and Settings have missing fields. With explicit source facts, the existing field policy matched one case exactly, differed on group order alone in 165, and differed on first-host selection in 20. With Binnacle category order all 186 matched. The default yielded 25 paths and 111 placements. This is a fixture in a Rust example. The fixture supplies pre-bucketed spend, convoy ancestry and sidebar order. It does not exercise live extraction, cross-host scope, alternative member sorts, aggregate values, editing, frame generation or a GPU.

## Review in small changes

1. **Binnacle membership and ordering.** Review the two changes separately. Preserve existing level behaviour. Check first, mixed, copies, hidden children, page boundaries and reverse order. The new enum variant affects exhaustive Rust matches. Review downstream consumers before merging.
2. **Real source and selection.** With the upstream lazy and resolved-frame changes, use stable IDs and explicit facts from the live subject source. Record missing facts. Test a terminal with both a host parent and a project. Use Binnacle membership to locate focus in closed groups. Keep occurrence paths distinct from activation IDs. Regroup, back out, then activate the original workspace.
3. **Recursive layout.** Consume Groups or Members at each depth. Page only visible branches. Preserve counts, attention and order under collapse, resize and navigation. Exercise one, two and three levels, multiple placements, empty results and budget pressure. Check the idle allocation test and actual frame costs.
4. **Profiles and inspector.** Use the existing Binnacle layout ladder where it applies. Keep Structure independent. For each scope show resolved values, inherited source, local edits and an explicit way back to inherited settings. Change a group, a member layout and a single item. Prove siblings stay unchanged. Save as, update, reset and reopen. Inspect a copied item from both paths. Preserve selection, stable controls and keyboard navigation.
5. **Native presentation review.** Capture Rows, Grid, Index, Wall, Globe, Bubbles and Scatter with matching population and camera. Include nested member layouts, readable detail thresholds, real previews, attention, opening, back, focus and inspector. Compare a sparse and dense scene. Distinguish physical touch tests from synthetic replay. Keep the standard renderer accessible.
6. **Prism and Orbit.** Isolate shared crates and their build inputs from optional Wheelhouse rendering. Compare the standard and Prism paths against identical resolved frames. Record device ownership, cold startup, input latency, memory and presented intervals. Only then update Orbit to one tested monorepo revision, check the locked dependency graph, and replay existing client scenes before retiring any duplicate code.

For each step attach commands, source revision, before and after evidence and unverified behaviour. Stage a separate PR per reviewable change. Keep the local rehearsal of unmerged upstream commits out of the PR history.

## Stacked comparison

The example follows Binnacle links three entries at a time at every depth. It checks every source ID against every leaf using independent membership lookups. This exhaustive comparison belongs in the fixture. In a running window, look up only the focus that changed.

## Saved document checkpoint

The six named cases read the trial's [saved book](../../crates/wheelhouse-core/examples/fourth.json), adapted from revision `2a103f7`. Agents by spend explicitly hides missing spend as in the HTML. The comparison checks each saved field, missing and multi-value policy, kind filter and category order against the page, even where the fixture has no missing data. The other 180 cases supply new combinations to the same Rust resolver.

Resolve a book when the presentation or source schema changes. The caller supplies categorical field keys and the source order key. Binnacle owns the resulting query, paging and focus lookup. The profile resolver returns layout fields and their provenance separately. Only replace a previous resolution on success.

The source fixture alone cannot certify the native window. Later signed
runs cover [same-process saves and membership changes](overview-stack.md#same-process-windows-and-changing-membership)
and [preservation of unknown definitions](overview-stack.md#saved-definitions-across-different-clients).
Keep invalid document recovery, live facts and occurrence identity through
a renderer switch in the native checklist.
