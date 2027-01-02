//! One connection between two Tender instances that they encrypt themselves, so
//! that whatever carries it, such as a hub, can neither read nor change it.
//!
//! It is TLS 1.3 with each end's own Tender key as a raw public key (RFC 7250):
//! no certificates, and no weaker form that either end accepts. Inside it is
//! HTTP/2, where each `CONNECT` is one stream with its own flow control, so
//! one that nobody reads holds up no other.
//!
//! [`Caller`] is the calling end and [`Host`] the machine's. Neither starts a
//! task or keeps time: whoever uses them drives the futures and lends a [`Sleep`].
//! A caller's streams keep their connection moving while any is read, written or
//! flushed, so what must go is flushed before waiting for something else.
//!
//! Tender's own greeting still runs in each stream. A machine must check that
//! the key proven there is [`Host::caller`]'s, or that end could be passing on
//! a stream that it reads.

mod caller;
mod host;
mod pulse;
mod stream;
mod tls;

use std::{pin::Pin, sync::Arc, time::Duration};

pub use caller::{Caller, NotOpened};
pub use host::Host;
pub use tls::NotProven;

/// A clock: a future that is done after the time given.
pub type Sleep = Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Streams at once: as many as a Tender serves.
const MAX_STREAMS: u32 = 256;
/// What one stream may have in flight. The connection's window is as many as
/// all of them together, so those that nobody reads leave room for the rest.
const STREAM_WINDOW: u32 = 512 * 1024;
const CONNECTION_WINDOW: u32 = STREAM_WINDOW * MAX_STREAMS;
/// A stream opens with a few short ones.
const HEADERS: u32 = 4 * 1024;
/// What a stream holds that the connection has not taken yet.
const SEND_BUFFER: usize = 64 * 1024;
