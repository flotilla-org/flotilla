//! The agent program a host sends to its vessels, and the request body that carries it.
use super::{RequestBody, full};
use bytes::Bytes;
use futures_util::Stream;
use http_body::{Body, Frame, SizeHint};
use http_body_util::BodyExt;
use rigging_packed::Packed;
use rigging_pinned_file::{Pieces, PinnedFile};
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};

/// The agent build a host brings its vessels to.
#[derive(Clone, Copy)]
pub enum Executable<'a> {
    /// Read from its file as it is sent, a piece at a time.
    File(&'a PinnedFile),
    /// Held whole by the caller. Each upload copies it.
    Bytes(&'a [u8]),
}
impl<'a> From<&'a PinnedFile> for Executable<'a> {
    fn from(file: &'a PinnedFile) -> Self {
        Self::File(file)
    }
}
impl<'a> From<&'a [u8]> for Executable<'a> {
    fn from(bytes: &'a [u8]) -> Self {
        Self::Bytes(bytes)
    }
}

/// What names a build to the agent.
pub(super) struct Build {
    /// Of the file that is sent: what an agent is asked to take and activate, and checks.
    pub(super) sha256: String,
    pub(super) length: u64,
    /// What the agent says it is once it runs, which is its own file's SHA-256. The same, unless the
    /// file sent is a packed program: that one puts the agent in its own place, and so never says hello.
    pub(super) fingerprint: String,
}
impl Build {
    fn new(sha256: String, length: u64, end: &[u8]) -> Self {
        let fingerprint = Packed::of_end(end).map_or_else(|| sha256.clone(), |agent| agent.sha256().to_owned());
        Self { sha256, length, fingerprint }
    }
}

impl Executable<'_> {
    pub(super) async fn build(&self) -> io::Result<Build> {
        Ok(match self {
            Self::File(file) => {
                let contents = file.contents().await?;
                Build::new(contents.sha256().to_owned(), contents.length(), contents.end())
            }
            Self::Bytes(bytes) => Build::new(format!("{:x}", Sha256::digest(bytes)), bytes.len() as u64, bytes),
        })
    }
    /// Sends the bytes from `start` on as the body of the request `send` makes. `sized` states the
    /// body's length with the request. Where the file could not be read, that is the error, rather
    /// than the connection it cut off.
    pub(super) async fn send_from<T, F>(&self, start: u64, sized: bool, send: impl FnOnce(RequestBody) -> F) -> io::Result<T>
    where
        F: Future<Output = io::Result<T>>,
    {
        let unread = Unread::default();
        let body = match self {
            Self::File(file) => FileBody { pieces: file.read_from(start).await?, sized, unread: unread.clone() }.boxed_unsync(),
            Self::Bytes(bytes) => full(Bytes::copy_from_slice(&bytes[start as usize..])),
        };
        let sent = send(body).await;
        match unread.lock().unwrap().take() {
            Some(error) => Err(error),
            None => sent,
        }
    }
}

/// Why a file's read ended early. The connection reports only that it ended.
type Unread = Arc<Mutex<Option<io::Error>>>;

struct FileBody {
    pieces: Pieces,
    sized: bool,
    unread: Unread,
}
impl Body for FileBody {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        Poll::Ready(ready!(Pin::new(&mut self.pieces).poll_next(context)).map(|piece| {
            piece.map(Frame::data).map_err(|error| {
                let ended = io::Error::new(error.kind(), "the file sent could not be read");
                *self.unread.lock().unwrap() = Some(error);
                ended
            })
        }))
    }
    fn is_end_stream(&self) -> bool {
        self.pieces.remaining() == 0
    }
    fn size_hint(&self) -> SizeHint {
        if self.sized { SizeHint::with_exact(self.pieces.remaining()) } else { SizeHint::default() }
    }
}
