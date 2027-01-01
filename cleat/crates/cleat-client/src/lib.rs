//! A client of a Cleat daemon.
//!
//! - [`client`] is the logic: attachments, views, the directory, roles, input
//!   and reconnecting. It takes and gives messages
//!   ([`cleat_protocol::message`]) and does no I/O.
//! - [`handshake`] and [`wire`] turn a connection's bytes into messages and
//!   back, and agree the protocol. Only a connection that carries bytes uses
//!   them. [`speech`] is the one place that knows there are two formats.
//! - [`connection`] runs a client over any blocking byte stream, with a thread
//!   that reads. [`transport`] opens the streams a desktop has: a local socket,
//!   or a command's stdin and stdout.
//! - [`ffi`] is the C interface over a connection (`include/cleat_client.h`).
//!
//! The first two are all a browser needs; the rest needs threads.

pub mod attachment;
#[cfg(not(target_family = "wasm"))]
pub mod blocking;
pub mod client;
#[cfg(not(target_family = "wasm"))]
pub mod connection;
#[cfg(not(target_family = "wasm"))]
pub mod ffi;
pub mod handshake;
mod history;
#[cfg(all(feature = "local-images", not(target_family = "wasm")))]
pub mod image_shm;
#[cfg(windows)]
pub mod pipe;
pub mod speech;
#[cfg(not(target_family = "wasm"))]
pub mod transport;
pub mod wire;
