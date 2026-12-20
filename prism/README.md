# Prism for Wheelhouse

## Try the branch

The [native macOS trial](../wheelhouse/tools/prism-overview/README.md) draws an optional GPU layer under Wheelhouse previews. Wheelhouse owns layout, picking and the camera. The branch follows [Wheelhouse #976](https://github.com/flotilla-org/wheelhouse/issues/976) and still uses the earlier overview frame. The normal overview remains available without Prism.

## Run the offline probe

From the root of a checkout of `codex/prism-live` on macOS, run the following commands.

```sh
cargo check --locked --release --all-targets -p prism-core -p prism-world -p prism-overview
cargo test --locked --release -p prism-core -p prism-world --lib
out=$(mktemp -d)
cargo metadata --locked --no-deps --format-version=1 |
  cargo run --locked --release -p prism-overview -- "$out"
python3 wheelhouse/tools/prism-overview/review.py "$out" "$out/index.html"
```

Expected on the pinned Mac build with Metal: 176 packages grouped into 11 projects, two scene preparations. Package counts depend on the revision. The probe uses Cargo packages as fixture workspaces and reads pixels back synchronously. Its HTML is a snapshot. Do not use the export loop for live drawing.

## What moves together

| Owner | Responsibility |
|---|---|
| `prism/crates/core` | Shared instance handles, transforms, signals and optional GPU residency |
| `prism/crates/world` | Mesh, lights, renderer, shader source and generated WGSL. Empty default feature set in the trial |
| `wheelhouse/tools/prism-overview` | Offline compatibility check. Only this consumer joins the two projects in the trial |
| Wheelhouse native adapter to build | Window lifetime, view and tile projection, texture interop, invalidation and feedback |
| Orbit | DJ semantics, devices, stage direction, audio clocks and performance recipes |

This snapshot preserves optional scene sources inside world so the existing Cargo features still resolve. No racing, boats, water or equipment feature is selected by the probe. The trial excludes the Pioneer catalogue, rig adapter, Stage and Resonance. Before publishing, decide which optional source and baked assets belong in separately selected content crates. Check rights and provenance before moving private Orbit source into a shared repository.

## First native change

1. In `wheelhouse/native/src/uishell/uishell_overview.c` keep the existing update, preview demand, labels, hover, accessibility and pick path. Offer a developer switch for one window. Start with a Prism layer behind the existing tiles that shows group boundaries and highlights the current workspace and attention state. Use actual live state. A user should be able to find the workspace needing attention and switch to it.
2. Consume the same `WheelhouseOverviewFrame` already used to draw that window. See `wheelhouse/crates/wheelhouse-ffi/src/overview.rs` and `wheelhouse/crates/wheelhouse-core/src/overview.rs`. Keep identity by workspace_id, never array index. Retain owned numeric data only. The frame pointers expire on frame_free. Keep the shell in charge of the camera, hover and wheelhouse_overview_pick. Preserve the direct workspace path when settled or without a view.
3. Project tile rects through frame.view, including row glide and stretch. For each axis use (point − view.min) / (view.max − view.min) in the workspace region. Skip empty extents. Check all four corners against the existing shell projection at both backing scales. Start with a coplanar view. Add depth only when picks agree.
4. Prove the graphics boundary early. Wheelhouse has a native graphics backend and Prism expects a wgpu device, queue, encoder and texture view. Choose a supported shared surface with explicit lifetime and completion fencing or a compatible device bridge. Demonstrate a changing texture in the actual window before expanding the port. Keep existing preview drawing until the bridge can sample a live preview correctly. Avoid synchronous CPU readback, an extra GPU context per tile and waits in the UI loop. Fall back cleanly on unsupported devices or late frames.
5. Prepare geometry on layout changes. Redraw the resident scene on camera changes. Use refresh_vertices only for eligible ranges and handle false with a full prepare. Keep animated tile changes separate from camera movement. Count prepares and uploads. Coalesce superseded updates and drop stale frames by scene generation. Skip work on idle frames. Respect Wheelhouse's zero idle Rust allocations rule and C arena lifetimes.
6. After the layer works, use a single existing live workspace preview as a texture. Invalidate just that preview on surface changes. The shell retains keyboard focus, navigation, labels and accessibility. Avoid coupling any of this to raw Jackstay traffic or a plugin runtime.

## Evidence to return

- A short native capture with the same session and camera using the existing path and Prism. Show a workspace gaining attention, camera flight, a mid-flight pick, resize, removal and return to the settled workspace.
- A test comparing projected corners and picked IDs across rows, grid, portrait, landscape and a monitor scale change. Include a close while a preview is in flight. No stale picks, surviving GPU resources or hidden background work.
- Record hardware, drawable size, tile count, CPU/GPU frame times at p50 and p95, prepares, bytes uploaded, preview age and idle allocations against the existing path. Camera-only motion should not rebuild static geometry. Record unsupported paths and visual differences explicitly.

## Before making Flotilla authoritative

Run the repository's Cargo and Buck2 dependency, formatting and affected-project checks. Register the new project with CI. Resolve target backend support beyond Metal. Verify generated shader parity with a pinned Slang toolchain. The local trial only covers the named Cargo targets on macOS. It leaves the native app unchanged.

Switch Orbit to the same pinned sources in a separate change, explicitly selecting its performance features. Re-run fixed-view comparisons and packaged Orbit replay before removing the old source. Keep one owner for future fixes. Defer native plugin, WASM and cross-process ABI choices until a real second deployment needs them.
