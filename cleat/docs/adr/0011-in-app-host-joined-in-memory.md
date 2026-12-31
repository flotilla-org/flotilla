# An app's own terminals are reached through the client, joined to a host in memory

Status: accepted, 2026-12-31, for [#436](https://github.com/flotilla-org/cleat/issues/436). A first trial of parts that run either linked into one program or over a connection, agreed on 27 December 2026.

A terminal that an app ran itself used to have its own path through the C interface: no views, roles or reconnecting, and a branch in most functions. Every feature was written twice or was missing in one place.

## Decision

1. **One client.** `cleat-client` reaches an app's own host as it reaches a daemon. The host (`session_in_app.rs`) answers the same messages with the daemon's own per-client code, so attachments, views, roles, scrolling, history and clipboard are written once.
2. **Messages are the seam, and only a connection encodes them.** `Connection` has two peers: a stream, whose bytes are encoded and decoded, and a joined host (`transport::Host`), which takes and gives `ClientMessage` and `DaemonMessage` values. The client's logic doesn't know which it has.
3. **Large contents are shared, not copied.** A row's cells are an `Arc` (`RowCells`), and an image arrives as `DaemonMessage::SharedImage`, which holds its bytes. A connection encodes the cells as before and never carries a `SharedImage`. The wire format is unchanged.
4. **A session is moved by carrying its attachment** from one connection to another, with its views, so a host's handles stay valid.
5. **The bytes come from a source** (`host/source.rs`). A system PTY is the one there is. A program built into the app, where the system allows no other, can be another.

## Considered options

- **Encode in memory too.** One kind of peer instead of two, but every key and row would be encoded and decoded in one process.
- **Call the session directly for the common cases** (typing, the live grid). Rejected for now: it is the second path again. The messages cost a few microseconds a key, measured with `examples/inapp_terminal.rs`, which stays to repeat the measurement on another machine or to judge a faster path. A faster path can be added behind `transport::Host` if a part needs one.

## Consequences

- An app's sessions share one host thread, as a daemon's do, besides a thread each. A key and its answer each cross it.
- A session whose terminal engine has no screen reports `CLEAT_SESSION_CLOSED` in the app, as it does from a daemon.
- An app's session stays, streaming its last screen, after its program exits. Its owner ends it by destroying the handle.
