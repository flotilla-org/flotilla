//! A file too large to hold in memory, sent to others under its SHA-256.
//!
//! [`PinnedFile`] reads the file once to learn its length and SHA-256, and keeps those and the
//! digest of each piece, never the contents. [`PinnedFile::read_from`] then reads it in pieces from
//! any place, as often as it is asked, and gives out no byte that was not in the file that first
//! time: a file replaced, rewritten or removed since ends the read with [`Changed`].
use std::{
    fmt,
    fs::File,
    future::Future,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};

use bytes::Bytes;
use futures_core::Stream;
use sha2::{Digest, Sha256};
use tokio::{
    sync::OnceCell,
    task::{JoinHandle, spawn_blocking},
};

/// The most bytes a read holds at once, and how much of the file each kept digest covers.
pub const PIECE: usize = 64 << 10;

/// How much of a file's end is kept: a format that describes itself there can be told without another read.
pub const END: usize = 128;

/// A file as it was when it was first read. Clones share that reading.
#[derive(Clone)]
pub struct PinnedFile(Arc<Inner>);

struct Inner {
    path: PathBuf,
    contents: OnceCell<Contents>,
}

/// What a file held when it was first read.
pub struct Contents {
    length: u64,
    sha256: String,
    /// The SHA-256 of each [`PIECE`] in turn; the last may be shorter.
    pieces: Box<[[u8; 32]]>,
    end: Box<[u8]>,
}

impl Contents {
    pub fn length(&self) -> u64 {
        self.length
    }

    /// In lowercase hexadecimal.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// The file's last [`END`] bytes, or all of a shorter one.
    pub fn end(&self) -> &[u8] {
        &self.end
    }

    fn of(mut file: File) -> io::Result<Self> {
        let (mut length, mut whole, mut pieces, mut end) = (0, Sha256::new(), Vec::new(), Vec::new());
        let mut piece = Vec::with_capacity(PIECE);
        loop {
            piece.clear();
            let read = Read::by_ref(&mut file).take(PIECE as u64).read_to_end(&mut piece)?;
            if read > 0 {
                length += read as u64;
                whole.update(&piece);
                pieces.push(Sha256::digest(&piece).into());
                end.extend_from_slice(&piece[read.saturating_sub(END)..]);
                end.drain(..end.len().saturating_sub(END));
            }
            if read < PIECE {
                return Ok(Self { length, sha256: format!("{:x}", whole.finalize()), pieces: pieces.into(), end: end.into() });
            }
        }
    }
}

impl PinnedFile {
    /// Reads nothing yet.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(Arc::new(Inner { path: path.into(), contents: OnceCell::new() }))
    }

    pub fn path(&self) -> &Path {
        &self.0.path
    }

    /// The file's length and SHA-256, read from it the first time this succeeds and the same from
    /// then on, whatever becomes of the file.
    pub async fn contents(&self) -> io::Result<&Contents> {
        let read = || {
            let path = self.0.path.clone();
            blocking(move || {
                File::open(&path)
                    .and_then(Contents::of)
                    .map_err(|error| io::Error::new(error.kind(), format!("read {}: {error}", path.display())))
            })
        };
        self.0.contents.get_or_try_init(read).await
    }

    /// The file from `start` to its end, in pieces of up to [`PIECE`] bytes.
    pub async fn read_from(&self, start: u64) -> io::Result<Pieces> {
        let length = self.contents().await?.length;
        if start > length {
            let message = format!("{} has {length} bytes: none to read from {start}", self.0.path.display());
            return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
        }
        Ok(Pieces { file: self.clone(), at: start, length, state: State::Idle(None) })
    }

    fn changed(&self, how: &'static str) -> io::Error {
        let sha256 = self.0.contents.get().map(|contents| contents.sha256.clone()).unwrap_or_default();
        io::Error::new(io::ErrorKind::InvalidData, Changed { path: self.0.path.clone(), sha256, how })
    }

    fn open(&self, length: u64) -> io::Result<File> {
        let file = File::open(&self.0.path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => self.changed("it is gone"),
            kind => io::Error::new(kind, format!("read {}: {error}", self.0.path.display())),
        })?;
        match file.metadata()?.len() {
            now if now == length => Ok(file),
            _ => Err(self.changed("its length is another")),
        }
    }

    /// The bytes from `at` to the end of the piece it is in, and `file` at the next; opened first if
    /// it is not yet.
    fn piece(&self, file: Option<File>, at: u64, length: u64) -> io::Result<(File, Bytes)> {
        let (index, within) = (at / PIECE as u64, (at % PIECE as u64) as usize);
        let start = index * PIECE as u64;
        let mut file = match file {
            Some(file) => file,
            None => {
                let mut file = self.open(length)?;
                file.seek(SeekFrom::Start(start))?;
                file
            }
        };
        let mut bytes = vec![0; (length - start).min(PIECE as u64) as usize];
        file.read_exact(&mut bytes).map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => self.changed("it is shorter"),
            kind => io::Error::new(kind, format!("read {}: {error}", self.0.path.display())),
        })?;
        let known = self.0.contents.get().and_then(|contents| contents.pieces.get(index as usize));
        if known.is_none_or(|known| known[..] != Sha256::digest(&bytes)[..]) {
            return Err(self.changed("its contents are others"));
        }
        Ok((file, Bytes::from(bytes).slice(within..)))
    }
}

/// The rest of a [`PinnedFile`], in order. It ends after the first error.
pub struct Pieces {
    file: PinnedFile,
    at: u64,
    length: u64,
    state: State,
}

enum State {
    /// The file, once the first piece has been read from it.
    Idle(Option<File>),
    Reading(JoinHandle<io::Result<(File, Bytes)>>),
    Failed,
}

impl Pieces {
    /// How many bytes it has still to give, if the file is unchanged.
    pub fn remaining(&self) -> u64 {
        self.length - self.at
    }
}

impl Stream for Pieces {
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        loop {
            match &mut this.state {
                State::Failed => return Poll::Ready(None),
                State::Idle(_) if this.at == this.length => return Poll::Ready(None),
                State::Idle(open) => {
                    let open = open.take();
                    let (file, at, length) = (this.file.clone(), this.at, this.length);
                    this.state = State::Reading(spawn_blocking(move || file.piece(open, at, length)));
                }
                State::Reading(reading) => {
                    return Poll::Ready(Some(match ready!(Pin::new(reading).poll(context)).unwrap_or_else(|ended| Err(ended.into())) {
                        Ok((file, bytes)) => {
                            this.at += bytes.len() as u64;
                            this.state = State::Idle(Some(file));
                            Ok(bytes)
                        }
                        Err(error) => {
                            this.state = State::Failed;
                            Err(error)
                        }
                    }));
                }
            }
        }
    }
}

/// The file no longer holds what it did when it was first read. An [`io::Error`] of a read holds it.
#[derive(Debug)]
pub struct Changed {
    path: PathBuf,
    sha256: String,
    how: &'static str,
}

impl Changed {
    pub fn is(error: &io::Error) -> bool {
        error.get_ref().is_some_and(|source| source.is::<Self>())
    }
}

impl fmt::Display for Changed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} changed since it was first read, with SHA-256 {}: {}", self.path.display(), self.sha256, self.how)
    }
}

impl std::error::Error for Changed {}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> io::Result<T> + Send + 'static) -> io::Result<T> {
    spawn_blocking(work).await?
}
