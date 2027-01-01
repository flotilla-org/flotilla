# Daemons and clients speak a compact format with a written contract

Status: accepted, 2027-01-01, for [#437](https://github.com/flotilla-org/cleat/issues/437). Follows the format decision of [wheelhouse#430](https://github.com/flotilla-org/wheelhouse/issues/430).

Packets (protocol 16 and before) are postcard values of Cleat's own Rust types. Every cell carries its whole style, every view scrolls by asking the daemon for a frame, and a client in another language has nothing to read but the Rust. Each new right or field needed another opt-in flag.

## Decision

1. **A new format, protocol 17, agreed as the connection opens.** A client lists the protocols it speaks in its `/connect` body. A daemon that has one answers `Upgrade: cleat-packet/2`; an older one passes over the list and answers with packets. Messages are CBOR maps in the profile of flotilla's ADR 0063, framed and limited by `flotilla-cbor`. [`compact.cddl`](../../crates/cleat-protocol/src/compact/compact.cddl) is the contract, and tests hold both ends to it.
2. **Rows are lists of runs, and a style is sent once.** A run names its style by number. The daemon drops a style no longer in use and says so. A part of a frame that did not change is left out, and rows that only moved are copied from where the client has them.
3. **History is kept by the client, by position.** Rows are counted from the first the history ever had, so a position stays true while rows are evicted. The history has an id, and a clear, a reset, another width or another screen gives it a new one: no row kept under the old id stands. Clients ask for ranges and scroll through what they have. The daemon still draws what rows alone cannot show (images).
4. **Typing and sizing are separate rights.** A view may watch, type, or type and size. Every change of a right, or of whether its size counts, is told to the client.
5. **A silent client loses its say in the size, and only that.** A client says that it is there every 5 seconds. After 15 seconds of silence its size does not count, until it is heard again.
6. **A connection may state its limit**: which sessions, and the most it may do in them. The daemon keeps it on every open, every request for a right, and when a session's tags change. A limit it cannot read refuses the connection; an older daemon would pass over it, so a client with a limit asks in a way that only a daemon with this format answers.
7. **Refusals have a reason** from a closed set, which the client puts into words.
8. **Opens and changes carry the hosting epoch** the client believes in ([#274](https://github.com/flotilla-org/cleat/issues/274)). Another host refuses them as `stale_holder`.
9. **Both ends say what they speak** ([#432](https://github.com/flotilla-org/cleat/issues/432)). A directory entry has the newest protocol of the process with the session, which a client can compare before it opens anything; a refusal says `client_too_old` or `daemon_too_old` for one that did not.
10. **One place on each side knows that there are two formats**: `cleat-client`'s `speech.rs` and `handshake.rs`, and the daemon's `session_line.rs`. Everything else has messages.

## Considered options

- **Shrink the packets.** Rejected: postcard has no field names, so each change is a version, and other languages would still have no contract.
- **Integer field names**, as in October's prototype. Rejected: text names cost little once styles and unchanged parts are gone, and can be read in a capture.
- **Number history rows from the screen up.** Rejected: every line of output would renumber what a client keeps.
- **Close a silent client's connection.** Rejected: a laptop that wakes would have to attach again, and only its size did harm.

## Consequences

- One recording, 8.9 MB of terminal output in 186 frames, is 2.7 MB in this format and 24.8 MB in packets. `tests/formats.rs` plays recordings through both and compares every screen.
- Packets stay until no daemon or client needs them (`cleat-packets` in flotilla's `docs/compatibility-shims.md`). They are a Cargo feature, which browser and phone builds leave out; those refuse an older daemon as `daemon_too_old`.
- `cleat attach`, `watch`, `packets` and activity subscriptions still speak packets, and move before the packets go.
- The limit is the connection's. It does not cover the daemon's other HTTP requests, so whoever hands a limited connection to someone must not hand them the socket.
- An older client cannot say that it is there, so its size counts for as long as its connection stays open. The same holds for a session still in an older process that has only packets.
