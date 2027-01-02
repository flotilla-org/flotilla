//! A thread's transcript as one launch left it, read at any offset from its shipped log.

use std::{collections::BTreeMap, io, sync::Arc};

use async_trait::async_trait;
use flotilla_agent_connector::StreamKey;
use object_store::ObjectStore;
use tokio::sync::Mutex;

use crate::{
    ahead::{Ahead, Fetched, Wanted},
    chunk::Header,
    page::{chunks, fetch, malformed, Cursor},
    read::ReadError,
    source::{ByteSource, SourceFile},
};

/// The transcript the newest generation `launch` wrote ends, through the generations it carries
/// on from. A listing says where the chunks are but not what they hold, so a read finds its first
/// chunk by the sizes of those around one already read, and reads no other before it but by a near
/// miss; those after it follow on.
pub struct Shipped {
    store: Arc<dyn ObjectStore>,
    key: StreamKey,
    /// How many bytes each object holds, its header included.
    sizes: BTreeMap<Cursor, u64>,
    /// The generations that make the transcript, newest first, each by its last chunk's header.
    /// Older ones are added as a read reaches them.
    parts: Mutex<Vec<(u64, Header)>>,
    /// The chunk read last.
    chunk: Mutex<Option<(Cursor, Header, Vec<u8>)>>,
    file: SourceFile,
    closed: bool,
    newest: bool,
}

impl Shipped {
    /// None where the store holds nothing `launch` wrote of `key`'s stream.
    pub async fn open(store: Arc<dyn ObjectStore>, key: &StreamKey, launch: &str) -> Result<Option<Self>, ReadError> {
        let sizes: BTreeMap<Cursor, u64> = chunks(store.as_ref(), key).await?.into_iter().map(|(at, held)| (at, held.size)).collect();
        let last = sizes.last_key_value().map(|(at, _)| *at);
        let (at, header) = {
            let mut tails = Tails::new(store.as_ref(), key, &sizes, u64::MAX);
            loop {
                match tails.next().await? {
                    Some((at, header)) if header.launch == launch => break (at, header),
                    Some(_) => {}
                    None => return Ok(None),
                }
            }
        };
        let file = SourceFile { path: header.file.clone(), len: header.end };
        let (closed, newest) = (header.close, last == Some(at));
        let parts = Mutex::new(vec![(at.generation, header)]);
        Ok(Some(Self { store, key: key.clone(), sizes, parts, chunk: Mutex::default(), file, closed, newest }))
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

    /// The generation holding byte `offset`, and its last chunk's header.
    async fn part(&self, offset: u64) -> Result<(u64, Header), ReadError> {
        let mut parts = self.parts.lock().await;
        let oldest = parts.last().expect("the launch's generation").0;
        let mut tails = Tails::new(self.store.as_ref(), &self.key, &self.sizes, oldest);
        loop {
            if let Some((generation, header)) = parts.iter().find(|(_, header)| header.start <= offset) {
                return Ok((*generation, header.clone()));
            }
            let (after, next) = parts.last().expect("the launch's generation");
            let location = self.key.chunk(*after, 0);
            let before = tails.next().await?;
            let (before, header) = before.ok_or_else(|| malformed(&location, format!("nothing holds the bytes before {}", next.start)))?;
            if header.file != next.file || header.end != next.start {
                return Err(malformed(&location, format!("it starts at {} of a file the one before leaves at {}", next.start, header.end)));
            }
            parts.push((before.generation, header));
        }
    }

    /// The chunk holding `offset`, and the bytes from there to its end.
    async fn chunk(&self, offset: u64) -> Result<(Cursor, Vec<u8>), ReadError> {
        let (generation, last) = self.part(offset).await?;
        let mut held = self.chunk.lock().await;
        // Where a chunk of the generation is known to start: the one read last, or its end.
        let (mut seq, mut start) = match held.as_ref() {
            Some((at, header, body)) if at.generation == generation => {
                if (header.offset..header.end).contains(&offset) {
                    return Ok((*at, body[(offset - header.offset) as usize..].to_vec()));
                }
                (at.seq, header.offset)
            }
            _ => {
                let chunks = self.sizes.range(Cursor { generation, seq: 0 }..=Cursor { generation, seq: u64::MAX });
                (chunks.count() as u64, last.end)
            }
        };
        let header = Header { close: false, ..last.clone() }.encode().len() as u64;
        let body = |seq: u64| Some(self.sizes.get(&Cursor { generation, seq })?.saturating_sub(header).max(1));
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
            let at = Cursor { generation, seq };
            let location = self.key.chunk(generation, seq);
            if !self.sizes.contains_key(&at) {
                return Err(malformed(&location, format!("no chunk holds byte {offset}")));
            }
            let (header, body) = fetch(self.store.as_ref(), &location).await?;
            if header.file != self.file.path || header.end.checked_sub(header.offset) != Some(body.len() as u64) {
                return Err(malformed(&location, "a chunk of another file, or not the length it says".into()));
            }
            if (header.offset..header.end).contains(&offset) {
                let bytes = body[(offset - header.offset) as usize..].to_vec();
                *held = Some((at, header, body));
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

    /// The transcript's chunks after `at`, through the later generations that carry on from its own. A
    /// close marker holds none of it.
    async fn after(&self, at: Cursor) -> impl Iterator<Item = Wanted> + Send + '_ {
        let parts = self.parts.lock().await;
        let generations: Vec<(u64, bool)> = parts
            .iter()
            .rev()
            .map(|(generation, last)| (*generation, last.close))
            .filter(|(generation, _)| *generation >= at.generation)
            .collect();
        generations.into_iter().flat_map(move |(generation, closed)| {
            let first = Cursor { generation, seq: if generation == at.generation { at.seq + 1 } else { 0 } };
            let mut chunks = self.sizes.range(first..=Cursor { generation, seq: u64::MAX });
            if closed {
                chunks.next_back();
            }
            chunks.map(|(&at, &size)| Wanted { at, location: self.key.chunk(at.generation, at.seq), size })
        })
    }

    /// The bytes `[offset, end)`, which the transcript holds.
    async fn bytes(&self, offset: u64, end: u64) -> Result<Vec<u8>, ReadError> {
        let (first, mut bytes) = self.chunk(offset).await?;
        let mut ahead = Ahead::new(self.store.as_ref(), self.after(first).await);
        let mut start = offset + bytes.len() as u64;
        while start < end {
            let Some(Fetched { at, location, chunk }) = ahead.next(end - start).await else {
                return Err(malformed(&self.key.prefix(), format!("no chunk holds byte {start}")));
            };
            let (header, body) = chunk?;
            if header.file != self.file.path || header.offset != start || header.end != start + body.len() as u64 {
                return Err(malformed(&location, format!("a chunk of another file, or not the one holding byte {start}")));
            }
            bytes.extend_from_slice(&body);
            start = header.end;
            if start >= end {
                *self.chunk.lock().await = Some((at, header, body));
            }
        }
        bytes.truncate((end - offset) as usize);
        Ok(bytes)
    }
}

/// The last chunk's header of each generation before one, newest first. How far back a reader goes is
/// known only as it gets there, so as many are fetched ahead as it has gone through.
struct Tails<'a> {
    ahead: Ahead<'a, Box<dyn Iterator<Item = Wanted> + Send + 'a>>,
    seen: u64,
}

impl<'a> Tails<'a> {
    fn new(store: &'a dyn ObjectStore, key: &'a StreamKey, sizes: &'a BTreeMap<Cursor, u64>, before: u64) -> Self {
        let tail = move |generation: u64| sizes.range(..Cursor { generation, seq: 0 }).next_back().map(|(at, _)| *at);
        let tails = std::iter::successors(tail(before), move |at| tail(at.generation));
        let wanted = tails.map(|at| Wanted { at, location: key.chunk(at.generation, at.seq), size: 1 });
        Self { ahead: Ahead::new(store, Box::new(wanted)), seen: 0 }
    }

    async fn next(&mut self) -> Result<Option<(Cursor, Header)>, ReadError> {
        self.seen += 1;
        let Some(Fetched { at, chunk, .. }) = self.ahead.next(self.seen).await else { return Ok(None) };
        Ok(Some((at, chunk?.0)))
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
