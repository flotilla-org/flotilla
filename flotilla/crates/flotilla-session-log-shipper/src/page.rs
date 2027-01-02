//! Reads a stream a page at a time from a cursor, and lists the streams a store holds: what a tool
//! reading old logs, and a page showing a conversation's last turns, read.

use std::{collections::BTreeMap, fmt, str::FromStr};

use chrono::{DateTime, Utc};
use flotilla_agent_connector::{StreamKey, ThreadId};
use futures::{stream, StreamExt, TryStreamExt};
use object_store::ObjectStore;

use crate::{ahead::AT_ONCE, log::Log, read::ReadError};

/// Where a read of a stream starts. A stream is read from `0.0`, and each page names the cursor the next
/// one starts at, so a reader carries on where it stopped, the stream having grown or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cursor {
    pub generation: u64,
    pub place: Place,
}

/// A place in a generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Place {
    /// The chunk of this sequence, written `<generation>.<seq>`. `<generation>.0` is the start of any
    /// generation, however it is stored.
    Chunk(u64),
    /// This byte of the transcript, written `<generation>@<byte>`, in a generation stored in the
    /// append-only log format. It stays the same place when the generation's files are rolled up.
    Byte(u64),
}

impl Cursor {
    /// The start of `generation`.
    pub(crate) fn start(generation: u64) -> Self {
        Self { generation, place: Place::Chunk(0) }
    }
}

impl Default for Cursor {
    fn default() -> Self {
        Self::start(0)
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.place {
            Place::Chunk(seq) => write!(f, "{}.{seq}", self.generation),
            Place::Byte(byte) => write!(f, "{}@{byte}", self.generation),
        }
    }
}

impl FromStr for Cursor {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let number = |text: &str| text.parse::<u64>().ok();
        let chunk = text.split_once('.').and_then(|(generation, seq)| Some((number(generation)?, Place::Chunk(number(seq)?))));
        let byte = || text.split_once('@').and_then(|(generation, byte)| Some((number(generation)?, Place::Byte(number(byte)?))));
        let (generation, place) = chunk.or_else(byte).ok_or_else(|| {
            format!("a cursor is `<generation>.<seq>` or `<generation>@<byte>`, as a read names its next one, not `{text}`")
        })?;
        Ok(Self { generation, place })
    }
}

/// The part of one generation a page holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub generation: u64,
    /// The launch (AgentSession) that wrote the generation.
    pub launch: String,
    /// The transcript's path under the harness home.
    pub file: String,
    /// Where in the file `bytes` starts.
    pub offset: u64,
    /// Whole lines of the transcript, as the harness wrote them.
    pub bytes: Vec<u8>,
    /// The chain hash of the last chunk read; none where the generation is not stored in chunks.
    pub chain: Option<String>,
    /// The page reached the generation's close: nothing more is written to it.
    pub closed: bool,
}

/// One page of a stream from a cursor, joined by generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub parts: Vec<Part>,
    /// Where the next page starts.
    pub next: Cursor,
    /// The store held more than this page when it was read.
    pub more: bool,
}

/// A page of `key`'s stream from `from`: its chunks, or the blocks of its files, in order until they hold
/// `max_bytes` (at least one, when there is one), each checked. Generations follow each other whichever
/// way each is stored. A cursor past the stream's end reads an empty page that names it again. A stream
/// the store holds nothing of is [`ReadError::Missing`].
pub async fn read_page(store: &dyn ObjectStore, key: &StreamKey, from: Cursor, max_bytes: usize) -> Result<Page, ReadError> {
    let mut log = Log::of(store, key, from).await?;
    loop {
        if log.last_generation().is_none() {
            return Err(ReadError::Missing { key: key.prefix() });
        }
        match page(store, &mut log, from, max_bytes.max(1) as u64).await {
            Err(error) => log = log.again(store, from, error).await?,
            page => return page,
        }
    }
}

async fn page(store: &dyn ObjectStore, log: &mut Log, from: Cursor, max_bytes: u64) -> Result<Page, ReadError> {
    let mut page = Page { parts: Vec::new(), next: from, more: false };
    let mut read = 0;
    loop {
        let Some(stored) = log.stretch(page.next.generation) else {
            let later = log.last_generation().is_some_and(|last| last > page.next.generation);
            if later || page.next.place != Place::Chunk(0) {
                let at = log.key().generation(page.next.generation);
                return Err(malformed(&at, format!("the stream holds nothing of this generation, for cursor {}", page.next)));
            }
            return Ok(page);
        };
        let after = stored.generations().end;
        let Page { parts, next, more } = log.read(store, stored, page.next, max_bytes - read).await?;
        read += parts.iter().map(|part| part.bytes.len() as u64).sum::<u64>();
        page.parts.extend(parts);
        let later = log.last_generation().is_some_and(|last| last >= after);
        (page.next, page.more) = (next, more || later);
        if more || !later || read >= max_bytes {
            return Ok(page);
        }
        page.next = Cursor::start(after);
    }
}

/// What a store holds of one stream, from one listing and a read of its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSummary {
    pub key: StreamKey,
    /// How many generations it has.
    pub generations: u64,
    /// When the first and the last of its objects there now were written.
    pub first: DateTime<Utc>,
    pub last: DateTime<Utc>,
    /// The launch (AgentSession) that wrote its newest generation.
    pub launch: String,
    /// Its newest generation is closed.
    pub closed: bool,
}

/// Every stream `store` holds, in key order. A key that is not of a stream is passed over.
pub async fn list(store: &dyn ObjectStore) -> Result<Vec<StreamSummary>, ReadError> {
    let logs: BTreeMap<StreamKey, Log> = Log::every(store).await?;
    stream::iter(logs.into_values())
        .map(|log| summarize(store, log))
        .buffered(AT_ONCE)
        .try_filter_map(|found| async { Ok(found) })
        .try_collect()
        .await
}

/// What `store` holds of `key`'s stream; none when it holds nothing of it.
pub async fn summary(store: &dyn ObjectStore, key: &StreamKey) -> Result<Option<StreamSummary>, ReadError> {
    summarize(store, Log::of(store, key, Cursor::default()).await?).await
}

async fn summarize(store: &dyn ObjectStore, mut log: Log) -> Result<Option<StreamSummary>, ReadError> {
    loop {
        let (Some(newest), Some((first, last))) = (log.last_generation(), log.written()) else { return Ok(None) };
        let tail = log.tails(store, &[newest]).await.remove(0);
        match tail {
            Ok(tail) => {
                let key = log.key().clone();
                return Ok(Some(StreamSummary { key, generations: newest + 1, first, last, launch: tail.launch, closed: tail.closed }));
            }
            Err(error) => log = log.again(store, Cursor::default(), error).await?,
        }
    }
}

pub(crate) fn malformed(key: &str, reason: String) -> ReadError {
    ReadError::Malformed { key: key.to_owned(), reason }
}

/// The stream a key's first segments name, `<harness>/<thread>`.
pub(crate) fn stream_key(name: &str) -> Option<StreamKey> {
    let mut segments = name.split('/');
    let (harness, thread) = (segments.next()?, segments.next()?);
    StreamKey::new(harness, ThreadId::new(thread).ok()?).ok()
}
