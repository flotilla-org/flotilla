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
