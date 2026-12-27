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
