# The moving backgrounds

`garden`, `eddy`, `spool`, `vesper` and `copper` are drawn behind the window,
on every platform. A theme names one, or a person chooses one over any theme:
Settings, Theme, **Background**. **Moving** off holds it still, as battery power
and the system's Reduce Motion do. Where it shows is the theme's
([backgrounds in themes](theme-backgrounds.md)).

For a single launch set `WHEELHOUSE_AMBIENT` to a name, to `still:eddy` (or
another name with the same prefix) to freeze it, or to `off`. Launch
overrides take priority until exit. Only the launcher can attach an
[external source](ambient.md). Saving its endpoint as a preference has
no effect. The built-ins need no Prism build or separate publisher.

`buck2 test //wheelhouse:backgrounds` checks on Linux that each draws on both
sides of a theme, moves, and holds still when asked to. On a Mac, run `python3 -B wheelhouse/tools/ambient-miniatures.py target/check --verify`
from the repo root with a release build, FFmpeg and Reduce Motion off.
Choose a fresh output directory. The check opens disposable windows with
dark and light themes and compares live and still captures. Add
`--reference PATH` for the archived measured, static and copper4 directories.
The earlier measurements below used the separate timing overlay.

![Dark and light Welcome panels](miniatures.jpg)

The contact sheet is from when they were drawn on Welcome and empty panels alone. It crops the navigation from synthetic app captures.
Each row shows the same workspace in Default Dark and Default Light.
The original reference shows opaque Garden. Current builds let the light
workspace show through Garden and external frames under dark lettering.

## Drawing

Each of the first three studies evaluates a function of position once
on the CPU, like a single Shadertoy image. The demoscene reference was [Elevated by Rgba and
TBC](https://www.pouet.net/prod.php?which=52938), particularly how much
landscape a small description can suggest. All three fields are original.

* **Eddy** iterates the [Newton map](https://en.wikipedia.org/wiki/Newton_fractal)
  for a cubic. The closest approach to a vertical line adds a glint
  to the iteration bands. The iteration count is capped at twelve.
* **Spool** folds each square onto two quarter circles. A fixed integer
  hash chooses the diagonal. Wide bands and fine parallel threads run
  across tile boundaries. See [The Book of Shaders on tiling and
  Truchet patterns](https://thebookofshaders.com/09/).
* **Vesper** layers four ridge profiles against a hazy disk. Each
  profile sums three progressively finer, weaker waves, a deterministic
  simplification of [octave layering](https://thebookofshaders.com/13/).
  The soft silhouettes tolerate half the linear resolution.

One R8 sample supplies all four channels in the existing rect shader.
Consequently faint values also darken the sampled RGB before blending.
A quiet ellipse lets the workspace fill show through around the real
logo and shortcuts. The workspace text color influences one corner,
and background brightness controls opacity. No image files, new shader
pipeline, worker, per-frame pixel upload, session reads or input handlers.
Unlike Prism Loom there is no evolving simulation or lighting. Movement
in these three comes from the crop alone. [Copper](#copper) animates
individual objects instead.

The first visible build starts Garden's existing sliced bake. Each slice
targets 2 ms (700 µs when the costs below were measured) with a whole scanline and the final upload outside that
bound. The host can draw the original plain page immediately. Once ready,
one texture serves every placement. The crop studies request deadlines at
8 Hz on a two-minute loop. Extra builds sample the same tick. Reduce
Motion and the still prefix suppress the recurring deadline and Garden's
mouse offset. The launcher selection is consumed before child environment
capture. Occluded, minimized and non-composited views return before
generation, but for a covered window, which keeps its picture and asks for no
frames. After the last visible build the host discards partial work
and the texture. Returning starts over, deliberately trading a new bake
for no private image cache while hidden.

## Reproduce

Run from the repository root in a logged-in Mac desktop session. Keep
the test window uncovered. The build signs ad hoc. The test uses the
placeholder Cleat backend because no terminal is involved. The normal
app should use its prepared Ghostty install. The driver uses the local Wheelhouse
handover harness. Wheelhouse links no new library.

```sh
unset CLEAT_SESSION CLEAT_DAEMON CLEAT_OUTPUT_DAEMON CLEAT_RUNTIME_DIR
mkdir -p target
bash wheelhouse/native/build.sh release wheelhouse
codesign --verify wheelhouse/build/wheelhouse
size -m wheelhouse/build/wheelhouse
python3 -B wheelhouse/tools/ambient-miniatures.py target/pictures

# Optional instrumented build. The overlay only affects this invocation.
python3 wheelhouse/tools/ambient-overlay.py >target/overlay.json
WHEELHOUSE_CFLAGS="-ivfsoverlay $PWD/target/overlay.json" bash wheelhouse/native/build.sh release wheelhouse
codesign --verify wheelhouse/build/wheelhouse
python3 -B wheelhouse/tools/ambient-miniatures.py target/static still:eddy hidden
python3 -B wheelhouse/tools/ambient-miniatures.py target/measured
```

Use fresh output names each time. The driver writes a disposable home,
dashboard and configuration per launch. It sets inactive panel dim to zero
in that fixture to show focused contrast without interacting with the Mac.
The hidden case selects a blank text tab over Welcome. The still case
exercises the same motion gate without changing system settings.
Timing instrumentation lives in generated copies under target. Rebuild
without the overlay to return to the ordinary app.

## Cost of the first three studies

Against c9682bbb on arm64, the release executable's Mach-O text section
grew from 3,033,136 to 3,036,032 bytes (+2,896). C strings grew 44 bytes,
zero-fill grew eight bytes, and the signed file grew 112 bytes because
the code fit within existing alignment. Build metadata can move these
numbers. No packaged art or shader data was added.

Garden's RGBA image uses 2,073,600 bytes. Eddy and Spool use 230,400
bytes each and Vesper 57,600. Only one is resident. These are logical
texel counts. The bake temporarily needs the same number of heap bytes,
freed on upload. Metal also reuses a shared upload buffer with 256-byte
row alignment and a 1 MiB minimum. Its high-water allocation can outlive
the panel. The ordinary UI draw record comes from the frame arena.

### M4 sample

Medians of four instrumented launches per row, alternating the default
order with a second run using `target/reverse vesper spool eddy garden plain`.
Each run covers both workspace palettes. The first run overlapped Cargo
tests. The second began after they finished. No other benchmark was
started by this driver. The desktop was shared.

| Welcome | First shown ms | Bake ms | Texture ready ms | CPU % range | RSS MiB | Shown Hz | GPU µs/frame |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Plain | 241 | 0 | — | 0.5–1.0 | 103.0 | 0 | — |
| Garden | 271 | 15.34 | 443 | 2.0–4.5 | 106.9 | 10.91 | 327 |
| Eddy | 258 | 9.16 | 344 | 2.5–4.0 | 103.6 | 7.95 | 327 |
| Spool | 254 | 1.79 | 233 | 1.5–4.0 | 103.5 | 7.95 | 350 |
| Vesper | 274 | 2.09 | 251 | 1.5–3.9 | 103.1 | 7.96 | 309 |

First shown is launch to the first positive drawable timestamp.
Texture ready is launch to the end of the final bake call, which may
precede presentation. Bake sums elapsed time inside those calls,
including upload and stalls. Garden took 20–26 slices, Eddy 12–14,
Spool two and Vesper three. Launch times overlap substantially.

After 1.2 seconds settling, sample two seconds before requesting any image.
CPU is the change in process CPU time from ps as a percentage of one core,
coarse to about half a point. RSS covers the whole process. GPU is the
median per launch of completed Metal window command buffer intervals,
excluding the earlier bake. This includes the rest of Wheelhouse. It
doesn't isolate the rectangle or measure system energy. The host presented
additional frames in one Spool run (9.97 Hz). The similar per-frame GPU
intervals and variable CPU readings argue for limiting wakes first.
Plain and still Eddy both settled to zero presentations. In both hidden
trials the trace recorded zero bake calls and zero steady presentations.

**Pick Vesper for low memory, Spool for quick startup, Eddy for detail.**
For an idle dashboard use the still prefix. The tradeoff is fixed detail
on large displays, cropping at narrow aspect ratios and some softness
around Spool's fine threads. The central fade is tuned at 1120 × 640.
It does not guarantee contrast with arbitrary custom themes or font sizes.
The light Garden control in particular obscures dark text. This study
doesn't test live OS preference changes, simultaneous mixed-palette
windows, physical minimization, battery life or a live producer.

The ordinary and instrumented builds produced byte-identical still Eddy
PNGs for each palette. The signed inheritance fixture passed for default,
legacy, event and malformed grants with its temporary directory relocated
inside the worktree. Scoped Cargo format, Clippy and tests passed (1,342
passed, 16 ignored), including the existing counting allocator checks for
idle and busy ambient observers and native media hooks (zero each).
The miniature path adds no Rust or FFI call. The counters do not measure
C arenas or driver allocations. Buck2 was unavailable.

## Copper

![Copper in dark and light Welcome panels](copper.jpg)

Set `WHEELHOUSE_AMBIENT=copper` for the animated version or
`WHEELHOUSE_AMBIENT=still:copper` to freeze it. The fourth study uses
the same host visibility and Reduce Motion gates. It intentionally
spends more of the frame budget on motion than the three crop studies.

Three star planes slip behind four crossing raster bars. Two chains
of chrome balls trace mirrored sine curves. The balls reflect a
synthetic checkerboard and sky. No screen contents are sampled.
The bottom two rows of their 128 × 130 RGBA texture hold opposing
checker patterns. Narrowing the sampled span along 64 strips opens the
floor toward the viewer. Advancing the parity of each strip moves it
forward. All sprites and strips use the same nearest sampler. All
movement is a function of a 400-tick phase, with no simulation backlog.

The balls contract toward the sides when there is little room for the
build label. Shrinking avoids a problem with translucent sprites, where
overlapping dim tails could still obscure text. The gutter uses an
estimate of the label width. Very large text or long custom build names
can still extend into the picture.

The single upload is 66,560 bytes, with an equally sized temporary
stack array. At most 326 rectangles are emitted per visible panel,
including the stars. The 20 Hz deadline is an upper bound on animation
updates, independent of the host's actual repaint frequency.

To compare live and frozen Copper in both palettes, repeat the ordinary
build above and run the following from the root.

```sh
python3 -B wheelhouse/tools/ambient-miniatures.py target/copper2 copper still:copper
```

On the M4, Copper added 3,288 bytes to the signed release's Mach-O text
section over 950961cf. With no capture requests, the app presented
20.26 Hz dark and 19.86 Hz light in two-second samples. CPU use was
8.4% and 3.5% of a core. The frozen trials settled to zero presentations
and at most 0.5% CPU. Timing is noisy. Live Copper requests 2.5 times
as many updates as the crop studies.

A separate instrumented build before the narrow-panel fit adjustment
measured median whole-window GPU intervals of 327 and 341 µs. Its
one-time atlas generation and upload took 1.07 and 1.87 ms. With
Welcome behind a text tab it made no atlas and presented no steady
frames. The final layout was checked in a 1120 × 640 window in both
palettes and an 840 × 580 dark window.
