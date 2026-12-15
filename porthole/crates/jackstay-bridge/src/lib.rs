//! Cross-host bridge for Jackstay publications.
//!
//! A bridge is a translator peer (porthole ADR-0008): the *egress half* is an
//! ordinary Jackstay consumer on host A that encodes what it acquires and sends
//! it over a link; the *ingress half* is an ordinary Jackstay producer on host B
//! that decodes what arrives and republishes it as a new local publication.
//! Neither half is a coordinator; whoever spawned them hands each a grant.
//!
//! The link is two byte streams, media and control, carried by whatever the
//! coordinator forwarded (a Unix socket pair on one host, an SSH stream-local
//! forward between hosts). The framing in [`wire`] is carrier-agnostic and the
//! same message set is meant to ride QUIC streams or Media over QUIC groups
//! later without change.

// The platform-neutral link pieces live in `jackstay-net`; these re-exports keep
// the bridge's public paths stable for portholed and the binary.
/// The relay carries input over Unix sockets.
#[cfg(unix)]
pub use jackstay_net::input_relay;
/// The framing carries the arena's frame descriptor, and the arena is Unix-only.
#[cfg(unix)]
pub use jackstay_net::wire;
pub use jackstay_net::{clock, host_now_ns};

#[cfg(any(all(target_os = "macos", feature = "backend-macos"), all(unix, test)))]
mod bridge_hello;

#[cfg(target_os = "macos")]
pub mod launchd;
#[cfg(all(target_os = "macos", feature = "backend-macos"))]
mod run_scope;
#[cfg(all(target_os = "macos", feature = "backend-macos"))]
pub mod task;
pub mod worker;

#[cfg(all(target_os = "macos", feature = "backend-macos"))]
pub mod vt;

#[cfg(all(target_os = "macos", feature = "backend-macos"))]
pub mod egress;

#[cfg(all(target_os = "macos", feature = "backend-macos"))]
pub mod ingress;

#[cfg(all(target_os = "macos", feature = "backend-macos"))]
pub mod cpu_publication;
