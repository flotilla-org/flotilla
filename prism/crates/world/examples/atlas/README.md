# Atlas · synthetic workspace replay

From the repository root on macOS with Metal and the supplemental Arial fonts installed, allow 1.5 GB for intermediate frames.

```sh
world=orbit/tools/prism/world
out=.local-evidence/atlas/cluster
cargo test --release --locked --manifest-path "$world/Cargo.toml" --example atlas
cargo run --release --locked --manifest-path "$world/Cargo.toml" --example atlas -- "$out"
uv run --with pillow==13.0.0 --with imageio-ffmpeg==0.8.2 python "$world/examples/atlas/labels.py" "$out"
```

Review `atlas.mp4` (12 seconds at 24 fps), `workspace.png`, `engine.png` and `scheduler.png`. Append `quick` to the Cargo run command for stills only. The raw 1600 × 900 sRGB RGBA8 captures are numbered by frame.

Each island represents a project, each smaller disc a workstream, each tower a terminal. Packets move along six directed relationships. The gold terminal stays selected on the trip into Engine, Scheduler and back. Pulsing windows represent simulated traffic. Tower heights are illustrative. The Rust fixture builds one layout, then updates prebound vertex ranges and a scripted camera. Prism renders all geometry. Pillow adds screen-space captions from projected anchors during export. Only the selected branch has detailed labels.

This is an offline design study. It uses a fixed fixture, synchronous readback and scripted semantic zoom. Mesh updates send a packed suffix after the first frame. Set ATLAS_FULL_UPLOADS=1 to compare full uploads. It has no live source, picking, adaptive demand, terminal text or packaged client integration. For mouse navigation and regrouping, see [the standalone viewer](../../../viewer/atlas/README.md). The separate workspace example exercises regrouping and duplicated terminal rasters.

### Dry scene pass comparison

On macOS, run from `orbit/tools/prism/world` with the GPU idle.

```sh
cargo test --locked --offline --release --no-default-features --example atlas dry_view_cost -- --ignored --nocapture
```

The [benchmark](passes.rs) uses two renderers on the same device. An unindexed vertex requests water passes in one renderer and leaves the other dry. Both see the same dynamic uploads, geometry, lighting and cameras. Each pair alternates submission order. Timing covers the CPU update of vertex buffers through command submission and a synchronous wait for the GPU. It excludes the city animation, pixel comparison and presentation. There are 36 warmup pairs, 120 measured pairs and 12 byte comparisons per run.

A change to material classification or pass selection can invalidate the forcing technique. Run the pass trace alongside it.

```sh
cargo test --locked --offline --release --no-default-features --features pass-timing --lib dry_wet_dry -- --ignored --nocapture
```
