# Prism

Prism provides reusable scene data and a Metal-backed renderer. This intake
has no dependency on Wheelhouse or Orbit. The caller owns its data, camera,
input and presentation targets.

* `prism-core` owns handles, transforms and signals. It builds for wasm
  without wgpu. Enable `resident` for GPU buffers.
* `prism-world` enables residency. It provides meshes, lights and rendering.
  The default feature set is empty. Orbit enables `performance` to add
  equipment, racing, boats, bells, soundstage and clay. Keep feature checks
  in separate Cargo invocations so one client's requirements cannot silently
  supply another's.

## Verify from the repository root

```sh
cargo check --locked -p prism-core --target wasm32-unknown-unknown
cargo test --locked -p prism-core -p prism-world
cargo check --locked -p prism-world --all-targets --features performance
cargo test --locked -p prism-world --features performance
SLANGC=/path/to/slangc bash prism/crates/world/compile.sh
git diff --exit-code -- prism/crates/world/src
```

The initial source matches the Prism crates used for Orbit’s signed
Lakeside replay, including the optional terrain and water specializations.
The renderer accepts indexed meshes and retained assemblies. Callers own
their lifetime and the input clock. Build the optional scene families
explicitly. The default feature set excludes them.

The generated WGSL travels with the Slang sources. Run hardware-dependent
checks separately on Metal, including the optional display and equipment
bindings together.

```sh
cargo test --locked -p prism-world --features performance,surface-map,lakeside-shaders --lib -- render:: meter::gpu_meter --ignored --test-threads=1
```

## Host ownership

Use `Renderer::new` for stock rendering. Use `Renderer::with_options`
for explicit depth, geometry selection, diagnostic scope, optics and
index retention. A display producer can pass the same options to
`Renderer::with_display_options`. Set a validated refresh target with
`set_budget` when the host has a queue. Neither crate reads application
environment switches. Renderers on one device can use distinct policies.
The optional optics comparison reads external clay.rgba and lattice.rgba
from PRISM_REFERENCE_DIR. Each file contains nine frames of 576 × 1024
RGBA8 in order, sampled at beats 7.5 through 9.5 in quarter-beat steps.

The out-of-tree Orbit application consumes the core camera, detail,
signal, spatial, scheduling and object APIs. Keep the CPU-only parts
available to consumers without a rendering device.

Equipment geometry may be consumed by renderers on different devices.
The default retains an upload per resident model in each renderer.
Set RendererOptions.single_device_models only when every clone of a
model stays on one device. This lets multiple passes reuse the same
model buffer, including a separate Studio pass using Geometry::buffer.
A second device must leave the option off or use fresh model data.
Device IDs can repeat across independent wgpu instances.

### First-use compilation

`Renderer::new` and `Renderer::with_options` build their standard passes
up front. Keep this policy for a live performance that can switch scenes
abruptly. A host with predominantly dry scenes can choose
`Renderer::with_deferred_effects(device, format, options)`. It creates
lighting layouts and groups immediately, including for passes whose
pipeline hasn't been used. Replacing a surface or updating a light before
first use therefore takes the normal binding path.

The same pass recipe builds both variants. Only selected single-group
passes defer compilation, and paired depth variants remain eager.
A deferred pass keeps its device, shader handles, layout and recipe
for the renderer's lifetime. The first pipeline access compiles it
synchronously and subsequent accesses reuse it. Plan for this cost when
choosing the policy. This doesn't change shader fidelity, resolution,
or the passes a scene may use.

On Metal, run the first-use and race image comparisons with

```sh
cargo test --locked -p prism-world --features performance,surface-map --lib -- render::pipeline:: render::race_test:: --ignored --test-threads=1
```
