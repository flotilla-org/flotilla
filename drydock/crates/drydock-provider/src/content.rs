//! What a request or a file put into a vessel holds. It is read in small pieces as it is sent, so
//! that nothing on its way holds all of it.
use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use futures_util::{Stream, StreamExt, stream};
use http_body::{Body, Frame, SizeHint};
use std::{
    fmt, io,
    ops::Range,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};
use tokio::io::AsyncRead;

/// The most bytes a source should give at once.
pub const PIECE: usize = 64 << 10;

/// Bytes in order, none of them kept once read.
pub type Pieces = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>;

/// Bytes kept somewhere other than memory, which can be read more than once.
#[async_trait]
pub trait Source: Send + Sync {
    /// Reads from `start` on, in pieces of about [`PIECE`] bytes. What comes after `length` bytes is
    /// not looked at.
    async fn read(&self, start: u64, length: u64) -> io::Result<Pieces>;
    /// In a provider file, the number `drydock-host` has these bytes under.
    fn held(&self) -> Option<u64> {
        None
    }
}

/// One stretch of a [`Content`].
#[derive(Clone)]
pub enum Piece {
    Bytes(Bytes),
    Read { source: Arc<dyn Source>, start: u64, length: u64 },
}
impl Piece {
    fn length(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::Read { length, .. } => *length,
        }
    }
    /// `range` must be within it.
    fn slice(&self, range: Range<u64>) -> Self {
        match self {
            Self::Bytes(bytes) => Self::Bytes(bytes.slice(range.start as usize..range.end as usize)),
            Self::Read { source, start, .. } => {
                Self::Read { source: source.clone(), start: start + range.start, length: range.end - range.start }
            }
        }
    }
}

/// Bytes of a known length, in memory or read from a [`Source`]. Each read starts anew, so a request
/// can be sent again. Clones share what they hold.
#[derive(Clone, Default)]
pub struct Content(Vec<Piece>);
impl Content {
    /// The first `length` bytes of `source`.
    pub fn read_from(source: Arc<dyn Source>, length: u64) -> Self {
        Self(vec![Piece::Read { source, start: 0, length }])
    }
    pub fn length(&self) -> u64 {
        self.0.iter().map(Piece::length).sum()
    }
    /// This, and then `next`.
    pub fn then(mut self, next: impl Into<Self>) -> Self {
        self.0.extend(next.into().0);
        self
    }
    /// The bytes of `range` that there are.
    pub fn slice(&self, range: Range<u64>) -> Self {
        let mut at = 0;
        let pieces = self.0.iter().filter_map(|piece| {
            let (from, length) = (at, piece.length());
            at += length;
            let (start, end) = (range.start.saturating_sub(from), range.end.saturating_sub(from).min(length));
            (start < end).then(|| piece.slice(start..end))
        });
        Self(pieces.collect())
    }
    pub fn pieces(&self) -> &[Piece] {
        &self.0
    }
    /// The bytes, where they are in memory and in one piece.
    pub fn bytes(&self) -> Option<&Bytes> {
        match &self.0[..] {
            [Piece::Bytes(bytes)] => Some(bytes),
            _ => None,
        }
    }
    /// Reads it from the start. A source that ends early is an error.
    pub fn stream(&self) -> Pieces {
        let rest = (self.0.clone().into_iter(), None::<(Pieces, u64)>);
        Box::pin(stream::try_unfold(rest, |(mut pieces, mut reading)| async move {
            loop {
                if let Some((source, left)) = &mut reading {
                    let mut bytes =
                        source.next().await.ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "the file ends early"))??;
                    bytes.truncate((*left).min(bytes.len() as u64) as usize);
                    *left -= bytes.len() as u64;
                    if *left == 0 {
                        reading = None;
                    }
                    return Ok(Some((bytes, (pieces, reading))));
                }
                match pieces.next() {
                    None => return Ok(None),
                    Some(piece) if piece.length() == 0 => {}
                    Some(Piece::Bytes(bytes)) => return Ok(Some((bytes, (pieces, None)))),
                    Some(Piece::Read { source, start, length }) => reading = Some((source.read(start, length).await?, length)),
                }
            }
        }))
    }
    pub fn reader(&self) -> Pin<Box<dyn AsyncRead + Send>> {
        Box::pin(tokio_util::io::StreamReader::new(self.stream()))
    }
    /// It as the body of an HTTP message, which states its length.
    pub fn body(&self) -> ContentBody {
        ContentBody { pieces: Mutex::new(self.stream()), left: self.length() }
    }
    /// All of it in memory, for content known to be small.
    pub async fn whole(&self) -> io::Result<Bytes> {
        let (mut whole, mut pieces) = (BytesMut::new(), self.stream());
        while let Some(piece) = pieces.next().await {
            whole.extend_from_slice(&piece?);
        }
        Ok(whole.freeze())
    }
}
impl From<Bytes> for Content {
    fn from(bytes: Bytes) -> Self {
        Self(vec![Piece::Bytes(bytes)])
    }
}
impl From<Vec<u8>> for Content {
    fn from(bytes: Vec<u8>) -> Self {
        Bytes::from(bytes).into()
    }
}
/// Its length alone: it can hold a secret.
impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} bytes", self.length())
    }
}

/// [`Content::body`].
pub struct ContentBody {
    /// Never locked: an HTTP client can ask that a body be `Sync`.
    pieces: Mutex<Pieces>,
    left: u64,
}
impl Body for ContentBody {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let pieces = self.pieces.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
        let piece = ready!(pieces.as_mut().poll_next(cx));
        if let Some(Ok(bytes)) = &piece {
            self.left -= bytes.len() as u64;
        }
        Poll::Ready(piece.map(|piece| piece.map(Frame::data)))
    }
    fn is_end_stream(&self) -> bool {
        self.left == 0
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The numbers from 0 on, three at a time, `self.0` of them.
    struct Numbers(u8);
    #[async_trait]
    impl Source for Numbers {
        async fn read(&self, start: u64, _: u64) -> io::Result<Pieces> {
            let numbers: Vec<u8> = (start as u8..self.0).collect();
            let pieces: Vec<_> = numbers.chunks(3).map(|piece| Ok(Bytes::copy_from_slice(piece))).collect();
            Ok(Box::pin(stream::iter(pieces)))
        }
    }
    fn framed() -> Content {
        Content::from(b"head".to_vec()).then(Content::read_from(Arc::new(Numbers(20)), 10)).then(b"tail".to_vec())
    }

    #[tokio::test]
    async fn each_read_and_slice_has_its_own_bytes() {
        let content = framed();
        let whole = [b"head".as_slice(), &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9], b"tail"].concat();
        assert_eq!(content.length(), 18);
        for _ in 0..2 {
            assert_eq!(content.whole().await.unwrap(), whole);
        }
        for start in 0..=19 {
            for end in start..=19 {
                let (slice, range) = (content.slice(start..end), (start as usize).min(18)..(end as usize).min(18));
                assert_eq!(slice.length() as usize, range.len());
                assert_eq!(slice.whole().await.unwrap(), whole[range], "{start}..{end}");
            }
        }
    }
    #[tokio::test]
    async fn a_source_that_ends_early_fails_the_read() {
        let content = Content::read_from(Arc::new(Numbers(5)), 6);
        assert_eq!(content.whole().await.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
}
