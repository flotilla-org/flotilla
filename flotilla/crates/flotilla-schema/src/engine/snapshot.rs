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

use serde::{Deserialize, Serialize};

use crate::{
    engine::state::Why,
    time::CreatedAt,
    value::{Hash, Value},
};

/// The format this build writes and reads. A document of a later format is refused.
pub const SNAPSHOT_FORMAT: u64 = 1;

/// Bounds of one part. A kind's whole state is one part, so a part is far larger than an entry.
pub const SNAPSHOT_LIMITS: flotilla_cbor::Limits =
    flotilla_cbor::Limits { max_message: 1 << 30, max_depth: 16, max_elements: 1 << 26, max_byte_string: 1024 * 1024 };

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

/// A part's digest: SHA-256 of its body.
pub fn digest(body: &[u8]) -> Hash {
    Hash::of(body)
}
