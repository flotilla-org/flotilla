# Orbit timing adapter

Temporary Mac development host. Tested against Orbit a95ad71f with a
sibling checkout called orbit-integrate-player. Override ORBIT_ROOT
with the absolute path to the repository containing orbit/. Run from
prism/tools/moth. Requires the local Rust dependency cache.

Choose Orbit's active journal-v1 recording, set TAKE to its full path,
and select a or b. The observer starts at EOF. Relaunch on file rotation.
A completed recording will stay idle in follow mode.

```sh
orbit-host/run.sh "$TAKE" a
orbit-host/run.sh "$TAKE" b probe
orbit-host/run.sh "$TAKE" a film "$PWD/../../../target/orbit-live-a.mp4"
```

Probe samples five seconds and prints peaks. Film samples the next eight
seconds into memory at 60 Hz and renders 240 silent frames at 960 × 600
with FFmpeg. For an earlier interval use `replay BYTE_OFFSET OUTPUT.mp4`
instead of `film OUTPUT.mp4`, starting on a complete row boundary. The
replay limit is 4 MiB. Both exports refuse to substitute synthetic
timing for a completely inactive interval.

## Boundaries

* The wrapper assembles a local Cargo host under the Flotilla target
  directory. It compiles Orbit's tools/prism/games/nightbloom/src/motion.rs
  and journal.rs directly, with the matching orbit-events selector.
  This avoids linking both projects' copies of prism-world. The source
  paths and API are provisional. Changes to Orbit can require rebuilding
  or updating this adapter. Prefer a shared source crate once extracted.
* Nightbloom's Feed observes the selected deck on a worker. Transport
  derives Music and invalidates tempo across pauses, seeks, gaps and
  track changes. It extrapolates for at most 250 ms after receipt. NO
  GRID covers missing, stale, stopped and ungridded sources. It makes no
  claim about mixer audibility. The journal carries no measured audio
  bands here. No control commands flow back.
* Moth's score.rs maps tempo to approximately eight beats per shape,
  pulse to growth and glints, phrase to tilt and proposed entry to a
  stronger swell. Missing signals release into slow autonomous motion.
  Integrated velocity preserves continuity. This does not lock the
  morph boundary to a particular bar or compensate for output latency.
* In a host that already has a device, create moth::PlayerView with the
  output format. Call advance with a frame duration and moth::Music,
  then draw with the device, queue, texture view and size. The viewer
  submits its own commands. Hosts can disable Moth's default features
  to omit winit. The capture path exercises this API. Packaged Orbit
  embedding and shared command encoding are untested.
* The existing linked Nightbloom path uses Jackstay for GPU texture
  return inside the player. This adapter uses no new transport protocol.
  A future Jackstay observation source should carry producer time,
  generation, seek epoch and cue provenance upstream of the same scene
  response. Keep audibility, beat timing and discrete strikes distinct.

After the first build, run the original transport tests from the
Flotilla root with the following command.

```sh
TMPDIR="$PWD/target" CARGO_TARGET_DIR="$PWD/target" CARGO_INCREMENTAL=0 \
  cargo test --release --offline --locked --manifest-path target/moth-orbit-host/Cargo.toml
```
