# Visual fixtures

One command draws the views of the `coupe`, `workspace` and `atlas` examples
and the clay and lattice studies, 83 in all, and compares them with a
reference set. It needs a Metal or Vulkan adapter, and no window or display.
From the repository root:

```sh
cargo run --release --locked -p prism-world --features performance --example visual -- /tmp/prism-visual
```

The directory must not already hold a run. It receives

* `report.md`: the adapter and driver, those of the reference set, the limits
  and the result for every view.
* `images/`: every view at full size.
* `comparison/`: for every view the reference, this run, and their difference
  multiplied by eight, side by side.
* `reduced/`: the views as they are compared, with the adapter's name. This is
  a reference set for another run.

The command fails when a view is over a limit, has no reference or was not
drawn, and when there is no adapter. It uses the fastest adapter. Set
`WGPU_ADAPTER_NAME` to part of another's name to use that one.

`--only <group>` draws one group: stock, launch, spray, trackside, wing,
arches, shore, workspace, atlas or studies.

## Compare two machines

Run the command on both, copy `reduced/` from the first to the second, and
name it there:

```sh
cargo run --release --locked -p prism-world --features performance --example visual -- /tmp/prism-card --reference /tmp/from-the-mac/reduced
```

To replace the reference set in `reference/`, copy `reduced/` over it after
looking at the images. `adapter.txt` in the set says what drew it.

The six `studies-*` images were drawn on Apple M4 with Metal. They cover
the twisted slip lines in Clay and the end stones of Lattice at three poses.
For changes to the spring, check that the top and bottom hoops connect,
no wire projects beyond an end stone and the backs of the hoops remain
distinct from the near links. The original Vulkan attribution in
`adapter.txt` does not apply to this subset.

## The limits

Each view is reduced to the mean of every 4 × 4 pixel cell. Then

* the mean difference over all cells and channels may be at most 1 of 255, and
* at most 0.5% of cells may have a channel more than 24 of 255 off.

Drivers may round differently and place an edge a fraction of a pixel apart,
so exact equality only holds for one driver. The limits lie between what two
correct drivers were seen to differ by and a shift of the whole image by one
pixel:

| Compared with the reference set | Worst mean | Cells off |
| --- | ---: | ---: |
| lavapipe again, 13 views | 0.00 | 0.00% |
| SwiftShader, another software Vulkan driver, 41 views | 0.50 | at most 0.22% |
| **Limit** | **1** | **0.5%** |
| The image moved by one pixel, 14 views | 2.15 | 0.67% to 5.00% |
| No spray droplets, worst view | 5.18 | 10.47% |
| No strip lights, worst view | 2.71 | 4.80% |
| No reflections between the cars, worst view | 11.52 | 21.16% |

The one-pixel shift was over the limit in all 14 views. A missing effect is
over it where it is prominent, not in every view that shows it: without
reflections between the cars the close views fail, and the spray views, where
those reflections are small, pass with at most 0.32% of cells off.

Those are software drivers. Graphics cards measured against the current set
(all 83 views) are well inside the limits:

| Card, driver | Worst mean | Cells off |
| --- | ---: | ---: |
| AMD Radeon integrated, Vulkan (AMD 25.10.30.02) | 0.15 | at most 0.03% |
| AMD Radeon integrated, DX12 (AMD 32.0.21030.2001) | 0.16 | at most 0.04% |
| NVIDIA RTX 4090, Vulkan (NVIDIA 620.85.02, Linux) | 0.17 | at most 0.02% |
| Apple M4, Metal | 0.24 | at most 0.01% |

If a card's images look right and are over a limit, compare two cards with
each other before raising it. A card that differs in one effect only, as the
spray once did on DX12's FXC and the 4090, more likely has a shader
that depends on the driver's rounding: `fract(sin())` or a float hash of a
large coordinate. Hash cells with integers (`cellHash` in
`shaders/finish.slang`), which WGSL defines exactly.

The mean catches a small change over the whole view, such as a colour
conversion or exposure. The share of cells catches a local one. A defect
smaller than these limits passes, so look at `comparison/` as well.
