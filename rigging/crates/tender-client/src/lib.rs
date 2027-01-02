//! A program's client of its account's Tender.
//!
//! [`Tender`] lists and watches the publications the account may reach, and
//! gives an [`Opener`] for one: a program holds it and opens as many
//! connections as it wants, each saying how it is protected, or gets a typed
//! reason ([`CannotOpen`]) why there is none. `examples/open.rs` is a caller.
//! How the bytes travel is no caller's concern. With the `local` feature, the
//! default, they go through the Tender beside the program (`Tender::at`).
//!
//! A program with no Tender beside it, in a browser or on a phone, reaches one
//! machine with [`Machine`]: it has a key of its own, and lends a [`Dialer`] for
//! the streams and a [`Platform`] for the clock and random numbers. [`hub`] reaches
//! machines that can't be dialed themselves.
//!
//! A service that publishes uses `TenderControl`, the control API: who this
//! instance is, what it publishes, and who is behind a connection Tender made
//! to a published endpoint. `TenderWatch` says when to look again.

#[cfg(all(test, target_arch = "wasm32"))]
mod browser_test;
pub mod hub;
mod machine;
mod publications;
pub use machine::{Dialed, Dialer, Machine, Platform};
pub use publications::{Changes, Connection, Opener, Published, Reach, Tender, Unanswered, Watch, cannot_open};
pub use tender_protocol::Key;
pub use tender_types::{
    protection::Protection,
    reason::{CannotOpen, NoAnswer, NoStream, Reason, Refusal},
};

#[cfg(feature = "local")]
mod control;
#[cfg(feature = "local")]
mod local;
#[cfg(feature = "local")]
mod standing;
#[cfg(feature = "local")]
mod watch;
#[cfg(feature = "local")]
pub use control::{ControlError, TenderControl};
#[cfg(feature = "local")]
pub use watch::TenderWatch;
