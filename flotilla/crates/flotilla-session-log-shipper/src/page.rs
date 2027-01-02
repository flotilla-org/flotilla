//! Reads a stream a page at a time from a cursor, and lists the streams a store holds: what a tool
//! reading old logs, and a page showing a conversation's last turns, read.

use std::{collections::BTreeMap, fmt, str::FromStr};

use chrono::{DateTime, Utc};
use flotilla_agent_connector::{StreamKey, ThreadId};
use futures::{stream, StreamExt, TryStreamExt};
use object_store::ObjectStore;

use crate::{
    ahead::{Ahead, Fetched, Wanted, AT_ONCE},
    chunk::{chain, Header},
    read::ReadError,
    stream::path,
};

/// Every stream's key starts with this.
const SESSIONS: &str = "sessions/";

/// Where a read of a stream starts: the chunk at `seq` of generation `generation`, written
/// `<generation>.<seq>`. A stream is read from `0.0`, and each page names the cursor the next one
/// starts at, so a reader carries on where it stopped, the stream having grown or not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cursor {
    pub generation: u64,
    pub seq: u64,
}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.generation, self.seq)
    }
}

impl FromStr for Cursor {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let malformed = || format!("a cursor is `<generation>.<seq>`, as a read names its next one, not `{text}`");
        let (generation, seq) = text.split_once('.').ok_or_else(malformed)?;
        Ok(Self { generation: generation.parse().map_err(|_| malformed())?, seq: seq.parse().map_err(|_| malformed())? })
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
    /// The chain hash of the last chunk read.
    pub chain: String,
    /// The page reached the generation's close marker: nothing more is written to it.
    pub closed: bool,
}

/// One page of a stream: its chunks from a cursor, joined by generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub parts: Vec<Part>,
    /// Where the next page starts.
    pub next: Cursor,
    /// The store held more than this page when it was read.
    pub more: bool,
}

/// A page of `key`'s stream from `from`: its chunks in order until they hold `max_bytes` (at
/// least one chunk, when there is one), each checked: following on in the file and in the hash chain from the chunk before the cursor, cut at a line
/// end, nothing after a close marker. A cursor past the stream's end reads an empty page that
/// names it again. A stream the store holds nothing of is [`ReadError::Missing`].
pub async fn read_page(store: &dyn ObjectStore, key: &StreamKey, from: Cursor, max_bytes: usize) -> Result<Page, ReadError> {
    let chunks = chunks(store, key).await?;
    if chunks.is_empty() {
        return Err(ReadError::Missing { key: key.prefix() });
    }
    // The chunk before the cursor, which the first one read follows on from in its generation: it gives
    // the page nothing.
    let before = match from.seq.checked_sub(1) {
        Some(seq) => {
            let at = Cursor { generation: from.generation, seq };
            let held = chunks.get(&at).ok_or_else(|| {
                malformed(&key.chunk(from.generation, from.seq), format!("the stream holds no chunk before cursor {from}"))
            })?;
            Some(Wanted { at, location: held.location.clone(), size: 1 })
        }
        None => None,
    };
    let pending = chunks.range(from..).map(|(&at, held)| Wanted { at, location: held.location.clone(), size: held.size });
    let mut last: Option<(Cursor, Header)> = None;
    let mut parts: Vec<Part> = Vec::new();
    let (mut read, mut next) = (0, from);
    let max_bytes = max_bytes.max(1);
    let mut ahead = Ahead::new(store, before.into_iter().chain(pending));
    while read < max_bytes {
        let Some(Fetched { at, location, chunk }) = ahead.next((max_bytes - read) as u64).await else { break };
        let (header, body) = chunk?;
        if at < from {
            last = Some((at, header));
            continue;
        }
        // A chunk follows the last one read in its generation, or opens the next generation; the
        // first read is at the cursor, or opens the generation after the cursor's.
        let (end, previous) = match &last {
            Some((before, tail)) if at == (Cursor { generation: before.generation, seq: before.seq + 1 }) => {
                if tail.close {
                    return Err(malformed(&location, "a chunk after the generation's close marker".into()));
                }
                if header.launch != tail.launch || header.file != tail.file || header.start != tail.start {
                    return Err(malformed(&location, "a chunk of another launch or file inside a generation".into()));
                }
                (tail.end, tail.chain.clone())
            }
            _ => {
                let opens = match &last {
                    Some((before, _)) => at == Cursor { generation: before.generation + 1, seq: 0 },
                    None => at == from,
                };
                if !opens {
                    return Err(malformed(&location, format!("a chunk is missing before this one, after {next}")));
                }
                if at.seq != 0 || header.close || header.offset != header.start {
                    return Err(malformed(&location, "a generation that does not open with its first chunk".into()));
                }
                (header.start, String::new())
            }
        };
        check(&header, &body, end, &previous).map_err(|reason| malformed(&location, reason))?;
        match parts.last_mut().filter(|part| part.generation == at.generation) {
            Some(part) => part.bytes.extend_from_slice(&body),
            None => parts.push(Part {
                generation: at.generation,
                launch: header.launch.clone(),
                file: header.file.clone(),
                offset: header.offset,
                bytes: body.clone(),
                chain: String::new(),
                closed: false,
            }),
        }
        let part = parts.last_mut().expect("a part");
        (part.chain, part.closed) = (header.chain.clone(), header.close);
        read += body.len();
        next = Cursor { generation: at.generation, seq: at.seq + 1 };
        last = Some((at, header));
    }
    let more = chunks.range(next..).next().is_some();
    Ok(Page { parts, next, more })
}

/// That a chunk follows on from where its generation ends (`end`, in the file) and the chain
/// (`previous`), and is cut at a line end; a close marker repeats both.
fn check(header: &Header, body: &[u8], end: u64, previous: &str) -> Result<(), String> {
    if header.offset != end {
        return Err(format!("the chunk starts at {} where the generation ends at {end}", header.offset));
    }
    if header.close {
        if !body.is_empty() || header.end != end || header.chain != previous {
            return Err("a close marker that does not repeat where its generation ends".into());
        }
        return Ok(());
    }
    if body.is_empty() || body.last() != Some(&b'\n') || header.end != end + body.len() as u64 {
        return Err("a chunk that is empty, cut inside a line, or not the length it says".into());
    }
    if header.chain != chain(previous, body) {
        return Err("the hash chain breaks here".into());
    }
    Ok(())
}

/// What a store holds of one stream, from one listing and a read of its last chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSummary {
    pub key: StreamKey,
    /// How many generations it has.
    pub generations: u64,
    /// When its first and its last chunk were written.
    pub first: DateTime<Utc>,
    pub last: DateTime<Utc>,
    /// The launch (AgentSession) that wrote its newest generation.
    pub launch: String,
    /// Its newest generation ends with a close marker.
    pub closed: bool,
}

/// Every stream `store` holds, in key order. A key that is not a stream's chunk is passed over.
pub async fn list(store: &dyn ObjectStore) -> Result<Vec<StreamSummary>, ReadError> {
    let prefix = path(SESSIONS).map_err(|error| malformed(SESSIONS, error.to_string()))?;
    let mut listing = store.list(Some(&prefix));
    let mut streams: BTreeMap<StreamKey, Chunks> = BTreeMap::new();
    while let Some(meta) = listing.try_next().await? {
        let location = meta.location.to_string();
        let Some((key, at)) = parse(&location) else { continue };
        streams.entry(key).or_default().add(at, location, meta.last_modified);
    }
    stream::iter(streams).map(|(key, chunks)| chunks.summary(store, key)).buffered(AT_ONCE).try_collect().await
}

/// What `store` holds of `key`'s stream; none when it holds nothing of it.
pub async fn summary(store: &dyn ObjectStore, key: &StreamKey) -> Result<Option<StreamSummary>, ReadError> {
    let mut chunks = Chunks::default();
    for (at, held) in self::chunks(store, key).await? {
        chunks.add(at, held.location, held.modified);
    }
    if chunks.last.is_none() {
        return Ok(None);
    }
    Ok(Some(chunks.summary(store, key.clone()).await?))
}

/// One stream's chunks as a listing finds them.
#[derive(Default)]
struct Chunks {
    first: Option<DateTime<Utc>>,
    latest: Option<DateTime<Utc>>,
    last: Option<(Cursor, String)>,
}

impl Chunks {
    fn add(&mut self, at: Cursor, location: String, modified: DateTime<Utc>) {
        self.first = Some(self.first.map_or(modified, |first| first.min(modified)));
        self.latest = Some(self.latest.map_or(modified, |latest| latest.max(modified)));
        if self.last.as_ref().is_none_or(|(last, _)| at > *last) {
            self.last = Some((at, location));
        }
    }

    async fn summary(self, store: &dyn ObjectStore, key: StreamKey) -> Result<StreamSummary, ReadError> {
        let (last, location) = self.last.expect("a stream with a chunk");
        let (header, _) = fetch(store, &location).await?;
        Ok(StreamSummary {
            key,
            generations: last.generation + 1,
            first: self.first.expect("a stream with a chunk"),
            last: self.latest.expect("a stream with a chunk"),
            closed: header.close,
            launch: header.launch,
        })
    }
}

/// The stream and chunk a key under `sessions/` names.
fn parse(location: &str) -> Option<(StreamKey, Cursor)> {
    let mut segments = location.strip_prefix(SESSIONS)?.split('/');
    let (harness, thread) = (segments.next()?, segments.next()?);
    let key = StreamKey::new(harness, ThreadId::new(thread).ok()?).ok()?;
    let (generation, seq) = key.parse_chunk(location)?;
    Some((key, Cursor { generation, seq }))
}

/// A chunk as a listing gives it.
pub(crate) struct Held {
    pub location: String,
    /// How many bytes the object holds, its header included.
    pub size: u64,
    modified: DateTime<Utc>,
}

/// Every chunk of `key`'s stream, by cursor.
pub(crate) async fn chunks(store: &dyn ObjectStore, key: &StreamKey) -> Result<BTreeMap<Cursor, Held>, ReadError> {
    let prefix = path(&key.prefix()).map_err(|error| malformed(&key.prefix(), error.to_string()))?;
    let mut chunks = BTreeMap::new();
    let mut listing = store.list(Some(&prefix));
    while let Some(meta) = listing.try_next().await? {
        let location = meta.location.to_string();
        let (generation, seq) = key.parse_chunk(&location).ok_or_else(|| malformed(&location, "not a chunk key".into()))?;
        chunks.insert(Cursor { generation, seq }, Held { location, size: meta.size, modified: meta.last_modified });
    }
    Ok(chunks)
}

pub(crate) async fn fetch(store: &dyn ObjectStore, location: &str) -> Result<(Header, Vec<u8>), ReadError> {
    let found = store.get(&path(location).map_err(|error| malformed(location, error.to_string()))?).await;
    let object = found.map_err(|error| ReadError::of_listed(location, error))?.bytes().await?;
    let (header, body) = Header::decode(&object).map_err(|reason| malformed(location, reason))?;
    Ok((header, body.to_vec()))
}

pub(crate) fn malformed(key: &str, reason: String) -> ReadError {
    ReadError::Malformed { key: key.to_owned(), reason }
}
