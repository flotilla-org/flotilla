//! Reads a stream back whole, checking it is what a shipper writes.

use std::{collections::BTreeMap, fmt};

use flotilla_agent_connector::StreamKey;
use futures::TryStreamExt;
use object_store::ObjectStore;

use crate::{
    chunk::{chain, Header},
    stream::path,
};

/// One generation of a stream, its chunks joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Generation {
    pub number: u64,
    pub launch: String,
    pub file: String,
    /// Where in the file the generation starts.
    pub start: u64,
    /// The file's bytes `[start, start + bytes.len())`.
    pub bytes: Vec<u8>,
    /// The last chunk's chain hash.
    pub chain: String,
    pub closed: bool,
}

#[derive(Debug)]
pub enum ReadError {
    Store(object_store::Error),
    /// The stream is not what a shipper writes: a gap, a duplicate, a broken chain, a chunk
    /// after a close, a cut inside a line.
    Malformed {
        key: String,
        reason: String,
    },
    /// The store holds nothing of the stream under `key`.
    Missing {
        key: String,
    },
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "object store: {error}"),
            Self::Malformed { key, reason } => write!(f, "{key}: {reason}"),
            Self::Missing { key } => write!(f, "the store holds no session log under {key}"),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<object_store::Error> for ReadError {
    fn from(error: object_store::Error) -> Self {
        Self::Store(error)
    }
}

/// Every generation of `key`'s stream, in order, each checked: generations and sequences
/// numbered from 0 without a gap, chunks that follow on in the file and in the chain, each cut
/// at a line end, and nothing after a close marker.
pub async fn read(store: &dyn ObjectStore, key: &StreamKey) -> Result<Vec<Generation>, ReadError> {
    let prefix = path(&key.prefix()).map_err(|error| malformed(&key.prefix(), error.to_string()))?;
    let mut chunks: BTreeMap<(u64, u64), String> = BTreeMap::new();
    let mut listing = store.list(Some(&prefix));
    while let Some(meta) = listing.try_next().await? {
        let location = meta.location.to_string();
        let chunk = key.parse_chunk(&location).ok_or_else(|| malformed(&location, "not a chunk key".into()))?;
        chunks.insert(chunk, location);
    }
    let mut generations: Vec<Generation> = Vec::new();
    let mut next_seq = 0;
    for ((number, seq), location) in chunks {
        let object = store.get(&path(&location).map_err(|error| malformed(&location, error.to_string()))?).await?.bytes().await?;
        let (header, body) = Header::decode(&object).map_err(|reason| malformed(&location, reason))?;
        let current = generations.last_mut().filter(|generation| generation.number == number);
        match current {
            None => {
                if number != generations.last().map_or(0, |generation| generation.number + 1) {
                    return Err(malformed(&location, "a generation is missing before this one".into()));
                }
                if seq != 0 || header.close || header.offset != header.start {
                    return Err(malformed(&location, "a generation that does not open with its first chunk".into()));
                }
                let mut generation = Generation {
                    number,
                    launch: header.launch.clone(),
                    file: header.file.clone(),
                    start: header.start,
                    bytes: Vec::new(),
                    chain: String::new(),
                    closed: false,
                };
                append(&mut generation, &header, body).map_err(|reason| malformed(&location, reason))?;
                generations.push(generation);
                next_seq = 1;
            }
            Some(generation) => {
                if seq != next_seq {
                    return Err(malformed(&location, "a sequence number is missing before this one".into()));
                }
                next_seq += 1;
                append(generation, &header, body).map_err(|reason| malformed(&location, reason))?;
            }
        }
    }
    Ok(generations)
}

fn append(generation: &mut Generation, header: &Header, body: &[u8]) -> Result<(), String> {
    if generation.closed {
        return Err("a chunk after the generation's close marker".into());
    }
    if header.launch != generation.launch || header.file != generation.file || header.start != generation.start {
        return Err("a chunk of another launch or file inside a generation".into());
    }
    let end = generation.start + generation.bytes.len() as u64;
    if header.offset != end {
        return Err(format!("the chunk starts at {} where the generation ends at {end}", header.offset));
    }
    if header.close {
        if !body.is_empty() || header.end != end || header.chain != generation.chain {
            return Err("a close marker that does not repeat where its generation ends".into());
        }
        generation.closed = true;
        return Ok(());
    }
    if body.is_empty() || body.last() != Some(&b'\n') || header.end != end + body.len() as u64 {
        return Err("a chunk that is empty, cut inside a line, or not the length it says".into());
    }
    let linked = chain(&generation.chain, body);
    if header.chain != linked {
        return Err("the hash chain breaks here".into());
    }
    generation.chain = linked;
    generation.bytes.extend_from_slice(body);
    Ok(())
}

fn malformed(key: &str, reason: String) -> ReadError {
    ReadError::Malformed { key: key.to_owned(), reason }
}
