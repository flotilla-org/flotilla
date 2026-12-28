# Shared film viewer

[Small Hours](../small-hours/src/main.rs) supplies the scene, camera and
restart behaviour. The viewer owns transport
and the window. The scene draws into a borrowed Desk, also used by offline
capture. The window feature is optional.

From the repository root on macOS, try

```sh
cargo run --locked --release --manifest-path prism/tools/small-hours/Cargo.toml -- 12.8 unattended fps pen=hull
cargo test --locked --release --manifest-path prism/tools/small-hours/Cargo.toml -p prism-shot-viewer
cargo build --locked --release --manifest-path prism/tools/small-hours/Cargo.toml --no-default-features --example hours-film
```

Unattended playback still opens a window. It avoids requesting focus on macOS,
ignores transport keys, and runs to the end. Escape or close aborts the run.
Frame counts measure submissions. Use presentation timestamps for pacing.
Use preview for interactive checks. Use the film examples for headless frames.

A playable scene needs its own input and simulation clock. Keep film transport
separate from player actions. Replay timestamped actions to capture the ride.

The examples enable the independent `offline` feature through their dev
dependencies. Both `export` and the window host use the same `Draw` callback.
The scene chooses its renderer options and consumes its own flags once.
The exporter owns camera overrides, stills, benchmarks and movie timing.

```sh
cargo run --locked --release --no-default-features --manifest-path prism/tools/vesper/Cargo.toml --example vesper-film -- /tmp/vesper at=16.5,17,18 depth=grains
```
