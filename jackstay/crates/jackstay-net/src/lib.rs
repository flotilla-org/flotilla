//! Carries a Jackstay publication between hosts.
//!
//! The sending side is an ordinary Jackstay consumer that encodes what it
//! acquires; the receiving side is an ordinary producer that decodes and
//! republishes it. They talk over two byte streams, control and media, which
//! [`link`] opens on local stream sockets; Tender or `ssh -L` forwards them
//! between hosts.
//!
//! It holds the platform-neutral pieces moved from Porthole's
//! `jackstay-bridge`: the link framing in [`wire`], clock mapping in
//! [`clock`] and the input relay in [`input_relay`]. With the `vp9` feature it
//! adds VP9 in software (`vp9`), the sending half for CPU publications
//! (`sender`) and the receiving half that republishes a CPU source
//! (`receiver`). Input over the link arrives in a later step of
//! flotilla-org/jackstay#140.

pub mod clock;
pub mod convert;
#[cfg(feature = "vp9")]
pub mod vp9;
/// The framing carries the arena's frame descriptor, and the arena is Unix-only.
#[cfg(unix)]
pub mod wire;

#[cfg(unix)]
pub mod input_relay;
#[cfg(unix)]
pub mod link;
#[cfg(all(unix, feature = "vp9"))]
pub mod receiver;
#[cfg(all(unix, any(test, feature = "vp9")))]
pub mod scope;
#[cfg(all(unix, feature = "vp9"))]
pub mod sender;

/// Monotonic nanoseconds on this host, in Jackstay's host-time domain: the
/// clock publications stamp their frames with ([`jackstay::model::host_time_ns`],
/// `mach_absolute_time` on macOS, which is also CoreMedia's host clock, and
/// `CLOCK_MONOTONIC` on Linux). Clock pings must read this clock, or the
/// mapped timestamps land in the wrong domain.
#[must_use]
pub fn host_now_ns() -> u64 {
    jackstay::model::host_time_ns()
}
