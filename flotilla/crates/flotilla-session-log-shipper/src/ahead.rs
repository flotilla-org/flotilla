//! Fetches the chunks a reader goes through several at a time, and gives them in order, so a reader
//! waits for a few round trips to the store and not one a chunk.

use futures::{future::BoxFuture, stream::FuturesOrdered, FutureExt, StreamExt};
use object_store::ObjectStore;

use crate::{
    chunk::Header,
    chunks::{fetch, ChunkAt},
    read::ReadError,
};

/// The most objects one read asks the store for at once, which bounds what it holds before it is used.
pub(crate) const AT_ONCE: usize = 16;

/// A chunk to fetch.
pub(crate) struct Wanted {
    pub at: ChunkAt,
    pub location: String,
    /// How many bytes the object holds, its header included, or 1 where its bytes are not
    /// what the reader wants.
    pub size: u64,
}

pub(crate) struct Fetched {
    pub at: ChunkAt,
    pub location: String,
    /// The chunk, or why it was not read: the reader comes to an error only after every chunk before it.
    pub chunk: Result<(Header, Vec<u8>), ReadError>,
}

/// The chunks of `wanted`, in order, up to [`AT_ONCE`] of them fetched or being fetched at a time.
pub(crate) struct Ahead<'a, I> {
    store: &'a dyn ObjectStore,
    wanted: I,
    fetching: FuturesOrdered<BoxFuture<'a, (u64, u64, Fetched)>>,
    /// How much the chunks in `fetching` are taken to give, together.
    expected: u64,
    /// How long the header of the last chunk read was: others differ by a few digits.
    header: u64,
}

impl<'a, I: Iterator<Item = Wanted>> Ahead<'a, I> {
    pub(crate) fn new(store: &'a dyn ObjectStore, wanted: I) -> Self {
        Self { store, wanted, fetching: FuturesOrdered::new(), expected: 0, header: 0 }
    }

    /// The next chunk, for a reader that wants `room` more, this one included. A later one is asked
    /// for only where those before it are not taken to give that much, so next to nothing is fetched
    /// that the reader does not come to.
    pub(crate) async fn next(&mut self, room: u64) -> Option<Fetched> {
        while self.fetching.len() < AT_ONCE && (self.fetching.is_empty() || self.expected < room) {
            let Some(Wanted { at, location, size }) = self.wanted.next() else { break };
            let store = self.store;
            let gives = size.saturating_sub(self.header).max(1);
            self.expected += gives;
            self.fetching.push_back(
                async move {
                    let chunk = fetch(store, &location).await;
                    (size, gives, Fetched { at, location, chunk })
                }
                .boxed(),
            );
        }
        let (size, gives, fetched) = self.fetching.next().await?;
        self.expected -= gives;
        if let Ok((_, body)) = &fetched.chunk {
            self.header = size.saturating_sub(body.len() as u64);
        }
        Some(fetched)
    }
}
