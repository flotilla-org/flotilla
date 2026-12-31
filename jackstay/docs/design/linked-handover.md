# Linked hand-over

A source linked into its viewer's program hands frames over with no socket,
shared memory or copy. It draws into images the host allocated on the viewer's
GPU device. This is a second form beside the transports, for a source that is
trusted and always built in; a source in its own process stays the form for
anything that may crash or is not ours.

## Shape

```text
viewer ── Session, Route::Linked ── Pool of images ── js_linked_host ──▶ source
                                                 ◀── js_linked_source ──
```

- [`jackstay_linked.h`](../../crates/jackstay/include/jackstay_linked.h) is the
  contract, and the only thing a source in C needs. Its comments are normative.
- `jackstay-frame` mirrors the tables (`linked::abi`) and wraps them: `Source`,
  `LinkedSource`, `Host` and `Image` for a source in Rust, and
  `LinkedSource::from_table` for a host given a C one. A Rust source draws on a
  thread of its own, and a panic in it is reported as a failure.
- `jackstay::linked` is the host's pool. `Images` allocates on one device:
  `native::macos::linked::MetalImages` for Metal, and memory in the tests.
- `jackstay::consumer::Linked` runs a source as a session's route.
- `jackstay-wgpu` draws with wgpu.

`FrameInfo` (`jackstay-frame`) describes a frame in both forms. The transports'
`FrameDescriptor` keeps its layout, as it is what crosses processes, and
`FrameDescriptor::info()` derives the shared description from it.

## An image's life

`begin` lends a free image to the source; `publish` or `discard` gives it back.
A published one waits in the session's one-frame mailbox, is taken by the
viewer, and is free again when the viewer's release timeline reaches the value
the viewer released it with. A later frame replaces an untaken one. The pool
lives as long as any held frame, so stopping the source or the session changes
nothing for the viewer that still reads one.

A new size starts a generation at once. `begin` and `publish` for an earlier one
answer `STALE`, the untaken frame of the old size is dropped, and the images of
the old size go as they fall free. One the source is drawing stays valid until
the source publishes or discards it, or has stopped.

With no image free, `begin` answers `HOLDING_LIMIT` and the host repeats the
request when one is released. A frame is never waited for on the viewer's side.

If a release can never be observed (the timeline fails), the image stays
held. Reusing it could show the viewer a half-drawn frame.

## Readiness

| Queue | The image carries | The viewer |
|---|---|---|
| the viewer's own, `host.queue` set | no signal (`QueueOrder`) | submits its reading after taking the frame |
| the source's, `host.queue` null | an event and value (`Signal`) | waits for it on the GPU |

Each image has its own event, so values rise for each image alone and a source
may finish images out of order.

## Failure

A source that calls `failed`, refuses to start or panics is stopped. The session
shows disconnected and the reason in `State`, and the source stays stopped until
the viewer asks for it again with `Session::connect`. Requests for frames, a new
size, and hiding and showing the view are not asking. A separate source that
goes is still reconnected to by itself: its failure is outside this program. A crash of a linked source is a crash of
the program.

## Tests

`crates/jackstay/tests/linked.rs` runs the contract on every system with images
in memory, and shows a separate process with the same viewer code.
`tests/linked_c.rs` runs a source in C
(`src/native/c_linked_source.c`, which includes the header alone).
`crates/jackstay-wgpu/tests/linked.rs` checks pixels on Metal, with the source on
its own queue and on the viewer's.

## Not here

Loading a source at run time, wider colour formats, Windows and Linux images,
scaling, and sending a linked source's frames over a network.
