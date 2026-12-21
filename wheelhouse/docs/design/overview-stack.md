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

## Open work

Confirm profile persistence and removal during motion with two native windows. Check real previews, accessibility, fallback and the non-Prism path on the combined branch. Keep provider extraction, explicit texture completion, grant-scoped attachment and runtime replacement separate from this evidence. Orbit remains pinned. No production Tide publisher or presentation scheduling experiment is included.
