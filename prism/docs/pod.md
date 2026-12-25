# Passing the pod

At 46 seconds a free lens approaches the first sleeping whale. The
body fills the frame under grazing sunlight. The lens crosses all eight
detail steps while the animals drift. A second pass holds the pose and
light fixed and changes only the nearest whale’s mesh.

```sh
mkdir -p target/pod
POD_OUTPUT="$PWD/target/pod" cargo test --offline --release --locked \
  -p prism-fathom --lib through_the_pod -- --ignored --nocapture
cat target/pod/pass-*.rgba | ffmpeg -f rawvideo -pix_fmt rgba -s 1280x720 \
  -r 32 -i - -c:v libx264 -crf 14 -pix_fmt yuv420p target/pod.mp4
```

The test uses the real offscreen scene on Metal with 4,096 fish.
The school has dispersed before the shot. The 64 moving frames cover
45 to 46.969 seconds. Fixed frames 0 through 8 show the far mesh,
seven blends and the near mesh. After leaving the pod the test seeks back
to the midpoint and then before the pod. Omit POD_OUTPUT to skip files.

## What changed

Fathom releases intermediate shapes when the pod leaves or the host
disables projected detail at a pose boundary. The renderer drops expired
rigid sources on its next preparation. Every observer of the current
pose can still reuse every shape. Keeping the two authored endpoints
avoids rebuilding them on a seek. Returning to a blend costs a fresh
interpolation and upload.

Five alternating pairs on Apple silicon compared builds of the same probe
with and without retirement. Every run gave these byte counts
after the 58 s draw and again after the 29 s draw.

| Retained bytes | Before | After |
| --- | ---: | ---: |
| Source vertex and index vector capacity | 64,432,224 | 11,796,480 |
| Rigid vertex and index buffer lengths | 61,749,120 | 9,113,376 |

The seven intermediates each cost 7,519,392 bytes per column. The peak
during the shot remains the original value in each column. Revisiting the
midpoint required one intermediate. Buffer lengths exclude driver padding
and in-flight work. These figures describe cache ownership only. They
do not measure resident process memory, frame rate or energy.

At fixed pose the sum of absolute 8-bit channel differences between
endpoints had median 443,240 across the five revised runs, range
443,209–443,330. The largest adjacent step was 71,206 in all five.
This isolates the mesh change without assuming that the viewer perceives
the same ratio. A rapid zoom can still skip steps.

Across five pairs, 3, 2, 3, 4 and 1 of the 73 captures differed at
byte precision. In the last pair all 64 moving frames matched and the
coarse fixed shot differed by one level in 149 channels. The revisit
uses the existing multi-view tolerance of less than 0.001 levels mean
absolute difference. No claim of deterministic bitwise replay.

The film still selects endpoints. The shadow pass still uses the
director’s mesh. Fine topology at every intermediate, CPU deformation,
one shadowed sun and seek rebuild cost remain open issues.
