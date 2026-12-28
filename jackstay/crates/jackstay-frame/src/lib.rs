//! The part of Jackstay that both forms of a source share: what a viewer needs
//! to know of a frame ([`FrameInfo`]), and the table of functions between
//! Jackstay and a source linked into the viewer's program ([`linked`]).
//!
//! Nothing here touches shared memory, sockets or a GPU. The transports keep
//! their pools, slots and offsets to themselves in `jackstay`.

pub mod frame;
pub mod linked;
pub mod status;

pub use frame::{ColorSpace, Damage, DamageKind, FrameInfo, PixelFormat, Readiness};
