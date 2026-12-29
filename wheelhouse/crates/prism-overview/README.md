# Prism overview adapter

This crate joins the portable Wheelhouse overview to the shared Prism
crates. It does not switch the ordinary Wheelhouse build to Prism. It lives
in Wheelhouse because it reads Wheelhouse's overview, which Prism must not
depend on, and in `crates/` because the C bridge (`wheelhouse-ffi`, feature
`prism`) links it into the native client. The scripts that drive that client are in
[tools/prism-overview](../../tools/prism-overview/README.md).

* Wheelhouse owns the profile book, Binnacle membership and the
  identities of occurrences. SpatialInputs projects those identities,
  summary counts, child layout, activity and scatter axes once per
  content revision and depth selection.
* src/world.rs turns that projection and a per-window camera into geometry
  and a hit map. src/cast.rs positions the children. A displayed generation
  ties picking to the frame that reached the host.
* src/tiles.rs keeps flat atlas rectangles and label extents out of
  the spatial records. The two inputs share a worker and bounded
  storage. src/targets.rs handles target reuse.
* src/layer.rs is one window's worker and the image on screen. src/picks.rs
  answers what is under a point of that image.

## The seam

Everything here builds and is tested on Linux, macOS and Windows, except
src/metal.rs. A platform supplies a [`Host`](src/host.rs):

| It supplies | Through | On the Mac |
|---|---|---|
| A device and queue | `open` | wgpu's Metal device |
| A target to draw into | `target`, `view` | a wgpu texture |
| When a target may be sampled | `finish` | after waiting for the GPU |
| When a frame was shown | `show`, on the window's thread | the client is handed the `id<MTLTexture>` |
| When the GPU has finished reading | dropping a `Lease` | the command buffer's completion handler |
| A way to wake the window | the callback given to `Layer::open` | an application event |

A Vulkan or DX12 host can allocate an image its own API can import, wrap it
as a wgpu texture in `target`, and return from `finish` as soon as it has a
fence or semaphore for the window to wait on. Picks and labels follow the
image on screen. They move to a new image only when `show` says it was
shown. A refused image is drawn again at the next submission.

src/metal.rs also holds the C ABI of the native client (`wh_prism_*`,
`wh_world_*`). Another client's bindings would call the same `Layer` methods.

## Checks

From the tree's root run

```sh
buck2 test //wheelhouse:prism-overview //wheelhouse:prism-overview-unittest
buck2 test //wheelhouse:wheelhouse-core-unittest //wheelhouse:wheelhouse-core-test-allocations
buck2 test //wheelhouse:wheelhouse-ffi--prism-unittest //wheelhouse:wheelhouse-ffi--prism-test-overview_allocations
# On a Mac with Metal
buck2 run //wheelhouse:prism-overview-unittest -- --ignored --test-threads=1
```

The tests of the worker, its pool and its leases run on wgpu's noop device,
which needs no graphics card. On a Mac the ignored tests repeat them on
Metal. Only the comparison of rendered pixels has no such version. It needs a card,
and today a Mac, because Metal is the one GPU backend wgpu is built with here.
CI's macOS job also builds the client with Prism (`//wheelhouse:wheelhouse-prism`), and
[check_prism.py](../../ci/check_prism.py) checks that the ordinary one stays free of it.

The native window wiring, ordinary-host fallback, curved pages and
interrupted camera transitions have separate acceptance checks in the
[overview plan](../../docs/design/overview-rust.md).

## Sleeping windows and renderer loss

The layer calls the process-wide window wakeup after publishing a
reply and after closing the reply channels. It never retains a pointer to
a native window. Under pool pressure the last reader drops its texture
reference before signalling the waiting observer. A disconnected worker
leaves the native overview usable for the rest of that window's lifetime.
A worker that stays alive without delivering anything cannot signal loss.

The sleeping-host test waits for each notification, including pool
exhaustion, final read completion and idle disconnect. The previous signed worker-loss replay used an intentionally
terminating worker. Its driver and matching renderer are preserved at
`58fd4fa` for comparison. The current adapter has no worker-exit switch.
The automated disconnect check stops at the layer. It does not start the client.

## Observing one performance from two windows

Use `Layer::observe` with the same `Arc<ObserverGroup>` when both windows
follow the same presentation. In a Prism build on macOS, set
`WH_WORLD_SCENE=1` before opening the windows to try it. The native opt-in
shares one slot in the process. The last worker to leave releases the slot.
Ordinary `Layer::open` keeps its own slot.

The slot remembers one spatial pose. The provider, model choice, projection,
branch motion, departure, hierarchy and tiles must agree. A change of camera,
viewport or window-local revision can reuse that pose. Each observer derives
its own snapshot and hit map from the posed boxes. A late observer can apply
a vertex patch only to its exact predecessor. Otherwise it uploads the full
mesh. The worker releases the CPU lock before drawing and waiting on Metal.
The flat atlas, devices, renderers, GPU buffers, targets and leases remain
private. Two unrelated scenes can evict each other and cost more than two
private slots. Use separate groups in that case.

From wheelhouse, run `python3 -B tools/prism-overview/verify-observers.py OUT`
against a signed Prism build. It moves two cameras in opposite directions,
counts distinct poses consumed and uploads, and compares the primary
window's captures against independent preparation. The layer tests also
hold a displayed image across skipped versions and close a peer.

## Optional scenery and passive activity instrument

`WH_WORLD_BACKDROP=1` keeps the chart or island coast in a named assembly and
enables platform models. One observer group shares the source. Each worker
still owns its target, GPU cache and last uploaded revision. A worker that
missed an edit rebuilds from the latest full mesh. With the switch unset
the scenery remains inline.

On macOS build from wheelhouse with `WHEELHOUSE_PRISM_BUILD=1` and
`WHEELHOUSE_PRISM_CONTROLS=1` for the optional panel. This selects the
`wheelhouse-ffi/prism-controls` feature, which brings in
`prism-overview/control-study`. On that build `WH_CONTROL_STUDY=lights`
mounts a passive panel in 3D Scatter. Six strips show the fraction working
in the first six groups. Fifteen keys show current or failed, attention,
working and idle activity by cluster. `WH_CONTROL_STUDY=1` also moves the
keys. No option adds input bindings. Selecting Islands removes the panel.
Both runtime options are off by default.

From wheelhouse run the signed two-window replay with
`python3 tools/prism-overview/verify-observers.py /tmp/overview-scenery --scenery`.
It compares eight primary frames for each layout between inline independent
and retained shared scenes, checks camera movement and source reuse in both
windows and verifies the instrument visibly changes Scatter. Add `--audit` to
recheck existing captures. Run the lighting and geometry reference comparisons
with `WH_CONTROL_STUDY=lights buck2 run //wheelhouse:prism-overview--controls-unittest -- world::controls --ignored --test-threads 1 --nocapture`
and repeat with `WH_CONTROL_STUDY=1`.

For matched Metal images, run
`buck2 run //wheelhouse:prism-overview-unittest -- retained_scenery_across_cameras --ignored --nocapture`.
Repeat with `//wheelhouse:prism-overview--controls-unittest` and each panel setting.
The comparison covers both layouts, seven poses, five differently sized or oriented
views, a held image, and CPU and GPU motion. It compares the shared retained
scene against a full inline CPU preparation for each view. Those upload counts
measure both sharing and retention together.
