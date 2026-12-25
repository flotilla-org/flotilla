# Lampway notes

## Riding the reference

*Low Sun*, Coast, ridden on 24 December 2026 in Chrome through automation: single key
presses in bursts, with stills between them. I did not see it at full frame rate, hear it,
or hold a key down the way a hand would. I did not read its source.

Observed:

- The title picture and the ride are different images. The ride holds up: same light, same
  rider, same road.
- A ride opens already in a slide at 45 to 50 mph. The camera is low, and the rider is about
  40% of the picture's height with one hand on the road. Upright, the camera is higher and
  further back.
- A slide tap in the first bend cut 45 mph to 39 over 0.6 s. The wheels throw pale dust that the
  sun lights from behind, and small bright specks cross the frame.
- Tucking changes the whole silhouette: back flat, hands behind. 60 mph is about 13 mph more
  than standing.
- Blur is strongest in the near verge and the overhanging branches. The road blurs into long
  streaks. The rider, the poles and the far hills stay sharp.
- Grass and branches stand right beside the road, so something close is always passing.
- Bends are announced three ways: a warning sign, wires and poles following the road, and a
  small map.
- The sun is a large clipped area, with veiling glare over the shadows and a bright path on both
  sea and road. The sky opposite stays properly blue.
- Holding right through a left bend put the rider on the dirt at 62 mph. The camera cut to
  a side view of the rider sitting down in the dust, the clock stopped, and a new ride began
  within about three seconds.
- Sky, three layers of headland, hills dotted with trees, and the verge all move at different rates.

Inferred, not verified: the cloth, rocks and grass look like scanned or generated texture detail;
the camera's height and distance follow the slide; dust and specks are particles. Frame rate and
rendering method are unknown.

## What sells it, ranked

| | Effect | Closest Prism facility | Unknown | Experiment |
|---|---|---|---|---|
| 1 | Near things tear past while the rider stays sharp | Stock develop blur, only for a world sliding along one axis | Whether a layer can blur camera and rider separately | `blur.rs`, a layer with its own motion target |
| 2 | Rider's weight, large in the frame | `figure` and posed meshes | Whether pose from the simulation alone reads as weight | `rider.rs` posed from lean, slip and crouch |
| 3 | Glare road into a low sun | `HdrOptics`, stock sky | Whether bloom alone gives veiling glare | Own sky and road material into the HDR target |
| 4 | Contact: shadow, dust, a mark left behind | One sun shadow volume | Shadow sharpness at one metre and reach at a hundred | One 2560 map, contact occlusion in the shader |
| 5 | Something always close to the road | `gpu::draw` | Instancing cost of grass and trees | 57k tufts, 5.6k ferns and 3.7k trees from storage buffers |
| 6 | Seeing the bend before it arrives | none needed | Whether lamps do the job of signs and a map | Lamps on the outside of bends |
| 7 | Layers of distance | Stock haze | Height fog that a lamp can light | Closed form in `common.slang` |

## Against the reference

Judged by eye, from stills of the reference and films of Lampway.

Holds up:

- Speed. The road and verge streak while the rider, the poles and far hills stay sharp.
- A low sun that clips, veils the shadows and lays a bright path on wet concrete.
- Slides: camera drops, sled swings, sparks and a mark on the road.
- The light changes during the ride, from sun to fog to lamplight. I did not see that there.

Falls short:

- The rider. The coat and scarf move well, but limbs are smooth tubes, the hands are balls and
  the face is plain. This is the largest gap in close-up.
- Ground right beside the road. Grass blades and cards cover it, but there are no real stones, roots
  or litter with thickness.
- Larches are cards. Their shadows come from slimmer solid cards, so they are blocky.
- Leaving the road. The reference cuts to a fall. Here the sled scrapes, slows and rides on.
- Traffic, sound, menus and a map are absent.

Feel under a hand is only partly known. I rode the reference with single automated key presses.
The first person to ride Lampway, with a controller, found what recorded runs had not: a stopped
sled shook its head, and a sled that met the bank could stay there at a crawl. Full lock also turned
about four times harder than the bends need, so the ride went from edge to edge. All three are
fixed, and tests now ride with late, clumsy hands as well as the built-in driver.

## Timings

Mac mini, Apple M4 with 10 GPU cores, 16 GB, macOS, display at 100 Hz. Other programs were running.

In the window, with presentation, 20 s of the `lamps` take after a warm second. Milliseconds from
draw callback to draw callback (display timestamps were not captured):

| Pixels | Sync | Median | p95 | p99 | Worst | Late (over 1.5 medians) | CPU encode, median |
|---|---|---|---|---|---|---|---|
| 1280x720 | on | 10.0 | 11.4 | 12.4 | 38.4 | 6 of 1895 | 0.91 |
| 1920x1080 | on | 10.0 | 11.2 | 20.1 | 35.1 | 69 of 1832 | 0.70 |
| 1920x1080 | off | 10.0 | 19.2 | 22.2 | 27.3 | 373 of 1757 | 0.71 |
| 2560x1288 | on | 19.8 | 20.6 | 29.9 | 37.8 | 15 of 1165 | 0.65 |

The last row asked for 1440 lines and the desktop gave 1288. At that size the frame misses 100 Hz
and settles at 50.

Offscreen until the GPU is done, no presentation, chase camera, median and p95:

| Pixels | At 13.9 s | At 51 s |
|---|---|---|
| 1280x720 | 6.3, 6.8 | 6.5, 7.0 |
| 1920x1080 | 10.5, 11.0 | 11.3, 11.7 |
| 2560x1440 | 17.3, 18.0 | 18.6, 19.6 |
| 3840x2160 | 36.4, 37.2 | 39.0, 40.2 |

Cost follows pixels: about 4 ms for each million, plus 2. A 4K window would need the budget or a
smaller inner image. What leaving a part out saves at 1080p, 13.9 s, from 10.6 to 11.0 ms:

| Motion blur and particles | Trees | Optics | Verge | Tree shadows | All five |
|---|---|---|---|---|---|
| 1.8 | 0.8 | 0.7 | 0.3 | 0.0 | 4.1 |

Two runs of the whole frame differed by 0.4 ms, so the last two single figures are noise or close to it.
The rest is mostly material on the road, hillside and sky, with 12 lamps tested at each pixel.

Pictures replaced layered noise in the hillside and larches, along with fewer, larger boughs. The
frame went from 12.7 to 10.5 ms at the same moment. I did not time the two changes apart.

## Engine feedback from the original study

These observations describe the first prototype. Prism now provides
[motion and point lights](../../README.md#optional-motion) and
[layer support for textures, cut-outs and lens depth](../../LAYERS.md).
See the [current replay options](README.md#comparing-motion-paths)
for the paths Lampway uses today.

Missing:

1. **Motion blur for a moving camera and moving things.** The stock develop pass blurs only a world that
   slides along one axis. This was the largest single effect. `blur.rs` rebuilds the camera's motion
   from axial depth and takes the rider's from a mask in alpha. That allows one moving thing. A velocity
   target that layers can write would allow many.
2. **Lamps in the stock material.** It has strip lights, lying flat, eight at most, and rings. A scene lit by points must bring
   its whole material, and then loses stock surfaces altogether. Lampway did.
3. **Pictures.** There is no way to load a texture with mips, and no material that takes one. `surface.rs`
   is 130 lines that any textured scene will write again, including keeping cover for cut-outs.
4. **Texture coordinates.** `prism_world::Vertex` has a position, a normal and a colour. Without a place for
   them, Lampway laid its brickwork out on the world's axes, and courses ran level through sloping walls
   and broke at corners until a person noticed. `Shape::masonry` now packs metres along and up the wall into
   the colour, so those surfaces give up a free tint. Pictures need the same slot.
5. **Cut-outs in the sun map.** `Stage::Sun` has no fragment stage, so leaves cast the shadow of their card.
6. **One sun volume.** 2560 texels must serve a boot and a tree a hundred metres off. Lampway bakes hill
   shadow into vertices and adds contact by hand. Two or three cascades would remove both.
7. **Reversed depth in `gpu::draw`.** Its pipelines are forward only, so a layer built on it cannot be used
   with a reversed lens. Lampway asserts.

There, but hard to find:

1. **What blurs what.** Stock blur reads alpha and speed. Particles drawn in `Glaze` before a resolving layer
   get blurred twice, and `Stage::Over` after the resolve is the right place. One page on layer order, with what
   each stage sees and what alpha means, would have saved the most time.
2. **`axial_depth()`** is the way to get depth in a resolve, and `ClipRange::matrix` gives the earlier camera.
3. **`HdrOptics`** is a layer to add and is separate from `host_halo`.
4. **Instances** come from storage buffers, because `gpu::draw` takes one vertex buffer. `gpu::VERTICES`
   has no colour, so a coloured mesh needs its own layout.
5. **`Renderer::roll`** and `stage_uniform` did just what was needed once found.

Worked well: the layer order itself, `gpu.rs` for short pipelines, HDR optics, capture, and
encoding at under 1 ms.

Take upstream first: a velocity target with a camera blur layer, then the layer order page, then picture
loading with texture coordinates. The first has the most effect on how any moving scene looks, the second costs an afternoon, and
the third is needed before plants or worn surfaces can look real.

## Larch shadow comparison

Pass `larch=cutout` to film or play. Omitting the option or passing
`larch=slim` keeps the original 30-bough narrow opaque cards. Cutout
reuses the visible 46- and 16-bough meshes and switches at the same
95 m station ahead of the rider. Only the existing larch caster range
participates. Both passes use the same wind deformation, UVs, texture
array, sampler and 0.5 alpha test. Each projection chooses its own mip
from the UV derivatives. Trunks remain opaque. Grass and bracken still
do not cast shadows.

From the repository root after setting CARGO_TARGET_DIR as in README.md:

```sh
cargo build --locked --release --manifest-path prism/tools/lampway/Cargo.toml --bin film
for mode in slim cutout; do
  for mask in "" casters; do
    "$CARGO_TARGET_DIR/release/film" "target/lampway/$mode-$mask" \
      take=prism/tools/lampway/takes/lamps.txt view=chase,contact,trackside \
      at=0,9,13.9,22.9,51.6 size=1280x720 larch=$mode without=$mask
  done
done
diff -qr target/lampway/slim-casters target/lampway/cutout-casters
```

On Metal, all 60 default PNGs (four takes at the above poses) matched
8a120f0e. With larch casters omitted all 15 lamps pairs matched. The
51.6 s frames matched even with casters. Look for broken light on the road
at the start in chase and through the left larch at 13.9 s trackside.

To isolate the alpha test, a disposable control build kept cutout geometry
but used the unmasked `tree_cast` pipeline for it. At 13.9 s trackside,
109,487 pixels differed from that control by more than five levels in any
RGB channel. 80,043 differed from the no-caster image by that measure.
Thus the leaves still shade each other while openings admit light.
Reverse camera depth also rendered all 15 cutout views. The sun map
remains a single forward 2560-square texture. Fine shadow stability in
motion, GPU cost, other backends and the interactive window remain untested.

## Larch shadows in motion

The lamps replay shows a bright patch changing shape on the road at
19.033 → 19.050 s. At 60 Hz this is frame 1142 → 1143. On a bend the
sun can project a distant tree onto the road beside the rider. Switching
that tree from 16 to 46 boughs when it crosses the 95 m station changes
the shadow in one frame. Admitting trees at 170 m can also be visible.
The renderer already snaps the volume to the shadow texel grid.

Try `larch=stable` in film or play. It uses one 46-bough caster throughout
the light volume. The CPU finds a single range enclosing all larches that
could overlap the sphere around the map. Its 3 cm margin exceeds the
diagonal texel pitch of the 60 × 22 m map at 2560 square. The tree bound
of 10 m before scaling includes wind displacement. A test checks that
against the actual mesh and largest planted scale. GPU clipping handles
the gaps in the range. This can submit more geometry and scans more
instances on the CPU. Visible trees still switch at 95 m, so their distant
silhouette can differ from the more detailed shadow. Both earlier options
remain available and slim is still the default.

Run from the repository root with CARGO_TARGET_DIR from README.md.

```sh
export LAMPWAY_SHADOW_STILLS="$PWD/target/lampway/stability"
mkdir -p "$LAMPWAY_SHADOW_STILLS"
cargo test --locked --release --manifest-path prism/tools/lampway/Cargo.toml \
  --lib moving_shadows -- --ignored --nocapture
cargo build --locked --release --manifest-path prism/tools/lampway/Cargo.toml --bin film
for mode in cutout stable; do
  "$CARGO_TARGET_DIR/release/film" "target/lampway/moving-$mode" \
    take=prism/tools/lampway/takes/lamps.txt view=chase larch=$mode \
    at=7.4666667,7.4833333,19.0166667,19.0333333,19.05,19.0666667 size=1280x720
done
```

In the Metal test the chase view stays at the earlier pose, with blur
and optics disabled. Each trial independently advances one input to the
next pose from the recorded take. Counts are 1280 × 720 pixels where
any RGB channel changes by more than 12 levels. The road sample is
400 × 210 at (760, 490). Advancing the shader clock with larch casters
removed leaves this patch byte-identical. With casters enabled the patch
picks up moving branches. Elsewhere the clock also moves the sky and verge.

| Frame 1142, changed input | Cutout | Stable | Road cutout | Road stable |
|---|---:|---:|---:|---:|
| Caster selection alone | 16,514 | 0 | 11,961 | 0 |
| Volume position alone | 835 | 833 | 0 | 0 |
| Sun direction alone | 6,327 | 6,663 | 2,953 | 3,374 |
| Shader clock alone | 7,917 | 8,181 | 157 | 397 |
| Camera alone | 481,662 | 480,154 | 61,315 | 60,087 |

The model switch alone accounted for 16,514 pixels at frame 1142 and
the entry cutoff for zero. At frame 448 those counts were 3 and 109.
The combined selection change there went from 112 to zero. Both stable
images matched advancing only selection and drawing all planted trees
as detailed casters byte for byte. The ordinary film pairs above include
camera motion, blur and optics. The 60 original default stills and 15
lamps cutout stills all matched a film build of 74956710 byte for byte.

These are two selected transitions from an exploratory 640 × 360
chase scan. The test isolates abrupt caster changes. Sun motion, bias,
map edges, sampling of moving needles, visible model changes and
temporal stability elsewhere on the route remain open. No native window,
other GPU backend or performance measurement was part of this comparison.
