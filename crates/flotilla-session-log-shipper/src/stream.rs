//! One thread's stream in the store, written by one launch.

use std::{fmt, io, sync::Arc};

use flotilla_agent_connector::StreamKey;
use futures::TryStreamExt;
use object_store::{path::Path, ObjectStore, PutMode, PutOptions, PutPayload};

use crate::{
    chunk::{chain, Header, FORMAT},
    source::{ByteSource, SourceFile},
};

/// How many writes another writer may win in a row before a flush gives up until next time.
const RACES: usize = 8;

#[derive(Debug)]
pub enum ShipError {
    Store(object_store::Error),
    Source(io::Error),
    /// An object in the stream that is not a chunk this shipper can read.
    Unreadable {
        key: String,
        reason: String,
    },
    /// Other writers kept winning the next key.
    Raced,
    /// The shipping task is no longer running.
    Stopped,
}

impl fmt::Display for ShipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "object store: {error}"),
            Self::Source(error) => write!(f, "transcript: {error}"),
            Self::Unreadable { key, reason } => write!(f, "{key}: {reason}"),
            Self::Raced => write!(f, "another writer kept taking the next chunk key"),
            Self::Stopped => write!(f, "the session log's shipper has stopped"),
        }
    }
}

impl std::error::Error for ShipError {}

impl From<object_store::Error> for ShipError {
    fn from(error: object_store::Error) -> Self {
        Self::Store(error)
    }
}

impl From<io::Error> for ShipError {
    fn from(error: io::Error) -> Self {
        Self::Source(error)
    }
}

/// The last object of the stream's newest generation.
#[derive(Debug, Clone)]
struct Tail {
    generation: u64,
    next_seq: u64,
    header: Header,
    /// The generation's last chunk body and where it starts in the file, so the file can be
    /// checked to still hold it. None only for a generation holding no chunk.
    last: Option<(u64, Vec<u8>)>,
}

enum Put {
    Done,
    /// Another writer holds the key.
    Taken,
}

enum Step {
    Wrote(u64),
    /// Nothing more to write now.
    Idle,
    Raced,
}

/// One launch's writer of a thread's stream. Its progress is the store's: it opens from the
/// stream's newest generation and moves on only after a write is confirmed.
pub struct Stream {
    store: Arc<dyn ObjectStore>,
    key: StreamKey,
    launch: String,
    chunk_bytes: usize,
    tail: Option<Tail>,
}

impl Stream {
    /// Opens `key` for `launch` from the store: one listing of its generations, one of the
    /// newest generation and a read of its last chunk. Chunks are cut at about `chunk_bytes`.
    pub async fn open(store: Arc<dyn ObjectStore>, key: StreamKey, launch: &str, chunk_bytes: usize) -> Result<Self, ShipError> {
        let mut stream = Self { store, key, launch: launch.to_owned(), chunk_bytes: chunk_bytes.max(1), tail: None };
        stream.reload().await?;
        Ok(stream)
    }

    pub fn key(&self) -> &StreamKey {
        &self.key
    }

    /// The store's newest chunk of this stream as this writer last saw it: its generation and
    /// sequence, where in the transcript it ends, and whether it is a close marker.
    pub fn last_chunk(&self) -> Option<(u64, u64, u64, bool)> {
        self.tail.as_ref().map(|tail| (tail.generation, tail.next_seq - 1, tail.header.end, tail.header.close))
    }

    /// The bytes of `file` not yet shipped: past the stream's end where `file` is the file it
    /// shipped from, whichever launch shipped it, and all of it where not.
    pub fn pending(&self, file: &SourceFile) -> u64 {
        match &self.tail {
            Some(tail) if tail.header.file == file.path && (self.writing(tail) || file.len >= tail.header.end) => {
                file.len.saturating_sub(tail.header.end)
            }
            _ => file.len,
        }
    }

    /// Ships every finished line of the transcript not yet shipped, returning how many bytes.
    pub async fn flush(&mut self, source: &dyn ByteSource) -> Result<u64, ShipError> {
        let mut shipped = 0;
        let mut races = 0;
        loop {
            let Some(file) = source.transcript().await? else { return Ok(shipped) };
            match self.step(source, &file).await? {
                Step::Wrote(bytes) => shipped += bytes,
                Step::Idle => return Ok(shipped),
                Step::Raced => {
                    races += 1;
                    if races == RACES {
                        return Err(ShipError::Raced);
                    }
                    self.reload().await?;
                }
            }
        }
    }

    /// Ships every finished line, then closes this launch's generation. An unfinished last line
    /// stays unshipped. A launch that shipped nothing closes nothing.
    pub async fn close(&mut self, source: &dyn ByteSource) -> Result<(), ShipError> {
        for _ in 0..RACES {
            self.flush(source).await?;
            let Some(tail) = self.tail.clone().filter(|tail| self.writing(tail)) else { return Ok(()) };
            match self.close_generation(&tail).await? {
                Put::Done => return Ok(()),
                Put::Taken => self.reload().await?,
            }
        }
        Err(ShipError::Raced)
    }

    /// This launch is writing the tail's generation.
    fn writing(&self, tail: &Tail) -> bool {
        tail.header.launch == self.launch && !tail.header.close
    }

    async fn step(&mut self, source: &dyn ByteSource, file: &SourceFile) -> Result<Step, ShipError> {
        let (generation, seq, start, previous) = match self.tail.clone() {
            None => (0, 0, 0, String::new()),
            Some(tail) if self.writing(&tail) => {
                if !self.continues(source, file, &tail).await? {
                    // The file is no longer the one this generation shipped from.
                    tracing::info!(stream = %self.key.prefix(), generation = tail.generation, file = %file.path, "transcript replaced: closing its generation");
                    return Ok(match self.close_generation(&tail).await? {
                        Put::Done => Step::Wrote(0),
                        Put::Taken => Step::Raced,
                    });
                }
                (tail.generation, tail.next_seq, tail.header.start, tail.header.chain.clone())
            }
            Some(tail) => {
                // A new launch, or this one after a replacement: its part starts where the last
                // generation ended if the file still holds it, and at the file's start if not.
                let start = if self.continues(source, file, &tail).await? { tail.header.end } else { 0 };
                (tail.generation + 1, 0, start, String::new())
            }
        };
        let offset = if seq == 0 { start } else { self.tail.as_ref().map_or(start, |tail| tail.header.end) };
        let Some(body) = self.next_chunk(source, file, offset).await? else { return Ok(Step::Idle) };
        let header = Header {
            format: FORMAT,
            launch: self.launch.clone(),
            file: file.path.clone(),
            start,
            offset,
            end: offset + body.len() as u64,
            chain: chain(&previous, &body),
            close: false,
        };
        match self.put(generation, seq, &header, &body).await? {
            Put::Done => {
                source.release(file, offset).await;
                let bytes = body.len() as u64;
                self.tail = Some(Tail { generation, next_seq: seq + 1, header, last: Some((offset, body)) });
                Ok(Step::Wrote(bytes))
            }
            Put::Taken => Ok(Step::Raced),
        }
    }

    /// Whether `file` still holds what `tail`'s generation shipped: the same path, at least as
    /// long, and the same bytes where its last chunk came from. The last chunk is read again
    /// each time, so a file rewritten in place and grown back past it is still caught.
    async fn continues(&self, source: &dyn ByteSource, file: &SourceFile, tail: &Tail) -> Result<bool, ShipError> {
        if tail.header.file != file.path || file.len < tail.header.end {
            return Ok(false);
        }
        Ok(match &tail.last {
            None => true,
            Some((offset, body)) => source.read(file, *offset, body.len()).await? == *body,
        })
    }

    /// The finished lines of `file` from `offset`: up to about a chunk's worth, or one longer
    /// line whole. None while no line from `offset` is finished.
    async fn next_chunk(&self, source: &dyn ByteSource, file: &SourceFile, offset: u64) -> Result<Option<Vec<u8>>, ShipError> {
        if file.len <= offset {
            return Ok(None);
        }
        let want = usize::try_from(file.len - offset).unwrap_or(usize::MAX).min(self.chunk_bytes);
        let mut bytes = source.read(file, offset, want).await?;
        if let Some(newline) = bytes.iter().rposition(|byte| *byte == b'\n') {
            bytes.truncate(newline + 1);
            return Ok(Some(bytes));
        }
        // No line ends within a chunk: a longer line goes whole once it is finished.
        loop {
            let at = offset + bytes.len() as u64;
            if at >= file.len {
                return Ok(None);
            }
            let more = source.read(file, at, self.chunk_bytes).await?;
            if more.is_empty() {
                return Ok(None);
            }
            match more.iter().position(|byte| *byte == b'\n') {
                Some(newline) => {
                    bytes.extend_from_slice(&more[..=newline]);
                    return Ok(Some(bytes));
                }
                None => bytes.extend_from_slice(&more),
            }
        }
    }

    async fn close_generation(&mut self, tail: &Tail) -> Result<Put, ShipError> {
        let header = Header { offset: tail.header.end, close: true, ..tail.header.clone() };
        let put = self.put(tail.generation, tail.next_seq, &header, &[]).await?;
        if let Put::Done = put {
            self.tail = Some(Tail { generation: tail.generation, next_seq: tail.next_seq + 1, header, last: tail.last.clone() });
        }
        Ok(put)
    }

    async fn put(&self, generation: u64, seq: u64, header: &Header, body: &[u8]) -> Result<Put, ShipError> {
        let options = PutOptions { mode: PutMode::Create, ..PutOptions::default() };
        let payload = PutPayload::from(header.encode(body));
        match self.store.put_opts(&path(&self.key.chunk(generation, seq))?, payload, options).await {
            Ok(_) => Ok(Put::Done),
            Err(object_store::Error::AlreadyExists { .. }) => Ok(Put::Taken),
            Err(error) => Err(error.into()),
        }
    }

    /// Reads the newest generation's last object back from the store.
    async fn reload(&mut self) -> Result<(), ShipError> {
        self.tail = None;
        let listing = self.store.list_with_delimiter(Some(&path(&self.key.prefix())?)).await?;
        let Some(generation) = listing.common_prefixes.iter().filter_map(|prefix| self.key.parse_generation(prefix.as_ref())).max() else {
            return Ok(());
        };
        let seq = self
            .store
            .list(Some(&path(&self.key.generation(generation))?))
            .try_fold(None, |newest: Option<u64>, meta| {
                let seq = self.key.parse_chunk(meta.location.as_ref()).filter(|(g, _)| *g == generation).map(|(_, seq)| seq);
                async move { Ok(newest.max(seq)) }
            })
            .await?;
        let Some(seq) = seq else { return Ok(()) };
        let (header, body) = self.get(generation, seq).await?;
        let last = match (header.close, seq) {
            (false, _) => Some((header.offset, body)),
            (true, 0) => None,
            (true, _) => {
                let (previous, body) = self.get(generation, seq - 1).await?;
                Some((previous.offset, body))
            }
        };
        self.tail = Some(Tail { generation, next_seq: seq + 1, header, last });
        Ok(())
    }

    async fn get(&self, generation: u64, seq: u64) -> Result<(Header, Vec<u8>), ShipError> {
        let key = self.key.chunk(generation, seq);
        let object = self.store.get(&path(&key)?).await?.bytes().await?;
        let (header, body) = Header::decode(&object).map_err(|reason| ShipError::Unreadable { key, reason })?;
        Ok((header, body.to_vec()))
    }
}

pub(crate) fn path(key: &str) -> Result<Path, ShipError> {
    Path::parse(key).map_err(|error| ShipError::Store(error.into()))
}
