# Prism overview adapter

This cut joins the portable Wheelhouse overview to the shared Prism
crates. It does not switch the ordinary Wheelhouse build to Prism.

* Wheelhouse owns the profile book, Binnacle membership and the
  identities of occurrences. SpatialInputs projects those identities,
  summary counts, child layout, activity and scatter axes once per
  content revision and depth selection.
* On macOS native/world.rs accepts that projection and a per-window
  camera. native/cast.rs positions the children. A displayed generation
  ties picking to the frame that reached the host.
* native/tiles.rs keeps flat atlas rectangles and label extents out of
  the spatial records. The two inputs share a worker and bounded
  storage. native/targets.rs handles target reuse.

From the monorepo root run

```sh
cargo test --locked -p prism-overview
cargo test --locked -p wheelhouse-core --lib overview
cargo test --locked -p wheelhouse-core --test allocations
cargo test --locked -p wheelhouse-ffi --test overview_allocations
# On a Mac with Metal
cargo test --locked -p prism-overview --lib -- --ignored --test-threads=1
```

The native window wiring, ordinary-host fallback, curved pages and
interrupted camera transitions have separate acceptance checks in the
[overview plan](../../docs/design/overview-rust.md). The controller and
adapter can be reviewed without enabling the optional client.

## Verify the native host

From the Wheelhouse directory on an Apple Silicon Mac with the native build
prerequisites installed, build one client for both the ingress and recorded input checks.
The script publishes scripted workspace changes over a temporary ingress
socket and checks both membership and visible placement for Scatter and
Islands. Use the directory containing the linked release libraries if the
target directory differs.

```sh
WHEELHOUSE_PRISM_BUILD=1 bash native/build.sh wheelhouse release
python3 -B tools/prism-overview/verify-ingress-groups.py ../target/aarch64-apple-darwin/release/deps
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

### Sleeping windows and renderer loss

The Metal adapter calls the process-wide window wakeup after publishing a
reply and after closing the reply channels. It never retains a pointer to
a native window. Under pool pressure the last reader drops its texture
reference before signalling the waiting observer. A disconnected worker
leaves the native overview usable for the rest of that window's lifetime.
A worker that stays alive without delivering anything cannot signal loss.

Run the GPU tests serially as above. The sleeping-host test waits for each
notification, including pool exhaustion, final read completion and idle
disconnect. The previous signed worker-loss replay used an intentionally
terminating worker. Its driver and matching renderer are preserved at
`58fd4fa` for comparison. The current adapter has no worker-exit switch.
The automated disconnect check now covers the Metal boundary only.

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
