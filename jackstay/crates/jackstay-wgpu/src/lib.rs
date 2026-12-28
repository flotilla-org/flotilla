//! Draws a Jackstay source's frames with wgpu, without a copy.
//!
//! A source in a process of its own draws into its transport's slots
//! ([`slots`]); one linked into its viewer's program draws into the host's
//! images ([`linked`]). Neither knows about scenes or pacing.
//!
//! Metal only so far: elsewhere this crate is empty.
#![cfg(target_os = "macos")]

pub mod linked;
pub mod slots;

/// wgpu's errors have no common type.
pub type Error = Box<dyn std::error::Error>;
pub type Result<T> = std::result::Result<T, Error>;
