//! Reads a stream back whole, checking it is what a shipper writes, through [`read_page`].

use std::fmt;

use flotilla_agent_connector::StreamKey;
use object_store::ObjectStore;

use crate::page::{read_page, Cursor};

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
    /// The last chunk's chain hash; none where the generation is not stored in chunks.
    pub chain: Option<String>,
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

impl ReadError {
    /// The error of a `get` of `key`, which a listing named: an object that has gone is a hole in what
    /// the store holds, and anything else the store not answering.
    pub(crate) fn of_listed(key: &str, error: object_store::Error) -> Self {
        match error {
            object_store::Error::NotFound { .. } => {
                Self::Malformed { key: key.to_owned(), reason: "the store lists it and holds it no more".into() }
            }
            error => Self::Store(error),
        }
    }

    /// Whether the store did not answer, which says nothing of what it holds.
    pub fn is_unanswered(&self) -> bool {
        matches!(self, Self::Store(_))
    }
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

/// Every generation of `key`'s stream, in order, each checked: generations numbered from 0 without a gap,
/// chunks or blocks that follow on in the file, each as its hash says and cut at a line end, and nothing
/// after a close. It is [`read_page`] from `0.0` without a
/// limit; a stream the store holds nothing of has no generations.
pub async fn read(store: &dyn ObjectStore, key: &StreamKey) -> Result<Vec<Generation>, ReadError> {
    let page = match read_page(store, key, Cursor::default(), usize::MAX).await {
        Ok(page) => page,
        Err(ReadError::Missing { .. }) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    // Read from `0.0`, each part opens its generation, so its offset is where the generation starts.
    Ok(page
        .parts
        .into_iter()
        .map(|part| Generation {
            number: part.generation,
            launch: part.launch,
            file: part.file,
            start: part.offset,
            bytes: part.bytes,
            chain: part.chain,
            closed: part.closed,
        })
        .collect())
}
