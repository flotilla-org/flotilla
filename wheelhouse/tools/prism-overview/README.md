# Checks of the native Prism overview

Scripts that drive the signed Mac client. The renderer's adapter they check is
the crate [prism-overview](../../crates/prism-overview/README.md).

## Check presentations without Prism

From the Wheelhouse directory on a Mac, run the signed client with the
standard renderer and temporary settings. This exercises bundled profiles,
nested edits, save, restart, update and revert.

```sh
unset WHEELHOUSE_PRISM_BUILD WHEELHOUSE_PRISM WHEELHOUSE_PRISM_SURFACE
bash native/build.sh wheelhouse release
python3 -B tools/prism-overview/verify-persistence.py "$(mktemp -d)" --without-prism
python3 -B tools/prism-overview/verify-ingress-groups.py ../target/aarch64-apple-darwin/release --without-prism
```

## Verify the native host

From the Wheelhouse directory on an Apple Silicon Mac with the native build
prerequisites installed, build one client for both the ingress and recorded input checks.
The script publishes scripted workspace changes over a temporary ingress
socket and checks both membership and visible placement for Scatter and
Islands. Use the directory containing the linked release libraries if the
target directory differs.

```sh
WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh wheelhouse release
python3 -B tools/prism-overview/verify-ingress-groups.py ../target/aarch64-apple-darwin/release
```

Use the same executable for reproducible interaction and image checks.
The scripts open scripted native windows and use temporary settings. Keep both runs at the same backing scale and 1540 × 980 framing.

```sh
set -e
codesign --verify build/wheelhouse
out=$(mktemp -d)
echo "$out"
for suite in world tree fourth persistence
do
    python3 -B "tools/prism-overview/verify-$suite.py" "$out/$suite"
done
```

Run `python3 -B tools/prism-overview/compare-replays.py "$reference" "$out"`
against a previous capture of the first three suites. Inspect every difference.
Persistence separately exercises restart, copy, update and revert. The custom
Agent Review case needs Review at both the parent and member levels. A parent
can group correctly while its leaves silently fall back to cards. The replay
checks for 50 live previews at frame 90.

The isolated benchmark reads its row stream once at startup. Each line gives
elapsed milliseconds, sidebar slot and a JSON pair of attention and display
facts. The first 111 lines populate the initial snapshot. Append changes in
time order. Each window advances independently. Pass `--live` to demo.py for
status changes or `--moves file.json` for an array of
`[milliseconds, subject, convoyOrNull]` entries. These inputs change the
display while the workspace placement still determines the activation.
The host must keep slot order in sync with the sidebar and advance the
revision for any change in display data. Ordinary workspaces have no overlay.

The two-workspace allocation test measured 5,158 allocations on the first
projected update including sidebar setup, then zero over 1,000 idle updates.
It checks that activating the second tile focuses the second workspace.
Build without WHEELHOUSE_PRISM_BUILD to return to the ordinary client.

### First use

Without a saved document or an injected book, Wheelhouse starts with
ordinary workspaces. Opening Adjust loads the [bundled profiles](../../crates/wheelhouse-core/src/overview/presentations.json)
through the same Rust reader as saved documents. Choose a presentation
to change grouping and item detail. Use the workspace entries in the
chooser to return to ordinary navigation and Resume to restore the draft.
Copy and Update explicitly save the book in `overview_documents`.
The earlier trial's numeric `overview_presentation` preference is ignored.

### Per-window scene options

The macOS shell reads its renderer settings when opening a layer. Set
`WH_WORLD_MODELS=1` to retain the platform geometry. Set `WH_WORLD_LIFT=1`
for CPU displacement or `WH_WORLD_LIFT=gpu` for resident pose compute.
Leave both unset for the ordinary static view. The adapter has no access
to these environment settings. Wheelhouse opens a layer with explicit
options and applies the motion choice against that layer's generation.

From the same signed build run

```sh
python3 -B tools/prism-overview/verify-layers.py "$(mktemp -d)"
```

The same two label picks enter the Orrery branch in four separate native
launches. The comparison checks all eight frames including resize. Static
and model geometry must agree. Lift must change the close view and match
between CPU and resident paths. The standard Prism trace also verifies
that the requested branch and revision reached the retained image at
frame 239. This is a layer receipt, not a display timestamp.

In one untraced run the resident image at frame 239 still showed the
wide view. The traced repeat showed the final branch by frame 232 on both
paths and matched all pixels. Keep the strict comparison and retain the
first failed directory when investigating timing.

### Testing host recovery

The Mac overview can abandon a silent worker and keep the loaded grouping
in the native view. Set `WH_PRISM_SILENCE_MS` to a positive millisecond
budget to opt in. It is unset by default. This is a host patience limit,
not a diagnosis of a GPU hang. Compilation, system load and missing display
opportunities can all cost time. The shell requests a frame at the deadline.
Submitting a newer camera pose does not extend the deadline. A completed
request, including a reply reporting a full image pool, counts as progress.
Closing a view drops its receiver. It cannot interrupt a driver call.

From wheelhouse in a disposable checkout, use a signed release build with
Prism enabled. Supply a fresh output directory for each command.

```sh
git apply tools/prism-overview/reject-device.patch
WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh release wheelhouse
python3 tools/prism-overview/verify-retain.py "$out/retain"
git apply -R tools/prism-overview/reject-device.patch
git apply tools/prism-overview/worker-delay.patch
WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh release wheelhouse
python3 tools/prism-overview/verify-silence.py "$out/silence"
git apply -R tools/prism-overview/worker-delay.patch
WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh release wheelhouse
```

The first patch simulates an unusable image. The second delays pipeline creation or the call into host submission by
400 ms. Keep it out of shipped binaries. The 120 and 220 ms budgets
deliberately fit inside that delay. A busy machine can exhaust 120 ms even
without the delay. Check the order of gate entry, native fallback, release
and exit. The input trial prepares the worker early and switches presentation
after the deadline. The two disabled controls must converge to the same
image as a clean run. Both scripts accept `--audit` with a previous run.
A finite delay establishes detachment and retirement after release. It
does not establish that a permanently blocked driver thread exits.

## Compare Globe mappings

With a Prism-enabled Mac release build, run from wheelhouse/

```sh
python3 -B tools/prism-overview/verify-chart.py "$(mktemp -d)" --unbudgeted
python3 -B tools/prism-overview/demo.py "$(mktemp -d)" --world Globe --interactive
WH_GLOBE_MAPPING=tangent python3 -B tools/prism-overview/demo.py "$(mktemp -d)" --world Globe --interactive
```

The default Globe wraps each group around the sphere. Set
`WH_GLOBE_FOCUS=1` to inspect the local mounting frame with a focus pin.
The comparison replays the same input on Wall and Globe with both mappings,
requests all previews as a reference and then filters by projected demand.
It disables preview scheduling limits to isolate visibility errors. Use
the regular interactive build to assess responsiveness.
See the [integration audit](../../crates/prism-overview/SPATIAL-COMPOSITION.md#integration-audit)
for the boundary between native pages and the shared-world experiments.

Run the same signed client with keyboard focus geometry off and on.
The check compares projected positions, preview probes and activation
across camera motion and a change of group.

```sh
python3 -B tools/prism-overview/verify-mount.py "$(mktemp -d)"
```

The [integration checklist](../../docs/design/overview-acceptance.md#from-experiment-to-integrated-feature)
tracks what still needs to reach the ordinary client and be rechecked after merge.
