# jackstay-net

Carries a Jackstay publication between hosts as an encoded stream over any
byte socket. The sending side consumes a local publication and encodes it; the
receiving side decodes and republishes it as a local Jackstay source. The crate
does not open or authorize the sockets: the host hands them in.

This first step holds the platform-neutral pieces moved unchanged from
Porthole's `jackstay-bridge`:

- `wire`: the link framing (fixed header, frame descriptor, op list) and the
  JSON control messages (`Hello`, `CodecConfig`, `ClockPing`/`ClockPong`, ...).
- `clock`: the offset and drift estimator that maps producer timestamps onto
  the receiving host's clock.
- `input_relay`: carries Jackstay input connections over the control stream.
- `host_now_ns`: the host monotonic clock the above stamps against.

`wire` and `input_relay` are Unix-only, as the acquisition arena is. Codecs,
the sender and the receiver come in later steps of
[#140](https://github.com/flotilla-org/jackstay/issues/140). Porthole keeps its
macOS bridge (VideoToolbox HEVC, launchd/XPC) on top of this crate.
