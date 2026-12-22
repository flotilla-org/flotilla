# Wheelhouse overview integration log

Start here for the current work order. The [Wheelhouse plan](overview-rust.md#review-sequence)
owns W0–W6. The [Prism plan](prism-engine.md#suggested-engine-prs) owns P0–P7.
The [acceptance checklist](overview-acceptance.md) describes what to exercise.
[Composition](../../../COMPOSITION.md) explains why replacement matters.
The dated revisions and measurements below are historical evidence. A
passing suite at one cut does not certify later cuts.

## Current base

The combined trial is on `codex/overview-976-stack`. Review the portable stack in order.

| Draft | Base | Review focus |
| --- | --- | --- |
| [#5043](https://github.com/flotilla-org/flotilla/pull/5043) | main | Membership and category order |
| [#5051](https://github.com/flotilla-org/flotilla/pull/5051) | #5043 | Documents and nested grouping |
| [#5053](https://github.com/flotilla-org/flotilla/pull/5053) | #5051 | Host adapter, per-window navigation and safe clicks |

On main `d598317`, the three heads `714a1b7`, `75b90f2` and `5784c1a`
each merged cleanly in memory. GitHub reported all three mergeable, no
pending or failed checks, and zero blocking findings on each latest
automated review. Combining the navigation head with main in a separate
checkout passed 827 tests with six ignored. Reproduce with
`cargo test --locked -p binnacle-group -p wheelhouse-core -p wheelhouse-ffi -p wheelhouse-tables`.
The optional signed Globe runs below used the integration branch based on
`8d5be7c`. They are separate from this portable merge test.

Main changed the review workflow after the navigation push, invalidating
the review run on `c2220ef`. We merged main `8d5be7c` through the drafts in
order (`714a1b7`, `75b90f2`, `c152228`). The refreshed navigation head
passed 812 local tests with six ignored across binnacle-group, wheelhouse-core,
wheelhouse-ffi and wheelhouse-tables using `cargo test --locked`. Replacement
CI and reviews were pending at this checkpoint. Combined trial `92c1e50`
and independent reassembly `1250513` have identical trees.

Retarget and recheck each dependent draft after its base lands. The grouping and profile changes can proceed before Prism. At `5f72d3f` the generator exercises Binnacle category order with repeated and missing ranks. All 67 grouping tests and Clippy passed. The profile draft now runs the HTML placement reference in ordinary Rust tests. At `5fba27e` core passed 575 tests with six skipped. After moving spatial bindings to the navigation draft, `5cc26e6` passed all 55 overview tests, four allocation tests, Clippy and 186 browser comparisons. Profile load and open measured 3,859 allocations and 1,000 steady scene reads measured zero. These are local checks. The nested item profile regression also passed in the combined trial at `56f7a42` (65 overview tests). See the [signed leaf replay](#signed-leaf-replay) for the corresponding native check.

Navigation `c2220ef` includes the [portable adapter](#portable-navigation-adapter). The previous cut at `c682cb4` passed 62 overview tests and five allocation tests. The [combined adapter](#flat-and-spatial-tile-ownership) now consumes the narrower tile. The [fallback inspector](#fallback-inspector) now keeps its detail limits separate. Its native controls still need the facet and detail APIs. Preserve those and the remaining private and ancestry-based presentation formats when porting the host. [Shared catalogue saves](#shared-catalogue-saves) now interoperate with the portable reader. Keep the older reader available for the other cases. Keep summary layouts with the hosts that use them. Do not replace the trial core wholesale.

The previous combined checkpoint included main `c5d7dc8` at `f853075`. The independent reassembly at `3f750f2` matches that tree. All three refreshed drafts merge cleanly in memory against that main. The combined host still uses its own broader facts and projection records. The leaf fix matches independent reassembly `5fb454f`. Earlier cuts below are local rehearsals.

The reviews of `714a1b7`, `75b90f2` and `5784c1a` each reported zero
blocking findings. Hosted tests were still running when checked.

After Wheelhouse #5061 and #5063 landed, all three drafts merged cleanly
in memory with main `9ee00e6`. Local merge `2fe1326` combines that main
with navigation `5784c1a` including its two prerequisites. Running
`cargo test --locked -p binnacle-group -p wheelhouse-core -p wheelhouse-ffi`
there passed 721 tests with six ignored. This portable check leaves the
review heads unchanged. The signed membership evidence below uses the
combined trial on the previous main `8d5be7c`.

### Caption lookup

The inspector and projected branch labels share the Rust document lookup.
A layout with more than 64 captions builds a sorted index on first lookup
and drops it on rebuild. It holds one native index per caption (16 KiB
at 2,048 entries on this Mac). Iterating the original slice still gives
paint order. Ordinary branch fallback retains its own scan. World labels
now skip vertical misses before resolving text and format a group heading
only for a group. Tile titles and hover still scan the native frame.

Run from the repository root with
`cargo test --release --locked -p wheelhouse-core --lib caption_probe_cost -- --ignored --nocapture`.
One local optimized run measured 65,536 successful lookups in paint order.
The ordinary scan and adaptive columns exclude the first adaptive lookup.

| Captions | Scan ms | Adaptive ms | First adaptive lookup µs |
| --- | ---: | ---: | ---: |
| 8 | 0.073 | 0.084 | 0.125 |
| 64 | 0.359 | 0.409 | 0.041 |
| 128 | 0.695 | 0.518 | 41.167 |
| 512 | 2.964 | 0.713 | 8.833 |
| 2,048 | 13.140 | 0.944 | 32.708 |

Small layouts retain a branch cost. A cold index may cost more than it saves
for one lookup. These timings do not measure frame rate.

Signed build `d542e6299417` matched all 48 phase images of `4f0247c`
through `tools/prism-overview/verify-tree.py`. The six synthetic runs
include nested Wall, Globe and Grid, drill-down, Up, choice and activation.
Both allocation suites passed (six ordinary and eight Prism). Those suites
do not isolate the first lookup. A new dense trial reached a host but
lost its only item label when the top of the marker left the usable area.

### Cropped workspace labels

With seven projects and 384 host placements of 111 synthetic subjects,
the signed replay on `221d97a` entered host-178 and lost its only visible
keyboard target after the window narrowed. The top of the tall marker
was under the overlay. The ordinary caption slot could no longer fit.

Keep the original anchor whenever possible. For an active item clipped
vertically, the host supplies the usable band in normalized coordinates.
Prism tries three points along the rotated local axis, accepting only a point
whose nearest hit in the same snapshot is that exact occurrence. The host
still places the pill, leader and focus ring. This does not guarantee a slot
in a crowded view. Hit boxes approximate the geometry. Each fallback may
trace up to three rays over the current boxes. No frame-time claim.

From wheelhouse with a signed Prism build run

```sh
python3 -B tools/prism-overview/verify-branches.py "$(mktemp -d)"
python3 -B tools/prism-overview/verify-branches.py "$(mktemp -d)" --hold
python3 -B tools/prism-overview/verify-tree.py "$(mktemp -d)"
```

Build `557632be9fe9` entered the project, host and workspace in both
trials. The second held the selection through another resize before
activation. Phase 5 showed the focused cluster shading label on the
visible marker. All 48 Expedition and Orrery phase images matched the
pre-index signed baseline at `4f0247c`. The 41 regular Prism overview
tests and five local Metal tests passed separately. Full occlusion was
tested with synthetic hit boxes. The signed runs injected keyboard
events and did not use a physical keyboard or VoiceOver.

### Portable navigation adapter

Draft #5053 at `5784c1a` keeps only occurrence and parent identities.
It now uses `wheelhouse_navigation_prepare` so callers cannot accidentally
link to the trial’s depth-aware preparation function. Add visual metrics,
focus for projected labels and pick tracing with their native consumers.
The 641 core and FFI checks passed with six ignored. The allocation
exercise also passed after the symbol rename, as did Clippy, wasm32,
generated header and independent C checks. The signed comparison below
covers the larger trial adapter. File identity refers to the earlier cut.

The [adapter](../../crates/wheelhouse-ffi/src/overview/navigation.rs) is byte-identical
to the file in the #5053 cut at `c2220ef`. It prepares the per-window
scene, advances the camera, routes gestures, resolves activation and
reconciles keyboard focus. The native trial passes the Z binding explicitly
to `wheelhouse_spatial_prepare`. Projection, texture delivery, the shared
clock and interrupted-flight contributions stay in the combined trial.
The draft does not enable a new UI.

Both builds ran the same public API exercise on two ordinary workspaces.
The first prepare allocated twice. A thousand warm prepare, camera and
focus reads allocated nothing. The test also covers a replaced producer,
an early or stale activation, a dragged press, descent, Up and clipping.
All eight allocation tests passed with the optional renderer enabled.

The signed combined host repeated [linked returns](#linked-returns) with
32 of 32 identical phase images against `01222e9`. All 14 moving samples
shared across the two rate pairs matched. The six keyboard runs in
`tools/prism-overview/verify-keyboard.py` passed on Flat, Wall and Globe,
including stale Return and a workspace activation on each. Inputs were
scripted. The portable draft alone has no renderer or native controls for
these spatial views. All three draft cuts merge cleanly in memory with
`8d5be7c`.

### Fallback inspector

In Grid with a document open, the document owns grouping and preview detail.
The older two-level inspector retains its preset and group limits for Rows or
for returning to the ordinary Grid. Changing the inactive preset cannot trigger
a new layout. Crossing that boundary resets the previous item sizes used near
preview thresholds. The portable profile draft never needs the preset API.

Reproduce in a signed optional fleet build from `wheelhouse` with
`WH_PRISM_PREPARE=1 python3 -B tools/prism-overview/fleet.py "$(mktemp -d)" isolation --phase-frames 40`.
The replay opens the same Projects document over Live and Chip presets and
checks both visits for preview work and identical images. The separate
`profiles` replay changes and restores the two-level controls.

At the signed `f5d5732` baseline the old Chip limit suppressed the document
previews on both visits. Frame 38 drew zero cells instead of 2,048. After
isolation both document runs matched all eight full-detail baseline phase
captures byte for byte. Editing and restoring the older inspector matched
another 16 of 16 baseline captures. These are scripted 1540 × 980 fleet
runs with animation disabled. All 66 overview tests and seven allocation
tests passed. The per-group return to Rows was exercised in Rust.

### Flat and spatial tile ownership

On the combined trial at `ea94a2c`, the core spatial record matches the one in #5053. A renderer that wants the atlas rectangle or label bottom uses the adapter's `FlatTile`. The native flat ABI retains the 72-byte record. The Rust spatial stream uses 56 bytes per occurrence on arm64 macOS. At the 512-tile limit a full spatial copy falls from 36,864 to 28,672 bytes. The shared slot still reserves room for the larger variant. This reduces bytes copied on spatial content changes, with no claim of a smaller slot or a faster frame.

| Reader in the combined branch | Responsibility |
| --- | --- |
| [Native world](../../native/src/uishell/uishell_world.c) | Send input and window dimensions. Use the generation of the displayed pick. |
| [Wheelhouse FFI](../../crates/wheelhouse-ffi/src/overview.rs) | Refresh spatial inputs, advance the camera, validate press and release, resolve activation, focus and detail targets. Keep the records in Rust. |
| [Worker queue](../../tools/prism-overview/src/native/tiles.rs) | One immutable batch per request. A queued spatial frame retains its type and contents when a newer request goes flat. |
| [World consumer](../../tools/prism-overview/src/native/world.rs) | Check the source revision and viewport before updating the branch table. Use only spatial records for occurrence matching, posing and picking. |

The controller still differs from the draft in two revision checks and the richer ordinary-branch iterator used to look up labels. This adapter lives on the trial branch. Keep #5053 held until the landing change includes its readers and the spatial scope has been agreed.

The 39 ordinary release tests and five explicit local Metal tests passed. The queue test holds old batches through a projection change and then alternates 100 submissions without allocating. The offscreen five-observer test compared 31 views across seven poses. Its dynamic traffic was 7,579,248 bytes versus 53,272,320 for independent preparation.

The combined core passed 64 overview tests plus the separately invoked Node fixture. All seven FFI allocation tests passed with `prism,overview-fleet` enabled. Initial spatial projection took two allocations, 1,000 gestures took zero and an ordinary busy overview update took 949.

Reproduce from Wheelhouse using a fresh output directory per signed build. Enable the fleet and Prism build flags, then run the following commands with the directory in `out`.

```sh
export WH_PRISM_PREPARE=1 WH_PRISM_POOL=1
python3 -B tools/prism-overview/fleet.py "$out" flat
python3 -B tools/prism-overview/verify-motion.py "$out"
```

With the old and new directories in `before` and `after`, compare the two motion providers separately.

```sh
python3 -B tools/prism-overview/compare-replays.py --flat --atlas "$before" "$after"
for mode in 1 gpu
do
  python3 -B tools/prism-overview/compare-replays.py --tree "$before/pair-$mode" "$after/pair-$mode"
done
```

The signed baseline `352f26926c45` loaded FFI `64db7348a667`. The signed candidate `200164427cbc` loaded FFI `d494e124cc3b`. Both used generated fleet data. All 482 flat atlas submissions and 104 phase captures matched across builds. Flat frame p95 was 11.85 → 11.99 ms, CPU lift 10.88 → 10.20 ms and resident lift 10.98 → 10.11 ms. These are single runs with concurrent compilation. They establish parity on the sampled frames, not a throughput improvement.

A separate baseline run without early preparation produced 47 of 48 identical CPU versus GPU images. The second Up transition differed at `return/phase-1` despite matching actions. The [return replay](#two-up-actions-and-layer-receipts) reproduced both captures. The comparator now reports asynchronous label readiness separately from label activations. A changed activation ID in a copied trace still failed comparison.

### Two Up actions and layer receipts

Run `python3 -B tools/prism-overview/verify-return.py NEW_DIRECTORY` from Wheelhouse with a signed fleet and Prism build. Use `--audit` on existing output. The ten launches replay Expedition with 111 generated subjects. This diagnostic keeps the existing action and pixel comparison strict. It records the request revision, last sent job and layer image the host retained, with its actual camera eye and aim. This measures the texture chosen for composition. It cannot establish when the display scanned it out.

In the first six runs the second Up took effect at frame 176. At 179 the host requested revision 74 at blend 0.11212. The signed host `8da304728d4c` and FFI `c6265a9c92e9` produced the following results in both CPU and resident mode.

| Worker | Retained revision | Visible transition | Capture SHA-256 prefix |
| --- | --- | --- | --- |
| Lazy | 72 | Return at 0.03029 | `9c101ad194d3` |
| Prepared | 73 | Return at 0.06561 | `c061d9582715` |
| Prepared with 65 ms hold | 69 | Prior branch still visible | `9db10bdee7e6` |

The first two hashes match the two different images in the original baseline. Both providers can produce both images. The original run had no receipt, so its precise scheduling remains unknown. Repeating the sequence with the capture 28 frames after the second Up gave revision 90 and identical pixels (`6dc91e8d8e33`) in all four prepared and delayed cases. The previous branch stayed visible for eight frames under the hold versus one without it. Changing the recorded branch or retained revision in a copied log failed the audit.

The replay deliberately delays only the worker under `WH_PRISM_HOLD_RETURN` in benchmark mode. No default pacing or queue change. Use matching retained poses to diagnose visual differences and keep wrong-time images visible in the frame-index comparison. Measure any future queue policy against the stale interval, input safety, linked observers and recovery.

### Interrupted navigation

The initial receipt audit also exposed a camera jump. A second Up started
at the prior destination while the first move was still in progress. Now
the window records the contribution of each visited branch at the input
edge. A reversal reuses that branch's entry. Ordinary moves still use just
the two endpoints. The worker receives immutable contributions directly
from Rust. Each lens fits its own shots and applies the same weights as the
geometry and hit boxes. A removed or reparented departure cancels the
blend. The native pose ABI stays unchanged.

The signed Expedition replay above reports Euclidean steps between the
retained layer images either side of each change. Compare matching requested
blends, since the new source state can advance the revision independently.
The reference is `df63def`. The new executable is `6449b1c8cac2` with FFI
`d20468621d97`. Distances are in scene units.

| Input at 90 frames per phase | Retained blends | Eye before → after | Aim before → after |
| --- | --- | --- | --- |
| First Up | 0.30184 → 0.00786 | 0.12448 → 0.01238 | 0.13976 → 0.01355 |
| Second Up | 0.23193 → 0.00786 | 0.13693 → 0.01492 | 0.14962 → 0.00796 |

Across ten signed launches, 74 of 80 phase images matched the previous build
byte for byte. The six changes were all the intended mid-motion capture at
90 frames per phase. The four longer replays settled on the original image
`6dc91e8d8e33`, including both 65 ms holds. The held CPU run skipped a step
on each return. Its second eye step measured 0.0174. All 67 core overview,
45 renderer including Metal, and seven allocation tests passed.

The motion test reverses 32 times at 40 ms intervals and checks eye, aim and
every hit pivot at the same instant before and after each command. This
proves position continuity for that fixture. Velocity can still change on a
reversal. Receipts describe the retained layer, not monitor presentation.
The [paired interruption replay](#linked-returns) checks the linked observer clock.

### Shared catalogue saves

At `a7b2da2`, the signed fleet + Prism release binary SHA-256 was `ee6207f67ec3dd50e28cbc30006236bd7c5d9bb22b169b8e55622d6894613095`. The fixture starts with 111 subjects and six profiles, adds an unsupported profile definition, copies the first presentation and extends its hierarchy. The seventh presentation has four levels after Update. The combined host saved one catalogue for the entire book. A reader linked to the portable Wheelhouse core at `e6c1880` opened both Update and Revert outputs, re-saved and reloaded each. Both resulting JSON objects equalled their inputs. The original 24,339-byte JSON string became 5,020 UTF-8 bytes before escaping in the user file. These sizes describe this fixture only.

Using the same build command as the leaf trial, from wheelhouse run

```sh
out=$(mktemp -d)
v=tools/prism-overview
python3 -B "$v/verify-persistence.py" "$out/saved"
python3 -B "$v/verify-peers.py" "$out/peers"
python3 -B "$v/verify-capability.py" "$out/restore" "$out/saved/update/user"
python3 -B "$v/verify-recovery.py" "$out/recovery" "$out/saved/update/user"
# old points at verify-persistence.py output on d372999
python3 -B "$v/verify-migration.py" "$out/migration" "$old/update/user"
```

All five checks passed. Two native windows made independent and conflicting edits. Disabled and restored Prism matched eight plain and eight restored frames. A truncated book survived fallback untouched. Opening the old array left the original encoded data intact. Explicit Update converted it. All seven documents and all eight before/after frames matched, with Metal arriving at frame 97 in all three migration launches. The 65 core overview tests included a separate private-catalogue round trip. The ancestry and private variants still require the trial host.

**Timing exception.** Comparing the first three saves against `d372999`, 23/24 full frames matched. During another build, Save copy phase 1 showed the fallback. The first Metal image arrived at frame 362 after 2,715,970 µs, beyond the capture at frame 179. The identical launch repeated alone received its first Metal image at frame 97 after 65,942 µs and matched all eight frames. This does not establish the cause or close the startup latency issue.

### First opening and the demand gap

The first Save copy exception above included 1,681,042 µs of pipeline setup. The last request in that opening came at frame 214. The next came at 360. The worker measured 996,090 µs between setup completion and processing a request. The combined 2.716 s pending interval therefore includes time when there was no overview on screen. The trace cannot identify why the original compilation was slow.

Reproduce with the signed optional fleet build from wheelhouse using
`python3 -B tools/prism-overview/verify-profile-startup.py "$(mktemp -d)"`.
The replay inserts a 1.6 s delay only into the two experimental launches.
The same button sequence adds a level and saves a copy in all three.

| Launch | Pipeline setup including hold | Post-setup wait | First Metal frame | Changed phases |
| --- | ---: | ---: | ---: | --- |
| Ordinary | 37 ms | 13 ms | 97 | reference |
| Delayed on first request | 1654 ms | 1059 ms | 362 | 1 |
| Delayed at window creation | 1647 ms | 6 ms | 160 | none |

All saved documents matched. The delayed, lazy case kept the native overview available for both edits. The prepared case recovered all eight captures, with the first Metal frame after both actions. These are host texture receipts, not display timestamps. Single-window interactive `demo.py` now uses the existing early preparation switch. Use `WH_PRISM_PREPARE=0` to opt out, or `--prepare` to exercise it in a replay. Regular Wheelhouse, disabled Prism and peer windows retain their defaults. Each prepared window can create a GPU device. Do not generalise this policy to every window without measuring that cost.

### Refreshed Tide baseline

On the disposable signed Mac host built from `d372999` with the existing test publisher overlay, `verify-tide.sh` passed 105 ingress tests. The pinned and shared renderers matched all 56 JPEGs and six display replacements. Both launch orders passed. `verify-camera.sh` confirmed all 205 camera-first and 157 host-first publications on stamped drawables. Three camera-first callbacks returned zero timestamps, but later presentations confirmed those versions. No callback was pending. Median publication to shown times were 48.040 and 48.187 ms. Terminal command to shown took 141.838 and 141.103 ms. The six visible clears ranged from 51.037 to 82.207 ms. The [camera procedure](../../tools/prism-overview/CAMERA.md) remains a synthetic local trial with a private launcher. These figures exclude an independent live performance clock and do not cover the later catalogue edit.

### Signed leaf replay

The combined fleet and Prism release build at `b3edd40` passed codesign verification (SHA-256 `6272e11310940a6a6515cc4d8e6c02068df6f86a3aea3bf7043e53901191f4a0`). Four fresh launches used the same 111 synthetic subjects, flat view and Strip placement at 1540 × 980. A member profile with labels disabled was applied to neither level, just the intermediate level, just the leaf or both. Both comparisons changing only the intermediate level matched byte for byte across all eight full PPM frames. Changing the leaf affected phases 1, 4, 5, 6 and 7. Phase 0, the open workspace, matched. This checks document interpretation with a fixed fixture, not a live agent feed. Three additional launches preserved an unknown profile through Save copy, reload, Update and Revert.

After removing the second compiler in the combined trial (`d372999`), the same seven launches matched all 56 full frames from `b3edd40` byte for byte. The rebuilt signed binary SHA-256 was `f85d9edb06609907f541233751d3eb1e411ad023c9505d7f32f20d50e00565ed`. The same compiler now drives the 186 matching structural cases and the window. The trial still supports the earlier catalogue-free ancestry documents for native callers. Clippy, all 64 core overview tests including the Node case and five FFI allocation tests passed.

A fifth label case now selects only convoy `5925895069793956191` by instance in the document. In phase 1 its 21,940 changed RGB components were confined to x 1101–1482 and y 345–386, each identical to the equivalent change when all leaf labels were hidden. The other branches were unchanged. The full five-launch check passed twice, once with the additional instance supplied separately. This tests rendering the selected instance. See the separate tree replay for pointer input.

From wheelhouse with the fleet build prerequisites installed, run

```sh
WHEELHOUSE_PRISM_BUILD=1 WHEELHOUSE_FLEET_BUILD=1 bash native/build.sh wheelhouse release
out=$(mktemp -d)
python3 -B tools/prism-overview/verify-leaf.py "$out/leaf"
python3 -B tools/prism-overview/verify-persistence.py "$out/saved"
```

### Earlier rehearsal

Use the local `codex/r976-ba2-*` branches on main `ba2b880`. The base
is main itself. Its generated Wheelhouse BUCK file already matches the
old base fix `8776d43`. The refresh kept the review dependency graph.
For each of 23 commits, the only changes from the earlier tree are
under `flotilla/crates`, which match main exactly.

| Review line | Local tips in order |
|---|---|
| Grouping, profiles, navigation | `a406bca`, `6b08b7f`, `bd8abe8` |
| Engine, display | `f688ecf`, `d19ac22` |
| Adapter from navigation and engine, then host | `55b750a`, `caa8d49` |
| Interaction and retained motion independently from host | `480c0af`, `0da245c` |
| Reconcile both with display, then take the follow-ups | `4ca6175` |

Buck regeneration passed on base, grouping, profiles, navigation,
engine, adapter, host, interaction, retained, display, combined,
receivers, lifecycle and copies. The combined branch passed the Prism
feature script, independent core check, wasm32 core check and Clippy.
No hosted checks or independent application runs on the refreshed
intermediate cuts are implied.

During refresh the broad Wheelhouse suite had one failing target.
The generated rich-text case `a_view_follows_a_growing_conversation`
moved a reader from block byte 4 to footer byte 0. A random standalone
run passed on main. Replaying the exact Hegel failure against `ba2b880`
in a separate worktree reproduced the same two keys and positions.
The rich-text crate is unchanged by this series. Keep the full suite
marked failing until that issue is resolved.

### Earlier checks on 7680b27

The Binnacle library test target contains zero cases. Run
`cargo test --locked -p binnacle-group` including the integration tests.
All 67 passed at the combined tip with an identical Binnacle subtree.
Profile and navigation cuts passed 55 and 62 filtered overview tests.
The engine passed 27 default tests and a performance check, display
checked with surface-map and compute-vertices, and the adapter passed 18
tests. The combined build passed both Prism Buck unit targets, the
Wheelhouse Prism feature script and the wasm32 checks for both cores.

All twelve revisions including the base passed diff and Buck regeneration
checks. Host, interaction, retained, combined and reassembled also passed
the five filtered FFI tests and generated header checks. These are local
checks. Hosted CI and review remain outstanding.

### Reviewing the follow-ups

These local branches use the prefix `codex/r976-ba2-`. Each builds on
the preceding row, starting from `combined` at `4ca6175`.

| Suffix | Tip | Review surface |
|---|---|---|
| receivers | `a4e0d57` | Shared Prism changes, including the fully moving assembly fix |
| lifecycle | `3bd268c` | Window and worker ownership, generation checks through the C bridge, linked motion, retained terrain |
| focus | `b4c121c` | Selected world label and stale input during resize |
| demand | `ee0f3b4` | Live terminal size and idle probes |
| return | `5355a99` | Local session and two separate Jackstay grants |
| camera | `f9cf70f` | Continuous return stream, handoff and recovery experiments |
| evidence | `8a7ded8` | Plan and comparison notes through the camera trial |
| footer | `0affa6c` | Independent width for the world readout and camera control |
| limit | `74b6b47` | Worker hold and capacity checks |
| startup | `f263b33` | Early label interaction through first GPU image |
| copies | `14cf9d7` | Reject a sibling group’s cluster, exercise repeated placements and clipping |

The copies cut and integrated `9972725` have identical trees. Compare
with `git diff --exit-code 14cf9d7 9972725`. The copies cut passed
header generation, 63 overview core tests (one ignored), 40 adapter
tests including Metal, six overview bridge tests and seven allocation
checks. See [Repeated workspaces and clipping](#repeated-workspaces-and-clipping).

### Earlier follow-up checks on 7680b27

The evidence tree equals the integrated `0182ef7` tree. Check with
`git diff --exit-code 11954a9 0182ef7`. The receiver cut passed
`bash wheelhouse/ci/check-prism.sh`. Lifecycle, focus and limit each passed
Buck regeneration, C header generation, 63 filtered overview core
tests (one ignored), five filtered bridge tests and respectively 38, 39 and
39 adapter tests including the Metal workers. The demand, return, camera and evidence cuts keep
the same Rust sources and dependency graph. Checked diff whitespace,
ancestry and changed Python and shell syntax at each step. Signed
runtime evidence below comes from combined builds. The isolated cuts
still need their own native host runs before independent release.

One independent signed check used `standalone-focus` at `32b54fb`,
which applies the footer change directly after focus, without the
demand, Jackstay or camera changes. The two resize cases opened the
same workspaces. Against combined `b7a80ac`, 15 of 16 captures matched.
The cold Scatter launch spent 1.639 seconds building pipelines and
missed the first keyboard walk. Its second opening passed. A repeat
spent 34 ms building pipelines and all eight Scatter frames matched.
Keep that failure when comparing the two builds. The
[startup follow-up](#navigation-during-pipeline-compilation) tests navigation
through the same interval with an injected delay.

### Repeated workspaces and clipping

The host already excluded other groups when drawing nested panels.
The Rust bridge used the local cluster number alone when calculating
keyboard rectangles. A second group can have the same cluster number.
A bridge regression test gives the two tiles overlapping panel bounds.
It exposed a hidden target before the fix. Checking the projected
cluster’s owner now rejects that tile in both directions. A separate
allocation test measures zero allocations over 1,000 idle projections
and 1,000 moving projections with nested panels.

Run from `wheelhouse/` with a fresh output directory.

```sh
python3 -B tools/prism-overview/verify-copies.py "$out/copies"
python3 -B tools/prism-overview/verify-clipping.py "$out/clipped"
```

Signed Mac host `562049f78ad3` and bridge `c2760e28a8eb` used synthetic
inputs. In Scatter and Islands each of 111 workspaces appeared under
two hosts. The test intersects actual visible keys before and after
changing groups and narrowing the window. An AccessKit request for the
other parent did nothing. Focus stayed on the same occurrence whenever
marks were available. The current parent’s key opened the workspace once.
In the nested Wall case, the second group kept 111 visible placements
and one focus through resize. Directions reached tile indices 112 and
124. Return activated 124.

On the 32-workspace fleet, visible counts went from 21 to 2 to 25 on
Wall and 14 to 6 to 14 on Globe. Zooming the focus out of view cleared
it. Return did nothing while clipped or after zooming back. A fresh
arrow and Return opened a different workspace. On Globe, the current
workspace regained its selection indicator independently of keyboard
focus. All 16 Wall and Globe checkpoints matched the pre-fix bridge.
The deliberately overlapping bounds were exercised at the bridge,
not reproduced by those camera paths. This does not exercise physical
keys, VoiceOver delivery or complete occlusion by another surface.

### Navigation during pipeline compilation

The first worker job used to wait for all Metal pipelines before it
could respond. The optional Mac renderer now starts compilation on a
helper thread. The render worker can pose the scene and return a label
snapshot over its bounded reply channel in the meantime. The shell
shows “Preparing 3D…” and uses the usual captions, keyboard navigation
and accessible marks. Arrow keys act on visible labels. No input is
queued for a future layout.

The provisional and displayed snapshots have different lifetimes.
Changing the source, extent, branch, mode or provider invalidates a
mismatched projection. Only a displayed image permits a ray pick or
counts as a provider commit. Once compilation finishes, the same stage
makes a full upload, even if it can reuse the last pose. Subsequent
updates use the ordinary patch rules. Flat views keep their native
fallback during pipeline setup.

Run from `wheelhouse/` with the signed optional build and a fresh output root.

```sh
python3 -B tools/prism-overview/verify-startup.py "$out/startup"
python3 -B tools/prism-overview/verify-startup-click.py "$out/pointer"
python3 -B tools/prism-overview/verify-linked.py "$out/pressure" --source-hz 15 --pressure
```

Signed Wheelhouse `b46fdf014ff4` and bridge `c690866f0622` ran the
fourth-pass fixture, opening the overview on step 210. The delayed
case adds 1.6 seconds to pipeline setup only in the isolated benchmark.
Times below are shell steps measured by the placement walk.

| View | First mark, ordinary / delayed | First image, ordinary / delayed | Matched whole-window checkpoints |
|---|---|---|---|
| 3D Scatter | 212 / 212 | 216 / 378 | 8 of 8 |
| Islands | 213 / 212 | 217 / 378 | 8 of 8 |

A separate ordinary run matched all 16 complete checkpoints from
before the change. The startup cut passed Buck and header regeneration,
40 adapter tests including Metal, 63 overview core tests (one ignored)
and five bridge tests.

The three keys on steps 240, 250 and 260 visited the same occurrences.
Focus held through step 419. Both subsequent descents opened the same
workspace as their control. Those captures compare the complete views
after handoff. They do not claim visual equivalence while only the
labels are visible. The separate Expedition pointer trial clicks a
platform visible in the control and absent during startup. That click
has no effect during setup. Its visible caption enters the group.

Two initial regressions were caught by the linked replay. Storing early
labels as a displayed image suppressed the first CPU commit in the log.
Omitting tracing during preparation then made the first shared pose look
like a reuse without an advance. Separate snapshots and one projection
function now keep both records accurate. The unchanged pressure check
matched all 16 captures. During 14 texture retries the peer advanced
three times. Both windows recovered from loss of the worker and a fresh
click dispatched once. This tests synthetic host input and completed
draws. Device acquisition, physical input, system accessibility delivery
and monitor presentation latency remain separate checks.

### Regrouping and terrain lifetime

Combined `1a325f2` and reassembly `0824687` have equal trees. Keep the
engine change `7ce39a4` ahead of the terrain split `9ea35a1`. An object
whose triangles all move has no stationary index buffer to bind. The
five-camera Metal trial previously stopped on an empty buffer slice.

**Fixture evidence.** The [placement tests](../../tools/prism-overview/src/native/world/placements.rs)
compare a retained scene with fresh construction over eight edits, two
spatial layouts and both motion providers. The same item occurs in three
places. Reparenting, insertion, removal, return and reordering preserve
surviving platform handles. Retired handles stay invalid. Picking the
focused occurrence at its projected tip works at each step. A held frame
keeps its old bounds. The 48 camera iterations after each sequence allocate
nothing on the measured Rust thread. A direct first member of a shared
platform used to inherit an empty motion span and panic on a status change.
The 24 repeated status updates now allocate nothing in the CPU fixture.

After first displacement the resident provider keeps an independent
terrain source across status changes, including at rest. The pose test
checks pointer identity, one terrain build and equality with the CPU
triangles. Foreground edits still replace the moving mesh. A structural
edit can rebuild the cast, and changes to anchors regenerate the coast.
The first frame, chart background and CPU fallback retain their old paths.
Immutable GPU traffic is not included in the dynamic byte counter.

**Signed Wheelhouse replay.** Compare two fresh output roots with the
same arm64 executable `ed99bd8b0c0d` and bridges `6fe09a8b732b` then
`782a7cb16d7f`. Run the first command on each build, from Wheelhouse.

```sh
python3 -B tools/prism-overview/verify-motion.py "$out"
for arm in pair-1 pair-gpu; do
  python3 -B tools/prism-overview/compare-replays.py --tree "$before/$arm" "$after/$arm"
done
python3 -B tools/prism-overview/verify-linked.py "$out/pressure" --pressure --source-hz 15
```

All 48 captures matched between builds in each arm and between arms
on the candidate. After phase zero the CPU and resident frame p95s
were 10.93 and 10.89 ms before, 10.68 and 10.34 ms after. These are
single loaded runs of the scripted host, without display timing.

The first pressure run failed. Both pipeline setups took 2.044 s and
the first startup report came after flat frame 240. No spatial press
landed. The verifier now identifies that case and still fails it.
A warm repeat at 47 ms setup matched 16 captures. During 14 blocked
retries the peer advanced three times. The primary resumed at blend
0.684. Both observers detected worker loss and opened one target once.
Preserve the cold run when measuring startup. The warm run proves
recovery only after the view is available.

**Second consumer.** Local Orbit `80e0b71` pins engine `7ce39a4`.
Committed tree checks and three source selection tests passed. The
signed shared Studio build passed rig replay. Matter and the Lakeside
keyframe journey matched 10 deck regions and 26 full images from
`matter.RvFF093U` and `cadence.In9WoGrx`. Four monitors refreshed
together at all 21 advances. These are synthetic inputs with a
replacement device adapter. The bundled build was last exercised at
the previous pin. Live hardware, current bundled runtime and displayed
cadence remain unverified at this pin.

The combined gates passed 38 overview and 93 performance world tests
including Metal, focused Clippy, both Buck targets, the feature script
and both wasm32 core checks. The wider Wheelhouse run passed 1,135
tests with 15 ignored and the previously observed rich-text failure
`a_view_follows_a_growing_conversation`.

### Previous refreshes

Combined `b07d634` and reassembled `3e3ccab` have identical trees including
main `7680b27`. The two upstream commits since `fd28fda` changed Flotilla
outside Prism, Binnacle and Wheelhouse. [Mixed placement tests](../../../prism/README.md#mixed-placement-and-panel-receiver-measurements)
cover the engine delta. All 93 release world library tests passed including
Metal with performance, surface-map and compute-vertices enabled. Equipment
Clippy passed with warnings denied. The full performance Clippy check still
flags existing chunk loops, argument count and test ordering outside the
receiver changes. The eleven individual cuts below retain their earlier base.

The refresh through `323f20a` includes main `fd28fda`. Merge `86dfd17`
kept both the incoming picker and the projection FFI tests and regenerated
the shared header. Start both review lines with `39855b2`. Regeneration
on upstream alone already changed picker test flags and format roots.
The combined branch carries that Buck correction too.

| Local review | Tip | Depends on |
|---|---|---|
| Grouping → profiles → navigation | `e5adbba` → `0aa28e4` → `d03bf7f` | Buck correction |
| Engine → display | `47e87a4` → `352e058` | Buck correction |
| Adapter → optional host | `06525f7` → `7bcf545` | Navigation and engine |
| Interaction and retained motion | `be31c1b` and `13da89c` | Host, independently |
| Reconciliation | `8838ba2` | Interaction, retained motion and display |
| Reassembled with later trials | `8aa4717` | Reconciliation |

All eleven cuts passed diff and Buck regeneration checks. Each ran its
focused Cargo tests or, for display, the surface-map and compute-vertices
feature check. Host and subsequent cuts also checked the generated header.
The reassembled tree matched `323f20a` exactly. Nine focused Buck targets,
Clippy, formatting, independent core, wasm core and the Prism feature
script passed on the combined checkout.

Signed release `14941089af7b` passed sidebar and preview diagnostics.
The [worker loss replay](#worker-loss-during-a-press) matched 40/40 pairs.
All 80 captured frames were byte-identical to the pre-refresh run. This
rechecked scripted interaction in the native application. The larger
192-frame comparison below belongs to the earlier base.

<details>
<summary>One upstream failure in the broad Wheelhouse Cargo run</summary>

1,129 passed, one failed and 13 were ignored. Growth moved the reading
anchor from a block to a footer in `a_view_follows_a_growing_conversation`.
The same input failed on detached upstream `fd28fda` with only the
following attribute added to the test in
`wheelhouse/crates/wheelhouse-rich-text/src/conversation_tests.rs`.

```rust
#[hegel::reproduce_failure("AXicxVVbCoQwDEzS3bos+Cl4f/BMXkelglRCjGmiPx0wj8aZoZkQAP7bkQuMBbAAGAErSOoCthwCANUpbCa5DJiMk4Fn3Q7fAJJ9NPKxouIjqflk7R3o1uTZjJ06G7uQcYh8VzFFTCoYCvyudZdAyvy0yWF1j1WAxtZsrI+bJRDwHXYbb5CeNYpzeaAA9fASuN43VLHuLuVsz8fI0hfof0VKcV1EjdSl654R2+kAWo+5UzetPXxaFwvSZBSN")]
```

Run `cargo test --locked -p wheelhouse-rich-text --lib a_view_follows_a_growing_conversation`.
The overview stack leaves that test and crate unchanged.

</details>

### Earlier base at 095454d

Merge `19f7c27` brought in `095454d`. The [Buck2 migration](https://github.com/flotilla-org/flotilla/pull/5009)
removed the job running [optional Prism checks](../../ci/check-prism.sh).
The refreshed host keeps upstream Buck jobs and selects a separate macOS
job for those checks. Local selection included Prism, adapter and Wheelhouse
edits and excluded an unrelated Spyglass README edit.

| Review | Local tip | Depends on |
|---|---|---|
| Grouping → profiles → navigation | `3010bf8` → `c709e7c` → `0594463` | Main |
| Engine intake with formatting and lint fixes | `b5a1230` | Main |
| Display | `33312b2` | Engine |
| Adapter → optional host | `c15418f` → `b2eef7a` | Navigation and engine |
| Interaction and retained motion | `a3d6d8e` and `d385e31` | Host, independently |
| Reconciliation | `236f4df` | Interaction, retained motion and display |

The first reconstruction `e0e5cea` matched `19f7c27`. After moving rustfmt
and Clippy changes to the engine cut, `236f4df` matched `e54e798` by Git tree.
On the combined intake, Buck passed 414 tests with 10 ignored. The feature
script, header check, independent core check, wasm core build and Buck
regeneration passed. Check each isolated cut before requesting review.
The host replay used `d36c59c` before lint changes and matched 40/40 spatial
frames. The signed refresh matched the older reference in 192/192 window
captures, 24 action sets and 5,830 traced atlas visits.

### Moving targets and linked replacement

In the synthetic Expedition replay the pointer at (1000, 645) was on the
platform at frame 170. At 172 a workspace occupied that pixel. The old host
opened it. The updated controller requires matching generation, group,
cluster and item at both edges. The [crossing replay](../../tools/prism-overview/verify-crossing.py)
keeps the original gesture and a longer hold to 176. Both crossed onto
workspaces and dispatched zero actions. The longer hold reached a different
marker. A positive 172–174 click and a settled label click still open the
same workspace.

[Linked replacement](../../tools/prism-overview/verify-replacement.py) uses
the signed Wheelhouse window and synthetic sources. It asks for CPU posing
at the root and resident posing inside a branch. The return case commits
CPU → resident → CPU. Editing without descent stays on CPU. All 48 images,
framing and actions matched continuous CPU posing with the same inputs.
Post-start frame p95 was 11.134 ms fixed and 11.689 ms switching in one
run. This measures host frame work, not display latency. Each change
reprepares geometry. The swap policy only runs under the benchmark flag.

The final default run differed from the refresh at tree/item phase 1
when the positive click moved two frames. The first atlas transition
moved from frame 173 to 175. Replaying that case on the earlier signed
host with identical click times gave an exact match. Using that host
case and the other 23 refresh cases, all 192 frames, 24 action sets and
5,828 atlas submissions matched. The original crossing remains a separate
negative test. These checks cover synthetic workspaces on macOS.

A separate Metal test queued a completed resident result, advanced another
view, switched back to CPU, then delivered the stale result. The old lease
and hit map survived until the requested frame arrived. All 27 adapter
tests including GPU cases and six allocation tests passed. This exercises
two workers. Shared simulation ownership, held input across resize and
a rejected resource request still need end-to-end evidence.

From `wheelhouse` after building the optional release, use fresh directories.

```sh
out=$(mktemp -d)
python3 tools/prism-overview/verify-crossing.py "$out/gesture"
python3 tools/prism-overview/verify-replacement.py "$out/linked"
cargo test --locked -p prism-overview --lib -- --include-ignored --test-threads=1
```

### Saved profiles and changing membership on the refreshed host

The signed replay kept both versions of conflicting saves across two
windows. Copy, Update and Revert preserved unknown definitions over three
launches. Removing a branch during descent and during return cleared the
stale path one frame after each membership change. These are scripted
workspaces. The peer test uses two windows in one process.

The recovery check truncates the inner profile JSON while preserving
the outer Wheelhouse configuration syntax. It checks the diagnostic,
fallback membership and preservation of the broken payload. A fresh launch
with the original text restored must recover the saved seventh profile.
This exercises operator repair. Automatic reconstruction remains open.
The outer settings format requires literal UTF-8. A first fixture wrote
JSON Unicode escapes at the outer level and changed punctuation on read.

```sh
# From wheelhouse with the signed optional build
out=$(mktemp -d)
python3 tools/prism-overview/verify-peers.py "$out/peers"
python3 tools/prism-overview/verify-removal.py "$out/removal"
python3 tools/prism-overview/verify-persistence.py "$out/saved"
python3 tools/prism-overview/verify-recovery.py "$out/recovery" "$out/saved/revert/user"
python3 tools/prism-overview/verify-capability.py "$out/capability" "$out/saved/revert/user"
```

The local P4 follow-up `codex/r976-mixed` at `b216df0` compares inline,
boxed and keyed panel contact storage. The full results are in that
branch's prism/README.md. With 16 panels among 1,024 placements the
median CPU pack cost was 4.061, 5.430 and 5.979 microseconds respectively.
The dense upload remained 196,800 bytes for each. This experiment has no
production renderer or Orbit pin changes on the combined branch.

### Group layout source

The group inspector distinguishes an inherited profile from an explicit
choice, including a choice identical to the default. The selection stays
visible by name even when the relevant button is on another page.
From wheelhouse with a signed Prism build run

```sh
python3 -B tools/prism-overview/verify-scope.py "$(mktemp -d)"
cargo test --locked -p wheelhouse-core --lib fourth_pass_placements -- --ignored
```

Signed Mac build `d3ce101f2fd8` passed four synthetic Expedition launches
at 1540 × 980. The same level-two convoy showed inherited Strip, local
Grid, local Strip and inherited Strip after reset. For inherited Strip
and local Grid, phase 1 matched the previous signed build outside the
caption. Supply `--before` with the prior default and local capture
directories under one root to repeat that comparison. The separate
fourth-pass placement test checked that the sibling retained its layout
and the selected path stayed stable. These checks cover different
properties. A new layout can legitimately move neighbouring geometry.

### Mixed window capabilities

Run `python3 -B tools/prism-overview/verify-window-capabilities.py "$out"`
from Wheelhouse with the optional signed fleet build. Use a fresh directory
or add `--audit` to repeat checks on the existing evidence.

Each window records its renderer request at startup. Its worker, profile
reader and lens controls share that choice. Worker health stays separate so
a retry need not reset an edit. Only the two-window scripted benchmark can
override the process default per window using `WH_BENCH_PLAIN_WINDOW`.
The ordinary UI has no additional switch.

Signed build `36814b6d055b` used 111 generated subjects at 1540 × 980.
The initial save and the all-Prism and all-plain controls matched all 40
phase images from `3bf33a5`. The two renderers differed in five phases.
In both mixed orders only one worker started and each window matched
its own control across all eight phases, 32 comparisons in total. The
Prism peer then added and saved a fourth grouping level. The plain
window kept the same eight images. The other five profiles and shared
catalogue were unchanged. Both windows reopened the saved four-level
profile with Prism and agreed on all eight phases.

This covers deliberate startup availability in the same process. It does
not test a live device loss, a change in permission while editing, or
delivery of another window's save to an already open idle inspector.

### Interrupted access to Prism

The [capability check](../../tools/prism-overview/verify-capability.py)
runs the ordinary overview with clean settings, restores the saved
four-level seventh presentation with Prism, disables Prism for one launch
and reopens the result with Prism. Each process starts with a separate
copy of the preceding settings. The six other presentations and unfamiliar
layout definitions must survive as well. The saved document is compared in
full, including its selected index. A missing document fails the test.

On the signed fleet binary `8cdfbfe7e8dc` with 111 scripted sources, all
eight plain captures matched their clean controls byte for byte. All eight
restored captures matched the first Prism launch and the saved document
was unchanged. Disabling Prism leaves the document dormant. The ordinary
overview uses its own layout. This models availability across launches with
a runtime flag. See [mixed window capabilities](#mixed-window-capabilities) for the
simultaneous case. Device recovery still needs separate tests.

A second signed fleet host with the Tide test overlay (`13f75b3bd61d`)
missed phase 1 on the first attempt during a concurrent build. The first
Metal result arrived at frame 361 after 2,712,614 µs. Membership and the
document were correct, but 790,208 pixels differed. The repeat delivered
the first results at frames 95 and 96 and matched all 16 comparisons.
The cause of the delay remains open. The verifier rejects a result that
first becomes ready after frame 179 even if both captures happen to show
the same fallback. Use `--inspect` with the same arguments to recheck
existing evidence without launching the client.

### Two observers under pressure

The [signed resize replay](../../tools/prism-overview/verify-resize.py)
compares two policies in the same optional release. The reference keeps
idle images until it needs their slot. The candidate drops unused images
at other extents even on a cache hit. An outstanding reader always wins.
Pooling still requires `WH_PRISM_POOL=1`. The reference switch requires
the benchmark and statistics flags.

| Scene | Last RGBA bytes before → after | Peak RGBA bytes before → after | Allocations before → after |
|---|---:|---:|---:|
| Wide | 3,723,788 → 3,723,788 | 8,696,812 → 8,696,812 | 6 → 5 |
| Picked | 16,635,344 → 3,723,788 | 21,608,368 → 25,912,220 | 9 → 13 |
| Picked islands | 20,939,196 → 3,723,788 | 25,912,220 → 25,912,220 | 10 → 13 |
| Swap | 20,939,196 → 3,723,788 | 25,912,220 → 21,608,368 | 10 → 12 |
| Changing | 4,889,304 → 4,889,304 | 8,696,812 → 8,696,812 | 7 → 7 |

All 40 captures and 175 atlas submissions matched. Post-start host p95
was 10.879 → 11.043 ms in one pair. Last means the last successful
acquisition. Counts include each pool slot once at four bytes per pixel.
Actual GPU residency, allocator overhead, other attachments and process
memory are unmeasured. Timing of reader retirement affects peak and reuse.

A separate Metal test passes one retained OverviewWindow projection to
two workers. It holds six reads, begins a press, switches CPU to resident
posing during resize, observes a worker retry and moves the other camera.
Releasing one read admits the pending frame. The previous image survives
pressure, the stale press cancels and a fresh click dispatches once at the
controller. Both cameras see the same world bounds. Removing the profile
also exposed a missing edge from ordinary clusters to their group. The
adapter now uses the original logical parent and label for these edges.

The adapter also rejects a stale revision or invalid extent before
changing the scene. Its queue test covers 511, 512 and 513 tiles. The
Metal fixture checks 32 and 2048 pixel widths plus rejection at 31 and
2049. These checks don't exercise system input or simultaneous native
window suspension. One projection shared by two workers still involves
two scene extractions. See [five views of a moving hierarchy](#five-views-of-a-moving-hierarchy)
for the separate single-worker test.

```sh
# From wheelhouse
python3 tools/prism-overview/verify-resize.py "$(mktemp -d)"
cargo test --locked -p prism-overview --lib one_projection -- --ignored
```

### Five views of a moving hierarchy

At `fb34be4` the optional worker advances the hierarchy once and fits a
camera on the result. The [Metal test](../../tools/prism-overview/src/native/world/observers.rs)
varies camera yaw, aspect and draw order over seven animation steps.
It switches CPU → resident → CPU. The same item appears in two clusters.
Picking must still find occurrence (1, 4, 5). One observer keeps the
first texture and pick map across four updates while another switches
to portrait. The six-slot pool serves all five observers. Reading the held
texture again after the fourth update returned its original bytes.

| Comparison | Result |
|---|---|
| Shared geometry vs fresh CPU construction per view | 31/31 RGBA images, bounds and projected picks identical |
| Shared preparation vs one observer with the same provider changes | Both prepared seven times with 7,579,248 dynamic mesh bytes. Extra cameras added zero to this counter. |
| Fresh CPU reference | 31 preparations and 53,272,320 dynamic mesh bytes |
| One debug run, redraw through synchronous readback | 2.53 ms median, 6.44 ms maximum |

These bytes omit other GPU traffic. The fresh CPU path rebuilds each
view. Its upload total overstates the cost of separate retained workers.
The times include a readback buffer and fence. They cannot establish
display latency or speedup. This fixture shares a prepared hierarchy on
one device. Production windows still run separate workers. Their clocks,
profiles, grants and gestures can differ even for the same workspace.

The close camera exposed a framing bug. At yaw zero and pitch 0.95 the
marker moved from normalized device x = −0.594 to −1.042 at 80% focus
and back to zero. Scaling an interpolated camera distance applied the
zoom twice during the move. Interpolating the fitted eyes keeps the
marker visible and pickable in 606 samples covering three angles, two
aspects and 101 focus values. The wider five-view comparison uses 35%
focus. The camera regression runs without Metal.

```sh
cargo test --locked -p prism-overview --lib observers -- --include-ignored --test-threads=1 --nocapture
```

Signed macOS release `19e6302a0c52` loads the Rust bridge dynamically.
The initial split with bridge `5b4b64104fc0` matched all 80 previous
worker replay captures. With the camera fix in `ea486718cbab`, the
[tree replay](../../tools/prism-overview/verify-tree.py) matched all 48
earlier captures including both placements, nested selection and return.
All 80 worker replay images also matched after the camera fix.
All 32 overview tests passed including four Metal cases. The broad
Wheelhouse run had 1,130 passes, 14 ignored and the same upstream
reading-anchor failure documented above.
The captures sample scripted input at fixed phases. The 606 intermediate
projections above have separate fixture coverage.

### Linked windows in signed Wheelhouse

The [linked replay](../../tools/prism-overview/verify-linked.py) launches
two native 1540 × 980 windows using 111 synthetic entries. Run from
`wheelhouse` after building the optional fleet and Prism release.

```sh
out=$(mktemp -d)
python3 -B tools/prism-overview/verify-linked.py "$out"
python3 -B tools/prism-overview/verify-linked.py "$out" --audit
```

1. Run Expedition with two independent workers. Repeat with both windows
   using one device, worker, stage and renderer. Enter the convoy and kind
   branches, switch CPU → resident → CPU, rotate one camera and hold the
   other pointer over a platform as a marker moves under it. Check branch
   order, action count, replacement generations and all eight captures
   from each window.
2. Run the independent 3D Scatter control. In the linked run hold a press
   while zooming and force the shared worker to exit. Both layers must
   invalidate their input and reconnect. Rotate the other camera, release
   on the original target and click again. Only the fresh click may open
   the target. Compare sixteen further captures against the control.

At `e3f74d0` signed host `19e6302a0c52` and Rust bridge `5be48ef2c657`
matched all 32 reference captures. The linked navigation run requested
213 spatial views from 44 hierarchy advances. Of 38 distinct moving
poses, 37 reached both observers and 12 were seen at different yaw angles.
No moving pose advanced twice. Host receipt took 9.954 ms median and
38.137 ms maximum including startup. Both windows detected the single
disconnect on frames 118 and 119. On reconnection the observer slots
swapped, so the input check follows generations instead of channel order.

All 34 adapter tests passed including the Metal test with one observer
left unread and then closed. Buck, Clippy and Prism feature checks passed.
The broad run had 1,131 passes and 15 ignored with the same upstream
rich-text failure. The additional trace formatting change was checked
with the adapter and Buck tests and the signed replay.

Only the isolated benchmark with peer input, pooling and `WH_PRISM_LINK=1`
can request this pairing. It pairs two constructors on one UI thread.
The first endpoint offers a weak reference. Either layer may close first.
Each keeps a six-slot pool, generation, revision, reply queue and displayed
hit map. One request per observer can be outstanding. A paused observer
can leave its reply unread without stalling its peer.

Reuse requires the same placement, actual tiles, branch table, target,
branch, departure and blend. Changing provider or switching to flat
clears the cached pose. Different cameras observe the same pick boxes
under their own generation and source revision. Different inputs take
the ordinary advance path, so alternating unrelated scenes can thrash.
A shared graphics worker also couples failure and GPU latency. Use
independent workers for ordinary windows. The replay pairing conveys
no authority to link arbitrary live workspaces.

The hierarchy is evaluated from the supplied pose. This proves reuse
when the requests agree. Windows still run their own navigation clocks.
A free-running simulation needs a source tick and a bounded retention
policy for late observers. The host receipt trace includes polling and
startup. It does not measure compositor presentation. A diagnostic retry
found a native trace interleaved inside a Rust number. The pose record
now goes to stderr in one write.

### Linked returns

The signed `cf78c80` replay drew a future pose at ticks 199 and 206.
The Up button changed navigation before the renderer sampled the window,
but the paired clock accepted that movement on the following tick. The
15 Hz observer even submitted at 206, between scheduled ticks. Entering
a branch already happened after drawing. The overlay now queues Up with
the other moves, so a release finishes the current sample in both views.
Ordinary pointer navigation also starts the return on the following frame.

From `wheelhouse`, run `python3 -B tools/prism-overview/verify-linked-return.py "$out"`
with a new directory. Add `--audit` to check existing evidence. Two windows
follow the same four moves through Expedition on one Metal worker, first
at 60/60 Hz then at 30/15 Hz. For every moving tick the replay checks the
source curve, both requested poses and the submission schedule. For
retained images it joins by generation and revision, then compares both
camera vectors at common source ticks, including all four moves.

Executable `b2869f4962e7` with bridge `d20468621d97` passed 54 moving ticks
per run. The equal-rate pair retained 52 common moving samples and the
slower pair 14. All 14 shared across rates matched exactly. The 32 phase
captures were identical to the earlier build, which still fails the
per-tick audit. Ten more single-window runs matched 74 of 80 captures
against `cf78c80`. Only the six mid-return images changed with the new
release timing. All four longer runs again settled on `6dc91e8d8e33`.

This covers scripted pointer releases with identical
lenses. It does not measure monitor delivery or synchronise independent
human gestures. The different-yaw and backpressure checks below remain
separate.

### Source ticks and late readers

The opt-in signed replay at bbbb4f0 gives one branch transition a
60 Hz clock. For each tick the host advances the eased branch motion
before updating either window. Matching views sample that pose with
their own cameras and pick maps. A navigation request takes effect on
the next tick. Only the latest matching transition is shared. Ordinary
windows and unrelated transitions keep their local navigation.

Run from Wheelhouse with a fresh output directory for each comparison.
Append `--audit` with the same rate and pressure options to recheck logs.

```sh
python3 -B tools/prism-overview/verify-linked.py "$out/rates" --primary-hz 30 --source-hz 15
python3 -B tools/prism-overview/verify-linked.py "$out/pressure" --source-hz 15 --pressure
```

The arm64 Metal runs used signed executable `ed99bd8b0c0d`. The 30/15 Hz
run used bridge `ab970712ea35`. Across 38 moving ticks the windows drew
18 and 10 times, meeting every scheduled deadline. On 20 ticks neither
was due. Both still sampled the expected pose on their next draw.

With bridge `6fe09a8b732b` and rates 60/15 Hz, a synthetic reader kept
all six real primary textures across the CPU to resident switch. From
tick 158 it accumulated leases, then released them at 178. The primary
kept its previous frame through 14 retries. The peer advanced through
blends 0.030, 0.232 and 0.531. The primary resumed at 0.684 without
replaying the backlog. Each run matched 16 settled navigation captures
and 16 recovery captures against independent controls.

The schedule measures render eligibility. Host receipt includes queueing
and polling. Neither establishes when the compositor showed the frame.
This covers one active branch under a scripted clock. Still exercise
independent live sources, real device loss and presentation timestamps
before changing defaults.

### Worker loss during a press

The [signed worker replay](../../tools/prism-overview/verify-worker.py)
uses the two real overview windows, scripted input and pooled Metal targets.
Run it from `wheelhouse` on macOS after building with both fleet and Prism
enabled. Pass the settings from the persistence run above. Add `--audit`
to check existing captures without launching the client.

```sh
WH_MEASURE_FOOTPRINT=1 python3 -B tools/prism-overview/verify-worker.py "$out/workers" "$out/saved/revert/user"
```

1. Hold the primary window's group at (1056, 349) from frame 112 to 165.
   Zoom while pressed. The benchmark asks the worker receiving this pose
   to exit after an earlier submission. Rotate the other window while
   the replacement starts. Reverse the zoom before releasing.
2. The UI saw the disconnect at frame 119. It retired the image and pick,
   preserved the core's camera and profile, and requested a new worker.
   The release hit the same group, cluster and item under a fresh generation.
   It did nothing. A fresh click at frames 402–404 opened the target once.
   Both windows matched all eight captures from a run without the press
   or failure. An earlier trial released over another cluster and changed
   two pixels in phase 1. The same-target trial replaces that weaker check.
3. Independently interrupt the flat worker on a membership change and
   the scatter worker during startup. Check the settled results against
   the same views without failure. Also force each successor to exit.
   Only a disconnected channel returns -3. The window retries after 100
   and 400 ms. A third failure leaves the ordinary path running. A worker
   that has held a result for ten seconds restores the retry budget on loss.
   A full queue or exhausted target pool keeps its existing worker.

With signed release `84e36b4b4c7f`, all 40 paired captures matched across
the two windows, early preparation, flat and spatial recovery. The flat
control and rotating scatter control each matched their eight earlier
references. The saved book survived the permanent failure case. Adapter
tests including the three Metal cases passed (30 total). The pool test
now consumes retries through the host API. A separate receive could miss
a retry consumed in the submitting call and time out.

`WH_PRISM_PREPARE=1` starts the optional worker when the window core is
created. It requires `WHEELHOUSE_PRISM=1`. Default creation remains lazy
because each prepared window creates a device. With
`WHEELHOUSE_PRISM_TRACE=1`, the worker times startup, adapter and device
creation, renderer construction, waiting for the first request, encoding
and the first GPU fence. The native wait starts with a pending request.
One unmetered comparison saw 59.36 ms lazy and 28.88 ms prepared. The
prepared worker had 1.02 seconds of idle time before demand. This small
sample does not explain the previous 2.71 second stall.

A second run with macOS process footprint collection matched all 40
comparisons again. The two windows together peaked at 615.92 MiB for
the control and 594.32 MiB with one replacement. Flat demand started
at 53.00 ms (325.71 MiB peak) and prepared at 28.15 ms (327.60 MiB).
The corresponding flat recovery, permanent fallback, scatter and scatter
recovery peaks were 327.41, 324.43, 315.07 and 319.59 MiB. These are
whole-process peaks including providers. They cannot establish a saving,
isolate GPU usage or demonstrate that memory returns to baseline.

These runs cover worker channel disconnection and scheduled presentation
checkpoints. A physical GPU reset, an indefinitely blocked worker, OS
suspend, a press spanning resize, and every intermediate presented frame
remain unverified. The two windows still have independent extractions.

### Tide startup and display ownership

The [session trial](../../tools/prism-overview/verify-session.py) runs both
startup orders with two real Cleat terminals in a private dashboard,
a signed Wheelhouse with the experimental publisher, a Jackstay receiver
and the Tide renderer. Each launch uses fresh local processes. The launcher's
[route table](../../tools/prism-overview/session_routes.py) owns grants.
A name resolves the current output. A binding refers to that exact
incarnation. A grant connects two outputs, independent of how many
placements request frames through it.

| Operation | Required observation |
|---|---|
| Start either process first | The missing offer resolves to nothing. Publishing and approving offers starts zero terminal subscriptions. |
| Propose camera → tab → camera | Reject the whole batch before opening a source. Reject the closing edge separately after approving the return route. |
| Demand 1, then 4, then 1 Hz | A single native subscription delivers widths 199 → 398 → 199. The lower demand survives removing the faster observer. |
| Attach another camera reader | Same JPEG and upload counts. Withdrawing it leaves the first reader live. |
| Withdraw Petrel | The boat monitor and upper panel equal their blank references. The lower panel retains Tern with no extra upload. |
| Revoke the camera and replace its tab | The sender drains, the idle sibling appears and Tern continues delivering. Only a fresh grant opens the next tab. A terminal command updates just the lower panel. |
| Replace Wheelhouse under the same names | Both placements remain blank before a fresh grant. Stale handles fail. The new Tern image matches its initial reference. |

The [pixel check](../../tools/prism-overview/verify-displays.swift) reads
display interiors at the fixed 960 × 540 panel pose. The harness compares
full-image digests and upload counts across launch orders. Run the
[full verifier](../../tools/prism-overview/verify-tide.sh) from the monorepo
root with the Orbit repository path as its single argument. It uses
`8e233ba`'s publication delta and `c322284`'s Tide sources. The bridge
build uses a detached `2a103f7` workspace because its launcher pins
Cargo.toml as well as Jackstay. At `fc69f69` only the manifest differed
for those paths. Source pin checks remain active.

The signed `fc69f69` host plus the isolated publisher passed 105 ingress
tests. The first launch stopped at the bridge manifest check. After
isolating its pinned workspace the run resumed at that build step.
Reference and shared Prism matched all 56 earlier images and the six
handoffs. The eight extra captures per launch order and both upload
counters also matched across startup order and renderer. Both displays
of the first source cleared while the third continued to update.
The signed app used disposable scripted workspaces only.

**Native return.** The [receiver](../../tools/prism-overview/hosted_return.py)
now opens a selected Jackstay tab in a second disposable Wheelhouse process
on demand. Tide serves each requested view over loopback. The pinned sender
decodes the JPEG and publishes a 960 × 540 CPU frame over a private v3
connection. Only video and presentation feedback are admitted. The second
reader still checks the local camera independently.

The first two instrumented runs stalled at the third frame. After Petrel was
withdrawn, the sender reported success but the tab only drew its replacement
during cleanup. The shell consumes a worker wake before render admission.
Wheelhouse now checks for an image left in the Jackstay mailbox under the
snapshot lock and requests a render if the window has none pending.
The preview diagnostic publishes into an idle window and goes quiet for
the next build. The isolated fix `92b49aa` also applied alone to `095454d`.
A signed release built there without Prism, the experimental publisher
or the probe passed `--preview_diagnostics` with final publication 51 of
51 and zero failures.

Run the full verifier above to apply the [draw probe](../../tools/prism-overview/tide-return.patch)
only in the disposable host. Each publication waits for a new tab draw
version before sending another. Inspect `receiver.log`, `sender.log` and
`receipts.json` under each startup order. Both renderers and both orders
produced 32 draw admissions across eight tabs. JPEGs and decoded frame
checksums matched. The native view remained redacted in automation and
closing the tab restored its sibling. This measures draw-list inclusion.
The final compositor output and presentation latency are unverified.

**Scope.** The trial trusts a local launcher with inherited descriptors
and scripted data. Its object references do not authenticate another
process. The JPEG trial relays the camera on demand. Peer discovery
outside the launcher, ordinary consent, identity resolution across aliases,
concurrent rebinds and remote operation remain open. No input control or production preview feature
is enabled by the trial.

### Continuous producer replacement

[Run the camera trial](../../tools/prism-overview/CAMERA.md) after the
Tide verifier. The local trial used `08c2390` with the isolated publisher
and draw probe, Orbit `80e0b71`'s release score example and the same
Tide revision as above. The signed receiver with the extra checksum
probe was `55ef45c2bdca`. The shared engine matched the reference on
56 Tide captures, six display replacements and the two launch orders.
All 105 ingress tests passed.

One stable Jackstay video connection delivered Tide at 960×540 and
Orbit Stage at 1280×720. The launcher granted a stream descriptor once
per incarnation. Each candidate rendered in a separate process while
the existing camera continued. A seven-byte candidate was rejected,
a delayed grant could not reconnect and a late withdrawal left the
successor running. Both runs switched back to Tide after 74 Slipstream
frames, inside the first 16-beat phrase at 120 BPM. This is an interval
in the fixture's source timeline. The separate processes did not
synchronise their playheads.

| Observation | Camera offer first | Host first |
|---|---:|---:|
| Draw versions admitted / publications | 160 / 160 | 156 / 156 |
| Publisher submission to texture, median / max (ms) | 17.67 / 27.48 | 17.86 / 29.68 |
| First Orbit grant to first publication (ms) | 235.19 | 255.25 |
| Gaps between textures across three planned switches (ms) | 30.59, 29.45, 50.06 | 40.49, 59.84, 30.27 |
| Kill request to black texture (ms) | 30.39 | 70.00 |
| Camera withdrawals to black texture (ms) | 16.11, 22.65 | 14.28, 29.51 |

The fixed Tide camera then showed an independent signed Wheelhouse
with two generated Cleat terminals. The returned texture changed when
Petrel appeared, Tern joined, Petrel left and Tern's content changed.
Withdrawing Tern restored the empty scene in both orders. Withdrawing
the camera cleared the tab. CRC32 matched across the publication and
texture boundaries for all admitted versions. The tab stayed redacted
and closing it restored the sibling. No input track was offered.

The first timing probe mixed Python and C clock domains and returned
negative durations. Discard those measurements. Both sides now use
CLOCK_MONOTONIC. These are two local trials using CPU readback and
bounded pipes with a requested ceiling of 24 Hz. They do not measure
age before publication, scanout, or a production frame budget. Verify
live clock changes and downstream backpressure before choosing a
transport. The launcher remains a trusted local fixture.

## Work order

| When | Independent work | Evidence needed to move on |
|---|---|---|
| Before opening reviews | Review Binnacle, profiles and navigation in order. Review the engine intake independently. | Prove each cut on the refreshed base. Neither line needs Tide. |
| At the optional host | Join the adapter and native host. Run W4–W6 delayed input and fallback checks alongside P5 resource tests. | One target per gesture, correct displayed branch, no leaked leases and a usable ordinary build. |
| Before extending providers | Run P7a with two linked implementations. Continue P6 session bootstrap independently. | A failed switch preserves authorised state. Two peers can attach in either order. |
| After those proofs | Generalise P4 in mixed scenes. Exercise P7b with Tide and Orbit. | Repeat the same contracts with a different host and process placement. Decide on a loader only with evidence. |

Keep the ordinary host, the existing Prism path and Orbit's bundled
fallback selectable while these checks remain open. No dependency on a
production terminal publisher, remote provisioning or a UI toolkit rewrite
for the first reviews.

## Earlier integration checkpoints

Both frame prerequisites have landed. #4973 merged as `dc23312`, tree-identical to `ef03985`. Merge `5de3d36` resolved six duplicate-history conflicts. The resulting tree equals `c4d5a62`. The full binary diff against each corresponding base has SHA-256 `47db0e435fc79099eef08fed44daeaae4595d6fff33047a4705dfbe25df3af93`. Reproduce with `git diff --binary dc23312 5de3d36 | shasum -a 256`. The diff includes the mechanical Prism intake, generated shaders and Buck metadata. Keep those distinguishable from behaviour when cutting reviews. No new PRs yet.

## Baselines and comparisons

* The stack starts at #4973 (`5288e86`) on the revised #4955 (`3a1e4d8`). The conflict in the original planning snapshot has been reconciled. Neither PR needs the optional renderer.
* `190a782` through `d4f8e5b` bring Binnacle membership and ordering, document resolution, nested placements and the window adapter together. Six named and 180 generated grouping cases agree with the HTML source. This checks membership and order independently of drawing.
* `43498cb` is the signed native comparison point. Through `e019ad3`, Prism crates match Orbit's pin `9cb37f0`. Check with `git diff --exit-code 9cb37f0 e019ad3 -- prism/crates`. The adapter is opt-in. Keep the trial worktree separate.
* `1ac1705` retains the Rust spatial records and resolves displayed hits against source revisions, including repeated occurrences. C still owns camera interpolation, input gestures and some label work. Rust to C to Rust still passes borrowed records. The comparison uses the actual macOS application with a generated fleet of 111 entries and temporary profiles. A personal live workspace remains to be tested.

Build each revision per the [native trial](../../tools/prism-overview/README.md). From wheelhouse, use a fresh directory for each build.

```sh
WHEELHOUSE_PRISM_BUILD=1 WHEELHOUSE_FLEET_BUILD=1 bash native/build.sh wheelhouse release
codesign --verify build/wheelhouse
out=$(mktemp -d)
for suite in tree world fourth; do
    python3 "tools/prism-overview/verify-$suite.py" "$out/$suite" || exit 1
done
echo "$out"
# With both directories available
python3 tools/prism-overview/compare-replays.py "$before" "$after"
```

| Suite | Identical captures | Baseline p95 µs | Retained p95 µs |
|---|---:|---:|---:|
| Tree | 47/48 | 10805 | 10243 |
| World | 40/40 | 10523 | 10258 |
| Fourth pass | 104/104 | 10784 | 10325 |

All 24 launches agreed on logged actions, framing and phase sequence. The strict comparison fails on tree/adjust/phase-1. Within the selected inbox label region 59 pixels differ by at most one channel level out of 255. Replaying Adjust reproduced the difference. Keep that exception visible. Timing is one loaded run of application frame_us after phase zero and does not measure presentation or establish a speedup.

The first moving-marker experiment lost a click while the camera moved between press and release. Resolve the geometry on release while checking the original revision, navigation scope and drag state. Keep both approach and settled clicks in the suite.

## Independent activity and coastline work

Run `python3 tools/prism-overview/verify-activity.py "$(mktemp -d)"` in the same signed build. The test holds the island view through the selection and resize sequence, starting 39 seconds into the generated activity stream. It checks actual colour samples as well as worker counters. A cold earlier build missed the first surface capture. Startup readiness remains an open issue.

* After the marker change, all 16 captures in the paired live/profile-switch and tree/adjust runs matched the Rust handoff build. The separate sustained Islands run exposed closed groups and selection rebuilding terrain four times in total.
* With a single retained coastline keyed by ordered anchors, the signed sustained replay showed five platform builds, three individual marker updates and one terrain generation. All 40 world suite captures still matched the original reference. The adapter's 14 tests include full mesh and hit-volume comparison, repeated subjects, rotated frames and index rebasing when the preceding mesh changes size.
* This trades memory for CPU work. Each worker retains one additional coast mesh. The 209 by 161 grid alone has 33,649 48-byte vertices and 199,680 four-byte indices, about 2.30 MiB before trees and spare capacity. Changes still call GPU prepare on the full mesh. The results make no claim about upload costs, presentation rate or live hardware.

## Window state and direct submission

After #4955 merged, the tree of its squash `d0ca149` exactly matched the old base `3a1e4d8`. #4973 at `ef03985` retains the same 19-file patch. Stack checkpoint `b922c8b` follows this reconciled base.

* `9736bb7` moves spatial camera interpolation, branch history, drag thresholds and press cancellation into a Rust controller per window. The native shell still dispatches platform events, owns inspector widgets and positions labels. The core tests cover different cameras in two windows, switching placement during descent, removal of a selected branch, inspection without navigation, reduced motion and drag back to the starting point. The allocation harness counted zero allocations over 1,000 gestures.
* `2ad57f6` links the optional macOS renderer inside wheelhouse-ffi. The C shell gets a count and revision for budgeting. The adapter receives records directly from Rust. Check the signed binary with `otool -L build/wheelhouse`. It links wheelhouse_ffi with no separate prism_overview dependency. The ordinary Cargo dependency tree for wheelhouse-ffi excludes Prism and wgpu. Flat rendering still uses the previous C submission. Worker jobs still copy a fixed tile array.
* Each checkpoint matched the retained Rust baseline across 192/192 captures and 24 action sequences. This preserves the earlier 59-pixel difference against the original trial. P95 after phase zero for tree/world/fourth was 10430/11619/11595 µs for the controller and 10291/10615/11028 µs for direct submission. These loaded timings cannot establish a performance improvement.

## Native fallback and Metal target lifetime

The ordinary build exposed 25 diagnostic failures when workspace tile keys changed. `ce597d8` keeps plain workspace IDs and scopes repeated copies by stable group and cluster. Native sidebar diagnostics passed again in both the ordinary build and the optional build with Prism disabled. Preview diagnostics included the Jackstay final publication check.

`b8ca5ac` lets each worker reuse up to six render targets with `WH_PRISM_POOL=1`. The host and each outstanding Metal command retain the frame through completion. The worker can only overwrite a uniquely owned frame. Exhaustion defers work. This is opt-in. Six 2048² RGBA targets alone can cost 96 MiB per worker. Memory under sustained resize and multiple native windows still needs measuring.

Run from wheelhouse with a signed Prism release and a new output directory.

```sh
python3 tools/prism-overview/verify-targets.py local/targets
cargo test --locked -p prism-overview --lib held_frames_survive -- --ignored --nocapture
```

Five world trials created 41 targets cumulatively across sizes and workers and reused them 244 times, without exhaustion. All 40 images matched the unpooled path. The separate Metal test held six frames, exercised retry, resize and worker replacement and retained a second worker's frame. Native window trials used independent processes. The larger comparison matched 192 images. One input trace split a worker statistics line. The raw log contained the expected hit. `4965ea3` writes each statistics record together. A fresh six-case tree suite then passed the unmodified comparator alongside the earlier world and fourth suites, including all 24 action traces.

## Live terminal demand

**Four-size check at 4291122.** Signed arm64 Wheelhouse `d9491c7d7104`
ran 48 real Cleat terminals with generated output and Grid fitting.
The same window visited 1540×980, 900×600, 1200×800 and 1540×980.
The last frames at those sizes recorded 48, 1, 1 and 48 terminal visits.
Small tiles kept their reduced demand at the intermediate width. All 48
received a placement and final marker, cleared images, drained their
queues and reached two seconds of idle after the wide return.

| Run | Maximum active frame after first paint | Outcome |
|---|---:|---|
| Rapid replacement without screenshots | 46.513 ms | Passed, first paint 124.355 ms |
| Rapid replacement with screenshots | 40.707 ms | Failed colour check. Only the pink image appeared in sampled frames |
| Two-second colour phases, still writing at 10 Hz | 38.693 ms | Eight checkpoints passed. Pink in phase 1, teal in phase 2, neither at drain |
| Three 16-terminal runs, no transitions or readbacks | 37.649, 41.753, 35.826 ms | All passed with image churn |

Two-second colour phases make replacement visible at the checkpoint
frequency. They cannot establish visibility of each 100 ms update in
the rapid run. Terminal visits measure demand. They do not certify
every thumbnail pixel. Keep the 50 ms gate and the earlier outliers.
The resize option changes benchmark state only. The ordinary overview
and its promotion thresholds are unchanged. Both moving-target gestures in
the signed crossing replay cancelled when the marker crossed the press.

See [live benchmark commands](../validation/overview-performance.md). These runs use isolated Cleat terminals with generated content. They exercise native preview demand. They do not establish spatial texture publication.

* Default Rows showed five of 16 final markers even without Prism. In the signed reveal trial, the first two final markers triggered Grid. All 16 then arrived and the app went idle. The maximum active frame after first paint was 43.71 ms. Earlier always-visible 16-tile trials reached 50.73 and 88.59 ms, above the 50 ms limit.
* The 48-tile test started with 48 live previews. At 900×600 it retained one live preview and 47 chips. Returning to 1200×800 left those chips below the threshold for promotion. The original test timed out with one final marker and stale placements. Returning to 1540×980 restored all 48 live previews, received all final markers, cleared the images and went idle. All seven checkpoints passed with a 45.39 ms maximum active frame after first paint. These are different viewport tests. The original failure remains reproducible.

## Profiles and flat atlas

`cb9f643` shares the profile book envelope, the level schema and Binnacle grouping rule between the HTML checker and the native document loader. The reference accepts arbitrary source field names. The native host binds the fields it can actually supply and preserves its legacy ancestry rules. All 186 membership cases matched, as did 192 signed captures and 5,830 traced atlas submissions against the retained Rust baseline.

`4849442` removes the native copy of the Prism tile struct and the C per-tile conversion. Wheelhouse Rust consumes the original frame’s backing vectors directly. The C caller must pass the original frame allocation while it is alive. It still uses the public records for UI, labels and native preview composition. This path still packs a fixed buffer and copies worker jobs. The optional worker still has a 512-part limit. Wall and Globe still project pages in the native host.

The signed release at `4849442` matched all 24 action traces, 192 images and 5,830 per-frame atlas submissions at `cb9f643` (228 tree, 175 world, 5,427 fourth). P95 after phase zero changed from 10.32 to 10.47 ms for tree, 10.20 to 11.44 ms for world and 10.36 to 11.61 ms for fourth. The second replay overlapped a debug build. Treat these as loaded measurements. The following preview demand fix was verified separately.

`c4d5a62` fixes repeated workspace demand. A hidden or chip occurrence can precede a visible live copy. The new ordinary native diagnostic failed before the change and passed after it. Two non-live copies still request nothing. A signed debug build including the optional renderer also passed sidebar and preview diagnostics, including the final Jackstay publication. The diagnostic uses two placements copied from the real switching view. It does not drive two independent windows.

To compare detail choices between two traced signed suites and check memory per process, run from wheelhouse.

```sh
python3 tools/prism-overview/compare-replays.py --atlas "$before" "$after"
WH_MEASURE_FOOTPRINT=1 WH_PRISM_POOL=0 python3 tools/prism-overview/windows.py local/fresh
WH_MEASURE_FOOTPRINT=1 WH_PRISM_POOL=1 python3 tools/prism-overview/windows.py local/reused
```

Four signed release runs alternated fresh, pooled, pooled, fresh. The readable and fit processes ran together and the cards process ran afterwards. Each process had 48 scripted sources. The macOS process peak includes renderer and host, with no attribution to individual GPU allocations.

| View | Fresh peak MiB | Pooled peak MiB |
|---|---:|---:|
| Readable 1200×800 | 539.65, 551.61 | 534.11, 537.14 |
| Fit 480×340 | 304.61, 304.42 | 315.69, 313.47 |
| Cards 1100×750 | 515.34, 532.08 | 493.67, 504.47 |

All 11,320 atlas records matched the pre-migration windows reference. Of 96 whole-window captures, 52 matched byte for byte. Every difference in the other 44 was confined to title-bar rows 4–25, consistent with active window changes. The content below that region matched in all 96. The checker still requires whole-frame equality for the single-window suites. Two runs per mode do not establish a general memory advantage.

## Panel and summary migration

At `d54284b` one projection of the retained frame drives preview demand, native drawing and depth-aware panel hits. The shell caches it for that frame and camera. Metal atlas composition, gestures and the final tile test remain native. At `0d79eeb` Rust fills Index, Scatter and Bubbles marks and maxima in one call over borrowed metrics. The C arena owns the output. A stale revision cannot supply current marks. The hovered world point still has a separate lookup.

Run the [signed panel and summary replays](../../tools/prism-overview/README.md#replay-panel-and-summary-changes) with isolated test windows. The 32-terminal panel fixture matched `4849442` across all six runs, including the camera and selection traces and 48 full-window captures.

The first tree, world and fourth-pass replay at `d54284b` matched all 5,830 atlas submissions. Sixteen world frames differed from `4849442` only in rows 4–25 while another test window was active. The isolated combined replay at `0d79eeb` matched all 24 action traces and all 192 whole-window captures without exclusions.

| Suite | Atlas records matched | Reference p95 µs | Combined p95 µs |
|---|---:|---:|---:|
| Tree | 228 | 10473 | 10266 |
| World | 175 | 11439 | 10238 |
| Fourth pass | 5427 | 11608 | 10336 |

These are single-run application frame times after phase zero. No presentation or speedup claim. All sessions here used scripted data.

The 111-source summaries compared against `d54284b` matched 40/48 captures in two runs. All selections reached the expected final view. The eight idle Scatter captures failed the strict whole-frame check both times. The two candidates agree byte for byte. Only rows 4–25 differ from the original Scatter reference. Those rows match the original idle Index title bar at each corresponding phase. The comparison remains strict.

## Feature boundaries

Run `bash wheelhouse/ci/check-prism.sh` on macOS. This checks the ordinary C bridge dependency graph, the minimal world's empty feature set, engine library tests, the performance build and the optional Mac bridge tests in separate Cargo invocations. Locally 27 engine tests passed, five hardware cases were ignored and five overview bridge tests passed. The affected selector now reaches the existing macOS matrix for changes to Prism crates, the overview adapter and overview Rust sources. All 31 selector tests passed. This does not exercise hosted CI or replace signed replay.

## Saved grouping documents

From wheelhouse run `python3 tools/prism-overview/verify-persistence.py "$(mktemp -d)"` with the signed fleet build. Three separate launches with 111 synthetic sources passed at `30c3c3a`. Save copy added a seventh presentation with three levels. The second launch read the first user file and updated that copy to four levels. The third added a fifth level, reverted, then saved. The final document matched the four-level version and the other six presentations were unchanged. Each launch copied its predecessor's settings into a fresh sandbox. This does not establish concurrent-window behaviour.

## Same-process windows and changing membership

From wheelhouse in the signed fleet build, run each with a new directory.

```sh
python3 tools/prism-overview/verify-peers.py "$(mktemp -d)"
python3 tools/prism-overview/verify-persistence.py "$(mktemp -d)"
python3 tools/prism-overview/verify-removal.py "$(mktemp -d)"
```

At `a62bdd0`, two native windows in one process independently edited Overview and Convoys by host. Both edits survived the second save. A second pair edited the same presentation differently. The later save selected a seventh document and preserved the three-level and four-level versions. Three single-window restarts still passed. Settings are reconciled at save time. This relies on the editor only updating and appending documents. It does not broadcast profile changes to idle windows or coordinate writes between processes.

At `97c967e`, a regrouping event moved the synthetic subjects into replacement convoys. The number of branches fell from 95 to 43. During descent on frame 144 and return on frame 156, the signed app kept project 4814543161596953905 and dropped the missing endpoint on the first new revision. The former return path kept referring to a popped branch. A core regression case reproduced this before the fix and checks removal, reparenting and unchanged ancestry. The signed removal replay exercises one window. It checks computed poses, not compositor timing or hardware input.

## Partial updates in the spatial worker

Selection can change a platform rail, a marker rim or the colour of a closed stack. Retain the sorted occurrence mapping and the authored positions and rotations for these cases. Rebuild only affected vertex ranges, keeping the current hit map shared. A marker height change updates its bounds and still needs full GPU preparation. Changed membership, axes, counts, layout or projection also take the full path. Prism can refuse a partial write, in which case the worker prepares the complete mesh before drawing. The previous frame has already been submitted.

Run the following in wheelhouse for each signed release, starting with the reference at `dc03800`. Keep separate output directories. The comparison requires evidence of partial updates on the candidate.

```sh
out=$(mktemp -d)
WH_WORLD_STATS=1 python3 tools/prism-overview/verify-world.py "$out/world"
python3 tools/prism-overview/verify-activity.py "$out/activity"
echo "$out"
# On the candidate
python3 tools/prism-overview/compare-replays.py --spatial "$before" "$after"
python3 tools/prism-overview/verify-updates.py "$(mktemp -d)"
```

The first version updated open markers alone. All 48 images matched, yet the actual app did no partial submissions. Adding closed stacks reduced full scene builds across the six launches from 24 to 20. Four partial submissions wrote 1,440 vertices out of 119,482 in the four corresponding meshes. Both candidate runs matched all 48 whole windows, recorded actions and frame sizes. Only closed-stack changes took the partial path in those replays. Open selection and platform lighting have CPU coverage against complete rebuilt meshes for rotated groups in both scenes.

| Post-startup frame p95 µs | Reference | Candidate | Repeat |
|---|---:|---:|---:|
| Spatial suite | 10267 | 11212 | 11295 |
| Islands activity | 10270 | 11153 | 11615 |

The initial timing comparison worsened, including views with zero partial uploads. A same-build comparison alternated the old and new update policies with `WH_WORLD_STATS=1` and the benchmark-only `WH_WORLD_REFERENCE=1` control. In reference, retained, retained, reference order, Islands p95 was 11475, 11369, 11147 and 11210 µs. All eight captures matched across the four launches and build counts were 5, 3, 3 and 5. This isolates the preparation policy, not every code change. The timing ranges overlap. These loaded runs include event wait and do not establish a frame rate improvement.

## Worker payload and upstream check

The full signed suite at `59c48f3` matched the `0d79eeb` baseline across all 192 full-window captures, 24 action traces and 5,830 atlas records. Post-startup p95 across Tree, World and Fourth was 11560, 11272 and 11124 µs in that loaded run.

At `81deb96` the worker takes a shared tile snapshot. One local job is 112 bytes on arm64 macOS. The old message included 36,864 bytes of inline tile capacity. A layer reserves four buffers (144 KiB of tiles) to isolate the producer, queued frame and worker during coalescing. The input still gets compared on the host. Tile edits copy the active slice into uniquely owned storage. A camera change can reuse the existing buffer. No process-local handle crosses a wire.

```sh
cargo test --locked -p prism-overview --lib -- --nocapture
cargo test --locked -p prism-overview --lib held_frames_survive -- --ignored --nocapture
```

The allocation counter observed zero allocations during 1,000 idle and 1,000 busy calls. A pressure test holds distinct old snapshots, rotates the camera 100 times and checks the latest submission after the queue fills. The signed spatial replay after this change matched all 48 images against `dc03800`. Post-startup p95 was 10238 µs for World and 10299 µs for activity. The same four partial uploads were observed. Treat elapsed timings as descriptive given the concurrent load.

All 20 portable adapter tests passed, followed by the separately enabled two-worker Metal exhaustion, resize and replacement test. The signed peer-window and restart suites passed again using the new queue. The complete 192-frame suite above predates this queue change.

A dry merge of `81deb96` against upstream `03e1452` was clean. The two commits since the shared `dc23312` base did not touch Wheelhouse. Repeat the merge and behaviour checks before splitting reviews.

## Open work

Use the [current work order](#work-order) and the W and P tables above
for outstanding checks. The remaining sections record individual trials,
including known differences and commands for repeating them.

## Retained motion in nested spatial views

Run the following from wheelhouse with three different output roots. Capture the reference on e19d0b4 first.

```sh
WH_PRISM_POOL=1 python3 tools/prism-overview/verify-tree.py "$before/tree"
# After rebuilding and verifying the signed release
WH_PRISM_POOL=1 python3 tools/prism-overview/verify-tree.py "$after/tree"
WH_PRISM_POOL=1 WH_WORLD_LIFT=1 WH_WORLD_STATS=1 python3 tools/prism-overview/verify-tree.py "$lift/tree"
python3 tools/prism-overview/compare-replays.py --tree "$before" "$after"
python3 tools/prism-overview/compare-replays.py --lift "$before" "$lift"
```

The native worker uses the existing navigation blend for the departure and destination paths. Their common ancestors stay raised. A parent contributes displacement along its own local up axis. Each dense node belongs to one structural revision and inherits its parent's world displacement. A node can own several separate vertex ranges. The displayed hit map, camera target and mesh use the same displacement. Returned frames keep their own immutable hit maps. A status edit replaces the affected rest positions before applying motion. Repeated movement uses those rest positions to avoid accumulating drift.

All 48 default images matched. Lift changed phase 1 in return, curve and curve-islands. The other 45 images, all six action logs and frame sizes matched. The moving marker and settled label both resolved to item 6175916007546398613. Post-startup frame p95 was 10327 µs before, 10254 µs default and 10274 µs lifted. These include event waits and mostly stationary frames. They do not measure GPU cost in isolation. The CPU test also checks a repeated item in a sibling, a status change under motion, an earlier held frame and 100 warmed pose changes without allocations.

This is a translation experiment in the optional client. The lift distance is 24% of the shorter footprint dimension to scale with nested decks. Geometry movement still invokes full GPU preparation. The immutable position copy excludes terrain and chart geometry. Repeated occurrences still have separate vertex ranges. Shared GPU models, arbitrary rigid motion and reusable engine ownership remain open in P2.

## Shared platform models

`WH_WORLD_MODELS=1` mounts the root platform of each spatial group in Prism's existing assembly store. The model key consists of finish and selection state. The five finishes and two rail states bound the worker cache to ten models. The persistent placement name is `platform/<group>`. A handle is local to the current structure. Selecting one occurrence swaps its model in place. Switching placement modes invalidates old handles, and returning to the flat renderer clears all mounts.

From wheelhouse, compare the lift capture above to the same route with shared models.

```sh
WH_PRISM_POOL=1 WH_WORLD_STATS=1 WH_WORLD_LIFT=1 WH_WORLD_MODELS=1 python3 tools/prism-overview/verify-tree.py "$shared/tree"
python3 tools/prism-overview/compare-replays.py --tree "$lift" "$shared"
```

The signed replay passed all six interaction sequences. Across 192 spatial preparation records for seven platforms, the cache held three models for 186 and four models for six. In the return trial the dynamic mesh dropped from 24,084 to 22,292 vertices. The 1,792 removed vertices now draw from separately mounted models. Triangle count is unchanged. Extra draws and instance data have a cost. Frame p95 after phase zero was 10274 µs with lift and 10287 µs with both experiments.

The strict comparison exited nonzero. 46 of 48 images matched byte for byte. In phase 1, two pixels in curve and one in return differed by one channel level at most. Assembly translation takes place after local vertex construction, which changes floating point order. We have not isolated a specific cause for each pixel. Keep both switches opt-in. Only the root platforms share models in this experiment. Child shells and markers still use the dynamic mesh. The worker tests cover selection isolation, source reuse on deselection, stale handles and flat reset.

With both switches unset on the final build, all six routes and 48 full-window images matched e19d0b4. Both runs recorded post-startup p95 of 10327 µs. All 22 portable tests and the separately enabled Metal lifetime test passed.

## GPU motion in the signed window

`WH_WORLD_LIFT=gpu` uses the existing Prism articulation compute pass. A single instance carries the fixed backdrop and the indexed foreground. Its palette follows the same retained occurrence offsets as CPU lift. Chart measurements use the identity slot. Lamp modulation stays disabled. The rendered hit map and camera still come from the CPU snapshot for that frame. The controller and the pinned engine have no new API.

From wheelhouse, run the following with an empty output directory. The second command rechecks the recorded files without launching windows.

```sh
python3 tools/prism-overview/verify-motion.py "$out"
python3 tools/prism-overview/verify-motion.py "$out" --audit
WH_PRISM_POOL=1 WH_WORLD_STATS=1 WH_WORLD_LIFT=gpu python3 tools/prism-overview/verify-removal.py "$out/removal"
```

The first prototype built the compute model before showing the initial view. The first launch missed the scripted descent. A repeat passed all six routes and matched the CPU images. The revised implementation uses the ordinary path until the first displacement, retains the model through return trips and discards it on content changes. This avoids requiring the compute pipeline for the first view. A cold pipeline may still delay the first move. The shader cache was not cleared for the revised test, so cold behaviour remains unverified.

In a pair of signed runs with platform sharing and pooled targets enabled, all 48 full-window captures, recorded actions and frame sizes matched. The GPU arm ran first. Frame p95 after phase zero was 10281 µs CPU and 10291 µs GPU. The first use of each model includes a source upload and is excluded from both columns below. The CPU column measures Prism's dynamic mesh byte counter. The GPU column measures the pose array passed to the queue. The corresponding GPU dynamic mesh counter was zero. Neither column includes all queue traffic, device-local work or the cost of rebuilding an immutable model.

| Sequence | Continuing updates | CPU dynamic bytes | GPU palette bytes |
|---|---:|---:|---:|
| Return | 38 | 40,660,608 | 629,280 |
| Moving item | 31 | 33,170,496 | 513,360 |
| Settled label | 39 | 41,730,624 | 645,840 |
| Curve | 19 | 26,349,504 | 314,640 |
| Curve and Islands | 38 | 52,699,008 | 629,280 |
| Total | 165 | 194,610,240 | 2,732,400 |

The adjustment control had no lift. This is a transfer reduction for continuing motion. It does not establish a frame rate improvement. Active status changes still rebuild the immutable source, including its backdrop. The signed removal runs with platform sharing disabled retained the valid parent at frames 144 and 156. The adapter test compares indexed geometry, pose palette, held bounds and framing through nested movement and status changes in Islands, with and without shared models.

The final signed build with default lift and model settings matched all 48 captures against 1284fd0. Post-startup p95 was 10327 µs before and 10284 µs after. All 23 portable tests and the separate Metal lifetime case passed.

## Workspace targets on projected panels

Previously the Flat path annotated its tile boxes for the Placement Tree. Wall and Globe drew into a single scene box and exposed no workspace tiles. When a tree is requested, the native shell now borrows the same panel matrices that drove the frame and asks Rust for tile bounds in one batch. The shell attaches workspace identity and current selection to invisible, non-interactive boxes. The existing panel handles gestures. No client demand means no extra boxes or projections.

The bounds are screen-aligned envelopes clipped to the viewport. The visibility test samples the centre first and then eight interior points against the same frontmost-panel test used for picking. A thin visible sliver can be missed. Envelopes can overlap or include pixels outside a skewed tile. A selected workspace offscreen has no projected target. The identity remains the workspace in its window. Repeated occurrences still need a separate decision about focus.

Use the signed ordinary panel replay at 48afde7 as the reference. Run from wheelhouse in a fresh directory.

```sh
python3 tools/prism-overview/verify-panels.py "$before"
# Rebuild the signed trial
python3 tools/prism-overview/verify-panels.py "$after" --reference "$before" --placement
cargo test --locked -p wheelhouse-ffi --features prism --test overview_allocations projected_workspace
```

All six routes matched their recorded interactions and all 48 full-window images with placement requested. The verifier inspected 720 frames per route for valid fixture IDs, positive bounds and selection counts. On Wall the number of visible tiles went from 21 to 11 to nine through drag and zoom. In three additional launches, Flat, Wall and Globe each ignored an expired workspace ID and opened the intended alternate workspace using the real AccessKit workspace handler. This verifies the application side with synthetic fixtures. It does not exercise VoiceOver, physical keyboard navigation or the external accessibility transport. The two-workspace allocation test counted zero Rust allocations during 1,000 idle and 1,000 rotating projection and placement calls. The separate spatial worlds and summary views still need their own accessible representations.

## Visible workspace keyboard navigation

Flat, Wall and Globe use one directional search in Rust. The native window supplies clipped rectangles from the displayed pose. Within a 45 degree cone the nearest centre wins. Further off axis, the score penalises lateral travel. When the current workspace is offscreen, the first arrow focuses the visible tile nearest the centre. The cursor retains the group, cluster and item identities. Return resolves that occurrence again before asking the normal workspace handler to open it. The accessibility focus follows the cursor until a palette takes priority. Pointer selection clears the cursor.

Run from wheelhouse with the optional signed build. Complete each native build before launching another feature combination. Cargo can replace the ingress and FFI libraries used by both executables even when the binaries are in different directories.

```sh
python3 tools/prism-overview/verify-panels.py "$after" --reference "$before" --placement
python3 tools/prism-overview/verify-keyboard.py "$walk" --reference "$after"
python3 tools/prism-overview/verify-keyboard.py "$cuts" --reference "$after" --cuts
```

Use fresh output paths and the ordinary panel captures from d0bc7e0 or its verified reference for the comparison. Add `--audit` to check recorded evidence again. The fixture sends native UI navigation and accept events. The benchmark toggles the overview at frame 180. With an early Return the toggle opens it again. Without Return it closes and a later accept must have no effect. The activation check compares the selected workspace in the controlled split against the ID resolved from the focused tile.

In the 1540 × 980 fixture all 48 pointer and camera captures matched and all three stale and visible accessibility checks passed. The four-arrow walk changed only the outline at frame 179, affecting 1,155 pixels on Flat, 885 on Wall and 1,060 on Globe. The projection test now moves the keyboard cursor in both allocation loops and still counts zero Rust allocations. The ordinary signed build passed sidebar and overview diagnostics.

The cursor operates on currently visible tiles. It does not scroll to hidden ones. The separate worlds, summary controls, physical key translation, system accessibility delivery and a live personal workspace remain outside this replay.

All six keyboard routes also passed with `workspace_animations: 0` in the fixture user file. The visible and selected counts matched the settled frame from the first open frame. Closing removed the overview targets by the next frame. All three outline comparisons matched the animated runs. This exercises the application preference. System Reduce Motion was left untouched.

## P6 · Tide on the stacked Wheelhouse host

From the monorepo root on the lab Mac, with the Cleat Ghostty prefix available and the pinned sources in both Git object stores, run

```sh
bash wheelhouse/tools/prism-overview/verify-tide.sh /path/to/djm-900nxs2
```

This is an optional cross-repository test. It requires trusted local fixture code. The script builds a detached copy of HEAD with just the publisher delta from Flotilla `2a103f7..8e233ba`. The launcher grants scripted local terminal views in disposable workspaces. Its private descriptors and C publisher stay in the test checkout. Jackstay’s v3 transport is unchanged. Tide from Orbit `c322284` applies its existing resident display patch to an isolated archive of Prism `9cb37f0`. This is the reference. The second pass builds Tide against the stack's Prism crates directly. Only the disposable Tide client receives `shared-tide.patch` to use typed display vertices and report texture changes without rewriting its monitor geometry. Keep the normal and experimental hosts in separate target directories.

The script prints an evidence directory. It leaves the detached host there for reruns. Set `TIDE_WHEELHOUSE` to its `host/wheelhouse` directory. The Tide archive lives under `orbit/orbit/tools/prism/tide`. Each Python test launches its own hosts. To repeat only the handoff from the monorepo root

```sh
export TIDE_WHEELHOUSE="$d/host/wheelhouse"
python3 -Bu wheelhouse/tools/prism-overview/verify-tide-handoff.py \
  "$d/orbit/orbit/tools/prism/tide/design/native" "$d/another-swap"
```

The handoff first records Petrel and Tern independently on the same monitor and panel at a fixed camera and time. It changes the outgoing terminal and waits for the receiver to write a different frame while the renderer is idle. It then cancels that grant and connects the other terminal to the same feed. The first rendered pair after the new receipt must match both reference JPEGs for the incoming terminal, with exactly one additional texture upload. A second pair must reuse that upload. Closing the broker must clear both images while Wheelhouse stays alive.

This tests replacement between two different authorised slots. Changing the session behind the same slot remains a native identity diagnostic. The private control descriptor is a fixture authority. Production consent and integration into the ordinary Wheelhouse renderer remain open. The later Orbit intake removes the private patch.

Signed run at `f0c0b61` on macOS

* All 105 ingress tests and the preview identity diagnostic passed. Native capture and the PNG adapter agreed on five terminal states by RGBA checksum and on both final rendered views byte for byte. Denial, shell exit, host exit and receiver loss cleared the images. Quiet viewer disconnect ended the subscription.
* Petrel and Tern switched rates independently. Cancelling one left the other active. Four additional attachments exercised worker reuse. The wide shot requested neither view, following the boat requested 1 fps, close-up requested 4 fps and the two-panel shot requested both at 4 fps. Looking away and idle expiry released both.
* Two runs of six alternating replacements had identical upload counts and image hashes throughout. Each replacement needed one texture upload shared by both placements. No outgoing image appeared in the sampled replacement views. This does not establish a maximum clearing time. The separate single-view run took 142.4 ms from the revoke command until the script observed clearing, including receiver retirement and sampling.

### Removing the private renderer patch from the candidate

At `693697a` the shared engine provides [two independent opt-ins](../../../prism/README.md#live-display-material-and-compute-deformation). The archived Tide client still uses its original patched engine for the reference pass only. The candidate uses the stack's world and core, with the same voyage scene, display resolution, terminal scripts, time and cameras. Compare the two Cargo origins in the build log. The host for this comparison was the signed `f0c0b61` host plus the isolated publisher. The experimental launcher, fixture profiles and transport were unchanged.

All 56 deck, panel, multiple-subscription and camera JPEGs matched byte for byte. The six alternating replacements also matched every recorded upload count and image digest. The new client only updates the monitor vertices on a changed pose or visibility. A fresh terminal image calls `display_changed()` to invalidate both observers' cached lighting results.

A separate Metal test demonstrated the failure without that notification. The two stationary targets kept reading RGB (234, 2, 2) after both the green upload and clearing. With notification they changed correctly, reused the four quiet frames, prepared the mesh once and sent no further geometry bytes. The minimal and performance builds both passed. The five-camera comparison also passed. The ordinary and display Slang variants regenerate byte for byte. The performance and display feature combination passed 69 CPU tests with 20 ignored. The explicit Metal runs above cover only two of those ignored tests.

This trial used `9cb37f0` as its reference. The separate packaged intake follows below. The ordinary Wheelhouse client does not enable either feature. One world texture may be shared across many triangles. Independent world textures on different meshes, direct grants in a normal session and replacing a provider's implementation during playback still need work.

The signed Wheelhouse build with Prism enabled and both new features off also matched all 48 panel captures and all six stale and visible workspace actions against the previous keyboard checkpoint.

### Orbit consumer checkpoint

Orbit local branch `codex/intake-receivers` through `830619f` verified the
engine at `ffba2c3`. The archived signed player, refreshed shared player
and standalone build matched all 26 Lakeside viewports at identical source
times. Every one of the 21 scripted jumps showed all four monitor refresh
bits at the intended time. The normal live-interval comparison still
reports 25 of 26. At wide the legacy 15 Hz detail monitor sampled 1.15 ms
early. Only that monitor differed, by at most one RGB level. Keep both tests.

The shared Studio client also matched ten deck regions and exercised
synthetic controller mappings. Slang regeneration matched the committed
WGSL. See Orbit's `docs/PRISM-CONVERGENCE.md` for exact package hashes,
isolated replay commands and evidence IDs. This trial does not change
Orbit main or establish panel performance in a working set.

#### Earlier intake

Orbit branch `codex/prism-intake` through `0d06fee` selects the Prism crates from `693697a`. The signed Studio build reported the shared core and world compiler artifacts for its player and the shared core for its rig replay helper. The local snapshot and normalised manifests matched. Orbit still supports a bundled build. An isolated Tide renderer now consumes both optional features directly. Its private renderer patch was deleted. Keep the earlier patch comparison here reproducible against the original reference.

The private terminal trials matched all 56 Tide JPEGs, including coverage of independent demand, expiry and six replacements. The synthetic rig journal passed 14,400 cursor checks and matched the old helper’s summary, rewind projection and four movie frames. This covers a fixture publisher. It does not grant access to normal sessions.

For the engine change alone all ten deck regions, all 26 main Lakeside views and three other monitors matched the earlier signed player. The fourth comparison, for the detail monitor running at 15 Hz, differed at ten poses. A repeat with the same player differed at the same ten. After the separate terrain stability change, the updated Westfalia reference matched all primary views, with four detail-monitor differences. All five Delta frames and four additional pinch and drag views matched with the same water settings. Both Lakeside runs returned exactly to their own first frame after a 252-second clock jump sequence. Keep strict whole-viewport parity open until monitor sampling is repeatable. No performance or hardware claim follows from these checks.

Keep the shared feature change separate from Wheelhouse authorisation and controller changes when cutting reviews. The normal Wheelhouse build needs neither optional feature. The work on Orbit lives in its own repository.

### W6 • Summary and world navigation

Run `python3 tools/prism-overview/verify-marks.py "$scratch/walk"` and repeat
with a fresh output directory and `--invoke`. The signed optional Mac build
entered Index, Bubbles, Cost vs revenue, 3D Scatter and Islands. The idle
comparison isolated the highlight and world readout. The second run dispatched
an expired occurrence and then the current one through the native AccessKit
route. Neither path drives the system screen reader. The Rust tree tests cover
identity, focus, removal and click dispatch. This verifies descent to a branch,
not continued visibility of its members after resizing.

The six summary replays agreed in 40 of 48 whole-window captures. The eight
idle Scatter differences were confined to the top window strip (rows 4–25
at phases 0, 4 and 7). The wider Wheelhouse run had 1,107 passes, 11 ignored
and one reproducible rich-text reader anchor failure in
`a_view_follows_a_growing_conversation`. That crate is unchanged from main.

#### Resize and descend

The overview formerly estimated all detail from the flat camera. The world
camera fitted a branch, then narrowing the window reduced its children to
a single summary with no eligible member label. The window now considers
the active group and branch first among optional clusters. Current workspace,
explicit collapse and both capacity limits keep their existing precedence.
This does not materialise a branch larger than the remaining budget.

The first resize trial checked the item opened by the native host.
All ten signed runs passed with the fourth presentation fixture. Both 3D
views had three member targets at 900 × 600 and four at 1200 × 800.
The selected label can leave the visible set on resize. That replay took a
fresh directional step at each size and checks the selected workspace against
the last focused occurrence. The accessibility trial uses the native action
for the group and keys for its branch and workspace. Core and FFI passed
633 tests with seven ignored. Independent core, headers and wasm checks passed.

Replaying the generated rich-text failure on upstream a2707ae with only the
Hegel reproduction attribute added yielded the same Footer byte 0 vs Block
byte 4 mismatch. Treat that as an independent failure when reviewing the stack.

#### Holding one label through resize

On the signed optional Mac build at `8029cd3`, selecting a member at
frame 448 and pressing Return at 600 failed in both spatial views. The
old texture covered the resize at 450. Layout revision 8 changed to 9
at 451. At 452 the new texture arrived with the selected object still
visible, but other labels had taken its horizontal slots.

At `0182ef7` the worker checks the exact group, branch and member
against the submitted scene while the projection is unavailable.
Changing provider generation, camera target, branch or mode cancels the
hold. No pending selection gets a hit rectangle, accessible focus or
queued Return. On a matching frame a visible selected label can try two
vertical positions after its usual slots. Hidden objects and labels
without space still lose focus.

Run the two `verify-marks.py` commands above. The default replay now
requires one unchanged occurrence on every frame with marks from
448 through 599, including both settled sizes. The action replay keeps
the separate directional steps. In an additional run insert
`450 k 0 0 0;` before the final Return in the default world sequence.
Check that the pending frame has no marks and activation happens only
after the second resize.

All ten default and action launches passed with synthetic input.
Both additional pending-Return trials opened the original workspace
exactly once, coder in Scatter and reviewer in Islands. At 900 × 600
the focus outline and caption were visible in both captures. The
Islands breadcrumb obscured part of the status line.

At `b7a80ac` the breadcrumb reserves a fixed share of a narrow fitted
view and the readout uses the remaining width. The ten navigation cases
passed again, reusing the five idle references. In the two eight-phase
comparisons, 14 captures matched exactly. At 900 × 600 both changed
only on rows 542–597. The reviewer status and breadcrumb were both
readable. Longer titles can still truncate.

#### Holding the worker during resize

Run `python3 tools/prism-overview/verify-marks.py "$scratch/blocked" --hold`
with the optional signed build. The first experiment held the wrong
job when the overview reopened. The benchmark now waits for the first
width reduction inside a branch and sleeps on the worker for 300 ms.
The host keeps its previous image and receives Return on frame 452.
The audit requires that input to fall inside the measured wait with
zero accessible marks. At frame 600 it requires a fresh Return to
open the original workspace.

The signed executable `a118ba2ff644` with bridge `829df07fb9a8` took 31
window steps during each hold and 32 on a repeat. Both routes passed twice. These are UI
iterations in a synthetic replay. They do not measure scanout or prove
recovery from a permanent hang, device loss or suspension. The physical
keyboard and system screen reader were outside this replay.

#### Spatial placement capacity

Run `python3 tools/prism-overview/verify-capacity.py "$scratch/capacity"`.
The signed benchmark at `7036727` distributes 111 synthetic subjects
over distinct host names and groups by each host membership through
Binnacle. At 511 and 512 occurrences the 3D Scatter worker accepted the
full count and the keyboard entered the selected host. At 513 the
ordinary grid opened the focused workspace and exposed no stale world
marks. At that size only one workspace was expanded among the many
summaries. This check proves a working fallback action. It leaves
navigation to every collapsed occurrence and clearer fallback feedback
open. The 2047–2049 pixel checks are still adapter tests.

## Review boundaries after the resize check

Against a2707ae the trial at 37484d4 merges cleanly in memory. Use
`git merge-tree --write-tree HEAD origin/main` and compare the resulting
tree to main before extracting each part. The branch includes earlier merge
history whose equivalents already landed. Replaying every commit would bring
that work through review twice.

| Review | Source and dependency | Acceptance check |
|---|---|---|
| 1 · Binnacle | Apply 190a782 and f276f9a to main. Five files confined to Binnacle. | On a2707ae the two commits alone passed 67 binnacle-group tests including membership and page order. The Binnacle subtree matched the merged tree exactly. |
| 2 · Profiles | On 1, take the reference queries, resolved documents and window model. Include the shared schemas and persistence corrections. | Compare the six profiles, duplicate occurrences, two-window edits and invalid reload without a GPU. |
| 3 · Engine intake | Independent of 1 and 2. Separate the mechanical Prism import from feature changes. Regenerate workspace, Buck and third-party metadata at this base. | Check minimal and performance builds. Most of the added lines are here, including generated shaders. Keep the provenance diff available. |
| 4 · Native overview | Join 2 and 3 behind the optional build. Bring the shared Rust snapshot, navigation, direct submissions, host lifetime and matching tests together. | Compare default and optional builds, cancellation, stale picks, two windows and native resize. |
| 5 · Interaction | On 4, separate panel and summary routes from spatial drill-down. Pair every route with its focus and accessibility checks. | Run the keyboard and mark replays above, then verify physical input and screen reader delivery. |
| 6 · Retained rendering | On 4, review worker sharing, platform instancing, pose updates and partial upload proofs separately from input changes. | Repeat the same camera paths against cold rebuilds. Check memory and submission counters. |
| 7 · Optional display | On 3, isolate the display and deformation features with their consumer tests. | Compare Tide and Orbit against the selected source. Keep the experimental publisher outside the default build. |

The rehearsal below tests the proposed boundaries. Keep provider
extraction and runtime replacement as separate follow-ups to the engine plan.

## Reassembly rehearsal on a2707ae

The review sequence above is now a local Git rehearsal. The original stack
through ee7d56c is the reference. Its merge with upstream a2707ae and the
reassembled commit 8cae4d1 both produced tree
`10e2e675adc465d33e404a1a96c891d031d5a952`. This covers all 246 changed
files, including the generated shaders and lockfiles. It establishes source
identity. Each intermediate build still needs its own checks.

The local refs share the prefix `codex/overview-976-`. Keep the two
independent starting points separate. The adapter joins them after the
portable navigation work. Interaction and retained rendering can then
proceed independently. The display change needs only the engine.

| Review unit | Parent | Local tip | Evidence from that cut |
|---|---|---|---|
| grouping | a2707ae | 2efe2f9 | 67 Binnacle tests |
| profiles | grouping | 4e51eb9 | 1,073 Wheelhouse tests passed, 10 ignored. The separate Node placement check and 186 Chrome comparisons passed. Clippy, wasm, C headers, independent core and generated Buck files passed. |
| navigation | profiles | d8f6dfb | 361 core library tests passed, four ignored. Node placement check, wasm and Clippy passed. No Prism dependency. |
| engine | a2707ae | 98f9870 | Import at 6b9e832 matched 9cb37f0 under prism/crates. Minimal tests passed 27 with five ignored. Performance tests passed 83 with 19 ignored. Core built for wasm. Slang 2026.24 reproduced all seven shader files. |
| adapter | navigation + engine | 34fbac6 | 18 tests passed, one GPU test ignored. The Cargo dependency graph showed no active world features. |
| host | adapter | b7e2f0c | Generated C headers, minimal feature checks, performance all-target check and five optional FFI overview tests passed. All 40 signed spatial frames matched the complete stack. |
| interaction | host | fe306cd | 21 AccessKit, 103 ingress and five optional overview checks passed, including 1,000 allocation-free reads of both picker lists. |
| retained | host | 388c466 | 23 tests passed. The separately invoked Metal test held frames through pool exhaustion, resize and worker replacement. |
| display | engine | dfbcf2e | Both display variants passed the stationary observer test on Metal. Five lenses matched individual submissions. All eleven shaders regenerated identically. |
| reassembled | interaction + retained + display | 8cae4d1 | Restores the Tide probes, feature checks and shared notes. Buck regeneration passed. |

With the local refs available, check for omissions from the repository root.

```sh
expected=$(git merge-tree --write-tree ee7d56c a2707ae) &&
git diff --exit-code "$expected" 8cae4d1 &&
test "$expected" = "$(git rev-parse '8cae4d1^{tree}')"
```

### Spatial parity at the host cut

Run the signed optional release at each revision with the same window size
and backing scale. Use a fresh output root for each build.

```sh
# From wheelhouse, once on b7e2f0c with out=$host and once on ee7d56c with out=$stack
codesign --verify build/wheelhouse
python3 tools/prism-overview/verify-world.py "$out/world"
# From this revision
python3 tools/prism-overview/compare-replays.py --world "$host" "$stack"
```

Both runs selected group 4814543161596953905 in Scatter and Islands with
111 synthetic workspaces. The action traces and 40 full-window images
matched byte for byte across the five cases, including drag, zoom, return,
updates and resize. Frame timing varied substantially under load. This is
a visual and interaction comparison only. Physical touch and VoiceOver
remain unchecked.

### Saved definitions across different clients

A catalogue can include layouts unknown to this editor. A failing regression
test showed that choosing an unsupported layout allowed a save that the
same host could no longer load. The picker now resolves the winning definition
before offering it, including when a user entry shadows a built-in or shared
name. Unknown definitions still round-trip. The signed stack passed three
launches with additional unsupported layouts in the group and member
catalogues, plus the independent and conflicting two-window saves. These
used synthetic workspaces. The earlier rich-text counterexample still
reproduces on upstream with the saved input even though this fresh run of
the generated tests passed.

## W6 projected preview demand

Combined trial `6e91573`, reassembly `f656d1f`. This experiment stays on the host side of the review boundary. The signed host e943dbe1c8e1 and library 82afb7da017a ran a generated 32-workspace fleet with and without `WH_BENCH_ALL_PREVIEWS`. All 16 captures, input actions and 1,440 placement frames matched.

| Lens and frame | Requests before → after | Workspace builds before → after | Build p95 µs before → after |
| --- | --- | --- | --- |
| Wall 135 | 10 → 2 | 11 → 3 | 10712 → 10104 |
| Wall 390 | 5 → 4 | 6 → 5 | 10402 → 10322 |
| Globe 135 | 14 → 9 | 14 → 10 | 10670 → 10623 |
| Globe 390 | 14 → 7 | 14 → 8 | 11309 → 10503 |

The same projected demand drives preview requests and workspace builds. The current workspace stays live. Allow for filtering at atlas edges and keep the existing two-step grace period. Cull only outside the viewport or when a single closer opaque convex patch covers all corners. Limit the search to 32 blockers. Keep ties, visible slivers and uncertain multi-panel occlusions. A preliminary unbounded run regressed one timing window. These numbers establish less work on this fixture, with no general frame-rate claim.

Recheck a saved pair with `python3 wheelhouse/tools/prism-overview/verify-preview-demand.py RUN_DIRECTORY --audit`. Real terminal freshness, grant loss and curved surfaces remain separate checks. That baseline uses tangent panels. See [curved pages](#curved-globe-pages) for the later opt-in mapping.

### Check requests against picking

From Wheelhouse run `python3 -B tools/prism-overview/verify-preview-demand.py NEW_DIRECTORY --probes` with a signed optional host. Add `--audit` to recheck saved logs. Each eligible occurrence projects 25 interior points through its displayed panel and asks the native picker which panel owns each point. Any point that picks its original tile requires a live request. Sampling never decides demand. Run again in a separate directory without probes for timings.

Signed host `9d754c2aec67` produced 4,753 Wall and 3,944 Globe tile frames per policy. Wall had 779 clipped but reachable occurrences and Globe had 997. No sampled reachable occurrence lost demand. Both policies agreed on all sampled hits and the 32 phase images matched across instrumented and ordinary runs. Clearing one reachable request in a copy of the Wall log failed the audit at frame 90. No point hit a different panel in this fleet. Finite samples cannot establish visibility of every subpixel sliver.

### Opaque panel occlusion

From Wheelhouse run `python3 -B tools/prism-overview/verify-preview-demand.py NEW_DIRECTORY --overlap`. This signed fleet replay replaces two panel poses during frames 90–179 and 390–449. It keeps the normal renderer, workspace atlas, projection consumers, picking and demand code. The first pose puts panel 1 partly in front of panel 0. The second places panel 0 entirely over panel 1, so the rear panel submits last. A third run removes the fully hidden panel. The poses are synthetic. Neither ordinary lens produced this overlap on its own.

Signed host `352f26926c45` replayed both lenses with all previews, filtered previews and the removal control. At frame 179 each lens kept all three partially covered rear tiles and dropped eight fully covered requests (19 → 11). At frame 449 all five rear requests dropped (19 → 14). Per lens the picker recorded 270 partly covered tile frames and 1,020 fully sampled as covered and culled. The 16 reference and filtered capture pairs matched byte for byte, as did both fully covered versus absent captures. With the fixture off, all 32 ordinary phase captures matched host `9d754c2aec67`. The checker rejected an ordinary trace lacking overlap. These results cover a single opaque occluder. Keep joint occlusion, depth ties and uncertain edges conservative. Do not infer a timing gain from instrumented picks.

## Curved Globe pages

The optional signed macOS application accepts `WH_GLOBE_MAPPING=surface`.
Unset keeps the previous tangent mapping. Wall stays unchanged.
[Build and replay](../../tools/prism-overview/README.md) with the fleet and
Prism enabled. Run `python3 -B tools/prism-overview/verify-chart.py OUT`
from wheelhouse, using a fresh directory. Use `--audit` to reread results.

The [chart](../../tools/prism-overview/src/surface/chart.rs) accepts any
page-to-clip map using positive perspective depth. It samples a grid,
retains front-facing triangles and packs one indexed batch with the
existing atlas UVs. Globe normalizes the tangent coordinates onto the
unit sphere. The signed client still uses Wheelhouse's native Geo3D
pass and its depth-tested graticule. The page contains the complete
nested layout. The projection deforms every descendant together. No new
grouping, profile dialect, GPU device or per-tile scene is involved.
Picking recovers page coordinates with perspective-correct interpolation.
Placement and preview demand intersect the source rectangle with the
same triangles. Navigation additionally checks frontmost ownership.

Signed baseline `26843ce53113` and candidate `ab8192f2501b` used 32
generated workspaces. Every Wall capture matched across builds. Globe
changed in phases 1, 4, 5 and 7. For each mapping all eight filtered
captures matched full preview demand. The curved replay checked 5,105
tile frames with 25 probes each including 1,127 clipped but reachable
cases. It opened item 8020051496654679493 by keyboard. With the README
rotate inputs both mappings clicked item 4401390151288563727 at zoom
1.4333. The first attempt requested all 14 previews at frame 135.
Clamping projected bounds and rejecting empty intersections brought that
to 9. A test keeps a sliver live just across the viewport edge.

One additional pair on the candidate, without probes, gave these
`build_us` values. The replay includes waits and screenshots. Different
visible sets and single trials prevent a performance conclusion.

| Frames inclusive | Tangent median / p95 µs | Surface median / p95 µs |
|---|---|---|
| 135–174 | 9633 / 11648 | 9544 / 11335 |
| 390–439 | 9771 / 12611 | 9480.5 / 12376 |
| 475–549 | 9775 / 11304 | 9657 / 11665 |

The signed build `7a3a26a22311` retains the last mesh and pair of buffers
per window. The transform, atlas bounds and ordered page rectangles have
to match exactly. Content can change inside the existing atlas. Demand
and drawing can prepare different revisions during one input step, so
the draw compares against the revision actually uploaded. Leaving Globe
or closing the overview releases the retained resources.

Run `python3 -B tools/prism-overview/verify-preview-demand.py OUT --reuse`
from wheelhouse. Across 421 visible draws in the scripted 720-frame
flight, forced rebuilding submitted 7,168,856 bytes in 421 mesh uploads.
Reuse submitted 128,208 bytes in nine uploads. These counts cover vertex
and index payload only. The forced arm also frees CPU storage, so this
comparison cannot establish a frame time improvement. A repeated forced
arm in place of reuse failed at frame 91.

All eight phase images matched both the forced arm and the previous
`ab8192f2501b` client. Visibility, keyboard actions and tile probes agreed.
Rotation and magnification to 1.4333 picked 4401390151288563727 again.
The full tangent/surface rerun preserved Wall and changed Globe phases
1, 4, 5 and 7 with either preview policy. The FFI allocation tests
recreated panel visibility on 1,000 warm preparations without allocating
in Rust for both top-level and nested views.

The atlas still caps text resolution.
The sampled surface can facet at the silhouette. Overlap of two nonplanar
sheets has a Rust fixture only. Demand stays conservative where another
page covers a triangle. Independent local camera frames, nested 3D content,
touch hardware and a shared Prism world draw pass remain open.

## Following saves in an idle window

From wheelhouse, after the optional Prism + fleet release build, run
`python3 -B tools/prism-overview/verify-peers.py "$(mktemp -d)"`.
The UI thread increments a revision on a successful in-process write
to the shared user configuration. Windows check the revision before
borrowing a frame. Queued operations run on the catalogue they saw.
Clean readers take the new book at their own index. A dirty draft keeps
its original base for the existing conflict check and retries after a
local edit. The plain workspace mode waits until resuming presentations.
An unchanged frame does no document comparison or parsing.

The native check exercises independent saves and conflicting updates,
then compares a reader receiving no input with two additional launches.
One starts with the saved three-level document. The other keeps the
two-level original. The opening frame can look identical in both
layouts. Compare phases 4–7 against both controls to require a visible
change and agreement with a restart. Phase 1 can still be in transition.

Signed build `26843ce53113` passed all five launches. All four late
900×600 peer frames matched the saved launch byte for byte and differed
from the unchanged launch. Independent updates kept both edits. Conflicting
updates retained the second draft in a seventh slot. The Rust overview
suite passed 61 tests with two opt-in checks skipped and the FFI allocation
suite passed all six tests.

The setup uses the generated fleet in two benchmark windows. A reader
is idle in the sense of receiving no input. This does not measure
waking a sleeping process or a minimized window. The editor updates or
appends in place. External file changes, reordering and coordinating
multiple processes remain outside the revision signal.

## Closed copies and downstream consumers

On the portable merge of navigation with main `9ee00e6`, enumerate direct
consumers from Cargo metadata so workspace-inherited dependencies count.

```sh
cargo metadata --no-deps --format-version=1 --locked |
  python3 -c 'import json,sys
for p in json.load(sys.stdin)["packages"]:
    if any(d["name"]=="binnacle-group" for d in p["dependencies"]):
        print("-p",p["name"])' |
  xargs cargo check --locked --all-targets
cargo check --locked --target wasm32-unknown-unknown -p binnacle-wasm -p wheelhouse-wasm
cargo test --locked -p wheelhouse-core --lib overview::tests::
```

All ten direct consumers compiled on Apple Silicon with default features.
Both wasm32 checks passed. This covers in-tree matches in those configurations.
Downstream exhaustive matches outside the repository can still break on
`GroupBy::OrderedField`.

Local portable checkpoint `331fa5a` passed 57 overview tests. The combined
stack passed 60 plus both opt-in checks with `-- --ignored` (fourth-pass
placements and caption probes). The two-host test explicitly collapses
both copies before switching the current workspace. Every occurrence
opens on focus. With focus held, one host leaves and returns, then both
collapse again on blur. This exercises Binnacle through the Rust window
controller using supplied facts. The separate signed ingress tests below
cover real socket updates with scripted subjects.

## Live membership over the native socket

From wheelhouse on the Mac after building the signed Prism client, run

```sh
python3 -B tools/prism-overview/verify-ingress-groups.py ../target/aarch64-apple-darwin/release/deps
```

Pass the actual linked library directory if different. The test uses the
normal ingress suite's isolated Dashboard, one seeded workspace and a
new vessel workspace opened by intent. No fleet, benchmark mode or user
daemon is required. An independent HTTP client posts metadata changes to
the running app over its Unix socket and reads semantic and placement
trees. A successful POST alone does not certify a visible placement.

Three pairs of launches on signed build `557632be9fe9` passed. A project
in 3D Scatter and a host in Islands moved from alpha to beta. Withdrawing
the relation moved the vessel to N/A with the other workspace. Restoring
alpha restored its original mark ID. The vessel workspace retained its ID
through all four observations in each run. The native trace reported two
placements through the expected world renderer. These observations measure
drawn placement records, not Metal presentation times.

The producer and sidebar relation are scripted. The host case uses an
explicit host subject in the sidebar path. The [old pane fixture](../../../flotilla/crates/flotilla-manifest/fixtures/patch_pane_stamp.json)
includes `flotilla.host`. The [current stamp](../../../flotilla/crates/flotilla-manifest/src/stamp.rs)
sends the source, facet kind and address instead. The address's host
segment can identify a [convoy home](../../../flotilla/crates/flotilla-manifest/src/entity.rs).
It cannot establish where a vessel runs. The [PM detector](../../../flotilla/crates/flotilla-manifest/src/pm.rs)
calls the integer pane ID provisional. Native Wheelhouse does not export
it. The [sidebar](../../native/src/uishell/uishell_sidebar.c) passes no
pane observations to `wheelhouse_observe`.

A native observation can follow the workdir collector's traversal of
workspace → live arrangement → tab → view, independently of whether a
terminal reports a directory. Use the workspace ID and the current
binding's lifetime. Distinguish attachment, convoy home and execution
host. Require explicit evidence of the last before grouping by it.
A view can reattach and an endpoint can be a Tender publication or an
SSH alias. Test duplicate views of one session, two execution hosts in
one workspace, replacement under a reused view and withdrawal on detach.
Do not infer execution from command text, the title or the address prefix.

To test a press spanning the entire round trip, build a disposable signed
client from wheelhouse and run the same script with the extra flag.

```sh
WHEELHOUSE_PRISM_BUILD=1 WHEELHOUSE_FLEET_BUILD=1 bash native/build.sh wheelhouse release ingress_replay
python3 -B tools/prism-overview/verify-ingress-groups.py ../target/aarch64-apple-darwin/release/deps --held
```

Builds `d8b6db383513` and `4d1dfe03d95d` passed both cases. A private FIFO feeds the test
window's local event list. No desktop pointer injection or benchmark
clock is involved. The press hit alpha before the metadata changed.
Releasing on the restored alpha opened nothing, even though the mark ID
matched again. A fresh click at the same location activated it exactly
once. This checks the application input path from UI events onwards.
Physical touch and operating system dispatch remain untested. Omit
`ingress_replay` when rebuilding for ordinary use.

## Held clicks during independent membership delivery

From wheelhouse, build with `WHEELHOUSE_PRISM_BUILD=1 WHEELHOUSE_FLEET_BUILD=1 bash native/build.sh wheelhouse release`, then run `python3 -B tools/prism-overview/verify-held-pick.py NEW_DIRECTORY`. The signed binary 266f4cc4fdd0 linked de896bbfb983. The test uses 111 generated workspaces in Expedition. An external process watches the pointer trace and releases a queued batch on its own clock. Only this opt-in fleet fixture checks for the file.

The unchanged long click entered the convoy. With the pointer held still, replacement arrived at frame 139. During descent it arrived at frames 144 and 150 in separate runs, with previous blends 0.3018 and 0.7545. All three revisions kept the fitted project and cleared the invalid path. Release activated nothing. A new click entered the replacement once in each run. Frames are observations. The check requires an actual change between the two pointer edges, including a transition in progress for the moving cases.

This tests timing at the application boundary with synthetic pointer events. It leaves real service delivery and physical input open. The ordinary overview allocation test with overview-fleet measured zero across 1,000 idle updates in each state and 949 for the busy update. The file gate was absent in the allocation test.

## Unresponsive renderer in a signed window

Build as for [held clicks](#held-clicks-during-independent-membership-delivery), then run `python3 -B tools/prism-overview/verify-stall.py NEW_DIRECTORY` from wheelhouse. The signed host b8d7b80c4875 linked d5058b85f6ab. The test parks a real worker thread in the isolated 3D Scatter benchmark during resize. It uses generated workspace data.

* A 300 ms hold stayed on the existing path. A 1.6 s hold displayed native placements at frames 551–610. The recovered phase 7 frame matched the short hold byte for byte.
* A worker parked through shutdown left six visible native placements at frame 719. A second parked run opened the selected workspace 4935526059846600419 exactly once with Return at frame 645. The earlier Return at 452 during incompatible geometry did nothing.
* The initial fallback dropped keyboard focus. The revised host cancels the pointer gesture and lets the existing keyboard resolver check the group, cluster and item against visible targets. The verifier rejects the earlier capture.
* All 37 ordinary and five explicitly selected Prism overview library tests passed, including Metal target exhaustion, replacement, retained leases and five observers.

The one-second deadline and 250 ms retry interval are provisional host policy. Only the renderer's own frame requests back off. Other UI activity can still drive polling. The host keeps one worker and its leases during a stall. A permanently stuck driver can still retain resources until process exit. The trial exercises a parked thread, not a removed GPU, sleep, or a blocked main thread. Flat underlay shares the wait policy and still needs a dedicated long-hold trial. The native fallback uses the existing flat layout, where some labels overlap at this size.

## Flat recovery and idle target retirement

Build as for [held clicks](#held-clicks-during-independent-membership-delivery). Run `python3 tools/prism-overview/verify-flat-stall.py NEW_DIRECTORY` and `python3 tools/prism-overview/verify-stall.py ANOTHER_NEW_DIRECTORY` from wheelhouse. Host 9948a824051f, linked library 37d79bc7a030. The optional six-slot pool reserves a slot for obsolete textures until their readers finish. Only the readers retain the old texture. The final reader can release it even if the next frame never comes. Returning to a still-leased size restores residency.

Two height-only changes at width 1536 held the worker for 1.256 and 1.253 seconds. Both arrow keys arrived after the native fallback deadline and before the worker resumed. The final Return opened item 8020051496654679493 once. All eight phase captures, 1440 placements and four key records matched the uninterrupted run. Across both runs the first and second old textures expired before a subsequent acquisition, leaving 7,864,320 and 7,587,840 bytes of live target payload respectively. Peak target payload stayed at 15,452,160 bytes. These figures exclude driver caches, other GPU resources and system memory.

The four 3D Scatter final frames also matched the preceding build. All 43 library tests passed including the explicit Metal cases. The 64-cycle six-slot exhaustion test uses synthetic readers. The host runs use synthetic workspace and key input with real Metal targets. System suspend and physical GPU loss remain open.

## Panel contact upload measurements

Flotilla `9ef17fc` adds cumulative queue counters only to the equipment build. Orbit's isolated intake branch `codex/intake-panel-traffic` at `402b9c3` records the signed Studio commands, poses and hashes in docs/PRISM-CONVERGENCE.md. The normalized shared and standalone source trees matched. The engine passed the Metal dense table comparison after edits and the minimal build check.

On the 15-view Soundstage sweep the player queued 576 bytes in three writes over 408 lighting updates. Rewriting every active slot would have queued 78,336 bytes. The Lakeside run queued 768 bytes in two writes over 90 updates against a calculated 51,072 bytes. All 41 RGB viewports matched the earlier package at the scripted poses. All four monitors refreshed together at 21 checked advances. Only one and three slots were active respectively. The larger count includes landscape placements with empty fields. The measured bytes do not establish faster rendering or validate sparse storage at fleet scale. Preserve the current dense representation until a representative large mixed scene demonstrates a memory or time constraint.

## Camera timing through drawable presentation

The [single-source receipt probe](../../tools/prism-overview/CAMERA.md#metal-presentation-receipts)
ran on the disposable signed Wheelhouse receiver 6981391fb730 with the
08c2390 scratch host and publication overlay, Orbit score 7603c17bbe4b,
Tide voyage ffde3160f881, fixed camera e5511146dd2f and local publisher
7b6f0a28d5f6. The two pairs reused these binaries. No ordinary tab or
personal terminal was captured. This measures an earlier isolated host
with a new diagnostic patch. It has not been repeated on combined main.

| Run and first participant | Stamped versions / published | Median / p95 / max publish to shown, ms | Command to shown, ms | Zero drawable stamps |
| --- | --- | --- | --- | --- |
| receipt, camera | 150 / 150 | 49.4 / 122.2 / 153.6 | 137.1 | 35 |
| receipt, host | 154 / 154 | 46.0 / 53.7 / 59.2 | 153.6 | 2 |
| repeat, camera | 152 / 153 | 48.2 / 61.2 / 64.2 | 166.2 | 3 |
| repeat, host | 153 / 153 | 44.2 / 53.5 / 56.2 | 105.3 | 0 |

All callbacks returned. Version 113 in the third run reached draw admission
and all three presentation callbacks returned zero. Its empty camera image
appeared on other versions. All six steps in the terminal sequence
and all three clears in each run had positive receipts. The twelve clear
latencies ranged from 44.2 to 86.5 ms. In the slowest sample, frame 61 of
the first run, 46.8 ms preceded texture admission, 1.0 ms preceded the
drawable request and 105.8 ms elapsed after the request. These samples do
not establish a launch-order effect. Removing a complete clear or zeroing
all timestamps in a copy of the first log caused the audit to fail.

Keep the separate texture timings above for comparison. Live performance
clocks, ordinary grants, multi-source provenance and external latency
before the local publisher are still open.
