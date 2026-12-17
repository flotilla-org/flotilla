//! The manifest wire layer: flotilla's producer-side binding to Presentation
//! Manager metadata planes (wheelhouse).
//!
//! `flotilla attach` stamps `Pane(id)` with the session identity at the binding
//! moment (no TTL); that is the one patch flotilla still sends. The mirrored
//! types in [`wire`] follow wheelhouse-core's serde shapes. [`projection`]
//! derives the change-request facts the convoy explanation reads.

pub mod entity;
pub mod keys;
pub mod pm;
pub mod projection;
pub mod sink;
pub mod stamp;
pub mod wire;
