# Local Prism trial

See the [integration log](../../docs/design/overview-stack.md) for current stack bases, signed replay evidence and remaining gaps.

Coordination lives on [Wheelhouse #976](https://github.com/flotilla-org/wheelhouse/issues/976#issuecomment-7876160050). Read the [intake brief](../../../prism/README.md) for the offline probe and intended boundary.

See [3D Scatter and Islands](SPATIAL-COMPOSITION.md#native-implementation-checkpoint) for the native spatial trial and [overview boundaries](BOUNDARIES.md) for Binnacle membership, rendering and touch experiments.

## Native build on macOS

From the monorepo root with the pinned Zig installed, run the first line once if the Ghostty prefix is absent. Use an isolated test dashboard before opening any personal session.

```sh
bash cleat/tools/prepare-ghostty-vt.sh
cd wheelhouse
WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh wheelhouse release
cargo test -p prism-overview --release --locked --lib -- --nocapture
out=$(mktemp -d)
WHEELHOUSE_PRISM=1 WHEELHOUSE_PRISM_TRACE=1 python3 tools/benchmark-overview.py \
  --output "$out/grid" --counts 16 --overview-view-mode grid --overview-readable-width 0 \
  --preview-refresh-budget --preview-surface-budget --preview-render-budget
WHEELHOUSE_PRISM=1 WHEELHOUSE_PRISM_TRACE=1 python3 tools/benchmark-overview-live.py \
  --output "$out/live" --count 16 --transitions --fit-grid --screenshots
```

Omit WHEELHOUSE_PRISM at launch for the original draw path. Omit WHEELHOUSE_PRISM_BUILD at build time to leave the optional GPU crates out of wheelhouse-ffi. The macOS opt-in build links the adapter into the same library as the overview owner. Run `otool -L build/wheelhouse` and confirm there is no separate prism_overview library. Keep the worktree in place.

For active frame timings, use the same binary without readback. The two runs should be sequential and on the same display.

```sh
for enabled in 0 1; do
  WHEELHOUSE_PRISM=$enabled WHEELHOUSE_PRISM_TRACE=1 python3 tools/benchmark-overview-live.py \
    --output "$out/time-$enabled" --count 16 --transitions --fit-grid
done
python3 tools/prism-overview/compare.py "$out/time-0" "$out/time-1"
```

The timer subtracts explicit event wait from the shell frame duration. The trace measures elapsed time from request to shell import, including asynchronous queueing and the delay until the next UI frame. Neither measure is a GPU timestamp.

## What the live check exercises

The native benchmark starts independent Ghostty terminal producers. On this base the window can build before it has a drawable. The shell restores its previous cache versions for unpresented work. The test inspects the selected workspace immediately after building, before that restoration. It still requires an admitted, nonzero hash and matching content version. This hook only observes the frame.

The ordinary Rows viewport can leave producers offscreen. Fit Grid requests all 16 so the all-producers marker check has a chance to pass. The screenshot run requests a bounded number of additional ticks after all markers arrive so that the drained checkpoint gets a drawable. It still requires a presented, drained frame. The timing runs request no extra ticks. Keep the standard Rows test separately for offscreen provider policy.

## Trial boundary

Wheelhouse resolves its own overview. The layer copies normalized rectangles, stable group IDs, current and attention flags, and closed-cluster counts capped at eight for the stack geometry. Wheelhouse retains the exact counts. No borrowed text leaves the frame. A per-window worker draws a plate for each tile into one immutable texture for the scene. Camera changes reuse it under the parent box clip. The UI keeps its own previews, labels, actions and picks. Trace lines in output.log show when a completed texture was imported. A completed replay without trace lines cannot prove that the layer appeared.

Green marks current, amber marks attention and the remaining hue follows stable group ID provisionally. The prototype has a 512-plate limit, a 1536-pixel long side and bounded in-flight work. It falls back while a new layout is pending. The command queue wait occurs only on the worker. The shell retains the Metal texture and retires it through its existing frame lifetime. Run separate timings without screenshots, since readback synchronizes the test.

## What needs proving next

- Distinguish cold start from steady state. Record texture readiness as an explicit benchmark event and compare matching ready checkpoints. Preserve the existing replay checks.
- Test real attention and regrouping, monitor changes and window close during GPU work. Use stable group identity and the shell's actual palette when available.
- Profile device memory across windows. The current worker owns a separate device per enabled window. Share the device before testing many windows.
- Try one live preview sampled inside Prism with explicit producer/consumer synchronization. Today Wheelhouse composites previews on top. Compare latency and quality before extending the approach.

## Local evidence on b3ea075

The release build used pinned Ghostty and a 1200×800 window resized to 900×600 and back. The capture run saved seven checkpoints under local/prism/capture. Four no-readback runs were ordered off1, on1, on2, off2. Each started 16 terminal providers and reached 16 final markers and idle. Durations below are active shell milliseconds after first paint.

| Run | Median | p95 | Max | First Prism texture, elapsed ms |
|---|---:|---:|---:|---:|
| off1 | 2.553 | 4.370 | 33.941 | — |
| on1 | 2.530 | 3.877 | 37.192 | 60.865 |
| on2 | 2.431 | 4.308 | 42.030 | 80.176 |
| off2 | 2.405 | 4.333 | 35.989 | — |

Each enabled timing run imported five textures. Later imports arrived in 9.92–13.26 ms. The repeated synthetic Grid check in local/prism/confirm passed twice. The earlier warmup rectangle count difference may recur because readiness remains asynchronous. The standard live Rows check only saw five final markers. No change to offscreen provider scheduling was made. Stable identity and attention tests await the new frame in Wheelhouse #976.

## ABI 25 native trial on d2eee56

The adapter follows the core's resolved views. Closed clusters have no tiles, so each gets a plate at its own bounds. A matte inset keeps accents outside native text. The cache compares the visual inputs directly. A version alone misses animated layout rectangles, and a text change alone needs no new plate. The shell owns labels, preview scheduling and activation by item ID. Result 1 is pending (native drawing alone), 2 imports a matching texture and 0 reuses it.

After the build above, run from wheelhouse with a fresh destination.

```sh
python3 tools/prism-overview/windows.py "$out/windows"
cargo test --release --locked -p wheelhouse-ffi --lib overview
```

The scripted replay runs two separate app processes concurrently. Both use the same pattern of 48 scripted terminals. The readable grid starts at 1200×800 and the fitted grid at 480×340. The latter keeps the current workspace live and shows 47 closed summaries, then chips at resize. A third 1100×750 run exercises cards. The longer phases give cold Metal pipelines time to finish. The normal 30-frame benchmark still runs unchanged. Require trace evidence of a matching import and camera reuse, plus eight native captures per run. The FFI test activates a saved item ID during an actual camera flight and checks the focus effect. No OS pointer event is injected.

The separate live test uses 16 real terminal processes with generated output. All final markers arrived and seven captures passed in local/prism/matte-live. The signed binary b8086db6 loaded the updated local dylib 11b91fd4. One sequential pair without screenshots gave active shell p50/p95/max of 2.362/4.294/36.030 ms disabled and 2.458/4.569/39.972 ms enabled. The latter imported in 86.276 ms then 9.444–10.994 ms. This is a spot check. Earlier cold capture saw 1552 ms to first texture and a 90 ms initialization frame. A short replay can end with no Prism texture. Longer observation makes this detectable and does not fix startup.

No personal dashboard was used. Each unplaced workspace makes its own cluster, so this does not verify multi-member stacks, real attention, or the usefulness of many adjacent counts of one. The paired run does not exercise sharing a device between windows in a single process. Next use a representative project tree with mixed attention and compare named summaries with singleton chips.

## Prototype compatibility

Use the original HTML files in docs/design as executable references. From wheelhouse on macOS, with Ghostty set up as above and Chrome installed, run the following in a dedicated worktree. Rebuild the native binary and its Prism library together whenever the internal plate struct changes.

```sh
WHEELHOUSE_FLEET_BUILD=1 WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh wheelhouse release
out=$(mktemp -d)
python3 tools/prism-overview/fleet.py "$out/fleet"
uv run --with playwright python tools/prism-overview/presentations.py
cargo test --locked --release -p wheelhouse-ffi --features overview-fleet --lib overview
cargo test --locked --release -p prism-overview --lib -- --nocapture
```

### Camera and grid (#450)

The driver reads both HTML examples and checks that they agree before adding the paths to 32 scripted workspaces. Four projects have their own workspace each. Twelve convoys and sixteen vessels give sixteen clusters including the four project heads. Failed statuses request attention in this test. The input seam is after sidebar observation and before OverviewWindow grouping. It requires the fixture build, a 32-workspace benchmark and explicit fixture JSON. The sidebar still names the terminals Workspace 1 through 32. This exercises layout, camera and rendering, leaving real sidebar ingestion and actions on the injected entities untested.

The native rows run starts with the camera example's two collapsed convoys. Shelves uses the grid example's one. Treemap opens all. At each matching Metal import we check stable cluster IDs, project and cluster order, visible titles, kinds, statuses, counts and aggregate attention. The current workspace can force a closed cluster open. Each mode passed five imports and captured eight checkpoints locally. Inspect phase-1.ppm. Matching label washes follow cluster identity across wraps. Their hues differ from HTML's name hash. The HTML tuning panel, all packing variants, collapsed workflow text and member status decorations aren't reproduced here.

### Presentations (#967)

The separate comparison opens the original Presentations page and reads the resolved default tree. It treats each item as an open workspace for the native core, preserving the parent paths and supplying implicit project ancestors. It compares group name, cluster label and ordered member IDs per item. It checks for duplicates and omissions. No Prism renderer, live dashboard or selector UI is exercised here.

At d2eee56 the native default matches all 103 convoy, vessel and agent items out of 111. HTML has 25 clusters, native has 27. The six terminal items have a project field but a host parent. They land under Home in the native parent policy. Home and Settings are individual heads where HTML has one missing-project, missing-convoy bucket. The test prints the differences and rejects any mismatch outside terminal and workspace kinds.

The overview currently uses Binnacle's open-item filter and fixed two-level parent policy. The HTML can group by independent fields with missing and multi-value policies. A terminal can belong to a project while staying a child of its host. Keep both facts. Resolve the chosen Structure in the item source and core. Give the renderer the resulting placement identities, aggregates and bounds. Do not infer missing projects from terminal titles or add a second grouping policy to Prism.

### Native Wall and Globe trial

Use the macOS prerequisites above, then from wheelhouse run

```sh
WHEELHOUSE_FLEET_BUILD=1 WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh wheelhouse release
python3 tools/prism-overview/fleet.py "$(mktemp -d)" globe --interactive
```

Use Flat, Wall or Globe at top right. Drag the empty region or a panel, scroll or pinch to zoom, click the current mode to reset and click a preview to open its terminal. The benchmark uses an empty dashboard with 32 synthetic terminals. It reads the four projects and twelve convoys from the original overview prototypes. Only presentation paths change. The fixture resolves the original sidebar placement by workspace ID for activation. Normal launches omit the selector unless both WHEELHOUSE_PRISM=1 and WHEELHOUSE_PRISM_SURFACE=flat, wall or globe are supplied.

The design reference is the Wall and Globe presets in docs/design/presentations-prototype.html. The native trial uses the smaller overview-grid-prototype.html population and Grid with Shelves. This checks navigation and identity across presentations. There is no pixel parity claim for the 111-item HTML scene.

The Rust projector chooses a project per panel, or clusters when a single group has several. The shell shares one frame of projected bounds, clipping and transforms across preview demand, drawing and depth-aware picking. It builds one texture atlas per window (2048 pixels on the long side) from the Prism layer and Wheelhouse's workspace previews. The existing Metal mesh pass samples those regions on a curved wall or tangent panels around a sphere. Picking inverts the same matrix and compares depth before testing the original tile rectangles. Grouping stays in Wheelhouse. No additional rendering device per panel.

Reproduce the interaction captures in a fresh directory. Coordinates refer to the 1540 by 980 fixture. Inspect phase-1.ppm, phase-4.ppm, output.log and frames.csv.

```sh
out=$(mktemp -d)
for mode in flat wall globe; do
  WH_SPATIAL_INPUT='385 p 910 450 0;386 m 825 475 0;387 m 715 500 0;388 r 715 500 0;399 s 815 450 -60;420 z 815 450 0.12' python3 tools/prism-overview/fleet.py "$out/move" "$mode"
done
WH_SPATIAL_INPUT='120 p 724 500 0;122 r 724 500 0' python3 tools/prism-overview/fleet.py "$out/pick" wall
WH_SPATIAL_INPUT='106 p 1418 52 0;108 r 1418 52 0;120 p 840 380 0;122 r 840 380 0' python3 tools/prism-overview/fleet.py "$out/switch" wall
WH_SPATIAL_INPUT='110 p 910 450 0;111 m 825 475 0;112 m 715 500 0;113 r 715 500 0;122 s 815 450 -60;130 z 815 450 0.12;151 p 770 545 0;153 r 770 545 0' python3 tools/prism-overview/fleet.py "$out/rotate" globe
```

On the local signed release, all three movement runs passed five frame imports each. Phase 1 of the pick, switch and rotate runs showed Workspaces 20, 2 and 13 respectively. The last pick was strip-wide-mode-484 at zoom 1.4333. One run per mode, frames 109–179, median frame_us minus event_wait_us was 2.67 ms Flat, 2.69 ms Wall and 2.14 ms Globe. Different visibility changes preview demand. These host intervals do not measure presentation latency.

For an opt-in curved Globe in the same client, use the following commands.
The verifier runs matched flat-tangent and curved launches and keeps Wall
as a negative control.

```sh
WH_GLOBE_MAPPING=surface python3 -B tools/prism-overview/fleet.py "$(mktemp -d)" globe --interactive
python3 -B tools/prism-overview/verify-chart.py "$(mktemp -d)"
# Compare identical input with forced rebuilds and retained Globe buffers.
python3 -B tools/prism-overview/verify-preview-demand.py "$(mktemp -d)" --reuse
```

Omit the variable for the existing tangent panels. See the
[measurements and limits](../../docs/design/overview-stack.md#curved-globe-pages).
Both mappings preserve flat grouping internally. An edge-on panel can be hard to read and a sparse globe can hide neighbours. Deep zoom is atlas-limited. Nested 3D surfaces, inspector parity, physical gestures, live personal dashboards and other platforms remain unverified.

### Native presentation trial for #976

Use the fleet build with Prism enabled. Run from wheelhouse.

```sh
WHEELHOUSE_FLEET_BUILD=1 WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh wheelhouse release
python3 tools/prism-overview/fleet.py "$(mktemp -d)" profiles
WH_OVERVIEW_ADJUST=1 python3 tools/prism-overview/fleet.py "$(mktemp -d)" flat --interactive
```

Open **Adjust** in a large overview. Projects preserves the sidebar tree, Roles groups kind then status, Triage separates attention then kind. The first two rows change the Binnacle Structure independently of Flat, Wall and Globe. Under a category, Items assigns one cluster per item. Preview choices cap the automatic size policy. The current workspace stays live. At small sizes even Live can resolve to a chip.

Use the arrows to inspect a group and the group number to fit it. Local limits follow the group ID for the window lifetime, even across regrouping. Inherit removes that limit. Reset view returns to Projects and leaves local overrides and the saved default alone. Save default writes the two grouping fields and global limit to the user configuration. The isolated launcher uses a fresh user file each run. It leaves the real dashboard alone.

The profiles replay drives the native client with the 32 workspaces from the grid and camera HTML. It checks Roles and Triage membership, counts, unique identities, attention, an override and its removal, then uses the resulting user file in a fresh Wall process. The group list in the panel is clipped to available height. The panel hides below 720 by 555 available points. There is no touch validation yet.

This branch explores the picker pending upstream coordination. The three shortcuts and one saved default are provisional. Arbitrary saved profiles, deeper recursive grouping, full subject inspection and the separate 111-item Presentations reference remain outstanding. The decimal preference is local to the trial. The Prism host and the Binnacle changes have separate review boundaries.

### Editable nested presentations (#967)

The previous two-field trial stays available without a document. To run the fourth-pass work in the same native build, start in wheelhouse and use

```sh
WH_OVERVIEW_ADJUST=1 WH_PRESENTATIONS="$(cat tools/prism-overview/presentations.json)" \
  python3 tools/prism-overview/fleet.py "$(mktemp -d)" flat --interactive
```

The file contains a selected index and an array of named presentations. The workspace source supplies Project and Convoy via the placement hierarchy and Kind, Status and Attention via categorical fields. Each level specifies the field and a named profile for arranging siblings at that level. The members profile arranges the workspaces inside a final group. Profiles currently name Grid, Rows (a vertical list) or Strip (a single horizontal line). Instance keys address a group by its full path independent of sibling order. An override replaces the arrangement immediately inside that group.

Binnacle resolves the ordered levels. The overview measures from the leaves up, places from the root down, and keeps the final membership queries for the existing opening budget. The native scene indexes top-level groups and leaf clusters as before. Intermediate nodes contribute offsets and captions. Only top-level groups support independent camera fit and interactive profile overrides. Rows mode outside the document editor retains the older row scroller. Wall and Globe project the composed groups. They are still whole-scene choices.

In Adjust, click a field or layout to cycle it. Use the up arrow to reorder levels, minus to remove one and Then group by to append. The top arrows select a saved presentation and discard unsaved edits. Update writes the book to the isolated user config and Save copy assigns a new numbered name. Each new launcher run starts with a fresh user config. The earlier trial's preview limits and the fourth pass's full profile inheritance ladder are separate work. The fixture exercises the 32 workspace source, without the 111-subject prototype's additional metadata.

For a personal trial that carries saved documents between launches, run
`python3 tools/prism-overview/fleet.py "$(mktemp -d)" flat --interactive --presentations`.
On normal exit the launcher copies the saved book to ignored `local/prism/user-presentations.json`. Use one writer at a time. The replay command `python3 tools/prism-overview/fleet.py "$(mktemp -d)" documents` runs isolated edit and reload checks.

### Fourth-pass presentation catalogue

Build the native fleet client as above. The [control audit](CONTROL-PARITY.md) describes the previous trial. In the catalogue trial a floating strip now owns the following actions.

- Select the presentation name to open the list. Arrows step to the previous or next saved document on wide views. Switching to a different document discards unsaved edits. An asterisk marks an edited draft.
- The adjoining layout button changes the outer arrangement of this draft. Choose a layout directly, including Wall or Globe. Revert, Update or Save copy from the floating strip, or from the presentation menu on narrow screens. On compact displays choose the layout from Adjust.
- Adjust floats over the right side. Each numbered level divides the items from its parent. Group by chooses the field and Layout arranges the resulting groups. For example, Overview groups all items by project, then groups the items in each project by convoy. Item layout arranges the individual workspaces inside each convoy. Short inspectors page the levels while keeping their original numbers.
- The inspector switches from the presentation to one explicitly picked group. Its layout applies to the immediate children of that group. For Overview a project changes the arrangement of its convoys, and a convoy changes the arrangement of its items. When there is only one grouping level, the exception changes the item layout in that group. Use default removes just this exception. With Adjust open, click a heading in the overview to select the group. Clicking a nested heading also opens Adjust. The back button or Escape returns to the presentation and keeps the override. Done closes Adjust. Clicking an item still opens its workspace.
- Workspace rows and Workspace grid at the foot of the chooser leave the document parked. Resume returns to the draft. The previous workspace mode no longer decides whether a named presentation resolves.
- When inspecting a group use the lower-right path to return. Escape closes a menu or the inspector first.

The menu currently lists all saved documents. Configurable pinned shortcuts, scope, search, full field provenance and simultaneous nested projections remain open. The 32-subject trial without a catalogue retains the older controls.

```sh
python3 tools/prism-overview/demo.py "$(mktemp -d)" --interactive
python3 tools/prism-overview/demo.py "$(mktemp -d)" --interactive --add tools/prism-overview/review.json
python3 tools/prism-overview/verify-fourth.py "$(mktemp -d)"
cargo test --release --locked -p wheelhouse-core --lib fourth_pass_placements -- --ignored --nocapture
```

Interactive trials play six minutes of seeded status changes from the HTML design, then hold the final state. Add `--freeze` to inspect a still snapshot. Automated captures start frozen unless given `--live`. Both modes accept `--from-ms` to seek the source before any view is resolved. The benchmark clock drives the replay. No provider connection is opened. Terminal contents remain benchmark data, independent of the status stream.

To watch one convoy in two places, start with `--interactive --from-ms 34000` and select Convoys by host. At source time 43.2 s, sidebar-summary-835 under both feta and lab-3 returns to working. In Agent review the same event stream moves agents between status groups, then groups by host inside each status. All six views and extra documents share one source cursor. The adapter invalidates the overview only on changed status batches. It still reconstructs the input snapshot on each batch.

[The book](../../crates/wheelhouse-core/examples/fourth.json) stores the initial selection, the list of favourites and the profile catalogue. A user or agent can supply an entire book with `--book PATH`, or a single [additional presentation](review.json) with `--add PATH`. These two modes leave the personal book alone. In the normal interactive trial, Save copy or Update followed by a normal exit saves to ignored `local/prism/fourth-user.json`. One writer at a time. Switching views discards unsaved edits. The launcher reads data only from supplied JSON. Node runs the repository's own fourth-pass HTML generator to seed the isolated source and check the reference book. The benchmark creates 111 synthetic workspaces. None of the demo spend, revenue, host or activity values come from a live account.

A presentation names the fields in nesting order. Each level picks the profile that arranges its siblings. The top level references the groups table and deeper levels and the final items use the members table. Empty kinds includes all kinds. Binnacle handles ordered fields, several hosts per subject, missing project and convoy values, spend buckets, kind filtering, narrowed membership and group aggregates. An item with two hosts has two placements referring to the same workspace.

The catalogue resolves fields from built-in, source, shared, area and instance in order. Within one rung a named profile is applied first, followed by explicit edits. An edit to one field leaves other fields inherited. Profile lookup prefers user over shared over built-in. The same name can mean different things for groups, members and item families. Agent items inherit the vessel family. The inspector shows the source for the top layout. The generic resolver also records field provenance internally. Root profile edits use key "0" in the presentation's edits map, member edits start at "1". For example, change the scatter axes with `"edits":{"0":{"bindings.x":"sum(prs)","bindings.y":"sum(spend)"}}`. A group instance ties its members profile to the group path. Item overrides are keyed by source ID.

The top-level Index and Cost vs revenue layouts draw aggregate summaries. Click a row to fit its group or a chart point to explore its members on the Globe. Missing revenue has its own strip. The view selector is always outside the optional Adjust panel. The replay verifies injected selections and captures frames for visual review. The Rust comparison separately checks ordered placement IDs, aggregate values, group and member profile resolution against the HTML, and an inherited item override.

Limits of this trial include the following.

- Native item rendering has Chip, Card and Live. A requested Tile currently falls back to Card. Compact rows use a kind initial and a status symbol. A dense unzoomed row can truncate captions.
- Globe members use the native spatial viewer after drilling in. Multiple simultaneous miniature globes, a general nested scatter/bubble layout, cluster tint and all the prototype's item renderers remain open. The top-level bubble arrangement is preliminary. Grid placement backs unsupported nested spatial arrangements.
- Group controls and click targets use the standard shell widgets. Group instances can be adjusted at the first level. The complete field provenance inspector, named editing, live source integration, accessibility and touchscreen checks are outstanding.

### Replay panel and summary changes

Run from wheelhouse using the signed release with both build flags enabled. Collect the reference first, rebuild the candidate, then compare using separate output folders. Run one suite at a time to keep title-bar focus stable.

```sh
export WHEELHOUSE_PRISM=1 WH_PRISM_POOL=1
python3 tools/prism-overview/verify-panels.py "$before/panels"
python3 tools/prism-overview/verify-summaries.py "$before/summaries"
# After rebuilding
python3 tools/prism-overview/verify-panels.py "$after/panels" --reference "$before/panels"
python3 tools/prism-overview/verify-summaries.py "$after/summaries" --reference "$before/summaries"
```

Each script checks six launches and 48 full-window captures. Append `--audit` to check existing captures without launching. The panels use the 32-terminal fixture. The summaries use 111 synthetic sources with status then host grouping, both at rest and after selecting a group.
