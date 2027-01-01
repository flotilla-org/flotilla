# Small Hours • takes and engine notes

[Play and capture](../tools/small-hours/README.md) · [Acting](../tools/small-hours/src/act.rs) · [Slang](../tools/small-hours/src/hours.slang) · [Replay test](../tools/small-hours/tests/metal.rs)

![The whole film in 28 frames](../footage/small-hours.jpg)

Read across at 0, 3.9, 4.4, 5.2 · 6.6, 8, 9.6, 10.4 · 11.1, 11.7, 12.3, 12.9 ·
13.4, 14, 15.6, 15.9 · 16.17, 16.5, 18, 19.5 · 20.5, 21.1, 23, 23.9 · 24.4,
24.55, 25.2 and 26.4 seconds. 16.17 and 21.1 were the hardest frames to get right.

## The idea

A small sleeper on a hill yawns. The trees catch it, then the mountains, then
the moon. Then the horizon parts, and the dawn turns out to be a mouth. The
hill was a tongue, the mountains were molars and the moon was the thing that
dangles at the back. Whoever that was is yawning too, inside somebody else.

The yawn is what carries across. It is performed eight times by four
characters, always with the same wind-up, stretch and slump, and each one starts
before the last has finished. The eighth yawner is the first sleeper again,
who shuts his mouth on everybody, hiccups, and is back in the opening frame.
On his first yawn, around 5.2 s, there is already somebody on his tongue.

Style sets the time. Sleep is held at 12 drawings a second and yawns are drawn
on every frame, so being awake looks different from being asleep. Pen lines
have a width in pixels, not metres, and are redrawn as slightly different
strokes on held frames. The faces stretch into rings because skin markings stay
with the skin as the lips spread it.

## Between takes

![Take 1 on the left, the final film on the right](../footage/small-hours-takes.jpg)

Take 1 on the left, the final film on the right, at 0, 10.5, 12.5 / 12.9, 18.5
and 26 / 26.4 s. Take 1 was 29 seconds.

| Row | What was wrong | What changed |
| --- | --- | --- |
| 1 | The sleeper was mud. His skin normals pointed inwards, so he sat in his own shade with no outline. | Normals fixed. A clearing in the trees leaves his silhouette alone. |
| 2 | Dawn passed over him like coloured cellophane. | Light on a body now has two states, night ink and day ink. The bands stay in the sky. |
| 3 | Teeth floated and the mouth was a backdrop. Nothing told you that you were leaving a face. | Teeth sit in gums. Lips are a thick, outlined ring that closes in from the edges of the frame. |
| 4 | The run outwards reached only four yawners, at an even pace. At 18.7 s a tree filled half the screen. | Eight yawners, each quicker than the last, with a slow roll that uncoils on landing. World 4 went from red to lime because it looked like world 1. |
| 5 | After the last yawn, six seconds of nothing. | The ending is a second performance. His yawn sets off the trees again, his mouth shuts on seven people, he smacks his lips, and at 26.35 s one of them comes back as a hiccup. |

Two weak passages needed a second pass. At 12.2 s the picture went through a lip
that had not opened yet, which gave a solid pink frame. The mouths now open
earlier, and a test checks every crossing. The second dawn, at 16.17 s, was the
other.

![The second dawn before and after, every third frame from 16 s](../footage/small-hours-dawn.jpg)

Top row before, bottom row after, every third frame from 16 s. The first dawn
works because light creeps in through a crack. The second went from a hairline
to half the sky in about five frames. The lips now part for longer before the
jaw drops. The biggest change between neighbouring frames there fell from 29 to
17 on a 0–255 scale, and the beat reads as an opening instead of a cut.

## Checks and measurements from the original take

Apple M4, Metal, release build, 23 December 2026.

| Measured | Result |
| --- | --- |
| Live viewer, 1280×720 window | 100 redraws a second for the whole film. This counts submissions, with no presentation timestamps. |
| Offscreen at 1920×1080, 300 samples | 5.6–6.0 ms median and 6.8–7.4 ms p95 at 0, 16.2, 21.1 and 24 s |
| Offscreen at 640×360, 21.1 s | 3.8 ms median |
| Film capture, 1,650 frames at 1080p | 23–32 s including encoding, across four runs. This is not a live rate. |

Offscreen times cover host work, submission and a blocking wait. They exclude
display. Chrome was using the GPU at the same time. An early build with coarser
meshes measured 3.1–3.3 ms. I did not separate the cost of the finer meshes from
the cost of a busier machine. The cost barely changes with time, because all five
nested worlds are always drawn. I have not measured the live viewer at 1080p.

Luminance over the whole frame changes direction by 10% or more eight times in
27.5 s, with the closest pair 0.37 s apart. The last frame is followed by the
first with a difference of 0.65 on a 0–255 scale, which is an ordinary
in-between.

The viewer's clock and keys are covered by a unit test. The window itself was
run for more than one full loop, but nobody pressed its keys by hand.

## What Prism contributed

* **The sun.** The hard shadows of trees and limbs are Prism's sun map,
  drawn as one flat tone with a halftone edge.
* **The layer contract.** `compose_layered` gave this scene the multisampled
  target, the lens uniform, the sun pass and the final resolve. The host draws
  five meshes and one full-screen triangle.
* **Procedural grids.** `GridIndices` and `grid.py` let Slang and Rust share
  mesh sizes. There are no vertex buffers. The CPU sends 672 bytes a frame.
* **Capture and window.** Film, stills, timing and presentation came from
  prism-capture and prism-native-surface.

None of Prism's materials, sky or effects appear. No engine crate changed.

## Display-linear follow-up

The creator notes below describe the original take. The press now declares
`Resolve::display_linear_output` and writes paper and ink directly. The
[resolve contract](../LAYERS.md#one-snapshot-then-one-or-more-lenses) keeps the output transfer in
Prism. The press no longer contains any film-curve constants.

On M4 Metal compare the original at `14d9ad64` and this version with
the [same still command](../tools/small-hours/README.md), scripted seat
at 0, 5.2, 9.6, 10.4, 12.9, 16.17, 21.1 and 24.4 seconds, 1920×1080.
Decode both PNG sets to RGBA8 and compare every channel. Across the eight
frames 639,816 of 66,355,200 channel values changed, all by one code value.
A second capture with the new path repeated all eight PNGs byte for byte.
This is a bounded colour change, not exact parity with the inverse curve.
The original movie and take sheets remain the artist's references.
World's layer cache test covers the midtones, mode changes and the final
resolver's precedence on sRGB and plain unorm targets.

## Outline study

`pen=normal` remains the original default. It draws interleaved fill and
expanded shell and uses the interpolated normal to reject the near side.
`pen=hull` separates fill and shell for teeth and tubes. Their parametric
grids wind inward. Culling clockwise triangles on the shell keeps the
far side without relying on smooth normals to decide which pixels survive.
It still uses normals to push the pen out. The colour pass, lighting,
shadow draws and timing are unchanged. Skin, tongue and trees retain
the original pen. The two additional draws apply to all five levels.

At 5.2 s more of the pen survives under the feet. At 16.17 s the upper
back teeth separate all the way to the lip. At 13.4 s lines can still
taper at the roots. The new outlines look heavier in places. At 21.1 s
there was no clear reproduction of the earlier smudge. Check the animated
sequence before choosing this weight. No screen-space edge pass was added.

For each pen use `hours-film OUT.mp4 pen=hull from=12.8 to=17.3 fps=60 crf=12`
with the default 1920×1080 seat. Compare the central 960×640 at x=480,
y=0 side by side at half speed. For cost, use the same executable with
`OUT_DIR pen=hull at=0,5.2,13.4,16.17,21.1,24.4 bench=120`. Substitute
`pen=normal` for the control. On M4 Metal, 30 warmups then 120 draws
to completion per pose, in normal/hull/hull/normal order, milliseconds
per frame shown as median / p95.

| Seconds | Normal 1 | Hull 1 | Hull 2 | Normal 2 |
|---|---|---|---|---|
| 0 | 6.0 / 7.2 | 5.2 / 7.1 | 5.5 / 7.1 | 5.3 / 7.2 |
| 5.2 | 6.3 / 7.8 | 5.6 / 8.0 | 5.6 / 7.2 | 5.9 / 7.7 |
| 13.4 | 5.9 / 8.3 | 5.4 / 7.5 | 5.8 / 7.1 | 6.3 / 7.5 |
| 16.17 | 6.2 / 7.5 | 6.1 / 7.3 | 6.1 / 7.5 | 6.2 / 7.6 |
| 21.1 | 6.4 / 7.6 | 5.5 / 6.9 | 6.1 / 7.8 | 6.2 / 7.9 |
| 24.4 | 5.8 / 7.1 | 5.7 / 7.0 | 5.5 / 6.5 | 6.1 / 8.3 |

The eight default PNGs from the display-linear study repeated exactly.
These are offscreen results. They do not measure window presentation,
other adapters, or arbitrary views inside the shell.

## For the engine team

**Easy.** One layer owns the whole picture without fighting anything. Stateless
time made seeking, film and tests free. Instancing five whole worlds from one
buffer needed no engine help.

**The nest.** The camera never moves. Each world is ten times the one inside
it, and all of them shrink towards one fixed point in a frame that is always
about the same size. So clip range, shadow volume and bias stay put while the
picture travels through eight powers of ten. A camera flying outwards would have
run out of float precision and shadow map before the end.

**Needlessly hard.**

* **Every frame: flat colour.** `develop` always applies its film curve. These
  colours are chosen by eye and must arrive unchanged, so the last pass
  computes the inverse of the engine's curve. If someone retunes that curve,
  this film changes colour and nothing will report it.
* **Every outline: no face culling.** The pen is a second copy of each mesh,
  pushed outwards, with only its far side kept. `gpu::draw` offers no cull mode
  or World depth bias, so the fragment shader discards on the normal instead.
  That makes an outline only as good as its normals. It left
  black smudges in several versions, last of all beside the foot at 21.1 s.
* **4–6 s and 23–25 s: shadows by layer.** The upper teeth stand between the
  sun and the tongue. There is one sun and no way to say who casts on what, so
  the front teeth do not cast at all.
* **12.9–16 s: soft endings.** A mouth we are leaving has to stop shading its
  own floor. I fade its shadow by scale, by hand.
* **Hosts are copied.** The viewer window and film example began as Vesper's.
  The two check scripts keep a list of hosts by name.

**Still weak.**

* 13–13.6 s and 16.2–17 s: ink breaks into hairlines where back teeth meet the
  wall. The hull has nothing to stick out from there.
* 23.4–24.2 s: the nearest tree swells so much when it yawns that it competes
  with the sleeper.
* 24.3 s: a star meets the moon silhouette. See the isolation check below.
* 19.5–21.5 s: four worlds pass in two seconds. The colours tell them apart, but
  you will not see four separate characters without pausing.
* There is no sound, and a yawn wants sound.

**If the limits went away** I would draw ink from edges in depth, normal and
object ID in one screen pass. Lines would then meet at joins, thin out with
pressure, and stop depending on mesh normals. I would also have each
world hold its drawings at its own rate, so the biggest creatures move
on slower frames than the small ones.

**One thing worth sharing:** a display-referred resolve. Let a layer say its
colours are finished, and have `develop` pass them through after antialiasing.
It is a small change, it removes the inverse curve here, and any drawn, printed
or interface-like scene will need it. The nest is neat, but one film is not
enough evidence that anyone else wants it.

## Sources

No assets, textures, code or images were borrowed from outside this repository.
The window and film example are adapted from Vesper and Fathom, and the
shadow lookup from Prism World. I found no licence file for Prism in this
tree, so none is claimed here. The flat inks,
halftone, wavy bands and boiling line come from a general memory of 1960s and
70s posters and hand-inked cartoons, not from any particular work. The
lip shape uses the Joukowski map, a standard formula that turns a slit into a
circle.


## Foreground review on M4 Metal

In a standalone export at cc2147ab, disable the moon and its thread in
`hours.slang` by replacing the `j==8u||j==9u` branch condition with false.
Regenerate with `bash compile.sh` and capture the default 1920×1080 frame at
24.3 s. In the first 110 rows from x=855 to 1015 the large star regains
all four points. The apparent cutoff follows the moon's ink. This particular
shot gives no reason to change the sky grid.

For the tree performance, capture 22.7–25.7 s at 960×540 and 30 fps. Compare
the original with two independent changes in `budV`. Replay at half speed.

* Multiply `caught(late)` by `1.-.65*smoothstep(.025,.042,tall)`. This
  reins in the nearest crown but lowers it across another tree at 23.4 s.
* Instead, multiply only the `.35*w` term in `plump` by
  `1.-smoothstep(.025,.042,tall)`. The trunk still stretches and the crown
  stays clear of the sleeper. The smaller crown leaves more room for the
  neighbouring tree.

The second variant is worth revisiting in a full cut. Height in local units
doesn't measure prominence on screen, especially through the nested worlds.
Keep the original for now. Both edits were confined to disposable exports.
