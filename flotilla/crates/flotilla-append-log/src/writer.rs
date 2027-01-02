//! Writes a stream's live files.

use std::sync::Arc;

use bytes::Bytes;
use object_store::{ObjectStore, PutMode, PutOptions, PutPayload};

use crate::{
    error::{Error, Unread},
    file::{encode, pack, About, File, Run},
    listing::{live, Listing},
};

/// A live file is written once and read a few times before it is rolled up, so it is compressed fast.
const LEVEL: i32 = 3;

/// One writer's turn at a stream. It goes on in the generation it is given until another writer's bytes
/// are where its own belong, and then starts a new one.
///
/// A live file's name is sure to be taken only until the file is rolled up and deleted, an hour later at
/// the soonest: a writer that has written nothing for that long is made again from a [`Listing`].
pub struct Writer {
    store: Arc<dyn ObjectStore>,
    stream: String,
    about: About,
    generation: u64,
    end: u64,
    ahead: Ahead,
}

/// What another writer has stored past this one's end, in the same generation.
#[derive(Default)]
struct Ahead {
    bytes: Bytes,
    closed: bool,
}

impl Writer {
    /// Writes `stream` from byte `end` of `generation` on, each file carrying `about`.
    pub fn new(store: Arc<dyn ObjectStore>, stream: impl Into<String>, generation: u64, end: u64, about: About) -> Self {
        Self { store, stream: stream.into(), about, generation, end, ahead: Ahead::default() }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Where the records written so far end.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// Writes `records`, which follow those written before, as the next live file. Where it fails, those
    /// before [`Writer::end`] are stored.
    pub async fn write(&mut self, records: &[&[u8]]) -> Result<(), Error> {
        let mut records = records;
        loop {
            while let Some((record, rest)) = records.split_first().filter(|_| !self.ahead.bytes.is_empty()) {
                if self.ahead.bytes.starts_with(record) {
                    self.ahead.bytes = self.ahead.bytes.slice(record.len()..);
                    self.end += record.len() as u64;
                    records = rest;
                } else {
                    self.start_generation().await?;
                }
            }
            if records.iter().all(|record| record.is_empty()) {
                return Ok(());
            }
            if self.ahead.closed {
                self.start_generation().await?;
            }
            let body: Bytes = records.concat().into();
            let length = body.len() as u64;
            let lengths = pack(records.iter().map(|record| record.len()));
            if self.put(body, lengths, false).await? {
                self.end += length;
                return Ok(());
            }
            self.read_ahead().await?;
            if self.ahead.bytes.is_empty() {
                // The generation is closed here.
                self.start_generation().await?;
            }
        }
    }

    /// Closes the generation: nothing follows in it. Where another writer has gone on in it, it is that
    /// one's to close.
    pub async fn close(self) -> Result<(), Error> {
        if self.ahead.bytes.is_empty() && !self.ahead.closed {
            self.put(Bytes::new(), Vec::new(), true).await?;
        }
        Ok(())
    }

    /// Writes one file at the end; false where its name is taken.
    async fn put(&self, body: Bytes, lengths: Vec<usize>, closed: bool) -> Result<bool, Error> {
        let (stream, about, start) = (self.stream.clone(), self.about.clone(), self.end);
        let run = Run { stream, generation: self.generation, start, end: start + body.len() as u64, closed, about, blocks: Vec::new() };
        let file = encode(run, body, lengths, LEVEL).await?;
        create(self.store.as_ref(), &live(&self.stream, self.generation, self.end)?, file).await
    }

    /// Reads the live file another writer stored at the end.
    async fn read_ahead(&mut self) -> Result<(), Error> {
        let (store, key) = (self.store.as_ref(), live(&self.stream, self.generation, self.end)?);
        let read = async {
            let size = store.head(&key).await.map_err(|error| Unread::of(&key, error))?.size;
            let file = File::open(store, &key, size, &self.stream, self.generation).await?;
            let bytes = file.whole(store).await?.concat();
            Ok(Ahead { bytes: bytes.into(), closed: file.run.closed })
        };
        match read.await {
            Ok(ahead) => self.ahead = ahead,
            // Rolled up since. What it held is not compared, so nothing is written into its generation.
            Err(Unread::Gone(_)) => self.ahead = Ahead { bytes: Bytes::new(), closed: true },
            Err(Unread::Failed(error)) => return Err(error),
        }
        Ok(())
    }

    /// Goes on from the same byte in a generation after every one the store holds.
    async fn start_generation(&mut self) -> Result<(), Error> {
        let listing = Listing::of(self.store.as_ref(), &self.stream).await?;
        let newest = listing.generations().next_back().map(|(generation, _)| generation);
        self.generation = newest.map_or(0, |newest| newest + 1);
        self.ahead = Ahead::default();
        Ok(())
    }
}

/// Stores `file` under `key` unless something is stored there; whether it did.
pub(crate) async fn create(store: &dyn ObjectStore, key: &object_store::path::Path, file: Vec<u8>) -> Result<bool, Error> {
    let options = PutOptions { mode: PutMode::Create, ..PutOptions::default() };
    match store.put_opts(key, PutPayload::from(file), options).await {
        Ok(_) => Ok(true),
        Err(object_store::Error::AlreadyExists { .. }) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
