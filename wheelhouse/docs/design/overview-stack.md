# Wheelhouse overview integration log

Working branch `codex/overview-976-stack`. Keep the commits together while proving the [Rust ownership](overview-rust.md) and [Prism](prism-engine.md) plans. Choose review boundaries after the behaviour settles.

## Baselines and comparisons

* The stack starts at #4973 (`5288e86`) on the revised #4955 (`3a1e4d8`). The conflict in the original planning snapshot has been reconciled. Neither PR needs the optional renderer.
* `190a782` through `d4f8e5b` bring Binnacle membership and ordering, document resolution, nested placements and the window adapter together. Six named and 180 generated grouping cases agree with the HTML source. This checks membership and order independently of drawing.
* `43498cb` is the signed native comparison point. Prism crates match Orbit's pin `9cb37f0`. Check with `git diff --exit-code 9cb37f0 -- prism/crates`. The adapter is opt-in. Keep the trial worktree separate.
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

See [live benchmark commands](../validation/overview-performance.md). These runs use isolated Cleat terminals with generated content. They exercise native preview demand. They do not establish spatial texture publication.

* Default Rows showed five of 16 final markers even without Prism. In the signed reveal trial, the first two final markers triggered Grid. All 16 then arrived and the app went idle. The maximum active frame after first paint was 43.71 ms. Earlier always-visible 16-tile trials reached 50.73 and 88.59 ms, above the 50 ms limit.
* The 48-tile test started with 48 live previews. At 900×600 it retained one live preview and 47 chips. Returning to 1200×800 left those chips below the threshold for promotion. The original test timed out with one final marker and stale placements. Returning to 1540×980 restored all 48 live previews, received all final markers, cleared the images and went idle. All seven checkpoints passed with a 45.39 ms maximum active frame after first paint. These are different viewport tests. The original failure remains reproducible.

## Open work

Confirm profile persistence and removal during motion with two native windows. Check accessibility, keyboard navigation and live previews on each route. Review detail thresholds across a resize cycle. Keep provider extraction, grant-scoped attachment and runtime replacement separate from this evidence. Orbit remains pinned. No production Tide publisher or presentation scheduling experiment is included.
