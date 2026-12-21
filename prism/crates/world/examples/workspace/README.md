# Workspace replay

Run from orbit/tools/prism/world on a Metal host.

```sh
cargo run --release --locked --example workspace -- /tmp/prism-workspace
```

Each 1600 × 900 RGBA8 capture ends in 0 for the wide camera or 1 for the pinned terminal. Compare initial, live, regroup and final in order. The example prepares one mesh per snapshot and renders both views. Terminal 5 appears in its group and in a separate detailed instance. Changing its group preserves the detail image. A subsequent traffic event still updates both instances.

The source is a fixed synthetic hierarchy with three groups of three terminals. The adapter accepts permutations of those nine identities. Each incoming 72 × 30 indexed CPU raster drives the selected terminal's emissive geometry and a 24 × 10 summary. The geometry receives normal world projection and occlusion. The demo verifies retained topology and unchanged vertex storage through 120 events. It uses the renderer's regular mesh upload at capture time. Direct GPU texture import, Binnacle paging, per-camera detail selection and live terminal capture remain open.
