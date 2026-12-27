# Loom

One unbroken 29 second shot from inside a jacquard loom. The lens follows the
shuttle through the shed, between two sheets of silk, with the sun coming
through the upper one. It stops, rises between two threads eight millimetres
apart, and backs away as the loom winds up to 60 picks a second and finishes
the cloth.

The woven picture (a moth, red weft on ivory warp) decides which of the 1,600
ends are lifted. So it also decides where light enters the tunnel, long before
the lens can see it as a picture.

![Six moments of the shot](../../footage/loom.jpg)

## Run it

From the repository root on macOS with Metal or Linux with Vulkan:

```sh
buck2 run -c flotilla.release=true //prism:prism-loom-example-loom-film -- loom.mp4
buck2 run -c flotilla.release=true //prism:prism-loom-example-loom-film -- stills at=4.2,8,28 samples=32 size=2560x1440
buck2 run -c flotilla.release=true //prism:prism-loom-example-loom-film -- stills at=4.2,17.5 bench=90
buck2 run -c flotilla.release=true //prism:prism-loom-unittest -- --include-ignored --test-threads=1
SLANGC=/path/to/slangc prism/crates/loom/compile.sh
```

A film needs ffmpeg (`FFMPEG=/path`). Films in `prism/footage` stay out of Git.
`view=EYE_X,Y,Z,TARGET_X,Y,Z,DEGREES` holds a fixed camera for stills
or film. The mechanism keeps moving during a multi-sample exposure. The
shadow volume still follows the scripted shot.
There is no random seed: variation is hashed from thread numbers. The example runs offline.

| Film time | What happens | Eye (cm) |
| --- | --- | --- |
| 0 to 4.7 s | Pace with the shuttle | (-67, 0.7, 7.9) to (9, 0.7, 7.9) |
| 4.7 to 7 s | Brake at the gap, the shuttle runs on | X rests at 27.85 |
| 7.4 to 9 s | Rise through the upper sheet | up to (27.85, 11.5, 4.6) |
| 9 to 10.5 s | The first beat, seen from above | |
| 8.6 to 16.6 s | The loom winds up from 1/16 to 60 picks a second | |
| 22 to 23.6 s | It coasts to rest on a whole pick | |
| 26 to 29 s | Hold | (0, 106, -79), looking 73.5 degrees down |

For a still, copy the arguments after `scripted` or `fixed` to replay the
exposure. A scripted shot also prints a separate `view=` for freezing the
camera at the midpoint. Adding it changes the blur because the scripted
camera normally travels during the exposure. To match a movie frame, use
its actual sample count, including the doubling from 11 to 23.7 seconds.

`lens()` in `src/scene.rs` gives the scripted pose with Y up. Rounded
positions and vertical fields of view in degrees follow.

| Still | Eye | Target | View |
| --- | --- | --- | ---: |
| 4.2 s | 1.28, 0.64, 7.77 | 25.06, -2.54, 8.35 | 56 |
| 7.8 s | 27.85, 3.02, 7.50 | 51.28, -2.10, 8.54 | 56.8 |
| 12.5 s | 19.27, 27.39, -17.99 | 29.46, 12.54, -2.13 | 59.9 |
| 17.5 s | 4.33, 75.76, -60.56 | 5.03, 55.34, -47.97 | 57.3 |
| 28 s | 0, 106, -79 | 0, 82.99, -72.18 | 55 |

## How it is built

Units are centimetres. `Moment::at(seconds)` is the whole state, 48 bytes, and
`lens(seconds)` is the camera. Neither has history, so a seek replays nothing.

| Part | Work |
| --- | --- |
| `Works` | Warp, weft, reed, heddles, lint and dust, generated in the vertex shader. Shuttle, frame and floor from a small mesh. The cloth is shaded per crossing. |
| `Air` | Sunlit dust marched through Prism's sun map at half size, blended by depth |
| `Shutter` | Motion blur. Averages whole moments in linear HDR, each with its own geometry and sun map |
| `HdrOptics` | Prism's exposure, bloom and vignette, once per exposure |

Threads are ribbons turned to the lens and shaded as cylinders. They never get
thinner than about a pixel.

In the shed the sun map resolves single threads. From above it would need to
cover a hundred times the area, so between 9.6 and 12.6 seconds the threads
hand over to the fraction of open sheet that the picture leaves at each point.
The map then holds only solid parts and cloth.

At full speed a frame spans one whole pick, so every frame averages the same
motion. While the loom changes speed, exposures overlap to soften the beats.

## Measurements from the original Metal study

M4, one unblurred frame at a time, waiting for the GPU. Median and 95th
percentile of 60 frames after 30 to warm up, in milliseconds.

| Moment | 1920x1080 | 2560x1440 |
| --- | ---: | ---: |
| In the shed, 4.2 s | 12.9 / 14.6 | 19.5 / 21.6 |
| Winding up, 12.5 s | 11.7 / 13.7 | |
| Full speed, 17.5 s | 11.6 / 13.4 | 18.8 / 20.9 |
| Finished cloth, 28 s | 9.9 / 10.9 | |

These vary with what else uses the machine.Eight later runs at 4.2 seconds had
medians from 10.8 to 13.2 at 1080p and 16.7 to 19.9 at 1440p.

The film averages 16 moments a frame, and 32 from 11 to 23.7 seconds. All 1,740
frames at 1080p took about 7 minutes, encoding included.

The Metal tests repeat 320x180 frames byte for byte with a held lens, after
seeks and on a fresh device, and repeat a blurred exposure after a seek.

Flicker is the change in mean brightness of the frame's upper half that lasts
a single frame, out of 255, at 640x360.

| Film time | Worst | Mean |
| --- | ---: | ---: |
| 3 to 5 s | 0.38 | 0.12 |
| 13 to 15.5 s | 3.82 | 0.73 |
| 15.5 to 17.5 s | 0.70 | 0.25 |
| 18 to 20 s | 0.37 | 0.14 |
| 21.5 to 24 s | 3.78 | 0.20 |

## Awkward or missing in Prism

Still open:

| Gap | Workaround here | What a fix would remove |
| --- | --- | --- |
| No sub-frame time in `Composition` | `Loom::expose` prepares and draws every moment itself. `Shutter` averages them. | `shutter.rs` and most of `film`, if a second scene wants it. The cost stays, since each moment is a full frame. |
| `ShadowVolume` is one box | Thread shadows fade to the open fraction as the lens backs away | The early part of that fade. Distant threads still need `open_light`, because no practical map resolves them. Not tried. |
| The offset and bias in `visibility` suit metres | `map_light` filters the sun map itself | Its nine taps, if both became arguments |
| `gpu::Stage` tests forward depth only | `Works` asserts a forward lens | The assertion |

Slang keeps entry point names, so they must not be WGSL reserved words. `pass`
compiled and was then rejected.

## Tried, dropped or avoided

* **Thread shadows in the wide view.** The map can't resolve them. See above.
* **Window bars across the shed.** They are kept off it while the lens is
  inside, and fade in over the threads between 11.2 and 12.6 seconds.
* **Blur from a velocity buffer.** Not tried. Threads cross at several depths
  in one pixel, so one velocity can't describe them.
* **Steady brightness while the loom changes speed.** Overlapping exposures
  took the worst jump near 13 seconds from 6.4 to 3.8. The one while it slows,
  between 21.5 and 24 seconds, is as large. Both may be visible.

The picture, palette, window, exposure curve and wind-up are choices for this
shot, not proposals for Prism.

## Other limits

* The lens passes between two real ends, but lint is drawn without regard for it.
* The film has been checked from frames and measurements, not by eye in motion.

## Source and distribution

The moth pattern comes from the equations in `src/shaders/common.slang`.
The scene builds its own geometry and supplies the six rendered views above.
The study has no imported artwork or soundtrack. Redistribution of the
study and its renders has not been reviewed.

## Ambient background

The optional `prism-loom` crate also exposes [the ambient shot](src/ambient.rs).
Create one `Ambient` per rendering stream on the caller's device. The supplied
texture sets the size, so a resized output can use the same instance. Recreate
the instance if the device changes.

```rust
use prism_loom::ambient::{Ambient, AmbientTime};
use std::num::NonZeroU32;

let mut shot = Ambient::new(device);
// For each frame, using elapsed nanoseconds from the caller's clock
let time = AmbientTime::new(4.2, elapsed_ns, NonZeroU32::new(1_000_000_000).unwrap());
shot.encode(device, queue, encoder, target, time)?;
```

The first time seeks the shuttle and camera in seconds. The second drives a
12-second sunlight and dust cycle in ticks at the given rate. For frame-indexed
replay, pass the frame index and frame rate directly. Submit on that queue
before encoding the next moment on the same instance.

The final compute pass writes opaque, top-left, sRGB-encoded bytes into a
single-sample 2D `Rgba8Unorm` texture with one layer and one mip. Give the
writer `STORAGE_BINDING` and the viewer sampling access (`TEXTURE_BINDING`
when using the same wgpu texture). The image already includes the tint.
The [ambient tool](../../tools/ambient/README.md) demonstrates CPU readback
and direct Metal publication with the same shot.
