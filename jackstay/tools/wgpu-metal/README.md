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
3. Call Targets::publish with the producer, timestamp and a closure that
   submits the entire image on that queue before returning. Clear or overwrite
   every pixel. Never keep a view, defer the submission, or write through a
   second queue. These are safety obligations of the unsafe call.
4. A busy pool can return Dropped without calling the closure. Drive simulation
   from the source clock. On an error retire the publisher. On device change
   drop Targets and recreate it with the new device and queue.

The adapter retains each IOSurface used for a cached texture. It replaces
the wrapper when the surface changes even if the slot number repeats.
Drop the cache when retiring a pool to promptly release any unused slots.
For another Metal renderer, NativeArenaProducer::render_into accepts the
same kind of scoped submission and needs the live MTLCommandQueue pointer
back. The arena owns claims, reader retirement and timeline values. The shim
appends a signal command buffer on the renderer queue, ordered against the
previous producer value. No CPU wait or pixel copy is required. The timeline
signal uses a second submission and cannot diagnose failed GPU work.

Do expensive preparation outside publish. The closure runs under the
producer lock. Keep connection setup, scheduling, visibility, scene state
and recovery outside this adapter.

## Check publication without a host

On macOS with Metal, run this from the repository root. It builds a
temporary client against this checkout with its own dependency resolution.
The [tests](publication.rs) submit two 16×16 attachment clears and a separate
pair of compute writes to storage textures. Each test drains
the ordered queue, checks both timestamps and readiness signals, samples
every pixel through a consumer and checks shutdown. It uses no capture,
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
CPU without wgpu. They inject a timeout and a failed write, reject stale
and out-of-order tickets, and exercise the last representable cursor.

```bash
cargo test --locked -p jackstay --lib fake::publication
cargo test --locked -p jackstay --lib prepared_successor_cannot_wrap
```
