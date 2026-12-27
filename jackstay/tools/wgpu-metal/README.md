# Writing directly into a Jackstay slot

This Mac adapter is a Rust source module for clients using wgpu 31.0.1.
Include [metal_target.rs](metal_target.rs) as a sibling module of your
renderer. The standalone test below lists the client dependencies. Jackstay
itself has no wgpu dependency.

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

## Check publication without a host

On macOS with Metal, run this from the repository root. It builds a
temporary client against this checkout with its own dependency resolution.
The [tests](publication.rs) cover pipelined attachment clears and compute
writes, synchronous completion, and budgeted immediate publication with
a reader fence wait. Each checks two timestamps, samples every pixel of
both 16×16 frames through a consumer and checks shutdown. They use no capture,
display, audio or external publisher.

```bash
(
  set -eu
  client=$(mktemp -d)
  trap 'rm -rf "$client"' EXIT
  cat > "$client/Cargo.toml" <<EOF
[workspace]

[package]
name = "jackstay-metal-smoke"
edition = "2024"
version = "0.1.0"
publish = false

[[test]]
name = "publication"
path = "$PWD/jackstay/tools/wgpu-metal/publication.rs"

[target.'cfg(target_os = "macos")'.dependencies]
jackstay = { path = "$PWD/jackstay/crates/jackstay", features = ["backend-macos"] }
wgpu = { version = "=31.0.1", default-features = false, features = ["metal", "std", "wgsl"] }
objc2-metal = { version = "0.3.2", default-features = false, features = ["MTLDevice", "MTLTexture", "MTLPixelFormat", "MTLResource", "objc2-io-surface"] }
objc2-io-surface = "0.3.2"
pollster = "0.4.0"
EOF
  cargo generate-lockfile --manifest-path "$client/Cargo.toml"
  cargo test --locked --manifest-path "$client/Cargo.toml"
)
```

In the compute test, red and green encode the column and row. Blue
distinguishes the two frames. This detects swapped axes, stale data and
partially written images. Neither test exercises physical device loss. The transport tests also run on a
CPU without wgpu. They inject cancellation and a failed write, reject stale
and out-of-order tickets, and exercise the last representable cursor.

```bash
buck2 run //jackstay:jackstay-unittest -- fake::publication
buck2 run //jackstay:jackstay-unittest -- prepared_successor_cannot_wrap
```
