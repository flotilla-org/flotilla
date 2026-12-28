//! A consumer session shared by Jackstay's viewers: Wheelhouse (through its
//! `wh_js_*` facade) and any host that shows a producer live. Design:
//! docs/design/consumer-session.md.

pub mod link;
pub mod linked;
mod session;
pub mod state;
#[cfg(test)]
mod tests;

pub use link::{Link, Tracks, Want, select_tracks};
pub use linked::Linked;
pub use session::{
    Attach, AttachError, Config, CpuFrame, CpuLimits, ImageKey, Incarnation, NativeFrame, NativeMedia, Pixels, Publication, Route, Session,
    Taken, Wake,
};
pub use state::{Path, State, Text};
