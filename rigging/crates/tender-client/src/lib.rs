//! A program's client of its account's Tender.
//!
//! [`Tender`] lists and watches the publications the account may reach, and
//! gives an [`Opener`] for one: a program holds it and opens as many
//! connections as it wants, each saying how it is protected, or gets a typed
//! reason ([`CannotOpen`]) why there is none. `examples/open.rs` is a caller.
//! How the bytes travel is no caller's concern. With the `local` feature, the
//! default, they go through the Tender beside the program
//! (`Tender::at`); without it this builds for a browser or a phone,
//! where a program brings its own [`Reach`].
//!
//! A service that publishes uses `TenderControl`, the control API: who this
//! instance is, what it publishes, and who is behind a connection Tender made
//! to a published endpoint. `TenderWatch` says when to look again.

mod publications;
mod standing;
pub use publications::{Connection, Events, Opener, Published, Reach, Starts, Tender, Unanswered, Watch, cannot_open};
pub use tender_types::{
    protection::Protection,
    reason::{CannotOpen, Reason},
};

#[cfg(feature = "local")]
mod control;
#[cfg(feature = "local")]
mod local;
#[cfg(feature = "local")]
mod watch;
#[cfg(feature = "local")]
pub use control::{ControlError, TenderControl};
#[cfg(feature = "local")]
pub use watch::TenderWatch;
