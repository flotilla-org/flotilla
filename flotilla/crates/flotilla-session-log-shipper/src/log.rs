//! A thread's stream as a store holds it: each generation in chunks or in the files of an append-only log,
//! and their readers joined.

use std::{collections::BTreeMap, ops::Range};

use chrono::{DateTime, Utc};
use flotilla_agent_connector::StreamKey;
use flotilla_append_log::{About, Error, Listing, Rest};
use futures::{stream, try_join, StreamExt, TryStreamExt};
use object_store::{ObjectMeta, ObjectStore};

use crate::{
    ahead::AT_ONCE,
    chunk::Header,
    chunks::{self, fetch, ChunkAt, Held},
    page::{malformed, stream_key, Cursor, Page, Part, Place},
    read::ReadError,
    stream::path,
};

/// Every stream's name starts with this.
const SESSIONS: &str = "sessions/";

/// What a file's writer says of it: the launch (AgentSession) that wrote it, and the transcript's path
/// under the harness home.
const LAUNCH: &str = "launch";
const FILE: &str = "file";

/// A stream from one listing. A generation held both ways is being changed from chunks to files, which
/// hold all of it: its files are read.
pub(crate) struct Log {
    key: StreamKey,
    /// The chunks of the generations read from chunks.
    pub chunks: BTreeMap<ChunkAt, Held>,
    pub files: Listing,
    written: Option<(DateTime<Utc>, DateTime<Utc>)>,
}

/// Generations that follow each other and are held the same way.
#[derive(Debug, Clone)]
pub(crate) enum Stored {
    Chunks(Range<u64>),
    Files(Range<u64>),
}

impl Stored {
    pub(crate) fn generations(&self) -> &Range<u64> {
        let (Self::Chunks(generations) | Self::Files(generations)) = self;
        generations
    }
}

/// The end of a generation.
#[derive(Debug, Clone)]
pub(crate) struct Tail {
    pub generation: u64,
    pub launch: String,
    /// The transcript's path, and its bytes `[start, end)` that the generation holds.
    pub file: String,
    pub start: u64,
    pub end: u64,
    pub closed: bool,
    /// The last chunk's header, where it is held in chunks.
    pub chunk: Option<Header>,
}

impl From<Error> for ReadError {
    fn from(error: Error) -> Self {
        match error {
            Error::Store(error) => Self::Store(error),
            Error::Refused { key, reason } => Self::Malformed { key, reason },
        }
    }
}

/// The stream's name in the append-only log format.
fn name(key: &StreamKey) -> String {
    key.prefix().trim_end_matches('/').to_owned()
}

/// What `about` says under `field`, in `generation` of `key`'s stream.
fn said(about: &About, field: &str, key: &StreamKey, generation: u64) -> Result<String, ReadError> {
    about.get(field).cloned().ok_or_else(|| malformed(&key.generation(generation), format!("its files do not say what its {field} is")))
}

impl Log {
    /// Lists `key`'s stream, to be read from `from`: a cursor at a chunk goes on among the chunks of its
    /// generation as long as the store holds them.
    pub(crate) async fn of(store: &dyn ObjectStore, key: &StreamKey, from: Cursor) -> Result<Self, ReadError> {
        let (name, files) = (name(key), async |name: String| Listing::of(store, &name).await.map_err(ReadError::from));
        let (chunks, files) = try_join!(chunks::list(store, key), files(name))?;
        let mut log = Self { key: key.clone(), chunks, files, written: None };
        log.settle(matches!(from.place, Place::Chunk(1..)).then_some(from.generation));
        Ok(log)
    }

    /// Every stream `store` holds.
    pub(crate) async fn every(store: &dyn ObjectStore) -> Result<BTreeMap<StreamKey, Self>, ReadError> {
        let prefix = path(SESSIONS).map_err(|error| malformed(SESSIONS, error.to_string()))?;
        let chunks = async { Ok(store.list(Some(&prefix)).try_collect::<Vec<ObjectMeta>>().await?) };
        let files = async { flotilla_append_log::list(store, SESSIONS.trim_end_matches('/')).await.map_err(ReadError::from) };
        let (chunks, files) = try_join!(chunks, files)?;
        let mut logs: BTreeMap<StreamKey, Self> = BTreeMap::new();
        for (stream, files) in files {
            if let Some(key) = stream.strip_prefix(SESSIONS).and_then(stream_key).filter(|key| name(key) == stream) {
                logs.insert(key.clone(), Self { key, chunks: BTreeMap::new(), files, written: None });
            }
        }
        for meta in chunks {
            let Some(key) = meta.location.as_ref().strip_prefix(SESSIONS).and_then(stream_key) else { continue };
            let Some((at, held)) = Held::of(&key, meta) else { continue };
            let log = logs.entry(key.clone()).or_insert_with(|| {
                let files = Listing::empty(&name(&key));
                Self { key, chunks: BTreeMap::new(), files, written: None }
            });
            log.chunks.insert(at, held);
        }
        for log in logs.values_mut() {
            log.settle(None);
        }
        Ok(logs)
    }

    /// Leaves out the chunks of generations whose files are read: all that has files, but `kept`.
    fn settle(&mut self, kept: Option<u64>) {
        let chunks = self.chunks.values().map(|held| (held.modified, held.modified));
        self.written = chunks.chain(self.files.written()).reduce(|(first, last), (a, b)| (first.min(a), last.max(b)));
        for (generation, _) in self.files.generations().filter(|(generation, _)| Some(*generation) != kept) {
            let mut later = self.chunks.split_off(&ChunkAt { generation, seq: 0 });
            self.chunks.append(&mut later.split_off(&ChunkAt { generation: generation + 1, seq: 0 }));
        }
    }

    /// The stream listed again, where `error` is of a chunk that has gone since it was: its generation is
    /// held in files now. Any other error stands.
    pub(crate) async fn again(&self, store: &dyn ObjectStore, from: Cursor, error: ReadError) -> Result<Self, ReadError> {
        let holds = |log: &Self, location: &str| {
            let at = log.key.parse_chunk(location).map(|(generation, seq)| ChunkAt { generation, seq });
            at.is_some_and(|at| log.chunks.contains_key(&at))
        };
        match &error {
            ReadError::Malformed { key, .. } if holds(self, key) => {
                let now = Self::of(store, &self.key, from).await?;
                if holds(&now, key) {
                    Err(error)
                } else {
                    Ok(now)
                }
            }
            _ => Err(error),
        }
    }

    pub(crate) fn key(&self) -> &StreamKey {
        &self.key
    }

    /// When the first and the last of its objects there now were written.
    pub(crate) fn written(&self) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
        self.written
    }

    pub(crate) fn last_generation(&self) -> Option<u64> {
        let chunks = self.chunks.last_key_value().map(|(at, _)| at.generation);
        chunks.max(self.files.generations().next_back().map(|(generation, _)| generation))
    }

    /// The `count` newest generations held before `generation`, newest first.
    pub(crate) fn before(&self, generation: u64, count: usize) -> Vec<u64> {
        let held = (0..generation).rev().filter(|generation| self.in_chunks(*generation) || self.in_files(*generation));
        held.take(count).collect()
    }

    fn in_chunks(&self, generation: u64) -> bool {
        self.chunks.range(ChunkAt { generation, seq: 0 }..=ChunkAt { generation, seq: u64::MAX }).next().is_some()
    }

    fn in_files(&self, generation: u64) -> bool {
        !self.in_chunks(generation) && self.files.start(generation).is_some()
    }

    /// The generations from `generation` on that are held as it is; none where it is not held.
    pub(crate) fn stretch(&self, generation: u64) -> Option<Stored> {
        let until = |held: &dyn Fn(u64) -> bool| (generation..).find(|generation| !held(*generation)).expect("generations end");
        if self.in_chunks(generation) {
            return Some(Stored::Chunks(generation..until(&|generation| self.in_chunks(generation))));
        }
        self.in_files(generation).then(|| Stored::Files(generation..until(&|generation| self.in_files(generation))))
    }

    /// Reads `stored` from `from`, which is in its first generation, until it gives `max_bytes`.
    pub(crate) async fn read(&mut self, store: &dyn ObjectStore, stored: Stored, from: Cursor, max_bytes: u64) -> Result<Page, ReadError> {
        let first = from.generation;
        let unlike =
            |why: &str| malformed(&self.key.generation(first), format!("{why}, for cursor {from}: read the generation from {first}.0"));
        match (stored, from.place) {
            (Stored::Chunks(generations), Place::Chunk(seq)) => {
                let from = ChunkAt { generation: first, seq };
                let chunks::Read { parts, next, more } = chunks::read(store, &self.key, &self.chunks, generations, from, max_bytes).await?;
                Ok(Page { parts, next: Cursor { generation: next.generation, place: Place::Chunk(next.seq) }, more })
            }
            (Stored::Chunks(_), Place::Byte(_)) => Err(unlike("it is stored in chunks")),
            (Stored::Files(_), Place::Chunk(1..)) => Err(unlike("it is not stored in chunks any more")),
            (Stored::Files(generations), place) => {
                let byte = if let Place::Byte(byte) = place { byte } else { 0 };
                self.read_files(store, generations, from, byte, max_bytes).await
            }
        }
    }

    async fn read_files(
        &mut self,
        store: &dyn ObjectStore,
        generations: Range<u64>,
        from: Cursor,
        byte: u64,
        max_bytes: u64,
    ) -> Result<Page, ReadError> {
        let after = generations.end;
        let ranges: Vec<_> =
            generations.map(|generation| (generation, if generation == from.generation { byte } else { 0 }..u64::MAX)).collect();
        let mut page = Page { parts: Vec::new(), next: from, more: false };
        for part in self.files.read(store, &ranges, max_bytes).await? {
            let (generation, closed) = (part.generation, part.rest == Rest::Closed);
            if part.bytes.last().is_some_and(|last| *last != b'\n') {
                return Err(malformed(&self.key.generation(generation), "a block of it is cut inside a line".into()));
            }
            page.next = match closed {
                true => Cursor::start(generation + 1),
                false => Cursor { generation, place: Place::Byte(part.offset + part.bytes.len() as u64) },
            };
            page.more = part.rest == Rest::More || generation + 1 < after;
            if closed || !part.bytes.is_empty() {
                page.parts.push(Part {
                    generation,
                    launch: said(&part.about, LAUNCH, &self.key, generation)?,
                    file: said(&part.about, FILE, &self.key, generation)?,
                    offset: part.offset,
                    bytes: part.bytes,
                    chain: None,
                    closed,
                });
            }
        }
        Ok(page)
    }

    /// The ends of `generations`, which the store holds, several asked for at a time.
    pub(crate) async fn tails(&mut self, store: &dyn ObjectStore, generations: &[u64]) -> Vec<Result<Tail, ReadError>> {
        let in_files: Vec<u64> = generations.iter().copied().filter(|generation| self.in_files(*generation)).collect();
        let last = |generation: u64| {
            let chunks = self.chunks.range(ChunkAt { generation, seq: 0 }..=ChunkAt { generation, seq: u64::MAX });
            chunks.last().map(|(_, held)| (generation, held.location.clone()))
        };
        let in_chunks: Vec<(u64, String)> = generations.iter().filter_map(|generation| last(*generation)).collect();
        let fetching = stream::iter(in_chunks).map(|(generation, location)| async move {
            let header = fetch(store, &location).await.map(|(header, _)| header);
            let tail = header.map(|header| Tail {
                generation,
                launch: header.launch.clone(),
                file: header.file.clone(),
                start: header.start,
                end: header.end,
                closed: header.close,
                chunk: Some(header),
            });
            (generation, tail)
        });
        let mut tails: BTreeMap<u64, Result<Tail, ReadError>> = fetching.buffered(AT_ONCE).collect().await;
        if !in_files.is_empty() {
            for (generation, latest) in in_files.iter().zip(self.files.latest(store, &in_files).await) {
                let tail = latest.map_err(ReadError::from).and_then(|latest| {
                    Ok(Tail {
                        generation: *generation,
                        launch: said(&latest.about, LAUNCH, &self.key, *generation)?,
                        file: said(&latest.about, FILE, &self.key, *generation)?,
                        start: self.files.start(*generation).expect("a generation that was read"),
                        end: latest.end,
                        closed: latest.closed,
                        chunk: None,
                    })
                });
                tails.insert(*generation, tail);
            }
        }
        generations.iter().map(|generation| tails.remove(generation).expect("a generation the store holds")).collect()
    }
}
