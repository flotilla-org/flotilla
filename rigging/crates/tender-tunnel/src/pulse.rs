//! Whether the far end is still there, on a connection that may go without a word.

use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    task::{Context, Poll, ready},
    time::Duration,
};

use h2::{Ping, PingPong};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::Sleep;

/// A stream that notes whenever anything arrives on it.
pub(crate) struct Heard<S> {
    stream: S,
    heard: Arc<AtomicBool>,
}

impl<S> Heard<S> {
    pub(crate) fn new(stream: S) -> (Self, Arc<AtomicBool>) {
        let heard = Arc::<AtomicBool>::default();
        (Self { stream, heard: heard.clone() }, heard)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Heard<S> {
    fn poll_read(mut self: Pin<&mut Self>, context: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        ready!(Pin::new(&mut self.stream).poll_read(context, buffer))?;
        if buffer.filled().len() > before {
            self.heard.store(true, Relaxed);
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Heard<S> {
    fn poll_write(mut self: Pin<&mut Self>, context: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(context, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}

/// How long an end lets the other be quiet before it asks, and then waits.
/// Anything that arrives is an answer, so a slow link that is busy is no lost one.
#[derive(Clone, Copy)]
pub(crate) struct Patience {
    pub(crate) quiet: Duration,
    pub(crate) answer: Duration,
}

pub(crate) struct Pulse {
    ping: PingPong,
    heard: Arc<AtomicBool>,
    sleep: Sleep,
    patience: Patience,
    asked: bool,
    wait: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl Pulse {
    pub(crate) fn new(ping: PingPong, heard: Arc<AtomicBool>, sleep: Sleep, patience: Patience) -> Self {
        let wait = sleep(patience.quiet);
        Self { ping, heard, sleep, patience, asked: false, wait }
    }

    /// Asks now, if it has not.
    pub(crate) fn ask(&mut self) {
        if !self.asked {
            self.asked = true;
            self.heard.store(false, Relaxed);
            // One already on its way asks as well.
            let _ = self.ping.send_ping(Ping::opaque());
            self.wait = (self.sleep)(self.patience.answer);
        }
    }

    /// Ready once the far end has left a question unanswered.
    pub(crate) fn poll_lost(&mut self, context: &mut Context<'_>) -> Poll<()> {
        // Takes an answer that came, so that another may be asked for.
        let _ = self.ping.poll_pong(context);
        loop {
            ready!(self.wait.as_mut().poll(context));
            if self.heard.swap(false, Relaxed) {
                self.asked = false;
                self.wait = (self.sleep)(self.patience.quiet);
            } else if self.asked {
                return Poll::Ready(());
            } else {
                self.ask();
            }
        }
    }
}
