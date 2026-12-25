//! Cleat's messages, their framing and the screen they describe, shared by the
//! daemon and its clients. Nothing here opens a socket, starts a thread or
//! process, or runs a terminal emulator, so it builds for phones and browsers.

pub mod build_info;
pub mod packet;
pub mod program_status;
pub mod protocol;
pub mod provider;
pub mod recognizer;
pub mod screen_activity;
pub mod vt;
