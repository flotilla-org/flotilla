# crossterm 0.29.0, patched

The source of crossterm 0.29.0 from crates.io, without its examples, its tests'
dependencies and the feature list in its docs (`document-features`, which reads `Cargo.toml` from the
compiler, where Buck2 does not put it).
The root `Cargo.toml` puts it in place of the registry's through `[patch.crates-io]`.

As released, `event::poll` and `event::read` never return once the terminal is gone: the source
reads end of file (or `EIO`) in a loop, at full CPU, whatever the timeout (flotilla-org/flotilla#6099).
`use-dev-tty` and crossterm's main branch do not handle it either. The changes are each marked
`flotilla:` in the source:

- `src/event/source/unix/mio.rs`: end of file is an `UnexpectedEof` error, and a failed read is its
  error. Part of an event goes back to the poll for the rest, where it blocked in a second read.
- `src/event/stream.rs`: the stream's thread stops waiting on an error, and the stream yields it.
- `src/cursor/sys/unix.rs`: `cursor::position` returns an error where it asked again for ever.

Upstream: crossterm-rs/crossterm#793 (the report), and #1067, #1165 and #1196 (fixes not merged).
Delete this directory and the `[patch.crates-io]` entry once a release has one of them.
