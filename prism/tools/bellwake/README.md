# Bellwake

Your boat is a folded scrap of paper. Take the long way around the bay,
ring for the three friends at their lanterns and bring their voices home.
The bell works out on open water, too.

## Play

From the Flotilla root, on a Metal Mac with Rust and SDL2 installed, run

```sh
export CARGO_TARGET_DIR="$PWD/target-prism-ride"
cd prism/tools/bellwake
cargo run --locked --release
```

The standalone Cargo workspace keeps SDL and winit out of the engine lock.
On the test Mac, Homebrew's `sdl2-compat` supplies `libSDL2` and
`sdl2-config --version` reports 2.32.76. The compiled shaders ship with the
game. There are no external art assets or audio files. For a local Finder
build run `./bundle.sh` and open `$CARGO_TARGET_DIR/Bellwake.app`. It links
to the local SDL installation and is intended for this machine.

| Action | Keyboard | SDL game controller |
| --- | --- | --- |
| Row, coast, brake and back up | W / S or up / down | Left stick Y, d-pad or right / left triggers |
| Turn, even at rest | A / D or left / right | Left stick X or d-pad |
| Skip a wave, hold for a high jump | Space or J | Right shoulder or SDL A |
| Ring | E or Return | Left shoulder or SDL B |
| Pause and see controls | P | Start |
| Restart, toggle chart, mute, quit | R, H, M, Escape | Use keyboard |

Steering is relative to the bow. Start by holding W. Gold stars give a
burst of speed. Jump a little before the high ones and hold through the
crest. The chart turns with you. Pulsing circles mark the islands and
the short white marks point to their inner docks. The house is home.
Stop anywhere by letting go or press the opposite direction to brake.
The red buoys are the edge of the bay. A missed stop costs nothing.

Connect a GameSir in Pro Controller mode before starting. SDL prints
the first mapped controller it opens. The shoulder controls avoid
variations in face button lettering. Keyboard input remains available.
The physical GameSir was absent during testing. The SDL virtual pad
test covers the stick, dead zone, jump and bell.

## Record, replay and film

Use these commands from this directory with the target above. The
recording covers the period since the last restart. Quit normally to
write the tape. Choose a new filename for each recording.

```sh
game="$CARGO_TARGET_DIR/release/bellwake"
"$game" record "$CARGO_TARGET_DIR/mine.txt"
"$game" replay "$CARGO_TARGET_DIR/mine.txt"
"$game" preview voyage.txt
"$game" trace detour.txt
"$game" still voyage.txt 3750 "$CARGO_TARGET_DIR/flight.png"
"$game" film voyage.txt 60 "$CARGO_TARGET_DIR/Bellwake.mp4"
"$game" film voyage.txt 24 "$CARGO_TARGET_DIR/Bellwake24.mp4"
"$game" film detour.txt 30 "$CARGO_TARGET_DIR/Detour.mp4"
```

Preview plays once in a muted native window and exits. Replay adds
sound. Film needs FFmpeg with libx264 and AAC. For an offscreen build
without SDL, use `cargo run --release --locked --no-default-features --`
followed by the same trace, still, film or bench arguments.

* [voyage.txt](voyage.txt) is an authored 40-second route. It uses
  only the four player controls. The [contact sheet](../../footage/bellwake.jpg)
  contains spoilers.
* [detour.txt](detour.txt) is a native keyboard recording with its pauses
  between moves intact. The player misses the high stars, rings twice
  at Pip's dock, jumps late into a sixth star, bumps into the far side
  of the mill island, reaches the red buoys and turns back. At tick 2300
  look for the shoreline hint. At 4100 the skiff is at the boundary.
  By 5200 it's heading back with one friend, still free to choose the next.
* Each line gives ticks, power and rudder in hundredths of full input,
  then `-`, `j`, `b` or `jb` for jump and bell. A tick is 1/120 s.
  Edits to this text can change the journey. No pose, camera or
  scripted meeting is stored. See [the development notes](notes.md)
  for controls to try, camera transforms, timings and limitations.
