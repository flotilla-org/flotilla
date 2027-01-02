//! The hub, which joins two machines that can only dial out.
//!
//! [`Joins`] is its side: who waits, who is joined, and how much waits for a
//! slow reader. [`Flow`] is the side of each end. Whoever uses them brings the
//! connections, each of which carries whole binary messages in order.
//!
//! Nothing on the way says whether a reader keeps up, so each end says how much
//! it has taken. An end stops sending while too much is untaken, and the hub
//! closes a pair that goes on regardless.

mod flow;
mod joins;
mod message;

pub use flow::{Flow, Received};
pub use joins::{Act, Joins, Standing, Why};
pub use message::{JOINED, LIMIT, MAX_DATA, NotUnderstood, cost};
