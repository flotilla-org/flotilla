use std::{
    collections::VecDeque,
    io,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll, Wake, Waker, ready},
};

use tender_hub::{Flow, Received};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::line::Line;

/// A joined connection as a stream of bytes.
///
/// Reading and writing may be done by two tasks, and each needs what comes: one
/// its bytes, the other room to send more. So whoever is polled takes what has
/// come, and what comes wakes both.
pub(super) struct HubStream {
    line: Line,
    flow: Flow,
    /// Messages whose bytes the program hasn't all read, and how much of the first it has.
    unread: VecDeque<Vec<u8>>,
    read: usize,
    far_ended: bool,
    ended: bool,
    failed: Option<(io::ErrorKind, String)>,
    wakers: Arc<Wakers>,
}

#[derive(Default)]
struct Wakers {
    reading: Mutex<Option<Waker>>,
    writing: Mutex<Option<Waker>>,
}

impl Wake for Wakers {
    fn wake(self: Arc<Self>) {
        for waker in [&self.reading, &self.writing] {
            let waker = waker.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }
}

fn wait(waker: &Mutex<Option<Waker>>, context: &Context<'_>) {
    *waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(context.waker().clone());
}

impl HubStream {
    pub fn new(line: Line) -> Self {
        let (unread, wakers) = (VecDeque::new(), Arc::default());
        Self { line, flow: Flow::default(), unread, read: 0, far_ended: false, ended: false, failed: None, wakers }
    }

    /// Takes all that has come, and sends what was to be said.
    fn pump(&mut self) {
        let waker = Waker::from(self.wakers.clone());
        let mut context = Context::from_waker(&waker);
        while self.failed.is_none() {
            match self.line.poll_next(&mut context) {
                Poll::Pending => return,
                Poll::Ready(Ok(message)) => {
                    match self.flow.receive(&message) {
                        Ok(Received::Data(_)) => self.unread.push_back(message),
                        Ok(Received::Room) => {}
                        Ok(Received::End) => self.far_ended = true,
                        Err(error) => self.failed = Some((io::ErrorKind::InvalidData, error.to_string())),
                    }
                    self.tell();
                }
                Poll::Ready(Err(error)) => self.failed = Some((error.kind(), error.to_string())),
            }
        }
    }

    fn tell(&mut self) {
        if let Some(taken) = self.flow.tell() {
            self.line.say(taken);
        }
    }

    fn failure(&self) -> io::Result<()> {
        match &self.failed {
            Some((kind, detail)) => Err(io::Error::new(*kind, detail.clone())),
            None => Ok(()),
        }
    }

    fn poll_sent(&mut self) -> Poll<io::Result<()>> {
        let waker = Waker::from(self.wakers.clone());
        self.line.poll_said(&mut Context::from_waker(&waker))
    }
}

/// The number that says a message is of the stream's bytes, before them.
const MARK: usize = 1;

impl AsyncRead for HubStream {
    fn poll_read(mut self: Pin<&mut Self>, context: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        wait(&self.wakers.reading, context);
        self.pump();
        let this = &mut *self;
        let before = buffer.filled().len();
        while let Some(message) = this.unread.front().filter(|_| buffer.remaining() > 0) {
            let data = &message[MARK + this.read..];
            let count = data.len().min(buffer.remaining());
            buffer.put_slice(&data[..count]);
            this.read += count;
            if count == data.len() {
                this.flow.took(&message[MARK..]);
                this.read = 0;
                this.unread.pop_front();
                this.tell();
            }
        }
        if buffer.filled().len() > before || buffer.remaining() == 0 {
            let _ = this.poll_sent();
            return Poll::Ready(Ok(()));
        }
        if this.far_ended {
            return Poll::Ready(Ok(()));
        }
        this.failure()?;
        Poll::Pending
    }
}

impl AsyncWrite for HubStream {
    fn poll_write(mut self: Pin<&mut Self>, context: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        wait(&self.wakers.writing, context);
        self.pump();
        self.failure()?;
        if self.ended {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        // No more is taken until the socket has the last.
        ready!(self.poll_sent())?;
        let count = self.flow.room().min(bytes.len());
        if count == 0 {
            return if bytes.is_empty() { Poll::Ready(Ok(0)) } else { Poll::Pending };
        }
        let message = self.flow.data(&bytes[..count]);
        self.line.say(message);
        let _ = self.poll_sent();
        Poll::Ready(Ok(count))
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        wait(&self.wakers.writing, context);
        self.poll_sent()
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        wait(&self.wakers.writing, context);
        if !self.ended {
            self.ended = true;
            let end = self.flow.end();
            self.line.say(end);
        }
        match ready!(self.poll_sent()) {
            // The hub closes once both have ended, and may have.
            Err(_) if self.far_ended => Poll::Ready(Ok(())),
            sent => Poll::Ready(sent),
        }
    }
}
