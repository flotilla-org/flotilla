//! A thread's transcript as one launch left it, read at any offset from its shipped log.

use std::{collections::BTreeMap, io, sync::Arc};

use async_trait::async_trait;
use flotilla_agent_connector::StreamKey;
use futures::TryStreamExt;
use object_store::ObjectStore;
use tokio::sync::Mutex;

use crate::{
    chunk::Header,
    page::{fetch, malformed, Cursor},
    read::ReadError,
    source::{ByteSource, SourceFile},
    stream::path,
};

/// The transcript the newest generation `launch` wrote ends, through the generations it carries
/// on from. A listing says where the chunks are but not what they hold, so a read finds its first
/// chunk by the sizes of those around one already read, and reads no other but by a near miss.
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
        let prefix = path(&key.prefix()).map_err(|error| malformed(&key.prefix(), error.to_string()))?;
        let mut sizes = BTreeMap::new();
        let mut listing = store.list(Some(&prefix));
        while let Some(meta) = listing.try_next().await? {
            let location = meta.location.to_string();
            let (generation, seq) = key.parse_chunk(&location).ok_or_else(|| malformed(&location, "not a chunk key".into()))?;
            sizes.insert(Cursor { generation, seq }, meta.size);
        }
        let last = sizes.last_key_value().map(|(at, _)| *at);
        let mut newest = last;
        while let Some(at) = newest {
            let (header, _) = fetch(store.as_ref(), &key.chunk(at.generation, at.seq)).await?;
            if header.launch == launch {
                let file = SourceFile { path: header.file.clone(), len: header.end };
                let (closed, newest) = (header.close, last == Some(at));
                let parts = Mutex::new(vec![(at.generation, header)]);
                return Ok(Some(Self { store, key: key.clone(), sizes, parts, chunk: Mutex::default(), file, closed, newest }));
            }
            newest = sizes.range(..Cursor { generation: at.generation, seq: 0 }).next_back().map(|(at, _)| *at);
        }
        Ok(None)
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
        loop {
            if let Some((generation, header)) = parts.iter().find(|(_, header)| header.start <= offset) {
                return Ok((*generation, header.clone()));
            }
            let (after, next) = parts.last().expect("the launch's generation");
            let location = self.key.chunk(*after, 0);
            let before = self.sizes.range(..Cursor { generation: *after, seq: 0 }).next_back().map(|(at, _)| *at);
            let before = before.ok_or_else(|| malformed(&location, format!("nothing holds the bytes before {}", next.start)))?;
            let (header, _) = fetch(self.store.as_ref(), &self.key.chunk(before.generation, before.seq)).await?;
            if header.file != next.file || header.end != next.start {
                return Err(malformed(&location, format!("it starts at {} of a file the one before leaves at {}", next.start, header.end)));
            }
            parts.push((before.generation, header));
        }
    }

    /// The bytes from `offset` to the end of the chunk holding it.
    async fn chunk(&self, offset: u64) -> Result<Vec<u8>, ReadError> {
        let (generation, last) = self.part(offset).await?;
        let mut held = self.chunk.lock().await;
        // Where a chunk of the generation is known to start: the one read last, or its end.
        let (mut seq, mut start) = match held.as_ref() {
            Some((at, header, body)) if at.generation == generation => {
                if (header.offset..header.end).contains(&offset) {
                    return Ok(body[(offset - header.offset) as usize..].to_vec());
                }
                (at.seq, header.offset)
            }
            _ => {
                let chunks = self.sizes.range(Cursor { generation, seq: 0 }..=Cursor { generation, seq: u64::MAX });
                (chunks.count() as u64, last.end)
            }
        };
        let header = Header { close: false, ..last.clone() }.encode(&[]).len() as u64;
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
                return Ok(bytes);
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
        let mut bytes = Vec::new();
        while offset + (bytes.len() as u64) < end {
            bytes.extend(self.chunk(offset + bytes.len() as u64).await.map_err(io::Error::other)?);
        }
        bytes.truncate(end.saturating_sub(offset) as usize);
        Ok(bytes)
    }
}
