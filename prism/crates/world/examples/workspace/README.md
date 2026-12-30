# Workspace replay

Run from prism/crates/world on a machine with a Metal or Vulkan adapter.

```sh
buck2 run -c flotilla.release=true //prism:prism-world-example-workspace -- /tmp/prism-workspace
```

Each 1600 × 900 RGBA8 capture ends in 0 for the wide camera or 1 for the pinned terminal. Compare initial, live, regroup and final in order. Both views read the same snapshot. Terminal 5 appears in its group and in a separate detailed instance. Changing its group preserves the detail image. A subsequent traffic event still updates both instances.

The source is a fixed synthetic hierarchy with three groups of three terminals. The adapter accepts permutations of those nine identities. Each incoming 72 × 30 indexed CPU raster drives the selected terminal's emissive geometry and a 24 × 10 summary. The geometry receives normal world projection and occlusion. The demo verifies retained topology and unchanged vertex storage through 120 events. The default renderer prepares the full mesh on initial load and regroup. Traffic changes update the selected terminal's two vertex ranges.

To compare separate renderer lifetimes on one device, run both modes and compare all eight images.

```sh
PRISM_TRACE=1 buck2 run -c flotilla.release=true //prism:prism-world-example-workspace -- /tmp/prism-independent --independent
diff -qr /tmp/prism-workspace /tmp/prism-independent
```

Independent renderers request parallel startup and share the immutable backdrop through one assembly pool. The second renderer must upload zero backdrop bytes. Mounted children conservatively trigger full preparation for each snapshot, so this mode spends more dynamic bytes. Captures submit sequentially to one readback target. The upload counters measure reuse and do not predict window presentation latency.

Direct GPU texture import, Binnacle paging, per-camera detail selection and live terminal capture remain open.
