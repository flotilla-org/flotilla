# Fathom

One unbroken 100 second dive, rendered by Prism in real time. The lens starts
half submerged at golden hour, goes under among bubbles, passes through a bait
ball of 120,000 simulated fish as sharks strike it, and sinks past a pod of
sleeping sperm whales until the daylight is gone. Medusae drift by. A glowing
thread leads down to a siphonophore coiled like a galaxy.

![Every four seconds of the film](../../footage/fathom.jpg)

## Run it

Run from the repository root on macOS with Metal or Linux with Vulkan.
The film example requires FFmpeg on PATH or an explicit FFMPEG path.
The score example synthesizes its own sound without samples.

```sh
buck2 run -c flotilla.release=true //prism:prism-fathom-example-fathom-film -- fathom.mp4 size=2560x1440
buck2 run -c flotilla.release=true //prism:prism-fathom-example-fathom-film -- stills at=5,21,46,95
buck2 run -c flotilla.release=true //prism:prism-fathom-example-score -- score.wav
buck2 run -c flotilla.release=true //prism:prism-fathom-example-bench
```

The benchmark accepts `-- samples=alpha budget=60` on adapters with
timestamps. Omit the budget for fixed native comparisons.

### Lens depth experiment

The film keeps forward depth by default. To compare the same four
director poses at the waterline, inside the school, beside the whales
and above the glowing colony, run these commands from the repository root.

```sh
out=$(mktemp -d)
for depth in forward reverse; do
  buck2 run -c flotilla.release=true //prism:prism-fathom-example-fathom-film -- \
    "$out/$depth" at=5,21,46,95 size=1280x720 depth="$depth"
done
buck2 run -c flotilla.release=true //prism:prism-fathom-test-metal \
  -- --ignored --nocapture --test-threads=1 dive_switches_lens_depth submerged_crest
```

Pass the same World `DepthPolicy` to `Fathom::with_school_depth` and the
renderer's options. `Observers` keeps the main camera forward and reverses
secondary eyes. `All` builds only the reverse sea, sky and fish pipelines.
The sun map remains forward. The sky and hardware sample lighting infer
the far endpoint from the sign of the perspective inverse W slope.
The other lighting paths continue to read inverse W from colour alpha.

The default projection spans 0.04–180 m. The reversed projection uses
the same near plane with an infinite far plane. Expect small differences
in ray reconstruction and silhouette coverage. The test alternates
forward, reversed and forward on the same school state at 640 × 360.
Each triple must share one preparation and return to the original view.
It checks all three lighting modes and reads the school buffer back.

World draws its submerged background after Fathom. At exactly the clear
value that background wins the depth tie and hides the evening. The sky
therefore stays 0.00001 inside the far endpoint in either direction.
The 5 s crest test checks for warm leaks at 1920 × 1080 in both directions
and all three lighting modes.

On Apple M4 Metal the release test restored all twelve forward images
byte for byte. Each triple had one preparation and one shadow pass.
The school buffer stayed unchanged. Separate 1280 × 720 film captures
with 120,000 fish, 60 Hz integration and neighbour lighting gave these
absolute differences in 8-bit RGB levels.

| Seconds | Pose | Mean | Peak |
| ---: | --- | ---: | ---: |
| 5 | Waterline | 0.058 | 91 |
| 21 | School | 0.075 | 113 |
| 46 | Whales | 0.015 | 10 |
| 95 | Colony | 0.019 | 93 |

These are close images with some large local differences. In the original study,
the default matched the earlier forward-only film at 5, 46 and 95 s
exactly. At 21 s, 67 channel values changed by up to 10 levels. A repeat
of the old binary changed 73 values with the same peak. This is a
four-pose offscreen check. Full-film motion and other adapters remain
untested.

### Measuring the school

The film and bench accept `school=30` to integrate at half the
default frequency. This changes the trajectory. It leaves camera time,
display and film frame rates alone. Pick the rate at construction so
rewinding and rebuilding a school use the same fixed step.

For a rotating comparison, run from the root.

```sh
buck2 build -c flotilla.release=true //prism:prism-fathom-example-bench
python3 prism/tools/compare-school.py target/release/examples/bench > runs.csv
```

This runs the 21 s shot five times per setting with 20 warm-up frames and
90 measured frames each. The control uses 120,000 fish at 60 Hz and
1280×720. Each other run changes only cadence, count or resolution. The
bench fences the school separately. Its advance mean covers posing and
waiting per redraw, including redraws without steps. The draw median
covers composition through GPU completion. Neither measures presentation.

### Controls

Use `samples=1` for hardware depth or `samples=alpha` for inverse W
from the original HDR samples. The film and bench default to the
neighbour estimate, `samples=0`. Pass `audio=score.wav` to include the score.
Keep rendered movies out of Git. The sheet above is from the 2560x1440,
60 fps render, which took 5 min 21 s on the machine below, encoding included.

```sh
buck2 test -c flotilla.release=true //prism:prism-fathom-unittest
buck2 run -c flotilla.release=true //prism:prism-fathom-test-metal -- --ignored --test-threads=1
SLANGC=/path/to/slangc prism/crates/fathom/compile.sh
```

## How it is built

`Fathom` directs five `prism_world::Layer`s. Whales and sharks are stock
Prism meshes, lit by the stock material and shadow passes.

| Layer | Work |
| --- | --- |
| `Ocean` | Two-sided wave surface, baked evening sky, Snell's window, refracted-mesh caustics at three depths with dispersion |
| `Shoal` | Grid-based flock on the GPU, culling, three mesh levels, indirect draws |
| `Medium` | Shadowed, caustic sun shafts at half resolution, lamps' airlight in closed form, extinction by depth and colour |
| `Living` | Snow, bubbles, medusae, siphonophore and the signals that run along it |
| `Optics` | Exposure, seven-level bloom, vignette |

Seeking backwards replays the flock from a fixed seed in fixed steps.
Repeated draws can differ slightly at pixel level.

## Original film measurements

Mac mini, M4 with a 10-core GPU, 16 GB. `bench` renders one frame at a time and
waits for the GPU, so these are upper bounds for a display loop. Each value is
the median of 90 frames, in milliseconds, with the 95th percentile after it.

| Moment | 1920x1080 | 2560x1440 | 1080p, 30k fish | 1080p, 240k fish |
| --- | ---: | ---: | ---: | ---: |
| Waterline | 19.4 / 22.1 | 19.3 / 19.7 | 11.4 / 12.3 | 22.0 / 22.6 |
| Approach | 23.5 / 28.1 | 31.5 / 33.6 | 16.0 / 16.6 | 30.9 / 32.4 |
| Inside the ball | 21.0 / 21.6 | 27.4 / 30.4 | 14.9 / 15.7 | 27.9 / 29.0 |
| Strike | 21.7 / 23.6 | 29.8 / 31.5 | 15.4 / 16.1 | 29.2 / 30.0 |
| Sleeping whales | 13.6 / 13.8 | 18.6 / 19.0 | 14.0 / 14.6 | 13.7 / 14.5 |
| Medusae | 4.7 / 4.8 | 6.3 / 6.6 | 4.7 / 5.2 | 4.7 / 5.2 |
| Coil, skimming | 4.7 / 4.8 | 6.2 / 6.4 | 4.7 / 5.1 | 4.7 / 5.2 |
| Coil, above | 4.6 / 4.8 | 6.2 / 6.3 | 4.6 / 5.1 | 4.7 / 5.2 |

So 1080p holds 60 fps from the whales down, and runs at 43 to 52 fps through
the daylight half. With 30,000 fish the whole dive fits in 16.7 ms at the
median. CPU time is 0.2 to 0.8 ms. A flock step takes 0.9 ms.

GPU time per pass on the approach: caustics 5.3 ms, shadow 2.6, world 8.1,
shafts 9.0, immersion 10.2. Passes overlap on this GPU, so they do not add up
to the frame. Indexed grids, coarser far fish, a whale level of detail and a
smaller caustic mesh took the approach from 38.6 to 23.5 ms.

## What this says about the engine

Three things carried the scene unchanged: the stock material on organic
meshes, the 4x HDR world pass, and one frame uniform shared by all passes.
The dive uses the following optional features in `prism-world`:

* `Layer` and `Renderer::compose_layered`: a host adds compute, shadow, world
  and resolve work to a lens. Before this, a new effect meant new fields in
  `render.rs`.
* `Sky::Submerged`: stock surfaces publish depth in HDR alpha for a medium.
* `ShadowVolume`: the sun map was fixed to a 44 by 30 m stage.
* `RendererOptions::dither` and `host_halo`: 8-bit output banded in dark
  water, and the stock 5x5 glow turns point lights into dot grids.

### Follow-up work

See the [pod study](../../docs/pod.md) for a replay and memory checks.
For a free camera use `whale_pixels=720` in the film or bench to centre
the whale detail transition at 720 pixels. Between 576
and 864 pixels the body changes in eight steps. Each step interpolates the
positions, normals, paint and roughness on the fine grid. The lens chooses
by current projected length alone, so zooming back, seeking or swapping
observer order doesn't leave the previous shape behind. The default film
and shared sun map retain the original horizontal distance switch.

The seven intermediate shapes are built on first use and shared across
the pod. Each costs about 7 MiB for CPU vertices and indices plus the
renderer upload. They use the full fine triangle count. Fast zooms can skip
steps. Sharks still bend on the CPU, with one forward vector per rib
interval shared by all its vertices.

Limits of the scene itself: crests close to the lens still show faint teeth in
the split shot, because the wave mesh is coarser than its grazing silhouette.
Whales and sharks move as rigid or simply bent bodies. The flock keeps to its
own volume and doesn't know about the whales.

## Sources

* Whales: [Miller et al. on stereotypical resting](https://research-portal.st-andrews.ac.uk/en/publications/stereotypical-resting-behavior-of-the-sperm-whale/),
  [bubbles and vertical sleep](https://news.st-andrews.ac.uk/archive/sperm-whales-blow-bubbles-to-achieve-restful-vertical-sleep/)
* The spiral: [the Apolemia filmed off Ningaloo](https://www.australiangeographic.com.au/topics/wildlife/2020/04/this-newly-found-doom-spiral-could-be-the-longest-organism-ever-seen),
  [Smithsonian](https://www.smithsonianmag.com/smart-news/giant-eerie-string-creature-hunting-food-indian-ocean-180974647/)
* Caustics: [Evan Wallace, area ratios of a refracted mesh](https://medium.com/@evanwallace/rendering-realtime-caustics-in-webgl-2a99a29a0b2c)
* Airlight: [Sun et al. 2005](https://www.cs.columbia.edu/%7ebosun/sig05.htm)
* Light with depth: [Stewart, Introduction to Physical Oceanography](https://geo.libretexts.org/Bookshelves/Oceanography/Introduction_to_Physical_Oceanography_(Stewart)/06%3A_Temperature%2C_Salinity%2C_and_Density/6.10%3A_Light_in_the_Ocean_and_Absorption_of_Light)

The flock's random grid shift comes from multi-particle collision dynamics.
Without it the school grows flat faces along the grid.
