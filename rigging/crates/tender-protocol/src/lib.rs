//! What one Tender instance says to another, as data and state.
//!
//! A caller and a host prove their keys to each other ([`Greeting`],
//! [`Challenge`]), then the caller makes one [`Request`] and the host gives its
//! [`Response`]. After [`Response::Open`] the stream is the service's.
//!
//! Every message is a frame of bytes ([`encode`], [`Frames`]). Whoever uses
//! this brings the stream, the key, the random numbers and the clock. Nothing
//! here knows what carries the bytes, so encryption around a whole
//! conversation, the request included, is a matter for the stream.
//!
//! How a connection is protected is said in the facts of [`protection`].

mod frame;
mod handshake;
mod key;
mod message;

use std::time::Duration;

pub use frame::{Frames, NotAFrame, decode, encode};
pub use handshake::{Challenge, Greeting, NotProven, Proven};
pub use key::Key;
pub use message::{Binding, Error, Lease, PublishRequest, Request, Response};
pub use tender_types::protection;

/// How long each end allows for a stream, both proofs and the request, and
/// then for the answer. Each measures it with its own clock.
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Bounds a relay chain, so a routing loop between relays fails promptly.
pub const MAX_RELAY_HOPS: u8 = 8;
