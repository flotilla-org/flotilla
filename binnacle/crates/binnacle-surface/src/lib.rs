//! A sans-IO client of flotillad's surface WebSocket, `GET /v1/surface`
//! (flotilla's `docs/tables.md`, "WebSocket"): [`Surface`] carries the
//! watches of any number of Described Table sources on one connection, each
//! resuming by its cursor when the connection comes back, and [`Calls`]
//! paces the plain requests beside it, verbs among them. The host moves
//! bytes and gives the time, counted from any fixed start.

mod calls;
mod surface;

pub use calls::{Brought, Call, Calls};
pub use surface::{PROTOCOL, Socket, Surface};
