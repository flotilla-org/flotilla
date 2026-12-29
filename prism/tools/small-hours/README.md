# Small Hours

Somebody small is trying to stay awake. Yawns are catching.

![Small Hours, in time order](../../footage/small-hours.jpg)

## Play

Run on macOS with Metal from the repository root. This host has its own
lockfile, so winit stays out of the main workspace.

```sh
CARGO_TARGET_DIR="$PWD/target" cargo run --locked --release --manifest-path prism/tools/small-hours/Cargo.toml
```

Append `-- 15.67 paused pen=hull` to inspect the alternative ink around
the back teeth. Replay with `pen=normal` for the original. Both pens are
also available as `pen=...` on the film and benchmark commands below.
See the [comparison and limits](../../docs/small-hours.md#outline-study).

The miniature theatre moves the first yawn half a second earlier than
the original contact sheet. Look for the harbour at 17.05 seconds and
again at 20.7 seconds as the camera pulls through the nested worlds.

The film lasts 27.5 seconds and loops without a seam. Append `-- 9.9 paused`
to open on the first dawn, or `-- 0 preview fps` for one pass that prints
frame counts and closes. The first number is the start time in seconds.

| Keys | Action |
| --- | --- |
| Space | Pause or resume |
| Left / Right | Scrub at 8× in either direction, even when paused |
| Comma / Period | Pause and step backward or forward by 1/60 s |
| R | Replay from zero |
| Drag, WASD, Q / E | Leave the seat, look, travel, descend or rise |
| F | Return to the seat |
| Esc | Close |

The film is drawn for one seat. Leaving it shows how the worlds nest, along
with everything the seat was hiding.

## Capture and check

```sh
export CARGO_TARGET_DIR="$PWD/target"
manifest=prism/tools/small-hours/Cargo.toml
cargo build --locked --release --manifest-path "$manifest" --example hours-film
film=target/release/examples/hours-film
"$film" target/small-hours/small-hours.mp4 size=1920x1080 fps=60 crf=16
"$film" target/small-hours/stills at=0,2.75,4.7,9.1,9.9,12.4,15.67,17.05,20.7,21.1,24.4 size=1920x1080
"$film" target/small-hours/bench at=0,16.2,21.1,24 bench=300 size=1920x1080
cargo test --locked --release --manifest-path "$manifest" -- --include-ignored
cargo test --locked --release --manifest-path "$manifest" -p prism-shot-viewer
```

Only MP4 needs ffmpeg with libx264. The film and the viewer both call
`Hours::render` once per instant. There is no added motion blur.

Every frame depends only on the clock, so frames can be drawn in any order.
The Metal test draws nine moments, moves the camera away and back, seeks,
plays one loop later and starts again on a fresh device. Each must match to
the byte. The other tests check that the loop closes, that no closed mouth
is in the way when the picture passes through it, that the shader agrees with
Rust on the shared constants, and that the viewer's keys do what the table
says.

## Where things are

| File | Holds |
| --- | --- |
| [act.rs](src/act.rs) | Who yawns when, how a yawn is performed, and the scale of the picture |
| [hours.slang](src/hours.slang) | Every shape, the light from the next mouth, the pen and the press |
| [palette.slang](src/palette.slang) | Four performers, each with night and day inks |
| [lib.rs](src/lib.rs) | The Prism layer and the one camera |

After editing Slang, run
`SLANGC="$HOME/.local/bin/slangc" bash prism/tools/small-hours/compile.sh`
with Slang 2026.24, and commit the source and the WGSL together.
`prism/tools/check-shaders.sh` checks that they match.

[What changed between takes, measurements and engine notes](../../docs/small-hours.md)

### Optional sound for the exported film

Run these commands from this directory after rendering the full loop as
`hours.mp4`. The cue exporter samples the same acting script and camera
as the viewer. The Python example generates breath, vowels, cloth and
environmental effects in stereo at 48 kHz. It wraps room reflections across
the loop boundary. All input sounds are synthesised locally.

```sh
cargo run --locked --release --example hours-cues > hours.txt
uv run --with numpy --with scipy python examples/foley.py hours.txt hours.wav
ffmpeg -i hours.mp4 -i hours.wav -map 0:v -map 1:a -c:v copy -c:a aac -b:a 256k -movflags +faststart bedtime.mp4
```

The viewer remains silent. Use the uncompressed WAV for gapless looping.
The sound pass expects the eight-level cast. Several spot effects, including
the final hiccup, have authored timings that need checking after edits.
