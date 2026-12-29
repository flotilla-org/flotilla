# Swell with two observers

Run the [demand tests](../crates/world/tests/swell/demand.rs) from the repository root.
The first uses the CPU. The second requires a graphics adapter.

```sh
cargo test --release --locked -p prism-world --features boats --test swell demand -- --nocapture
cargo test --release --locked -p prism-world --features boats --test swell demand -- --ignored --nocapture
```

Prism Core's `Schedule` drives two views of the same recorded performance.
The foreground uses Swell camera 0 at 512 × 288 and 60 Hz.
The thumbnail uses camera 2 at 128 × 72 and 10 Hz.
The host calls `World::extract` and places the fleet once when either view is due.
Between draws it defers all simulation until the next request.

| Source ticks at 60 Hz | Foreground draws | Thumbnail draws | Shared snapshots | Contact-only steps |
| --- | ---: | ---: | ---: | ---: |
| 0 to 59 | 60 | 0 | 60 | 0 |
| 60 to 119 | 60 | 10 | 60 | 0 |
| 120 to 179 | 0 | 10 | 10 | 45 |
| 180 to 299 | 0 | 0 | 0 | 0 |
| 300 to 359 | 60 | 10 | 60 | 71 |

The thumbnail alone requests ticks 120, 126, through 174. Each of its nine
gaps needs five calls to `advance_hidden`. Tick 300 needs the preceding
71 contact records to reconstruct Swell's 72-tick wake. All 71 steps run
before that first restored draw. This assumes access to replayable source
inputs. Other simulations can have longer or unbounded history.

A separate reference world extracts all 360 ticks, including hidden ticks.
Its work is excluded from the table. Both boat poses, fluid state, surface
vertices and indices matched at every requested tick. In two negative
controls, omitting the one-tick touch at 121 or 296 during contact replay
failed the wake comparison at 126 or 300 respectively.

## Offscreen comparison on Apple M4 Metal

All 210 sRGB images matched byte for byte across two release runs.
One renderer prepared the first view and reused its scene for the second.
A second renderer prepared each requested view from the continuous reference.
Both used the same cameras, sizes and lighting.

| Renderer | Preparations | Shadow passes | Dynamic mesh upload bytes |
| --- | ---: | ---: | ---: |
| Shared | 190 | 190 | 868,996,912 |
| Prepare each view | 210 | 210 | 952,919,024 |

The 20 simultaneous requests account for the difference in preparations.
The byte counter covers dynamic mesh writes. It excludes shading, readback
and other traffic. Each view waits for readback, so these counts give no
estimate of frame time, presentation gaps or input latency.

Keep output sizes fixed for this comparison. The experiment leaves
`Renderer::set_budget` off. That control adjusts resolution across an
observer group. It cannot skip the contact replay on restoration.
For a native timing trial, measure that first replay separately, include
only non-overlapping external work via `set_external_work` before
`finish_observers`, and trace actual presentation for each view.

## Retained targets across demand changes

The offscreen comparison also samples `Renderer::observer_targets()` after
each group. These are logical bytes of the current lens and shadow textures
at their internal sizes. The renderer reads texture descriptors without
waiting for the device. A cleared cache key still has storage. Bind groups
and views of the same target do not add another image.

The Apple M4 Metal run shared one 2048 × 2048 shadow map (16,777,216 bytes)
throughout. The table excludes that constant and sums both lens slots.

| End of group | First slot | Second slot | Stored bytes | Transient bytes |
| --- | --- | --- | ---: | ---: |
| 0 | 512 × 288 | — | 3,538,944 | 7,667,712 |
| 60 | 512 × 288 | 128 × 72 | 3,760,128 | 8,146,944 |
| 120 | 128 × 72 | 512 × 288 | 3,760,128 | 8,146,944 |
| 174 after explicit release | 128 × 72 | — | 221,184 | 479,232 |
| 300 restored | 512 × 288 | 128 × 72 | 3,760,128 | 8,146,944 |

Each wet pixel uses three stored HDR images (24 bytes), four colour and
depth samples plus one water depth sample (52 transient bytes). The
thumbnail-only phase swaps the slots and keeps the larger one warm.
The test explicitly calls `release_audience()` after the last thumbnail
before hiding. That frees the full-size slot here because the thumbnail
drew first in that group. No automatic release policy is implied. All
210 images still matched the continuous reference, including restoration.

The same-size case uses one slot. At 64 × 32, returning to lens A after B
added just one 16,384-byte HDR image for subsequent cache hits. A separate
case checks that layers requiring axial depth share the same field and
move sampled depth from transient to stored. Run both checks with

```sh
cargo test --release --locked -p prism-world --features boats --lib cache_test -- --ignored --test-threads=1
```

These snapshots cannot establish physical residency or allocation churn.
Transient attachments may stay on tile. The totals exclude padding,
driver metadata, buffers, in-flight references, effect-private resources
and host outputs. Keep them separate from cumulative upload traffic.
