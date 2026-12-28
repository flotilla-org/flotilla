# A paper wing on the Pool controls

One observation drives two occurrences of the same instrument. A recipe
can reinterpret controls on one of them and let a folded paper glider ride
a moving cap. In [A](recipes/a.json) strip 4 follows the reading of strip 2
and carries the copper wing. In [B](recipes/b.json) strip 4 travels the
other way, and the blue wing follows key 9. [Crosswind](recipes/crosswind)
is a second author's pair for the same binary.

## Write a relationship

Copy a.json and b.json to a private directory. Set HELM_RECIPES to its
absolute path before launching. The launcher reads each document once.
Use a regular UTF-8 file of at most 64 KiB. Changing the JSON needs no
build. Leaving the variable unset selects the embedded pair.

```json
{
  "occurrence": "orbiting",
  "follow": "strip-4",
  "signals": {
    "bindings": {
      "strip-4": {"source":"strip-2"},
      "wing.fold": {"source":"strip-2","range":[1,0]},
      "wing.lift": {"source":"key-1","curve":"smooth"}
    }
  }
}
```

| Name | Offered role |
| --- | --- |
| published | Pool's stationary left console |
| orbiting | Pool's moving right console and the single placement in the live and film hosts |
| strip-1 through strip-6, key-1 through key-15 | Observed scalar inputs, local displayed positions with linked lamps, and named cap anchors |
| wing.lift | Offset of 26–52 panel millimetres above the displayed cap along local +Y |
| wing.fold | Rotation of the tips from 0.08 to 1.12 radians above the local plane |
| wing.turn | Local yaw from −1.2 to +1.2 radians |
| wing.ink | Copper to blue pigment |

All drives are normalized to 0–1. The names on the right of a binding
read the original sample. Mapping strip 4 does not alter a second binding
that reads strip 4. The anchor uses the displayed position *after* mapping.
Each panel millimetre spans 0.0016 world metres in this study. Missing wing
drives default to the midpoint. With none connected the wing disappears.
Unbound controls keep the host's observation. The recipe owns no input,
device, camera, shader or global appearance.

Signals accept Prism Core's [nodes, ranges and curves](../../crates/core/src/signal.rs)
and [weighted pages](../../crates/core/src/mapping.rs). Unknown targets,
cycles, repeated bindings and unavailable anchors fail compilation.
The wing is host-supplied geometry. Its shape and anchors are a small
Helm vocabulary, with no change to Prism Core or World.

## Replay and compare

Run from prism/tools/helm on a Mac with Metal. The script needs a new
output directory. It renders both pairs, with local and child-process poses.

```sh
export CARGO_TARGET_DIR="$PWD/../../../target"
cargo test --locked --release --features display
cargo build --locked --release --features display
bin="$CARGO_TARGET_DIR/release/prism-helm"
python3 -B verify-relationships.py "$bin" "$CARGO_TARGET_DIR/relationship-check"
```

For your own pair, run the same Pool host with the paths below. Lens 0
shows both consoles. Lens 1 inspects the selected occurrence.

```sh
HELM_RECIPES="$PWD/recipes/crosswind" HELM_POSE=process \
  HELM_POOL=1 HELM_TAKE=take.txt HELM_RELATIONSHIPS=1 "$bin" "$CARGO_TARGET_DIR/my-pair"
ffmpeg -v error -f rawvideo -pixel_format rgba -video_size 1280x720 \
  -i "$CARGO_TARGET_DIR/my-pair/first-0.rgba" -frames:v 1 "$CARGO_TARGET_DIR/pair.png"
```

The fixture samples generated tick 114 with A and B. At that same tick
only the target changes to [a recorded pose](take.txt). The other console
continues to follow the generator. Motion at 122 retains selection. The
target returns to the generator at 138, then a global seek returns both
to tick 114 with A. Both cameras must reproduce the opening shot.

After each capture the host retains a synthetic ray hit per occurrence.
At each subsequent step every prior hit must resolve precisely while its
mount is still valid. A source or recipe switch replaces only the affected
mount. A rewind retires both. The handles stay local. Hits here are
geometric cap tests, without an operating system event or a depth test
against the paper wing.

In the Metal release run, all 24 images and both decision traces matched
between local and child poses. For both pairs the two same-tick changes
affected only the right half of lens 0. The observer framing test checks
both bundled folds at each generated tick from 114 through 473 on a level
mount. The original 25-image Pool check also passed. This proof waits for
poses and readback, so use the window trial to measure presentation.
