# Vesper

A night flower opens. Follow its pollen until you see where it is going.

![Vesper, in time order](../../footage/vesper.jpg)

## Play

Run on macOS with Metal or Linux with Vulkan from the repository root. This tool has an independent lockfile
so winit stays out of the main workspace.

```sh
unset CLEAT_SESSION CLEAT_DAEMON CLEAT_OUTPUT_DAEMON CLEAT_RUNTIME_DIR
export CARGO_TARGET_DIR="$PWD/target"
manifest=prism/tools/vesper/Cargo.toml
cargo run --locked --release --manifest-path "$manifest"
```

The shot lasts 24 seconds, then cuts to the bud. Append `-- 16.5 paused`
to open on the transformation. Append `-- 0 preview fps` for one pass with
half-second frame counts. The first argument is the start time in seconds.
Append `depth=world` to the viewer or film command to try [shared depth](../../docs/vesper.md#shared-depth-trial). The original focus remains the default.
Append `depth=grains` to try [per-grain focus](../../docs/vesper.md#per-grain-focus-experiment) during pollen release and flight.

| Keys | Action |
| --- | --- |
| Space | Pause or resume |
| Left / Right | Scrub at 8× in either direction, even when paused |
| Comma / Period | Pause and step backward or forward by 1/60 s |
| R | Return to zero |
| Drag, WASD, Q / E | Leave the path, look, travel, descend or rise |
| F | Rejoin the path at the current time |
| Esc | Close |

## Capture and check

```sh
cargo build --locked --release --manifest-path "$manifest" --no-default-features --example vesper-film
film=target/release/examples/vesper-film
"$film" target/vesper.mp4 size=1920x1080 fps=60 crf=16
"$film" target/stills at=0,3,6,9,12,14,15,16,17,19,21,23 size=1920x1080
"$film" target/side at=18,19,20 view=7,6,6,-1,3,0,45
cargo test --locked --release --manifest-path "$manifest" -- --include-ignored --nocapture
```

Only MP4 needs ffmpeg with libx264. Set FFMPEG to its executable path if
needed. Use `from=12 to=18` for a shorter film. Rebuild the example if another
Prism package last wrote the same target name. Both paths call
`Vesper::render` once per instant. The film has no extra temporal sampling.

**Moth** is the camera in [src/lib.rs](src/lib.rs). The path is Y-up, 0.72
radians vertical field of view. The still command prints exact reusable
`view=eyeX,eyeY,eyeZ,targetX,targetY,targetZ,degrees` values. All variation
comes from fixed instance numbers. Seeds in [flower.slang](src/flower.slang)
are petal ID + 19, filament ID + 5, grain ID + 82 and + 4371. No external
assets, clock history or input devices drive the animation.

Each anther has a recessed seam that opens on its own clock. The same
seed schedules its grains across the next 0.70 s. Their launch positions
come from the filament pose at release, so subsequent sway leaves the
airborne grains behind. Inspect the crown at 12, 13 and 14 seconds.

For shader edits run
`SLANGC="$HOME/.local/bin/slangc" bash prism/tools/vesper/compile.sh`
with Slang 2026.24 and commit both source and generated WGSL. The repository
shader check regenerates Vesper and its shared dependencies in a scratch tree.

[Measurements, limitations and engine notes](../../docs/vesper.md)
