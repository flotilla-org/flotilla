# Native video tracks in v3

Status: proposed (31 December 2026). Step 1 of [Order](#order), forms in the
handshake with only `cpu` served, is built (ABI 0.22, renamed to `js_` in 0.23).
Step 2 is built:
- the CPU mirror (`acquisition::mirror`) and the doorbell on D3D11 setup;
- the cross-platform `acquisition::video::Video` that `jackstay-producer`
  serves, with the doorbell for CPU frames too;
- device loss as an `updated` video notice (`Source::replace_video`);
- on Windows, borrowed publish and adopted slots
  (`native::windows::publisher::D3d11Publisher`,
  `NativeArenaProducer::render_into`), which WGC capture also publishes
  through, and `capture_item_for_visual`;
- `jackstay-wgpu`'s `slots` on Windows: wgpu on Direct3D 12 renders into the
  D3D11 arena's shared slots and signals its shared fence.

macOS and Linux implement `Video`, borrowed publish and their adopted slots
in step 3, alongside their native forms.

The [v3 track handshake](track-handshake.md) carries video only through the
[CPU arena](acquisition-cpu-setup.md). Yet Jackstay already shares GPU frames on
macOS and Windows: IOSurfaces with an `MTLSharedEvent` over XPC
([native setup](acquisition-native-setup.md)), and D3D11 NT-handle textures with
a shared fence over a named pipe ([D3D11](acquisition-d3d11.md)). On Linux it
shares dmabufs through the older attach path (`native/linux.rs`). These native
paths all sit outside the handshake. So any consumer that needs input,
affordances or the clock as well as video gets CPU frames. A web View, for
example, does: a GPU-rendered page is read back to the CPU and uploaded again.

This design makes GPU sharing the normal form of a v3 video track on every
platform, with CPU as the fallback. Platforms differ only in their handle types
and transports. Discovery, the offer, selection, admission, the clock, the
doorbell and the producer scaffolding are shared. It supersedes the scope of
[#132](https://github.com/flotilla-org/jackstay/issues/132).

## Terms

- **Form:** how a video track's frames reach a consumer. The forms are `cpu`,
  `d3d11`, `iosurface` and `dmabuf`. A form names a handle family and its
  synchronisation, never a capture method.
- **Zero copy:** the consumer samples the producer's pool texture directly.
  There is no CPU readback and no copy on the consumer's side; readiness and
  release go through shared fences or events. Producers whose engine lends its
  own buffers still make one GPU copy into the pool, because the engine gets its
  buffer back. Windows.Graphics.Capture (WGC) frames and CEF's
  `OnAcceleratedPaint` work this way, as `WgcCapture` and the macOS CEF spike
  already do. Producers that can render into the pool's textures make no copy
  at all, as [`jackstay-wgpu`'s `slots`](../../crates/jackstay-wgpu/README.md)
  already does on Metal.

## The offer

A video track's descriptor is no longer empty. It is a CBOR map:

```
{ "forms": [
    { "form": "d3d11", "adapter": h'<LUID, 8 bytes>', "formats": ["bgra8"] },
    { "form": "cpu", "formats": ["bgra8"] } ] }
```

- `forms` lists, in the producer's order of preference, what this incarnation
  can serve. It always ends with `cpu` unless the host can't serve CPU at all.
- Per form:
  - `d3d11`: the adapter LUID, because a texture is only importable on the
    adapter it lives on.
  - `iosurface`: nothing; IOSurfaces cross GPUs on one Mac.
  - `dmabuf`: the DRM render node's `dev_t` and the format and modifier pairs
    it can allocate.
  - `formats`: the pixel formats; `bgra8` and `rgba8` today.
- Unknown keys and unknown forms are ignored, as everywhere in v3. A consumer
  skips a form it can't import.
- In C, the descriptor crosses as a typed `js_video_descriptor` in
  `js_track_offer.video`, never as bytes, as `js_audio_descriptor` does.

An offer advertises a form only if this connection's transport can move its
handles (see [Transports](#transports)). On a Unix socket on macOS, the offer is
`cpu` only.

## Selection and admission

- A video `Selected` gains an optional `form`. A consumer that sends none gets
  `cpu`, which is today's behaviour.
- **admitted** echoes the `form` actually served. A host may still refuse a
  selected form, for example after a device loss between offer and selection.
  The refusal is `unavailable`; the consumer reselects late with another form,
  or gives up if video was required.
- Compatibility follows from v3's unknown-keys rule. An old host ignores `form`,
  serves CPU and echoes nothing, and the consumer reads the absent echo as
  `cpu`. An old consumer never sends `form`. Nothing needs a magic bump. The
  ABI minor version moves for the new C fields.

After **admitted** and the input, affordances and tracks channels, the media
stream continues into the selected form's setup:

| Form | Setup on the media stream | Today |
| --- | --- | --- |
| `cpu` | `serve_cpu_with_doorbell` | unchanged |
| `d3d11` | `serve_d3d11`'s `attach`, `configuration`, `register_release` (its `describe` is answered by the offer) | exists outside v3 |
| `iosurface` | the XPC arena setup of `native/macos/xpc/arena.rs` | exists outside v3 |
| `dmabuf` | an arena setup over SCM_RIGHTS, to be written (see [Linux](#linux)) | an older attach path |

Admission uses the kernel-observed peer that the transport recorded at accept,
as now. No request names a process.

## One incarnation, one doorbell, one clock

Native forms join the incarnation's doorbell. The arena rings video's bit on
new frames, reconfiguration and closure, whatever the form. The offer's clock
applies to native frames as it does to CPU frames: producers stamp host time at
publish.
Reconfiguration (resize, format change, device loss) stays inside the form's
own setup (`configuration` on D3D11, the `ConfigurationDescriptor` on XPC),
signalled through the doorbell.

A device loss on the producer side is an **updated** notice for the video track
whose descriptor drops or changes the GPU form. The video channel is fixed at
admission, so the consumer reselects by reconnecting: the admitted form keeps
serving the old publication until the producer stops it, and its existing
mappings stay valid until it drops them, as for a removed track.

## Several consumers, several forms

One publication may have, at once, a Wheelhouse consumer importing `d3d11`, a
second consumer on another adapter, and `jackstay-net` sending to another
machine. The latter two need `cpu`. The producer publishes once into its native
pool, and Jackstay keeps the rest shared:

- **CPU mirror.** While any `cpu` consumer is admitted, the arena copies each
  published native frame GPU→CPU into a CPU arena and serves that. The copy is
  a staging copy and map on D3D11, a blit on Metal, and a buffer copy on
  Vulkan. No source writes a readback path of its own. With no `cpu` consumer
  admitted, nothing is copied.
- **A CPU-only producer** offers `cpu` only. GPU consumers upload, as today.
- **Cross-adapter** D3D11 is never imported across adapters (jackstay#22). A
  consumer on another adapter selects `cpu` and so takes the mirror.

## Producer scaffolding

Sources should not copy and paste GPU publication. `jackstay-producer` gains
native video beside its CPU `Frame`:

- **Borrowed publish.** The producer hands Jackstay a frame it only borrows:
  - an `ID3D11Texture2D` on Windows, opened on the backend's device (a WGC frame
    surface, or a CEF shared handle through `OpenSharedResource1`);
  - an `IOSurface` or `MTLTexture` on macOS;
  - dmabuf planes and a modifier on Linux.

  Jackstay copies the region into a free slot, signals the fence and rings the
  doorbell. The call returns once the copy is submitted, or, where the engine
  needs its buffer back intact (CEF on macOS), once it has completed.
- **Adopted slots.** A producer that can render into the pool reserves a
  writable slot, renders, and signals. This generalises `jackstay-wgpu`'s
  `slots` beyond Metal. On Windows a slot is lent with its texture, shared
  handle and the readiness fence's value. A renderer on the arena's own D3D11
  context lets Jackstay signal. One on another queue, such as wgpu on
  Direct3D 12, waits there for the preceding frame's value and then signals
  its own, so readiness completes in frame order whichever queue wrote each
  frame. Jackstay queues a wait for it before its own later copies.
- **Capture helpers.** `capture_item_for_visual` (a Windows.UI.Composition
  visual, as a WebView2 composition controller exposes) beside
  `capture_item_for_window`. `WgcCapture` becomes one user of borrowed publish
  rather than its own publication path.

The `Producer` trait keeps one shape. `frame()` may return a CPU frame or
report that it published natively. Input, affordances, geometry and capability
gating are unchanged.

## Transports

`local::Transport` has one variant, `LocalStream`: a Unix socket, or a named
pipe on Windows. It gains `Xpc`, for macOS only.

- **Why XPC.** Mach ports, which IOSurfaces and `MTLSharedEventHandle` need,
  can't cross a Unix socket. XPC is therefore the transport for GPU forms on
  macOS.
- **Byte stream.** The v3 bytes travel unchanged as XPC data messages, so the
  handshake, framing and session state are the same code on every transport.
- **Channels.** Input, affordances and tracks channels, and CPU payloads, travel
  as file descriptors wrapped in XPC objects: the same socketpair ends as on
  Unix. Surfaces and events travel as their XPC objects through
  NSXPCConnection coding, as the native setup does now.
- **Peer identity** comes from the connection's audit token. That is sturdier
  than a socket's peer PID, which the arena's `attach_process` needs. The
  process is resolved from the token, not from any request.
- **Other platforms.** Windows and Linux keep `LocalStream`. Named pipes carry
  D3D11 handles by duplication into the verified peer, and Unix sockets carry
  dmabufs by SCM_RIGHTS.

### Rendezvous on macOS

A Local Endpoint on a socket is found by its derived path. An XPC endpoint
isn't: a Mach name needs a launchd job, and an anonymous endpoint can only
travel over an existing XPC connection. Rendezvous sits behind its own seam:

```rust
trait Rendezvous {
    fn register(&self, endpoint: &Endpoint, listener: XpcListenerEndpoint) -> Result<Registration>;
    fn lookup(&self, endpoint: &Endpoint) -> Result<XpcListenerEndpoint>;
}
```

- **The first implementation is `portholed`.** It already holds a launchd
  `MachServices` name, the one `XpcArenaServer::start_named` serves.
  - A producer registers its anonymous listener under its Local Endpoint's
    scope and name.
  - Registration lasts until the producer's connection to `portholed` drops.
  - `portholed` admits same-user peers by audit token.
- **Rendezvous is only an introduction.** It authorizes nothing: hosts still
  route and authorize after connecting, as on any transport. The consumer's
  trust in the producer is the same unsafe boundary that
  `ConsumerGrant::from_parts` records now.
- **Later implementations** can sit behind the same seam without touching
  transports or the handshake: private launchd jobs per producer, or a
  Wheelhouse-hosted service. Launchd jobs also bring `ProcessType=Interactive`,
  which the macOS CEF spike needed for steady 60 fps.
- **Without `portholed`**, an endpoint falls back to `LocalStream`, and its offer
  is `cpu` only. A consumer that needs a GPU form reports that rendezvous is
  unavailable.

Not chosen: a socket handshake that names an XPC endpoint for the media stream
alone. It splits one incarnation across two connections that must be bound by
a ticket, and it doubles the lifetime cases (one connection drops, the other
doesn't). A whole session on one XPC connection keeps v3's single-connection
model.

## Platforms

### Windows

- **Native arena:** `D3d11FrameBackend`, which exists.
- **Setup:** `serve_d3d11` behind the handshake. `describe` folds into the offer
  (adapter LUID, shared-fence support). `attach` follows **admitted**.
- **Consumers:** Wheelhouse already draws D3D11 (`MEDIA_D3D11`, today
  `handshake: false`). Its web route selects `d3d11` when the offered LUID
  matches its render adapter, and `cpu` otherwise.
- **Producers:** `WgcCapture` moves onto borrowed publish.
  - The Luchs WebView2 engine runs inside `luchs.exe`. It captures its
    composition controller's visual through `capture_item_for_visual`. WebView2
    already isolates pages in its own processes.
  - Porthole's preface-based native attach (`exchange_native_attach`) becomes a
    v3 offer with forms.
  - CEF later uses borrowed publish of its shared texture.

### macOS

- **Native arena:** `MacosFrameBackend` with the XPC arena setup, which exists.
- **Transport:** `Transport::Xpc`, with rendezvous through `portholed`.
- **Consumers:** Wheelhouse's Metal path, which today goes through a private
  Mach service (`macos_service`), moves to v3 with the `iosurface` form.
- **Producers:**
  - The CEF spike's IOSurface blit moves into borrowed publish, so its private
    Mach service goes.
  - Porthole's bridge egress over XPC gets offers and selection (the rest of
    #132).
- **Open: WebKit.** The Luchs WebKit helper captures with `takeSnapshot`, which
  is CPU. No public offscreen GPU path for `WKWebView` is known. GPU web pages
  on macOS may therefore come from CEF, or from ScreenCaptureKit with its
  permission. This doesn't change the design, only which engine uses it.

### Linux

To be built by a separate crew. Linux has dmabuf capture (PipeWire, DRM,
Vulkan in `native/linux`) on the older `NativeFrameBackend` attach. It has no
`ArenaNativeBackend`. The work:

- **`ArenaNativeBackend` for Vulkan.**
  - The pool is exportable images: `VK_EXT_external_memory_dma_buf` with
    `VK_EXT_image_drm_format_modifier`, at modifiers the offer names.
  - Readiness and release are timeline semaphores exported as sync files, or
    as opaque fds where sync files fall short. This is a decision for the crew,
    recorded in an ADR.
  - The usual byte bound for preflight.
- **The `dmabuf` setup** over SCM_RIGHTS on the media stream. It mirrors the
  D3D11 sequence: attach, configuration, release registration. It reuses
  `LinuxFdTable` and the fd-index validation that exists today.
- **Moving the older attach.** `PipeWireNativeBackend` and the synthetic
  backend move onto borrowed publish. The older attach path is then retired.

Wayland and X11 differ only at the edges, so most of this is shared. The
`dmabuf` form, the arena and the setup depend on DRM and Vulkan, not on the
display server. The differences:

- **Capture.** Wayland uses the PipeWire screencast portal and X11 uses
  XComposite with DRI3 pixmaps. Both are sources feeding borrowed publish.
- **Presentation.** A consumer imports dmabufs on its own Vulkan or EGL device,
  whichever server it presents to.
- **Input** injection for a desktop source differs (libei and portals versus
  XTest). It already belongs to the input executor, not to this design.

## C ABI

- `js_track_offer.video`: `js_video_descriptor`, with a bounded array of
  `js_video_form` entries (form, formats, and the adapter LUID, render node or
  modifier list per form).
- `js_track_selection.form` and `js_track_admission.form`.
- After admission, the form's existing consumer entry points:
  - `js_cpu_consumer_*` on the connection;
  - `js_acquisition_d3d11_*`;
  - the XPC acquisition entry points;
  - a new dmabuf set.

  Each takes the admitted connection rather than opening its own. Their
  per-form `describe` and `attach` calls lose their standalone forms once the
  ported consumers no longer use them.
- `JS_ABI_VERSION_MINOR` moves (from 23 today).

## Users to move

| User | Change |
| --- | --- |
| Wheelhouse | web and Jackstay Views select a GPU form; `MEDIA_D3D11` and `macos_service` routes fold into v3 |
| Luchs | WebView2 engine (Windows) and CEF engine publish natively; the WebKit helper stays `cpu` |
| Porthole | Windows native attach and macOS bridge egress become v3 offers with forms |
| Katzensteg | none beyond the ABI bump (it serves `cpu`) |
| `jackstay-net` | selects `cpu` (an encoded form is a separate design) |
| SDL reference viewer | selects `cpu`; the D3D11 reference viewer selects `d3d11` under v3 |

## Order

1. **Forms in the handshake.** Descriptor, selection and admission, the C types
   and contract tests on all three platforms, with only `cpu` served. Behaviour
   is unchanged. This step is shared by all the later ones.
2. **The pieces shared by every platform's native form:** CPU mirror, native
   doorbell, device-loss updates, and borrowed publish and adopted slots in
   `jackstay-producer`.
3. **Native forms, in parallel:**
   - Windows `d3d11` (with Wheelhouse's web route and WebView2 in Luchs);
   - macOS `Transport::Xpc`, `portholed` rendezvous and `iosurface` (with
     Wheelhouse's Metal route and CEF's blit);
   - Linux `dmabuf` (the crew's).
4. **Retire the routes outside v3:** standalone `serve_d3d11` attach, the
   private Mach service, Porthole's prefaces, and the older Linux attach.

## Verification

- **Contract tests** run on every platform. They cover:
  - each offered form selected, refused and reselected;
  - old consumers and old hosts on either side;
  - the CPU mirror with mixed consumers;
  - device loss as an update;
  - teardown with leases outstanding.
- **Live tests** per platform publish a moving pattern through borrowed publish
  and check byte-exact frames, as the existing native arena tests do. They run
  on Windows on beaufort (local display, not RDP), on a logged-in Mac, and on a
  Linux GPU runner.

## Open questions

1. Linux synchronisation: sync files or opaque semaphore fds (the crew's ADR).
2. Whether `portholed` registration should also carry the producer's
   code-signing identity, so a consumer can check it before trusting shared
   memory.
3. Whether a consumer may hold two forms of one track at once, for example
   `d3d11` for display and `cpu` for a recorder. The proposal says no: use two
   incarnations.
4. Whether an encoded form (H.264, AV1) belongs in `forms` for `jackstay-net`,
   or in its own track kind.
