//! The first format a stream was stored in, which [`crate::Stream`] writes: a [`Header`] line and raw bytes
//! an object, numbered within each generation.

use std::{collections::BTreeMap, ops::Range};

use chrono::{DateTime, Utc};
use flotilla_agent_connector::StreamKey;
use futures::TryStreamExt;
use object_store::{ObjectMeta, ObjectStore};

use crate::{
    ahead::{Ahead, Fetched, Wanted},
    chunk::{chain, Header},
    page::{malformed, Part},
    read::ReadError,
    stream::path,
};

/// Where a chunk is in its stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ChunkAt {
    pub generation: u64,
    pub seq: u64,
}

/// Chunks read in order.
pub(crate) struct Read {
    pub parts: Vec<Part>,
    /// The place after the last of them.
    pub next: ChunkAt,
    /// The generations read from hold more.
    pub more: bool,
}

/// The chunks of `generations` from `from`, which is in the first, until they hold `max_bytes`, each
/// checked: following on in the file and in the hash chain from the chunk before it, cut at a line end,
/// nothing after a close marker.
pub(crate) async fn read(
    store: &dyn ObjectStore,
    key: &StreamKey,
    chunks: &BTreeMap<ChunkAt, Held>,
    generations: Range<u64>,
    from: ChunkAt,
    max_bytes: u64,
) -> Result<Read, ReadError> {
    let until = ChunkAt { generation: generations.end, seq: 0 };
    // The chunk before the cursor, which the first one read follows on from in its generation: it gives
    // the page nothing.
    let before = match from.seq.checked_sub(1) {
        Some(seq) => {
            let at = ChunkAt { generation: from.generation, seq };
            let held = chunks.get(&at).ok_or_else(|| {
                malformed(
                    &key.chunk(from.generation, from.seq),
                    format!("the stream holds no chunk before cursor {}.{}", from.generation, from.seq),
                )
            })?;
            Some(Wanted { at, location: held.location.clone(), size: 1 })
        }
        None => None,
    };
    let pending = chunks.range(from..until).map(|(&at, held)| Wanted { at, location: held.location.clone(), size: held.size });
    let mut last: Option<(ChunkAt, Header)> = None;
    let mut parts: Vec<Part> = Vec::new();
    let (mut read, mut next) = (0, from);
    let mut ahead = Ahead::new(store, before.into_iter().chain(pending));
    while read < max_bytes {
        let Some(Fetched { at, location, chunk }) = ahead.next(max_bytes - read).await else { break };
        let (header, body) = chunk?;
        if at < from {
            last = Some((at, header));
            continue;
        }
        // A chunk follows the last one read in its generation, or opens the next generation; the
        // first read is at the cursor, or opens the generation after the cursor's.
        let (end, previous) = match &last {
            Some((before, tail)) if at == (ChunkAt { generation: before.generation, seq: before.seq + 1 }) => {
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
                    Some((before, _)) => at == ChunkAt { generation: before.generation + 1, seq: 0 },
                    None => at == from,
                };
                if !opens {
                    return Err(malformed(
                        &location,
                        format!("a chunk is missing before this one, after {}.{}", next.generation, next.seq),
                    ));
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
                chain: None,
                closed: false,
            }),
        }
        let part = parts.last_mut().expect("a part");
        (part.chain, part.closed) = (Some(header.chain.clone()), header.close);
        read += body.len() as u64;
        next = ChunkAt { generation: at.generation, seq: at.seq + 1 };
        last = Some((at, header));
    }
    let more = chunks.range(next..until).next().is_some();
    Ok(Read { parts, next, more })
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

/// A chunk as a listing gives it.
pub(crate) struct Held {
    pub location: String,
    /// How many bytes the object holds, its header included.
    pub size: u64,
    pub modified: DateTime<Utc>,
}

impl Held {
    /// The chunk of `key`'s stream that a listing gives as `meta`.
    pub(crate) fn of(key: &StreamKey, meta: ObjectMeta) -> Option<(ChunkAt, Self)> {
        let (generation, seq) = key.parse_chunk(meta.location.as_ref())?;
        Some((ChunkAt { generation, seq }, Self { location: meta.location.to_string(), size: meta.size, modified: meta.last_modified }))
    }
}

/// Every chunk of `key`'s stream.
pub(crate) async fn list(store: &dyn ObjectStore, key: &StreamKey) -> Result<BTreeMap<ChunkAt, Held>, ReadError> {
    let prefix = path(&key.prefix()).map_err(|error| malformed(&key.prefix(), error.to_string()))?;
    let mut chunks = BTreeMap::new();
    let mut listing = store.list(Some(&prefix));
    while let Some(meta) = listing.try_next().await? {
        let location = meta.location.clone();
        let (at, held) = Held::of(key, meta).ok_or_else(|| malformed(location.as_ref(), "not a chunk key".into()))?;
        chunks.insert(at, held);
    }
    Ok(chunks)
}

pub(crate) async fn fetch(store: &dyn ObjectStore, location: &str) -> Result<(Header, Vec<u8>), ReadError> {
    let found = store.get(&path(location).map_err(|error| malformed(location, error.to_string()))?).await;
    let object = found.map_err(|error| ReadError::of_listed(location, error))?.bytes().await?;
    let (header, body) = Header::decode(&object).map_err(|reason| malformed(location, reason))?;
    Ok((header, body.to_vec()))
}
