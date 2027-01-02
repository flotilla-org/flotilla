//! One HTTP/2 stream as a stream of bytes.

use std::{
    io,
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll, ready},
};

use bytes::{Buf, Bytes};
use h2::{Error, Reason, RecvStream, SendStream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::SEND_BUFFER;

/// Why a connection ended, once it has: what each of its streams then says.
#[derive(Clone, Default)]
pub(crate) struct Lost(Arc<OnceLock<String>>);

impl Lost {
    /// The first reason stands: what follows is its doing.
    pub(crate) fn set(&self, reason: impl ToString) {
        let _ = self.0.set(reason.to_string());
    }

    pub(crate) fn is_set(&self) -> bool {
        self.0.get().is_some()
    }

    /// `otherwise`, unless the whole connection has ended.
    pub(crate) fn error(&self, otherwise: impl ToString) -> io::Error {
        match self.0.get() {
            Some(reason) => io::Error::new(io::ErrorKind::ConnectionAborted, format!("the encrypted connection was lost: {reason}")),
            None => io::Error::new(io::ErrorKind::ConnectionReset, otherwise.to_string()),
        }
    }
}

/// What to do for the connection each time a stream is used: nothing where a
/// task of its own drives it.
pub(crate) trait Drive: Send + Unpin {
    fn reading(&self, context: &Context<'_>);
    fn writing(&self, context: &Context<'_>);
    /// Whether all that was written has gone; whoever was writing is woken to
    /// ask again. A task of its own sends it in any case.
    fn sent(&self) -> bool;
    /// With nobody left to wake for it.
    fn turn(&self);
}

pub(crate) struct Driven;

impl Drive for Driven {
    fn reading(&self, _: &Context<'_>) {}
    fn writing(&self, _: &Context<'_>) {}
    fn sent(&self) -> bool {
        true
    }
    fn turn(&self) {}
}

pub(crate) struct Stream<D: Drive> {
    /// `None` only while it is dropped.
    halves: Option<(SendStream<Bytes>, RecvStream)>,
    came: Bytes,
    /// Nothing more may be written.
    ended: bool,
    lost: Lost,
    drive: D,
}

impl<D: Drive> Stream<D> {
    pub(crate) fn new(send: SendStream<Bytes>, receive: RecvStream, lost: Lost, drive: D) -> Self {
        Self { halves: Some((send, receive)), came: Bytes::new(), ended: false, lost, drive }
    }
}

fn gone() -> io::Error {
    io::ErrorKind::NotConnected.into()
}

const CLOSED: &str = "the far end closed the stream";

fn says(error: &Error) -> String {
    match error.reason() {
        Some(Reason::CANCEL | Reason::NO_ERROR) => CLOSED.to_owned(),
        _ => error.to_string(),
    }
}

impl<D: Drive> AsyncRead for Stream<D> {
    fn poll_read(mut self: Pin<&mut Self>, context: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        this.drive.reading(context);
        let (_, receive) = this.halves.as_mut().ok_or_else(gone)?;
        while this.came.is_empty() {
            match ready!(receive.poll_data(context)) {
                Some(Ok(bytes)) => this.came = bytes,
                Some(Err(error)) => return Poll::Ready(Err(this.lost.error(says(&error)))),
                // Only the far end's own word ends a stream well.
                None => return Poll::Ready(Ok(())),
            }
        }
        let count = this.came.len().min(buffer.remaining());
        buffer.put_slice(&this.came[..count]);
        this.came.advance(count);
        let _ = receive.flow_control().release_capacity(count);
        Poll::Ready(Ok(()))
    }
}

impl<D: Drive> AsyncWrite for Stream<D> {
    fn poll_write(mut self: Pin<&mut Self>, context: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        this.drive.writing(context);
        let (send, _) = this.halves.as_mut().ok_or_else(gone)?;
        if this.ended {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        send.reserve_capacity(bytes.len().min(SEND_BUFFER));
        while send.capacity() == 0 {
            match ready!(send.poll_capacity(context)) {
                Some(Ok(_)) => {}
                Some(Err(error)) => return Poll::Ready(Err(this.lost.error(says(&error)))),
                None => return Poll::Ready(Err(this.lost.error(CLOSED))),
            }
        }
        let count = send.capacity().min(bytes.len());
        send.send_data(Bytes::copy_from_slice(&bytes[..count]), false).map_err(|error| this.lost.error(says(&error)))?;
        this.drive.writing(context);
        Poll::Ready(Ok(count))
    }

    /// Nothing else may ever drive the connection, so this is done only once
    /// it has passed everything on.
    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.drive.writing(context);
        if self.lost.is_set() {
            return Poll::Ready(Err(self.lost.error("")));
        }
        if self.drive.sent() { Poll::Ready(Ok(())) } else { Poll::Pending }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let (send, _) = this.halves.as_mut().ok_or_else(gone)?;
        if !this.ended {
            this.ended = true;
            send.send_data(Bytes::new(), true).map_err(|error| this.lost.error(says(&error)))?;
        }
        self.poll_flush(context)
    }
}

/// As closing a socket does: the far end reads what was written and then the
/// end, or an error if the connection could not take all of it at once.
impl<D: Drive> Drop for Stream<D> {
    fn drop(&mut self) {
        let Some((mut send, receive)) = self.halves.take() else { return };
        if !self.ended {
            let _ = send.send_data(Bytes::new(), true);
        }
        // The first turn sends what is written, which letting go would call
        // back, and the second that nobody reads here any more.
        self.drive.turn();
        drop((send, receive));
        self.drive.turn();
    }
}
