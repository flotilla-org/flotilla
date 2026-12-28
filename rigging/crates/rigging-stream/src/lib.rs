//! Shared Tokio byte streams, seeded from drydock-transport at b076dbea.
//! Framing, routing, and ownership policy belong to the consumer.
use std::io;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};

#[cfg(any(all(unix, not(target_os = "ios")), windows))]
pub mod local;

/// A full-duplex byte stream. Write shutdown preserves the readable half.
pub trait RawStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> RawStream for T {}
/// A type-erased stream suitable for `tokio::io::copy_bidirectional`.
pub type ByteStream = Box<dyn RawStream>;

/// Opens a fresh stream to one place each time it is asked, however the bytes
/// travel: what a client that needs several connections holds. An error means
/// that no stream was opened, so nothing was sent.
#[async_trait]
pub trait Open: Send + Sync {
    async fn open(&self) -> io::Result<ByteStream>;
}
