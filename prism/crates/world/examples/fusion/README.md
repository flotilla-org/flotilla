# Disposable develop experiment

Base `9a48d2e`, M4 Metal. From orbit/tools/prism/world run

```
cargo run --offline --locked --release --example fusion
cargo run --offline --locked --release --example fusion -- --direct
cargo run --offline --locked --release --example fusion -- --zero
```

The fixture uses generated binary16 HDR stripes, impulses, gradient, sky and inverse depth steps, a straight course at speed 40 and neutral grade. Pose is fixed, with no interactive input. The reference draws screen/finish from world.wgsl. Each compute variant reconstructs NDC from pixel centres and keeps the production motion taps and display curve. Direct uses the original glow. Shared thresholds an integer-loaded 24×24 tile with a four-pixel halo and computes the radius-four, stride-two triangular glow as two separable sums inside one dispatch. Motion reads still use the sampler, as displacement can leave the halo. This changes accumulation order and sampling precision. The generated variable names and uniform offsets are specific to this revision.

Shared skips automatic workgroup clearing. Lanes 0–255 fill bright slots 0–511 in two writes each, then lanes 0–63 fill 512–575. After the barrier lanes 0–255 fill horizontal slots 0–255 and lanes 0–127 fill 256–383. Even out-of-frame threads reach both barriers. Only then may partial tiles return. Zero enables default clearing as a control. Never disable clearing globally.

Each row compares 12 alternating AB/BA pairs after 12 warmup passes per path. Values are medians of submit-through-wait milliseconds divided by 24 repeated passes to one output. Encoding, pipeline creation and readback are excluded. Logs are in .local-evidence/fusion under the mode name.

| Kernel | Reference | Compute | Median paired saving | Faster pairs |
| --- | ---: | ---: | ---: | ---: |
| shared | 0.876 | 0.626 | 0.216 | 12 |
| direct | 0.868 | 0.839 | 0.032 | 10 |
| zero | 1.230 | 33.829 | −32.638 | 0 |

All three comparisons had 8,292,451 identical RGBA8 bytes, 1,946 off by one and three off by two. This is a single 1920×1080 fixture at 1:1, full crop, non-sRGB RGBA8Unorm storage output with shader gamma. No swapchain, compositing, MSAA resolve, scaled lens, packaged client or scene replay was measured. The workspace should retain the fragment path for scaled or cropped views and sRGB attachments. Before adopting a compute path, compare a real replay with eligible 1:1 storage targets, including any extra copies or presentation conversion. A separate glow texture or second dispatch is unnecessary here.
