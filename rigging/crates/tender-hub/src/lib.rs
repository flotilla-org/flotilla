//! The hub, which joins two machines that can only dial out.
//!
//! [`Place`] is its side, for one fleet: which homes it has, which are connected and what
//! keys each of them accepts, who is joined, and how much waits for a slow reader. [`Hello`], [`Ask`],
//! [`Answer`] and [`Flow`] are the side of a caller. Whoever uses them brings the
//! connections, each of which carries whole binary messages in order.
//!
//! A caller greets the hub, each proves its key to the other, and the caller says
//! what the connection is for. A home keeps one open and is told there of each
//! caller that wants it; it dials a fresh one to take the stream.
//!
//! Nothing on the way says whether a reader keeps up, so each end says how much
//! it has taken. An end stops sending while too much is untaken, and the hub
//! closes a pair that goes on regardless.

mod flow;
mod joins;
mod log;
mod message;
mod place;
mod settings;
mod talk;

pub use flow::{Flow, Received};
pub use joins::{Act, Kept, Why, unkept};
pub use log::{Event, Role, Short};
pub use message::{JOINED, LIMIT, MAX_DATA, NotUnderstood, cost};
pub use place::{MAX_EACH, MAX_GREETING, MAX_UNKNOWN, MAX_UNKNOWN_EACH, Place, Standing};
pub use settings::{Settings, Vouched, secret};
pub use talk::{Answer, Ask, HEARD, Hello, MAX_HOMES, MAX_KEYS, MAX_WATCHED, Refused, STILL_THERE, Tell};
