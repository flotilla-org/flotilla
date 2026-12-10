# Cross-host bridge implementation

The `jackstay-bridge` implementation, example, tests, and design note have moved
to [Porthole](https://github.com/flotilla-org/porthole/tree/main/crates/jackstay-bridge).
The [design note](https://github.com/flotilla-org/porthole/blob/main/docs/jackstay-bridge.md)
describes the wire format, codec path, and measured behaviour.

The platform-neutral parts (link framing, clock mapping, input relay) now live
in [`jackstay-net`](../../crates/jackstay-net/README.md), which Porthole's bridge
depends on. Codecs, a sender and a receiver follow there
([#140](https://github.com/flotilla-org/jackstay/issues/140)).

Porthole builds and bundles the macOS bridge and depends on Jackstay for
transport, graph and network primitives. Jackstay remains usable without
Porthole.
