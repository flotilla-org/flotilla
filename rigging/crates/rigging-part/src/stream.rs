//! One-way byte streams, as they cross to and from a copy. A stream's end says whether it failed,
//! so a copy that goes is never read as a stream that finished.
use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf},
    sync::oneshot,
};

pub type Reader = Pin<Box<dyn AsyncRead + Send>>;
/// How a stream ended.
pub type End = Result<(), String>;

/// The writing half of a [`pipe`]. Dropping it ends the stream as if by [`Writer::end`] with no
/// failure.
pub struct Writer {
    bytes: DuplexStream,
    end: Option<oneshot::Sender<End>>,
}
struct Pipe {
    bytes: DuplexStream,
    end: oneshot::Receiver<End>,
}
/// Two ends of one stream that holds up to `size` bytes. The writer fails once the reader is
/// dropped.
pub fn pipe(size: usize) -> (Writer, Reader) {
    let (near, far) = tokio::io::duplex(size);
    let (ended, end) = oneshot::channel();
    (Writer { bytes: near, end: Some(ended) }, ended_by(far, end))
}
/// Reads `bytes`, and then `end`, which is no failure if its sender is dropped.
pub fn ended_by(bytes: DuplexStream, end: oneshot::Receiver<End>) -> Reader {
    Box::pin(Pipe { bytes, end })
}
impl Writer {
    /// Ends the stream: its reader reads what was written, and then `end`.
    pub fn end(&mut self, end: End) {
        if let Some(ended) = self.end.take() {
            // The reader looks at the end only once the bytes have ended.
            let _ = ended.send(end);
        }
    }
}
impl AsyncRead for Pipe {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        ready!(Pin::new(&mut self.bytes).poll_read(cx, buffer))?;
        if buffer.filled().len() > before || buffer.remaining() == 0 || self.end.is_terminated() {
            return Poll::Ready(Ok(()));
        }
        match ready!(Pin::new(&mut self.end).poll(cx)) {
            Ok(Err(reason)) => Poll::Ready(Err(io::Error::other(reason))),
            _ => Poll::Ready(Ok(())),
        }
    }
}
impl AsyncWrite for Writer {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.bytes).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.bytes).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.end(Ok(()));
        Pin::new(&mut self.bytes).poll_shutdown(cx)
    }
}

/// A two-way stream made of one each way. Shutting down the writing leaves the reading open.
pub struct Joined {
    pub reader: Reader,
    pub writer: Writer,
}
impl AsyncRead for Joined {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        self.reader.as_mut().poll_read(cx, buffer)
    }
}
impl AsyncWrite for Joined {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.writer).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.writer).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.writer).poll_shutdown(cx)
    }
}
