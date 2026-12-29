# Drawing a Jackstay source's frames with wgpu

`jackstay-wgpu` draws into a frame's own memory, with no copy, for both forms of
source. It uses wgpu 31.0.1 and Metal; on other systems it is empty so far.
Jackstay itself has no wgpu dependency. Scenes, pacing and connection setup are
the source's.

- [`linked`](src/linked.rs): a source linked into its viewer's program draws into
  the host's images.
- [`slots`](src/slots.rs): a source in a process of its own draws into its
  transport's slots.

## A linked source

1. In the closure given to `LinkedSource::new`, open wgpu with `Gpu::open(&host, ..)`.
   It uses the host's device, and its queue when it shares one.
   `Gpu::arrangement` says which queue the source got. A device wgpu does not
   offer is an error: there is no fall back to another device.
2. Keep one `Images` for that `Gpu`. In `Source::draw`, call `Images::draw` with
   a closure that encodes the whole frame and returns its command buffers. It
   submits them with the image's ready signal, and the wrapper then publishes.
3. Draw every pixel, and keep no view of the texture after the closure.

On a shared queue, submission order takes the place of a signal: the viewer
submits its reading after it has taken the frame. Metal gives a queue room for
64 command buffers unless its maker asks for more. wgpu assumes 4096, so a
source that keeps many in flight on a small queue can wait inside Metal.

## A separate source

1. Create the existing NativeArenaProducer with MacosFrameBackend and
   single-plane Rgba8Unorm surfaces. Set the colour space for the pixels
   actually being written. The target view does no implicit sRGB encoding.
2. Keep one Targets per device and queue. Choose Targets::new for a compute
   storage texture or Targets::render_attachments for a render pass.
3. Wrap the producer in an `Arc<Mutex<_>>` and create one `RenderPipeline`.
   Call `Targets::enqueue` with that pipeline, a timestamp and a closure
   that submits the entire image on the same queue before returning.
   Clear or overwrite every pixel. Never keep a view, defer submission or
   write through a second queue. These are obligations of the unsafe call.
4. A busy pool can return false without calling the closure. Advance the
   simulation from the source clock. True means submitted. The worker
   publishes in order after the Metal event signals, with up to two private
   writes outstanding. Call `drain` for a publication barrier before changing
   queues. Dropping the pipeline cancels any pending waits and can close the
   producer. Retire the publisher after an error. Recreate Targets when
   changing devices.

## Choosing when the descriptor becomes visible

- `enqueue` overlaps two writes. `publish_completed` waits for a single
  signal on the calling thread with the producer mutex released. Neither
  path sets a GPU deadline. A stalled device can block drain or a synchronous
  caller indefinitely.
- `publish` advertises a descriptor immediately after submission. Use only
  with readers that wait on the supplied fence value before sampling.
  A `Budget` can limit outstanding queue submissions. Call `admit` before
  locking the producer and `submitted` for each submitted index. The caller
  chooses its admission timeout. Timing out leaves that index charged.
- `output` wraps a fresh RGBA8 IOSurface for a separate staging pass.
  Complete the write before handing the surface to another queue.

The adapter retains each IOSurface used for a cached texture. It replaces
the wrapper when the surface changes even if the slot number repeats.
Drop the cache when retiring a pool to promptly release any unused slots.
For another Metal renderer, NativeArenaProducer::render_into accepts the
same kind of scoped submission and needs the live MTLCommandQueue pointer
back. The arena owns claims, reader retirement and timeline values. The shim
appends a signal command buffer on the renderer queue, ordered against the
previous producer value. The immediate path needs no CPU wait or pixel copy. The timeline
signal uses a second submission and cannot diagnose failed GPU work.

Do expensive preparation outside publish. The closure runs under the
producer lock. Keep connection setup, scheduling, visibility, scene state
and recovery outside this adapter.

## Tests

```bash
buck2 test //jackstay:jackstay-wgpu-unittest //jackstay:jackstay-wgpu-test-linked //jackstay:jackstay-wgpu-test-publication
```

These need macOS with Metal, and use no capture, display or audio.
[tests/linked.rs](tests/linked.rs) shows a linked source on both queue
arrangements. The GPU holds its drawing until the viewer has submitted its
reading, so the pixels prove the order.
[tests/publication.rs](tests/publication.rs) covers pipelined attachment clears
and compute writes into slots, synchronous completion, and budgeted immediate
publication with a reader fence wait. Each checks two timestamps, samples every
pixel of both 16×16 frames through a consumer and checks shutdown.

In the compute test, red and green encode the column and row. Blue
distinguishes the two frames. This detects swapped axes, stale data and
partially written images. No test exercises physical device loss. The transport tests also run on a
CPU without wgpu. They inject cancellation and a failed write, reject stale
and out-of-order tickets, and exercise the last representable cursor.

```bash
buck2 run //jackstay:jackstay-unittest -- fake::publication
buck2 run //jackstay:jackstay-unittest -- prepared_successor_cannot_wrap
```
