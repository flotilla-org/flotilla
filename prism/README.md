# Prism for Wheelhouse

## Try the branch

Follow the [native macOS instructions](../wheelhouse/tools/prism-overview/README.md) for the optional Wheelhouse renderer. The [stack log](../wheelhouse/docs/design/overview-stack.md) tracks the signed comparisons, remaining differences and [#976](https://github.com/flotilla-org/wheelhouse/issues/976). The default Wheelhouse build stays independent of wgpu.

Orbit's original pin matches the stack at `e019ad3`. Check with `git diff --exit-code 9cb37f0 e019ad3 -- prism/crates`. Inspect the new engine delta with `git diff e019ad3 -- prism/crates`. Advance the Orbit pin with a matched packaged replay when the shared implementation changes.

## Run the offline probe

From the root of the integration checkout on macOS, run the following commands.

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
| `wheelhouse/tools/prism-overview` | Shared scene preparation, projection, picking and native Metal adapter, plus offline probe |
| Wheelhouse shell | Input, windows, preview demand, atlas composition and final native drawing |
| Orbit | DJ semantics, devices, stage direction, audio clocks and performance recipes |

This snapshot preserves optional scene sources inside world so the existing Cargo features still resolve. No racing, boats, water or equipment feature is selected by the probe. The trial excludes the Pioneer catalogue, rig adapter, Stage and Resonance. Before publishing, decide which optional source and baked assets belong in separately selected content crates. Check rights and provenance before moving private Orbit source into a shared repository.

## Native contracts

- Wheelhouse owns grouping through Binnacle and the presentation document. Preserve workspace ID and occurrence identity when one workspace appears in several places. Keep borrowed frame data within its lifetime.
- Rust resolves panel transforms and summary marks in batches. Use the same projected panels for preview demand, rendering and depth-aware picking. Invalidate on frame, focus, lens or camera changes.
- The Mac trial composes live previews in Wheelhouse. Keep the CPU readback loop confined to offline checks. Measure resource reuse, stale results and idle work before changing defaults.

See the [engine plan](../wheelhouse/docs/design/prism-engine.md) and [ownership plan](../wheelhouse/docs/design/overview-rust.md) for the remaining work.

## Evidence to return

- A short native capture with the same session and camera using the existing path and Prism. Show a workspace gaining attention, camera flight, a mid-flight pick, resize, removal and return to the settled workspace.
- A test comparing projected corners and picked IDs across rows, grid, portrait, landscape and a monitor scale change. Include a close while a preview is in flight. No stale picks, surviving GPU resources or hidden background work.
- Record hardware, drawable size, tile count, CPU/GPU frame times at p50 and p95, prepares, bytes uploaded, preview age and idle allocations against the existing path. Camera-only motion should not rebuild static geometry. Record unsupported paths and visual differences explicitly.

## Live display material and compute deformation

Two optional `prism-world` features support independent update rates. Neither changes Wheelhouse's default dependencies. See the [Tide comparison](../wheelhouse/docs/design/overview-stack.md#p6--tide-on-the-stacked-wheelhouse-host) for the separate host and transport experiment.

* `surface-map` enables one shared filterable 2D texture per renderer. Create it with `Renderer::with_display` and author triangles using `Mesh::display_vertex`. UVs start at the top left. Use an sRGB view for sRGB pixels. The host owns authorisation, texture contents and revocation. Write or clear the texture, call `display_changed()` once, then render all observers. Stationary observers can otherwise reuse an outdated image. When an image changes without a geometry change, keep the prepared vertices and shadow depths.
* `compute-vertices` enables storage writes to the prepared dynamic vertex buffer. Prepare the mesh, then encode deformation before any lens draws for that tick. Keep topology, material classes and shadow bounds valid. A new preparation can replace the buffer and requires checking any retained bind group. This path is for direct geometry. It rejects studies, assemblies and posed parts.

The display binding participates in direct, reflected and reconstructed shading. The default shaders still omit it. Regenerate from Slang with `SLANGC=/path/to/slangc bash prism/crates/world/compile.sh`. Use the ordinary engine checks, then exercise the GPU cases on a Metal host.

```sh
bash wheelhouse/ci/check-prism.sh
cargo test --locked -p prism-world --lib --features surface-map -- stationary_observers --ignored
cargo test --locked -p prism-world --lib --features performance,surface-map,compute-vertices -- stationary_observers five_lenses_match --ignored
```

The stationary test samples a slanted quad in two targets of different sizes. Both views must change on replacement and clearing, and reuse cached images on quiet frames. It also constructs the reconstruction pipeline to check the binding layout. It does not test mapping a video onto a reconstructed point cloud.
