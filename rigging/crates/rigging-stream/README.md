# rigging-stream

The shared `RawStream: AsyncRead + AsyncWrite + Unpin + Send` trait and
`ByteStream = Box<dyn RawStream>` alias, seeded from drydock-transport at
`b076dbea24883af99356410c14cff40f44b9fd8a`. Tender and drydock can reexport these
types directly. Stream routing, framing, connection identity and transport
ownership stay with consumers. `rigging-ssh` exercises the types against real
OpenSSH channels, including half-close and backpressure.

`local` holds Local Endpoints for this account alone: `LocalListener::bind`
and `local::connect`. On Unix it is a socket made 0600, which belongs in a
private directory. On Windows it is a named pipe owned by this account's
SID, whose access control grants that SID everything and nobody else
anything, which refuses clients on other machines, and which is created as
the pipe's first instance, so a name anyone already holds fails with
`AddrInUse`. A listener keeps two instances waiting, so a client that does
not retry a busy pipe still finds one; `local::connect` tries a busy pipe
again for about a second. A client refuses a pipe another account owns,
since anyone may create a name first, and lets the server identify it but
not act as it. A pipe has no half-close: shutting down a stream's writes
closes that end, so whoever is at the other end sees it go, and nothing
the other end sends after that is read.
