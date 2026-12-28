# Consumer sessions

`jackstay::consumer` is a viewer's connection to one source: it opens the link,
negotiates tracks, attaches media, forwards input and affordances, and keeps a
one-frame mailbox the viewer drains at its own pace. Wheelhouse uses it behind
its `wh_js_*` C facade (`wheelhouse/crates/wheelhouse-ffi/src/jackstay.rs`);
Porthole uses the link and track selection for its own captures. There is one
copy of each rule here; the C that used to hold them is gone (#5118).

## Shape

`Session::start(Config)` spawns two workers and returns at once.

- **Media worker.** One *incarnation* per connection: open the route, set up a
  path (CPU frames, native import, or native read-back), post frames until the
  producer goes or the viewer stops, then reconnect after a short delay (a
  linked source instead waits for `connect`). The
  incarnation's `Drop` is the common epilogue: cancel any wait, release the
  mailbox frame if the viewer never took it, retire release timelines once no
  held frame uses them, forget affordances and close an input track offered
  on the media link.
- **Input worker.** Connects the separate input endpoint, if any, and forwards
  queued events; a reset from the producer bumps `input_epoch` and drops the
  queue.

For a CPU preview, `Session::start_with_cpu_limits` can bound the mapped
arena per connection, the dimensions copied to the mailbox and the minimum
time between acquisitions. Oversized arenas fail setup or replacement.
An oversized frame ends the attachment. Between copies the worker releases
its lease and waits for the acquisition deadline, a presentation change,
navigation, reconnect or stop. External disconnects can take up to the
chosen interval to observe. These limits do not apply to native imports.

A viewer whose grant covers a single established media attachment calls
`Session::stop_on_disconnect()` before `connect`. Initial setup failures can
still retry. Once setup has succeeded, losing that attachment retires the
session and discards any untaken frame. The caller needs a new session for a
replacement. This policy does not authenticate the first process at a name.

A viewer can also call `require_frame_progress(first, interval)` once before
connecting. Its clock starts there and advances on each CPU or native mailbox
admission, including images superseded before the viewer draws. Publisher
timestamps do not control this clock. The viewer uses `snapshot_with_timeout`
to schedule its next wake and stops the session at zero. A gap reaching
either bound permanently closes delivery, even if a frame arrives before
that wake is handled. This does not start a timer thread.

The viewer calls `snapshot(&mut State, take, after)` once a frame. It fills a
caller-owned `State` (fixed buffers, `Copy`) and, when asked, takes the mailbox
frame newer than `after`. `State::frame_pending` says a frame is still waiting
after this snapshot, so a viewer that declined one (not drawn, not admitted)
knows to ask for another redraw without polling. Neither snapshot nor taking
a frame allocates.

## Routes

| Route | Link | Then |
|---|---|---|
| `Link { handshake: true }` | Local Endpoint | v3 track handshake, then CPU setup on the video track |
| `Link { handshake: false }` | Local Endpoint | the native loop gets the raw link (D3D11) |
| `Attach` | Local Endpoint | an application exchange (Porthole's attach), then the track handshake |
| `Linked` | none | the source is in this program: see [linked hand-over](linked-handover.md) |
| `Service` | none | the native loop connects its own service (macOS Mach); the session opens the control link |

The handshake runs on every route that has a link, including after Porthole's
attach reply: Porthole's server has performed it there since its track-handshake
change, and Wheelhouse's earlier C path skipped it.

`State::path` says which form is running. The viewer's code is the same for
all of them but in one respect: a linked source draws only when asked. It is
asked for a frame when it is first shown, shown again or resized, and the
viewer asks for each other one with
`Session::request_frame(source_time_ns, budget_ns)`. The other routes ignore
that call, so a viewer can make it whatever it shows.

## Native media

GPU work stays with the viewer: a `NativeMedia` runs one incarnation on the
media worker and talks back only through `Incarnation` (`stopping`,
`post_native`, `post_pixels`, `register_timeline`, `setup`, `wait_ready`,
`tick`). Wheelhouse's D3D11 and Metal loops are C, reached through the
`wh_js_run_*` hooks. A posted native frame moves into the mailbox; the viewer
gives it back with `release` and a release value for the incarnation's
timeline.

## Allocation

Per-frame calls on either side (snapshot, take, release, post, `stopping`,
`tick`) allocate nothing; `wheelhouse-ffi/tests/jackstay_allocations.rs`
counts them. CPU frames are copied into a `malloc` block the viewer frees.
