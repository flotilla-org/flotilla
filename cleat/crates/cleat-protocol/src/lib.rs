//! Cleat's messages, their framing and the screen they describe, shared by the
//! daemon and its clients. Nothing here opens a socket, starts a thread or
//! process, or runs a terminal emulator, so it builds for phones and browsers.

pub mod build_info;
pub mod clipboard;
#[cfg(feature = "packets")]
pub mod codec;
pub mod compact;
pub mod history;
pub mod image_backing;
pub mod image_delivery;
pub mod limit;
#[cfg(feature = "local-images")]
pub mod local_image;
pub mod message;
pub mod packet;
pub mod program_status;
pub mod protocol;
pub mod provider;
pub mod recognizer;
pub mod render_cache;
pub mod screen_activity;
pub mod vt;
