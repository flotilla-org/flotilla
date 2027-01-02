//! A thread's transcript as one launch left it, read at any offset from its shipped log.

use std::{collections::BTreeMap, io, ops::Range, sync::Arc};

use async_trait::async_trait;
use flotilla_agent_connector::StreamKey;
use object_store::ObjectStore;
use tokio::sync::Mutex;

use crate::{
    ahead::{Ahead, Fetched, Wanted, AT_ONCE},
    chunk::Header,
    chunks::{fetch, ChunkAt, Held},
    log::{Log, Tail},
    page::{malformed, Cursor},
    read::ReadError,
    source::{ByteSource, SourceFile},
};

/// The transcript the newest generation `launch` wrote ends, through the generations it carries
/// on from.
pub struct Shipped {
    store: Arc<dyn ObjectStore>,
    held: Mutex<Transcript>,
    file: SourceFile,
    closed: bool,
    newest: bool,
}

/// What is known of where the transcript's bytes are.
struct Transcript {
    log: Log,
    /// The generations that make it, newest first. Older ones are added as a read reaches them.
    parts: Vec<Tail>,
    /// The chunk read last.
    chunk: Option<(ChunkAt, Header, Vec<u8>)>,
}

impl Shipped {
    /// None where the store holds nothing `launch` wrote of `key`'s stream.
    pub async fn open(store: Arc<dyn ObjectStore>, key: &StreamKey, launch: &str) -> Result<Option<Self>, ReadError> {
        let mut log = Log::of(store.as_ref(), key, Cursor::default()).await?;
        let tail = loop {
            match newest_of(store.as_ref(), &mut log, launch).await {
                Ok(Some(tail)) => break tail,
                Ok(None) => return Ok(None),
                Err(error) => log = log.again(store.as_ref(), Cursor::default(), error).await?,
            }
        };
        let file = SourceFile { path: tail.file.clone(), len: tail.end };
        let (closed, newest) = (tail.closed, log.last_generation() == Some(tail.generation));
        let held = Mutex::new(Transcript { log, parts: vec![tail], chunk: None });
        Ok(Some(Self { store, held, file, closed, newest }))
    }

    pub fn file(&self) -> &SourceFile {
        &self.file
    }

    /// The launch closed its log. One left open may lack the launch's last lines.
    pub fn closed(&self) -> bool {
        self.closed
    }

    /// No later launch has shipped more of the thread.
    pub fn newest(&self) -> bool {
        self.newest
    }

    /// The bytes `[offset, end)`, which the transcript holds.
    async fn bytes(&self, offset: u64, end: u64) -> Result<Vec<u8>, ReadError> {
        let (mut held, store) = (self.held.lock().await, self.store.as_ref());
        loop {
            let read = match held.extend(store, offset).await {
                Ok(()) => held.read(store, offset, end).await,
                Err(error) => Err(error),
            };
            match read {
                Ok(bytes) => return Ok(bytes),
                Err(error) => held.again(store, error).await?,
            }
        }
    }
}

/// The end of the newest generation `launch` wrote. How far back that is is known only on getting there, so
/// as many are fetched at once as were gone through.
async fn newest_of(store: &dyn ObjectStore, log: &mut Log, launch: &str) -> Result<Option<Tail>, ReadError> {
    let mut before = log.last_generation().map_or(0, |last| last + 1);
    let mut wanted = 1;
    loop {
        let generations = log.before(before, wanted);
        let Some(oldest) = generations.last().copied() else { return Ok(None) };
        for tail in log.tails(store, &generations).await {
            let tail = tail?;
            if tail.launch == launch {
                return Ok(Some(tail));
            }
        }
        (before, wanted) = (oldest, (wanted * 2).min(AT_ONCE));
    }
}

impl Transcript {
    /// Lists the stream again where a chunk has gone for its generation to be held in files.
    async fn again(&mut self, store: &dyn ObjectStore, error: ReadError) -> Result<(), ReadError> {
        let now = self.log.again(store, Cursor::default(), error).await?;
        self.log = now;
        let ends = self.parts.first().expect("the launch's generation").generation;
        // What the files say of where the others start and end is the same, but not where they are.
        self.parts = vec![self.log.tails(store, &[ends]).await.remove(0)?];
        self.chunk = None;
        Ok(())
    }

    /// Adds generations to the parts until one holds byte `offset`.
    async fn extend(&mut self, store: &dyn ObjectStore, offset: u64) -> Result<(), ReadError> {
        let mut wanted = 1;
        loop {
            let after = self.parts.last().expect("the launch's generation").clone();
            if after.start <= offset {
                return Ok(());
            }
            let at = self.log.key().generation(after.generation);
            let generations = self.log.before(after.generation, wanted);
            if generations.is_empty() {
                return Err(malformed(&at, format!("nothing holds the bytes before {}", after.start)));
            }
            for tail in self.log.tails(store, &generations).await {
                let next = self.parts.last().expect("the launch's generation");
                if next.start <= offset {
                    return Ok(());
                }
                let tail = tail?;
                if tail.file != next.file || tail.end < next.start || tail.generation + 1 != next.generation {
                    let at = self.log.key().generation(next.generation);
                    return Err(malformed(&at, format!("it starts at {} of a file the one before leaves at {}", next.start, tail.end)));
                }
                self.parts.push(tail);
            }
            wanted = (wanted * 2).min(AT_ONCE);
        }
    }

    /// The bytes `[offset, end)`, which the parts hold, each from where it starts to where the next does.
    async fn read(&mut self, store: &dyn ObjectStore, offset: u64, end: u64) -> Result<Vec<u8>, ReadError> {
        let first = self.parts.iter().position(|part| part.start <= offset).expect("the part that holds it");
        let ends = |index: usize| index.checked_sub(1).map_or(end, |next| self.parts[next].start.min(end));
        let spans = (0..=first).rev().map(|index| (self.parts[index].clone(), self.parts[index].start.max(offset)..ends(index)));
        let spans: Vec<(Tail, Range<u64>)> = spans.filter(|(_, span)| !span.is_empty()).collect();
        let mut bytes = Vec::new();
        for stretch in spans.chunk_by(|(one, _), (next, _)| one.chunk.is_some() == next.chunk.is_some()) {
            let (from, to) = (stretch[0].1.start, stretch[stretch.len() - 1].1.end);
            let more = match stretch[0].0.chunk.is_some() {
                true => self.chunks(store, stretch, from, to).await?,
                false => self.files(store, stretch).await?,
            };
            if more.len() as u64 != to - from {
                let at = self.log.key().generation(stretch[0].0.generation);
                return Err(malformed(&at, format!("it does not hold all of [{from}, {to})")));
            }
            bytes.extend_from_slice(&more);
        }
        Ok(bytes)
    }

    async fn files(&mut self, store: &dyn ObjectStore, stretch: &[(Tail, Range<u64>)]) -> Result<Vec<u8>, ReadError> {
        let ranges: Vec<_> = stretch.iter().map(|(tail, span)| (tail.generation, span.clone())).collect();
        let parts = self.log.files.read(store, &ranges, u64::MAX).await?;
        Ok(parts.into_iter().map(|part| part.bytes).collect::<Vec<_>>().concat())
    }

    /// The bytes `[offset, end)` of generations held in chunks. A listing says where the chunks are but not
    /// what they hold, so the first is found by the sizes of those around one already read, and no other
    /// before it is read but by a near miss; those after it follow on.
    async fn chunks(
        &mut self,
        store: &dyn ObjectStore,
        stretch: &[(Tail, Range<u64>)],
        offset: u64,
        end: u64,
    ) -> Result<Vec<u8>, ReadError> {
        let (first, mut bytes) = self.chunk(store, &stretch[0].0, offset).await?;
        let (chunks, mut last) = (&self.log.chunks, None);
        // The chunks after the first. A close marker holds none of the transcript.
        let mut after = Vec::new();
        for (tail, _) in stretch {
            let generation = tail.generation;
            let from = ChunkAt { generation, seq: if generation == first.generation { first.seq + 1 } else { 0 } };
            let mut chunks = chunks.range(from..=ChunkAt { generation, seq: u64::MAX });
            if tail.closed {
                chunks.next_back();
            }
            after.extend(chunks.map(|(at, held)| Wanted { at: *at, location: held.location.clone(), size: held.size }));
        }
        let (mut ahead, mut start) = (Ahead::new(store, after.into_iter()), offset + bytes.len() as u64);
        while start < end {
            let Some(Fetched { at, location, chunk }) = ahead.next(end - start).await else {
                return Err(malformed(&self.log.key().prefix(), format!("no chunk holds byte {start}")));
            };
            let (header, body) = chunk?;
            if header.file != stretch[0].0.file || header.offset != start || header.end != start + body.len() as u64 {
                return Err(malformed(&location, format!("a chunk of another file, or not the one holding byte {start}")));
            }
            bytes.extend_from_slice(&body);
            start = header.end;
            if start >= end {
                last = Some((at, header, body));
            }
        }
        drop(ahead);
        if last.is_some() {
            self.chunk = last;
        }
        bytes.truncate((end - offset) as usize);
        Ok(bytes)
    }

    /// The chunk of `part` holding `offset`, and the bytes from there to its end.
    async fn chunk(&mut self, store: &dyn ObjectStore, part: &Tail, offset: u64) -> Result<(ChunkAt, Vec<u8>), ReadError> {
        let (generation, last) = (part.generation, part.chunk.clone().expect("a generation in chunks"));
        let (chunks, key): (&BTreeMap<ChunkAt, Held>, &StreamKey) = (&self.log.chunks, self.log.key());
        // Where a chunk of the generation is known to start: the one read last, or its end.
        let (mut seq, mut start) = match self.chunk.as_ref() {
            Some((at, header, body)) if at.generation == generation => {
                if (header.offset..header.end).contains(&offset) {
                    return Ok((*at, body[(offset - header.offset) as usize..].to_vec()));
                }
                (at.seq, header.offset)
            }
            _ => {
                let chunks = chunks.range(ChunkAt { generation, seq: 0 }..=ChunkAt { generation, seq: u64::MAX });
                (chunks.count() as u64, last.end)
            }
        };
        let header = Header { close: false, ..last }.encode().len() as u64;
        let body = |seq: u64| Some(chunks.get(&ChunkAt { generation, seq })?.size.saturating_sub(header).max(1));
        loop {
            let back = offset < start;
            while offset < start && seq > 0 {
                seq -= 1;
                start = start.saturating_sub(body(seq).unwrap_or(1));
            }
            while !back && body(seq).is_some_and(|len| start + len <= offset) {
                start += body(seq).unwrap_or(1);
                seq += 1;
            }
            let at = ChunkAt { generation, seq };
            let location = key.chunk(generation, seq);
            if !chunks.contains_key(&at) {
                return Err(malformed(&location, format!("no chunk holds byte {offset}")));
            }
            let (header, body) = fetch(store, &location).await?;
            if header.file != part.file || header.end.checked_sub(header.offset) != Some(body.len() as u64) {
                return Err(malformed(&location, "a chunk of another file, or not the length it says".into()));
            }
            if (header.offset..header.end).contains(&offset) {
                let bytes = body[(offset - header.offset) as usize..].to_vec();
                self.chunk = Some((at, header, body));
                return Ok((at, bytes));
            }
            // A near miss: headers differ in length by a few digits. Go on from what this one says.
            if offset < header.offset {
                start = header.offset;
                if seq == 0 {
                    return Err(malformed(&location, format!("no chunk holds byte {offset}")));
                }
            } else {
                (seq, start) = (seq + 1, header.end);
            }
        }
    }
}

#[async_trait]
impl ByteSource for Shipped {
    async fn transcript(&self) -> io::Result<Option<SourceFile>> {
        Ok(Some(self.file.clone()))
    }

    async fn read(&self, file: &SourceFile, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let end = file.len.min(self.file.len).min(offset.saturating_add(len as u64));
        if offset >= end {
            return Ok(Vec::new());
        }
        self.bytes(offset, end).await.map_err(io::Error::other)
    }
}
