# Overview boundaries and next experiments

This is a local design note for the native trial. Keep the operating backends and the flat overview available while measuring alternatives.

## Who decides where something belongs?

| Owner | Input and output | Test case |
| --- | --- | --- |
| Wheelhouse source | Stable workspace identities, facts, relations and activation. A project and a host can both be facts about the same terminal. | A terminal attached to a host can still appear under its project. |
| Binnacle Structure | Filter, group, aggregate, sort and page. Follow each group's members query. Use membership for focus across closed groups. | A multi-tag item appears in both groups. Their parent counts it once. |
| Wheelhouse presentation | Choose the Structure separately from the Profile. Resolve layout, preview detail and appearance per level. Store navigation against the path and selection against the item. | Change Wall to Globe during a selection. Compare ordered member IDs and counts. |
| Renderer | Project bounded regions, draw content and map a hit to the same placement. | Return the picked ID and the path that was visible, even after camera motion. |

The current logical layout reads two levels and assumes most group keys represent items. This is a Wheelhouse limitation. Binnacle already supports arbitrary levels, categorical fields, missing values and copies. Adding levels to the default Structure alone would leave the current consumer asking for leaf members too soon. A recursive consumer should switch on the returned Groups or Members, page only visible branches and keep the full path for mixed, overflow and repeated keys. A key alone can recur under different parents. Build that consumer with the overview team before changing the geometry.

For one active workspace, query membership at layout rebuild and check each returned path. A copy in another location can be highlighted without moving the camera. The user's chosen occurrence can stay focused independently. For many simultaneous lookups, profile indexing inside Binnacle before adding any host cache. The one-item call can build an ID index for relation walks.

## A reversible rendering trial

The native draw layer already emits UI, effect, blur and Geo3D passes for Metal, D3D11 and OpenGL. The optional Prism worker independently requests a wgpu device and queue, waits for its own GPU submission, then lends a completed Metal texture to the host. That works for occasional updates. It has yet to prove the cost of continuous interaction. The wgpu dependency of this trial enables Metal only.

1. Keep Slang source and preserve the current vertex layouts, texture origin, premultiplied coverage, transfer function and sampler choices. Validate generated WGSL before comparing pixels. Record targets, binding numbers, uniform strides and feature requirements.
2. Try one existing Geo3D pass through Rust and wgpu with the same atlas, transforms and camera. The host keeps final presentation. Compare against the native path at the same scale. Measure import, queue wait, GPU work, input to displayed frame, missing presentations and peak memory. Include resize, device loss and a cold restart.
3. Try the UI rectangle and glyph pass only after that works. Run shared UI diagnostics for clipping, fractional scaling, linear blending and sharp text. Compare two queues with a shared-device submission where practical.
4. Keep platform presentation, native texture leases, synchronization and optional capabilities behind small explicit adapters. Each lease needs an owner, format, ready signal and release point. The portable path must work without native handles. On Windows compare D3D11 with D3D12 separately. In browsers verify limits and target formats in the browser.
5. Consider retiring a backend only once use cases, measured performance and supported devices are covered. Keep a specialized implementation when an important feature cannot be exposed efficiently. Avoid mirroring an entire GPU API in an abstraction of our own.

References include [wgpu platforms](https://github.com/gfx-rs/wgpu), [unsafe native device access](https://docs.rs/wgpu/latest/wgpu/struct.Device.html#method.as_hal) and [Slang targets](https://shader-slang.org/slang/user-guide/a2-target-specific-features.html).

## Touch input is independent of rendering

On the development Mac the Touch Up NativeTouch notes report direct AppKit contacts with zero mouse downs. The current Wheelhouse macOS event pump handles mouse, wheel and magnify. Synthetic WM input bypasses the physical entry point. Capture one real tap, a drag, two contacts and interruption in the content view, WM translation and UI routing before diagnosing the missing stage.

Keep AppKit and UIKit responsible for device delivery and coordinate conversion. Feed contact ID, source, window, timestamp, position and begin, move, end or cancel into a portable Rust input layer. Bind capture per contact. A second finger must cancel pending activation when navigation takes over. Releasing one finger must not click a workspace. Window loss must release all captures. Test trackpad and mouse translation alongside direct input to avoid duplicates.

See [AppKit touch types](https://developer.apple.com/documentation/appkit/nsview/allowedtouchtypes) and [UIKit cancellation](https://developer.apple.com/documentation/uikit/uiresponder/touchescancelled%28_%3Awith%3A%29).

## Repeat the offline shader check

From wheelhouse with Slang on PATH or SLANGC set to its executable, run

```sh
cargo run --locked --release -p prism-overview --example check_shaders
```

With Slang 2026.24, the original rect, mesh, blur, composite, finalize and finalize_alpha shaders emitted WGSL and passed Naga 30.0.2 validation with no optional capabilities enabled. The generated mesh vertex locations for position, normal, texcoord and colour were 0, 4, 5, 6. The four transform columns were 7, 1, 2, 3 and the UV remap was 8. Generate or verify the vertex layout against compiler output. Declaration order alone would feed the wrong data. This check covers source translation and module validation only. No driver pipeline, dynamic effects, pixel comparison or performance result follows from it.

The [spatial composition plan](SPATIAL-COMPOSITION.md) describes the next native trial and its acceptance checks.
