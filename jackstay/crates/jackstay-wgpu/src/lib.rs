//! Draws a Jackstay source's frames with wgpu, without a copy.
//!
//! A source in a process of its own draws into its transport's slots
//! ([`slots`]): IOSurfaces through Metal on macOS, the D3D11 arena's shared
//! textures through Direct3D 12 on Windows. One linked into its viewer's
//! program draws into the host's images ([`linked`], macOS). Neither knows
//! about scenes or pacing.
//!
//! macOS and Windows so far: elsewhere this crate is empty.
#![cfg(any(target_os = "macos", windows))]

mod budget;
#[cfg(target_os = "macos")]
pub mod linked;
#[cfg(target_os = "macos")]
pub mod slots;
#[cfg(windows)]
#[path = "slots_d3d11.rs"]
pub mod slots;

/// wgpu's errors have no common type.
pub type Error = Box<dyn std::error::Error>;
pub type Result<T> = std::result::Result<T, Error>;
