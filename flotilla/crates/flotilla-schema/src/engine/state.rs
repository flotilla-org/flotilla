//! The state interface: what a log's entries build, per log.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    by::By,
    engine::{
        log::{Entry, EntryLog, SnapshotPart},
        snapshot::PartSink,
    },
    event::{ChangeHeader, ChangeItem},
    time::{CreatedAt, Timestamp},
    value::{Hash, KindCode, Rows},
};

/// Why a record is as it is: the change of its newest entry, without the home and position that
/// place the change in its log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Why {
    #[serde(rename = "w")]
    pub writer: String,
    #[serde(rename = "t")]
    pub at: Timestamp,
    #[serde(rename = "i", default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<ChangeItem>,
    #[serde(rename = "b", default, skip_serializing_if = "By::is_nobody")]
    pub by: By,
}

impl From<&ChangeHeader> for Why {
    fn from(change: &ChangeHeader) -> Self {
        Why { writer: change.writer.clone(), at: change.at, items: change.items.clone(), by: change.by.clone() }
    }
}

/// One record as a state holds it. Its rows name documents by hash and never hold their bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateRecord {
    pub kind: KindCode,
    pub name: String,
    /// The position of its last write.
    pub position: u64,
    /// When it was created at its home; none only for a record whose snapshot did not say.
    pub created: Option<CreatedAt>,
    /// Who asked for the change that created it.
    pub made_by: By,
    pub why: Option<Why>,
    /// Its rows, per table in pre-order, each table sorted by key; `objects` is always empty.
    pub rows: Rows,
    /// This build could not read all of it: an entry or its snapshot named a part this build does
    /// not declare, of a closed kind.
    pub unread: bool,
}

/// What a state could not do.
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("log {log} at {position}: {reason}")]
    Refused { log: String, position: u64, reason: String },
    #[error("log {log}: snapshot part {kind}: {reason}")]
    Snapshot { log: String, kind: String, reason: String },
    #[error("state storage: {0}")]
    Storage(String),
}

impl StateError {
    pub fn storage(error: impl std::fmt::Display) -> StateError {
        StateError::Storage(error.to_string())
    }
}

/// Where a state reads documents it needs and does not hold: its log.
pub trait DocumentSource {
    fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, String>;
}

impl<L: EntryLog + ?Sized> DocumentSource for L {
    fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, String> {
        EntryLog::documents(self, hashes).map_err(|error| error.to_string())
    }
}

/// The state a log's entries build (#5081), per log. Two backends implement it: in memory, which
/// daemons run on, and SQLite. One contract suite runs against both through this trait.
pub trait EngineState: Send {
    /// Whether [`EngineState::apply`] needs an event's documents: in memory it does not, since
    /// documents stay on disk.
    fn needs_documents(&self) -> bool;

    /// Whether this build knows the kind `kind` (a kind's code), one it has retired included: an
    /// entry of a kind it does not know, or has retired, moves the log's position and nothing else.
    /// What a retired kind held is dropped, where an unknown one's is kept.
    fn knows(&self, kind: &str) -> bool;

    /// Applies `entry`, the next of its log. An event comes with `change`, the change it belongs
    /// to. An entry of a kind this build does not know moves the log's position and nothing else.
    fn apply(&mut self, entry: &Entry, change: Option<&ChangeHeader>) -> Result<(), StateError>;

    /// The position of the last entry applied to `log`, or of the snapshot it was restored from.
    fn position(&mut self, log: &str) -> Result<u64, StateError>;

    /// Every log the state holds, by name.
    fn logs(&mut self) -> Result<Vec<String>, StateError>;

    fn record(&mut self, log: &str, kind: KindCode, name: &str) -> Result<Option<StateRecord>, StateError>;

    /// Every record of `kind` in `log`, by name, those marked unread included.
    fn records(&mut self, log: &str, kind: KindCode) -> Result<Vec<StateRecord>, StateError>;

    /// The records of `kind` in `log` deleted and not yet expunged, by name, with their delete's
    /// position.
    fn deleted(&mut self, log: &str, kind: KindCode) -> Result<Vec<(String, u64)>, StateError>;

    /// Writes `log`'s state as snapshot parts, one per kind it holds, in kind order: kinds this build
    /// does not know and columns it does not declare kept as the snapshot it was restored from had
    /// them. A record that would not be read back the same refuses the snapshot.
    fn write_snapshot(&mut self, log: &str, to: &mut dyn PartSink) -> Result<(), StateError>;

    /// The parts [`EngineState::write_snapshot`] writes, in memory.
    fn snapshot(&mut self, log: &str) -> Result<Vec<SnapshotPart>, StateError> {
        let mut parts = Vec::new();
        self.write_snapshot(log, &mut parts)?;
        Ok(parts)
    }

    /// Replaces `log`'s state with the snapshot at `position` made of `parts`. A part that cannot
    /// be read refuses the whole snapshot and leaves the state as it was.
    fn restore(&mut self, log: &str, position: u64, parts: &[SnapshotPart], documents: &dyn DocumentSource) -> Result<(), StateError>;

    /// Every document `log`'s state names.
    fn documents(&mut self, log: &str) -> Result<BTreeSet<Hash>, StateError>;
}

impl<S: EngineState + ?Sized> EngineState for Box<S> {
    fn needs_documents(&self) -> bool {
        (**self).needs_documents()
    }
    fn knows(&self, kind: &str) -> bool {
        (**self).knows(kind)
    }
    fn apply(&mut self, entry: &Entry, change: Option<&ChangeHeader>) -> Result<(), StateError> {
        (**self).apply(entry, change)
    }
    fn position(&mut self, log: &str) -> Result<u64, StateError> {
        (**self).position(log)
    }
    fn logs(&mut self) -> Result<Vec<String>, StateError> {
        (**self).logs()
    }
    fn record(&mut self, log: &str, kind: KindCode, name: &str) -> Result<Option<StateRecord>, StateError> {
        (**self).record(log, kind, name)
    }
    fn records(&mut self, log: &str, kind: KindCode) -> Result<Vec<StateRecord>, StateError> {
        (**self).records(log, kind)
    }
    fn deleted(&mut self, log: &str, kind: KindCode) -> Result<Vec<(String, u64)>, StateError> {
        (**self).deleted(log, kind)
    }
    fn write_snapshot(&mut self, log: &str, to: &mut dyn PartSink) -> Result<(), StateError> {
        (**self).write_snapshot(log, to)
    }
    fn restore(&mut self, log: &str, position: u64, parts: &[SnapshotPart], documents: &dyn DocumentSource) -> Result<(), StateError> {
        (**self).restore(log, position, parts, documents)
    }
    fn documents(&mut self, log: &str) -> Result<BTreeSet<Hash>, StateError> {
        (**self).documents(log)
    }
}
