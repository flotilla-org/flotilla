//! One file's bytes: blocks, then an index.

use std::{collections::BTreeMap, ops::Range};

use bytes::Bytes;
use flotilla_cbor::Limits;
use object_store::{path::Path, ObjectStore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::task::spawn_blocking;
use zstd::{bulk, zstd_safe};

use crate::error::{Error, Unread};

/// Text a writer says of its run, which nothing here reads.
pub type About = BTreeMap<String, String>;

/// How much of a file's end is fetched to open it.
const OPENED: u64 = 256 * 1024;
/// How many bytes of records a block holds, unless one record is longer.
pub(crate) const BLOCK: usize = 1024 * 1024;

const SKIPPABLE: u32 = 0x184D_2A5E;
/// The skippable frame's header.
const WRAPPER: usize = 8;
const TAIL: usize = 16;
const MAGIC: &[u8; 4] = b"APLG";
const VERSION: u16 = 1;
const ZSTD: &str = "zstd";
const LIMITS: Limits = Limits { max_message: 64 * 1024 * 1024, max_depth: 16, max_elements: 1024 * 1024, max_byte_string: 64 };

#[derive(Serialize, Deserialize)]
struct Index {
    runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Needs {
    #[serde(default)]
    needs: Vec<String>,
}

/// One stream's bytes `[start, end)` in a file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Run {
    pub stream: String,
    pub generation: u64,
    pub start: u64,
    pub end: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub about: About,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Block {
    at: u64,
    stored: u64,
    pub length: u64,
    codec: String,
    sha256: flotilla_cbor::Bytes,
}

impl Run {
    /// Where each block's bytes start and end in the generation.
    pub(crate) fn spans(&self) -> impl Iterator<Item = Range<u64>> + '_ {
        self.blocks.iter().scan(self.start, |at, block| {
            let span = *at..*at + block.length;
            *at = span.end;
            Some(span)
        })
    }

    /// That its blocks are in the file's first `bytes` bytes, in order, and hold what it says.
    fn check(&self, bytes: u64) -> Result<(), String> {
        let (mut stored, mut end) = (0, Some(self.start));
        for block in &self.blocks {
            if block.codec != ZSTD {
                return Err(format!("a block's codec is `{}`, which this build does not know", block.codec));
            }
            stored = match block.at.checked_add(block.stored) {
                Some(after) if block.at >= stored && after <= bytes => after,
                _ => return Err("its index places a block outside it".into()),
            };
            end = end.and_then(|end| end.checked_add(block.length));
        }
        match end == Some(self.end) {
            true => Ok(()),
            false => Err(format!("its index has blocks that do not fill [{}, {})", self.start, self.end)),
        }
    }
}

/// The lengths of the blocks that pieces of these lengths make, none split: as many as [`BLOCK`] holds, or
/// one longer.
pub(crate) fn pack(pieces: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let mut blocks: Vec<usize> = Vec::new();
    for piece in pieces.into_iter().filter(|piece| *piece > 0) {
        match blocks.last_mut().filter(|block| **block + piece <= BLOCK) {
            Some(block) => *block += piece,
            None => blocks.push(piece),
        }
    }
    blocks
}

/// A file of `run`, whose bytes are `body` cut into blocks of `lengths`; `run` has no blocks yet.
pub(crate) async fn encode(run: Run, body: Bytes, lengths: Vec<usize>, level: i32) -> Result<Vec<u8>, Error> {
    let key = run.stream.clone();
    let encoded = spawn_blocking(move || encode_now(run, &body, &lengths, level)).await.expect("encoding does not panic");
    encoded.map_err(|reason| Error::refused(key, format!("a file of it could not be made: {reason}")))
}

fn encode_now(mut run: Run, body: &[u8], lengths: &[usize], level: i32) -> Result<Vec<u8>, String> {
    let (mut file, mut from) = (Vec::new(), 0);
    for &length in lengths {
        let bytes = &body[from..from + length];
        from += length;
        let frame = bulk::compress(bytes, level).map_err(|error| error.to_string())?;
        run.blocks.push(Block {
            at: file.len() as u64,
            stored: frame.len() as u64,
            length: length as u64,
            codec: ZSTD.to_owned(),
            sha256: flotilla_cbor::Bytes(Sha256::digest(bytes).to_vec()),
        });
        file.extend_from_slice(&frame);
    }
    let index = flotilla_cbor::to_vec(&Index { runs: vec![run] }, &LIMITS).map_err(|error| error.to_string())?;
    file.extend_from_slice(&SKIPPABLE.to_le_bytes());
    file.extend_from_slice(&((index.len() + TAIL) as u32).to_le_bytes());
    file.extend_from_slice(&index);
    file.extend_from_slice(&(index.len() as u32).to_le_bytes());
    file.extend_from_slice(&crc32c::crc32c(&index).to_le_bytes());
    file.extend_from_slice(&VERSION.to_le_bytes());
    file.extend_from_slice(&[0; 2]);
    file.extend_from_slice(MAGIC);
    Ok(file)
}

enum Opened {
    /// The file's runs.
    Runs(Vec<Run>),
    /// Its index starts this far before its end, which is more than was fetched.
    Longer(u64),
}

/// Reads the index at the end of a file of `size` bytes from `end`, the last of them.
fn open(end: &[u8], size: u64) -> Result<Opened, String> {
    let Some((before, tail)) = end.split_last_chunk::<TAIL>() else { return Err("it is too short to be a log's file".into()) };
    let number = |at: usize| u32::from_le_bytes([tail[at], tail[at + 1], tail[at + 2], tail[at + 3]]);
    if &tail[12..] != MAGIC {
        return Err("it does not end as a log's file does".into());
    }
    let version = u16::from_le_bytes([tail[8], tail[9]]);
    if version > VERSION {
        return Err(format!("it is version {version} of the format, and this build reads up to {VERSION}"));
    }
    if version == 0 || tail[10..12] != [0; 2] {
        return Err("its tail is damaged".into());
    }
    let length = number(0) as usize;
    let wrapped = (WRAPPER + length + TAIL) as u64;
    if wrapped > size {
        return Err("its index is damaged: it is longer than the file".into());
    }
    if wrapped > end.len() as u64 {
        return Ok(Opened::Longer(wrapped));
    }
    let (before, index) = before.split_at(before.len() - length);
    let mut wrapper = SKIPPABLE.to_le_bytes().to_vec();
    wrapper.extend_from_slice(&((length + TAIL) as u32).to_le_bytes());
    if crc32c::crc32c(index) != number(4) || !before.ends_with(&wrapper) {
        return Err("its index is damaged".into());
    }
    let unreadable = |error: flotilla_cbor::Error| format!("its index does not read: {error}");
    let Needs { needs } = flotilla_cbor::from_slice(index, &LIMITS).map_err(unreadable)?;
    if !needs.is_empty() {
        return Err(format!("it needs `{}`, which this build does not know", needs.join("`, `")));
    }
    let Index { runs } = flotilla_cbor::from_slice(index, &LIMITS).map_err(unreadable)?;
    Ok(Opened::Runs(runs))
}

/// A stored file, opened: one stream's run of it, and the end of its bytes.
pub(crate) struct File {
    key: Path,
    pub run: Run,
    /// The file's bytes from `from` on.
    from: u64,
    end: Bytes,
}

impl File {
    /// Opens the file of `size` bytes at `key` and finds the run of `stream`'s `generation` in it.
    pub(crate) async fn open(store: &dyn ObjectStore, key: &Path, size: u64, stream: &str, generation: u64) -> Result<Self, Unread> {
        let mut take = OPENED;
        loop {
            let from = size.saturating_sub(take);
            let end = match size {
                0 => Bytes::new(),
                _ => store.get_range(key, from..size).await.map_err(|error| Unread::of(key, error))?,
            };
            let refused = |reason| Error::refused(key, reason);
            match open(&end, size).map_err(refused)? {
                Opened::Longer(length) => take = length,
                Opened::Runs(runs) => {
                    let run = runs.into_iter().find(|run| run.stream == stream && run.generation == generation);
                    let run = run.ok_or_else(|| refused(format!("it holds nothing of generation {generation} of {stream}")))?;
                    run.check(size).map_err(refused)?;
                    return Ok(Self { key: key.clone(), run, from, end });
                }
            }
        }
    }

    /// Its blocks `wanted`, each decompressed and checked. Those not in what opening it fetched take one
    /// request.
    pub(crate) async fn blocks(&self, store: &dyn ObjectStore, wanted: Range<usize>) -> Result<Vec<Bytes>, Unread> {
        let blocks = &self.run.blocks[wanted];
        let absent: Vec<&Block> = blocks.iter().filter(|block| block.at < self.from).collect();
        let (fetched_from, fetched) = match (absent.first(), absent.last()) {
            (Some(first), Some(last)) => {
                let range = first.at..last.at + last.stored;
                (first.at, store.get_range(&self.key, range).await.map_err(|error| Unread::of(&self.key, error))?)
            }
            _ => (0, Bytes::new()),
        };
        let frames = blocks.iter().map(|block| {
            let (from, bytes) = if block.at < self.from { (fetched_from, &fetched) } else { (self.from, &self.end) };
            let at = (block.at - from) as usize;
            (block.clone(), bytes.slice(at..at + block.stored as usize))
        });
        let frames: Vec<_> = frames.collect();
        let decoded = spawn_blocking(move || frames.iter().map(|(block, frame)| decode(block, frame)).collect::<Result<Vec<_>, _>>());
        let decoded = decoded.await.expect("decoding does not panic");
        Ok(decoded.map_err(|reason| Error::refused(&self.key, reason))?)
    }

    /// The whole run's bytes, a block at a time.
    pub(crate) async fn whole(&self, store: &dyn ObjectStore) -> Result<Vec<Bytes>, Unread> {
        self.blocks(store, 0..self.run.blocks.len()).await
    }
}

fn decode(block: &Block, frame: &[u8]) -> Result<Bytes, String> {
    let damaged = |why: &str| format!("the block at {} is damaged: {why}", block.at);
    if zstd_safe::find_frame_compressed_size(frame) != Ok(frame.len())
        || zstd_safe::get_frame_content_size(frame).ok().flatten() != Some(block.length)
    {
        return Err(damaged("it is not one zstd frame of the length the index gives"));
    }
    let bytes = bulk::decompress(frame, block.length as usize).map_err(|error| damaged(&error.to_string()))?;
    match Sha256::digest(&bytes)[..] == block.sha256.0[..] {
        true => Ok(bytes.into()),
        false => Err(damaged("its bytes do not match their hash")),
    }
}
