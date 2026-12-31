//! The snapshot document (#5081): one kind's state in one log, as one part of a snapshot.
//!
//! It is the document one host already sends another for a full copy, with column names written
//! once per kind, in canonical CBOR:
//!
//! ```text
//! { v: 1,
//!   kind: "cv",
//!   tables: [ { path: [], key: [], columns: ["phase", "project", ...] },
//!             { path: ["seats"], key: ["name"], columns: [...] } ],
//!   records: [ { n: name, s: position of its last write, c: created (nanoseconds),
//!                w: { w: writer, t: at, i: items }, r: [rows of each table], u: true } ],
//!   deleted: [ { n: name, s: position of its delete } ] }
//! ```
//!
//! Each row is one array, its key values then its columns', as its table's header names them.
//! Reading follows the rules stored records follow: a field this build does not know is ignored,
//! and a missing optional one stays absent. Matching columns by name, keeping what this build does
//! not declare and refusing a missing required column belong to the backend that knows the kinds.

use std::io;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    by::By,
    engine::{log::SnapshotPart, state::Why},
    time::CreatedAt,
    value::{Hash, Value},
};

/// The format this build writes and reads. A document of a later format is refused.
pub const SNAPSHOT_FORMAT: u64 = 1;

/// Bounds of one part. A kind's whole state is one part, so a part is far larger than an entry.
pub const SNAPSHOT_LIMITS: flotilla_cbor::Limits =
    flotilla_cbor::Limits { max_message: 1 << 30, max_depth: 16, max_elements: 1 << 26, max_byte_string: 1024 * 1024 };

/// The bounds of one record, or one header, of a part: a record is two deep in its document.
const ITEM_LIMITS: flotilla_cbor::Limits = flotilla_cbor::Limits { max_depth: SNAPSHOT_LIMITS.max_depth - 2, ..SNAPSHOT_LIMITS };

/// One kind's state, as one snapshot part holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotDocument {
    pub v: u64,
    pub kind: String,
    pub tables: Vec<SnapshotTable>,
    pub records: Vec<SnapshotRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<SnapshotDeleted>,
}

/// One table of a kind, named once: the fields from the root that reach it (none for the root),
/// its key columns (the owner's left out) and its data columns, in row order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SnapshotTable {
    pub path: Vec<String>,
    pub key: Vec<String>,
    pub columns: Vec<String>,
}

/// One record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRecord {
    /// Its name.
    pub n: String,
    /// The position of its last write.
    pub s: u64,
    /// When it was created, in nanoseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c: Option<CreatedAt>,
    /// Who asked for the change that created it.
    #[serde(default, skip_serializing_if = "By::is_nobody")]
    pub m: By,
    /// Why it is as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<Why>,
    /// The rows of each table, in the order of the document's tables; each row its key values then
    /// its columns'.
    pub r: Vec<Vec<Vec<Value>>>,
    /// Present only when this build could not read an entry of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub u: bool,
}

/// A record deleted and not yet expunged.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SnapshotDeleted {
    pub n: String,
    pub s: u64,
}

/// A part that is not a snapshot document this build reads.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotDocumentError {
    #[error("snapshot document: {0}")]
    Cbor(#[from] flotilla_cbor::Error),
    #[error("snapshot document format {found} is newer than this build's {known}")]
    Format { found: u64, known: u64 },
    #[error("record {record} would not be read as it is written")]
    Differs { record: String },
    #[error("snapshot storage: {0}")]
    Io(#[from] io::Error),
}

impl SnapshotDocument {
    pub fn new(kind: impl Into<String>, tables: Vec<SnapshotTable>) -> SnapshotDocument {
        SnapshotDocument { v: SNAPSHOT_FORMAT, kind: kind.into(), tables, records: Vec::new(), deleted: Vec::new() }
    }

    /// Canonical CBOR: equal documents are equal bytes.
    pub fn encode(&self) -> Result<Vec<u8>, SnapshotDocumentError> {
        Ok(flotilla_cbor::to_vec(self, &SNAPSHOT_LIMITS)?)
    }

    pub fn decode(bytes: &[u8]) -> Result<SnapshotDocument, SnapshotDocumentError> {
        let document: SnapshotDocument = flotilla_cbor::from_slice(bytes, &SNAPSHOT_LIMITS)?;
        if document.v > SNAPSHOT_FORMAT {
            return Err(SnapshotDocumentError::Format { found: document.v, known: SNAPSHOT_FORMAT });
        }
        Ok(document)
    }

    /// Only the kind of an encoded document: what names a part whose document this build cannot
    /// otherwise read.
    pub fn kind_of(bytes: &[u8]) -> Result<String, SnapshotDocumentError> {
        #[derive(Deserialize)]
        struct KindOnly {
            kind: String,
        }
        Ok(flotilla_cbor::from_slice::<KindOnly>(bytes, &SNAPSHOT_LIMITS)?.kind)
    }
}

/// Where a state writes its snapshot: a part begun, then its body in pieces, then the next.
pub trait PartSink {
    fn begin(&mut self, kind: &str) -> io::Result<()>;
    fn write(&mut self, bytes: &[u8]) -> io::Result<()>;
}

impl PartSink for Vec<SnapshotPart> {
    fn begin(&mut self, kind: &str) -> io::Result<()> {
        self.push(SnapshotPart { kind: kind.to_owned(), body: Vec::new() });
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.last_mut().ok_or_else(no_part)?.body.extend_from_slice(bytes);
        Ok(())
    }
}

pub(super) fn no_part() -> io::Error {
    io::Error::other("no snapshot part was begun")
}

/// Writes one part a record at a time, holding no more than one: the bytes
/// [`SnapshotDocument::encode`] gives the whole.
pub struct PartWriter<'s> {
    to: &'s mut dyn PartSink,
    written: usize,
    /// Records promised and not yet written.
    left: usize,
}

impl<'s> PartWriter<'s> {
    /// Begins `kind`'s part, of `records` records to come. `deleted` is in name order.
    pub fn begin(
        to: &'s mut dyn PartSink,
        kind: &str,
        tables: &[SnapshotTable],
        deleted: impl ExactSizeIterator<Item = SnapshotDeleted>,
        records: usize,
    ) -> Result<PartWriter<'s>, SnapshotDocumentError> {
        to.begin(kind)?;
        let mut part = PartWriter { to, written: 0, left: records };
        // Canonical order: the shortest key first.
        part.put(&flotilla_cbor::map_head(4 + usize::from(deleted.len() > 0)))?;
        part.item("v")?;
        part.item(&SNAPSHOT_FORMAT)?;
        part.item("kind")?;
        part.item(kind)?;
        part.item("tables")?;
        part.item(tables)?;
        if deleted.len() > 0 {
            part.item("deleted")?;
            part.array(deleted.len())?;
            for deleted in deleted {
                part.item(&deleted)?;
            }
        }
        part.item("records")?;
        part.array(records)?;
        Ok(part)
    }

    /// Writes the next record in name order, once `again`, which reads it as a start does and says
    /// what it would then write, gives the same bytes. What the record replaces is removed on the
    /// strength of it, and a digest shows only that the bytes were kept.
    pub fn record(
        &mut self,
        record: &SnapshotRecord,
        again: impl FnOnce(SnapshotRecord) -> Result<SnapshotRecord, SnapshotDocumentError>,
    ) -> Result<(), SnapshotDocumentError> {
        let bytes = flotilla_cbor::to_vec(record, &ITEM_LIMITS)?;
        let read = flotilla_cbor::from_slice(&bytes, &ITEM_LIMITS)?;
        if flotilla_cbor::to_vec(&again(read)?, &ITEM_LIMITS)? != bytes {
            return Err(SnapshotDocumentError::Differs { record: record.n.clone() });
        }
        self.left =
            self.left.checked_sub(1).ok_or_else(|| SnapshotDocumentError::from(io::Error::other("a record more than the part said")))?;
        self.put(&bytes)
    }

    pub fn end(self) -> Result<(), SnapshotDocumentError> {
        match self.left {
            0 => Ok(()),
            left => Err(io::Error::other(format!("{left} records fewer than the part said")).into()),
        }
    }

    fn array(&mut self, len: usize) -> Result<(), SnapshotDocumentError> {
        if len > SNAPSHOT_LIMITS.max_elements {
            return Err(io::Error::other(format!("{len} items, limit {}", SNAPSHOT_LIMITS.max_elements)).into());
        }
        self.put(&flotilla_cbor::array_head(len))
    }

    fn item<T: Serialize + ?Sized>(&mut self, item: &T) -> Result<(), SnapshotDocumentError> {
        self.put(&flotilla_cbor::to_vec(item, &ITEM_LIMITS)?)
    }

    fn put(&mut self, bytes: &[u8]) -> Result<(), SnapshotDocumentError> {
        self.written += bytes.len();
        if self.written > SNAPSHOT_LIMITS.max_message {
            return Err(io::Error::other(format!("a part over {} bytes", SNAPSHOT_LIMITS.max_message)).into());
        }
        Ok(self.to.write(bytes)?)
    }
}

/// Gives `each` every document the records of an encoded part name, holding one record at a time.
pub fn part_documents(part: impl io::Read, each: &mut dyn FnMut(Hash)) -> Result<(), SnapshotDocumentError> {
    let mut items = flotilla_cbor::Items::new(part, &SNAPSHOT_LIMITS);
    for _ in 0..items.map()? {
        let key: String = flotilla_cbor::from_slice(items.item()?, &SNAPSHOT_LIMITS)?;
        match key.as_str() {
            "v" => {
                let found: u64 = flotilla_cbor::from_slice(items.item()?, &SNAPSHOT_LIMITS)?;
                if found > SNAPSHOT_FORMAT {
                    return Err(SnapshotDocumentError::Format { found, known: SNAPSHOT_FORMAT });
                }
            }
            "records" => {
                for _ in 0..items.array()? {
                    let record: SnapshotRecord = flotilla_cbor::from_slice(items.item()?, &SNAPSHOT_LIMITS)?;
                    for value in record.r.iter().flatten().flatten() {
                        if let Value::Object(hash) = value {
                            each(*hash);
                        }
                    }
                }
            }
            "deleted" => {
                for _ in 0..items.array()? {
                    items.item()?;
                }
            }
            _ => drop(items.item()?),
        }
    }
    Ok(())
}

/// A part's digest, SHA-256 of its body, taken as the body passes.
#[derive(Clone, Default)]
pub struct PartDigest(Sha256);

impl PartDigest {
    pub fn add(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub fn end(self) -> Hash {
        Hash(self.0.finalize().into())
    }
}
