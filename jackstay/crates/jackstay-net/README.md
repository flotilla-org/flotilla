# jackstay-net

Carries a Jackstay publication between hosts as an encoded stream. The
sending side consumes a local publication and encodes it; the receiving side
decodes and republishes it as a local Jackstay source. The halves run over two
byte streams handed in by the caller; `link` opens them on local stream
sockets.

It holds the platform-neutral pieces moved unchanged from Porthole's
`jackstay-bridge`:

- `wire`: the link framing (fixed header, frame descriptor, op list) and the
  JSON control messages (`Hello`, `CodecConfig`, `ClockPing`/`ClockPong`, ...).
- `clock`: the offset and drift estimator that maps producer timestamps onto
  the receiving host's clock.
- `input_relay`: carries Jackstay input connections over the control stream.
- `host_now_ns`: the host monotonic clock the above stamps against.

`wire` and `input_relay` are Unix-only, as the acquisition arena is.

With the `vp9` feature (off by default; it needs libvpx and pkg-config):

- `vp9`: VP9 in software through libvpx, the baseline codec. A small C shim is
  compiled against the installed headers. All encoder settings are in
  `vp9::EncoderConfig`; the defaults are realtime guesses until the codec spike
  ([#139](https://github.com/flotilla-org/jackstay/issues/139)) tunes them.
- `sender`: attaches to any Jackstay CPU publication as a viewer, through its
  Jackstay endpoint (which checks the publication runs as this user) and the
  v3 track handshake, video only. It converts to 4:2:0 or 4:4:4 as
  negotiated, encodes, and sends over the link. The `jackstay-net-send`
  binary runs it:

  ```text
  jackstay-net-send --source <endpoint name> --listen <link name>
  ```

- `receiver`: decodes and republishes the stream as a local Jackstay CPU
  source (a `jackstay-producer` source: BGRA, host time) at a Jackstay
  endpoint, started when the first codec configuration arrives and withdrawn
  when the link ends. Timestamps are mapped onto the receiving host's clock
  with the clock pings. The `jackstay-net-recv` binary runs it:

  ```text
  jackstay-net-recv --publish <endpoint name> --connect <link name>
  ```

A link is two connections to one Jackstay local endpoint, control first, then
media. Endpoints are local stream sockets (Unix sockets; named pipes on
Windows) private to this user, from `jackstay::local`: the connecting half
checks that the listener runs as this user. The two connections stay separate
and every frame is self-contained on the wire, so a transport that carries
them as independent streams can replace the sockets later.

The link has no authentication or encryption of its own. Between hosts it is
forwarded: by Tender, which forwards Unix sockets over SSH and decides who may
reach them, or by hand with `ssh -L <local socket>:<remote socket>` (or `-R`).
The listening binary prints its socket path, which is
`$XDG_RUNTIME_DIR/jackstay-<uid>/<link name>.sock` (the temporary directory
without `XDG_RUNTIME_DIR`); the connecting side's directory must exist and be
owner-only, as any Jackstay endpoint's is. For example, with the receiver
listening on host `b`:

```text
b$ jackstay-net-recv --publish remote-screen --listen screen-link
a$ ssh -N -L "$XDG_RUNTIME_DIR/jackstay-$(id -u)/screen-link.sock:/run/user/1000/jackstay-1000/screen-link.sock" b
a$ jackstay-net-send --source screen --connect screen-link
```

Input crosses the link only when the sender is started with `--input` and the
source offers input. Controllers admitted on the republished source's input
track are relayed raw over the control connection, each to a fresh
input-only connection to the original source, which decides admission. The
receiver can refuse with `--no-input`; without relaying, the republished
source offers no input track. Porthole keeps its
macOS bridge (VideoToolbox HEVC, launchd/XPC) on top of this crate.
