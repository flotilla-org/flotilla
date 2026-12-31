//! A store's records as callers name them: ids, stamps, changes, loaded values and the snapshot one
//! home sends another.

use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, RwLock},
};

use flotilla_schema::{
    By, ChangeHeader, Code, CreatedAt, DecodeError, Decoder, Event, Identity, Kind, KindCode, NewChange, Rows, Timestamp,
};
use serde::{Deserialize, Serialize};

use crate::StoreError;

/// A change opened at this store's home (#4024): its sequence there. Every write names the change
/// it belongs to; a change outlives the write that opened it, so later writes may name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChangeId(pub u64);

/// The change a write belongs to: one already opened ([`Write::open_change`]), shared by every
/// write of one apply, or a new one this write opens for itself.
#[derive(Debug, Clone, Copy)]
pub enum InChange<'a> {
    Opened(ChangeId),
    New(&'a NewChange),
}

impl From<ChangeId> for InChange<'_> {
    fn from(id: ChangeId) -> Self {
        InChange::Opened(id)
    }
}

impl<'a> From<&'a NewChange> for InChange<'a> {
    fn from(change: &'a NewChange) -> Self {
        InChange::New(change)
    }
}

/// A resource's local id: given as the store first holds the resource. Local to one
/// opened store; logical rows never carry it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceId(pub i64);

impl fmt::Display for ResourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What a write produced: the resource and its new version (the home sequence of the write).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub id: ResourceId,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Loaded<K> {
    pub id: ResourceId,
    pub name: String,
    pub home: String,
    pub version: u64,
    pub value: K,
}

impl<K> Loaded<K> {
    pub fn stamp(&self) -> Stamp {
        Stamp { id: self.id, version: self.version }
    }
}

/// A resource's stored rows, independent of local ids: snapshots of one resource in two
/// databases compare equal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub kind: KindCode,
    pub name: String,
    pub home: String,
    pub version: u64,
    /// Rows per table in pre-order, each table sorted by key.
    pub rows: Rows,
    /// Why the resource is as it is: its newest entry's change, or for a resource this store holds
    /// from a snapshot, the cause that snapshot carried. A restore records it, so a record that
    /// crosses hosts by snapshot keeps the reason it was written (#3108).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<ChangeHeader>,
    /// When the resource was created at its home: a restore records it, so a replica installed
    /// from a snapshot reads the home's creation time, not the time it was installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<CreatedAt>,
    /// Who asked for the change that created it.
    #[serde(default, skip_serializing_if = "By::is_nobody")]
    pub made_by: By,
    /// Earlier entries of the resource its readers need and its rows do not hold, as the kind's
    /// [`CarriedEdges`] names them (a retired convoy's end), each with its change. A restore
    /// records each as an entry of the resource, so a replica reads it as the home does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<CarriedEntry>,
    /// The receipts this resource wrote that a reader elsewhere may still need.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<CarriedEntry>,
    /// A closed kind's record marked unread: an entry named a part this build does not declare,
    /// so its rows are not the record.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
    /// Each table of `rows`, named: what a snapshot sent to another store carries, so a build
    /// whose tables differ restores the rows by name. Empty for a snapshot of this store's own
    /// tables, whose rows are positional in them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<TableHeader>,
}

/// One table of a [`Snapshot`]'s rows, named once: the fields from the root that reach it (none
/// for the root), its key columns (the owner's left out) and its data columns, in row order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableHeader {
    pub path: Vec<String>,
    pub key: Vec<String>,
    pub columns: Vec<String>,
}

/// An entry a [`Snapshot`] carries, with the change it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarriedEntry {
    pub event: Event,
    pub change: ChangeHeader,
}

/// For a snapshot of a resource of one kind, the edges whose newest entry the snapshot carries:
/// what a reader of the resource needs that its rows do not hold. See [`Store::carry`].
pub type CarriedEdges = dyn Fn(&Snapshot) -> Result<Vec<Code>, StoreError> + Send + Sync;

/// Whether a record, of which this is the snapshot, still needs the receipts for it. See
/// [`crate::stream::Service::carry_receipts`].
pub type NeedsReceipts = dyn Fn(&Snapshot) -> bool + Send + Sync;

/// What each kind's snapshots carry beside their rows.
#[derive(Default)]
pub(crate) struct Carried {
    pub(crate) edges: BTreeMap<KindCode, Arc<CarriedEdges>>,
    pub(crate) receipts: BTreeMap<KindCode, Arc<NeedsReceipts>>,
}

/// [`Carried`], shared by a store and the readers its service opens.
pub(crate) type Carriers = Arc<RwLock<Carried>>;

impl Snapshot {
    pub fn decode<K: Kind>(&self) -> Result<K, StoreError> {
        self.clone().into_value()
    }

    /// Like [`Snapshot::decode`], without copying the rows. A holder kind takes the snapshot's
    /// name and version ([`Kind::with_identity`]).
    pub fn into_value<K: Kind>(self) -> Result<K, StoreError> {
        if self.kind != K::CODE {
            return Err(DecodeError::WrongKind { expected: K::KIND.to_owned(), found: self.kind.to_string() }.into());
        }
        if self.unread {
            return Err(StoreError::Unread { kind: self.kind, name: self.name });
        }
        match Decoder::decode::<K>(self.rows) {
            Ok(value) => Ok(value.with_identity(&self.name, self.version)),
            Err(reason) => {
                let identity = Box::new(Identity { kind: self.kind, name: self.name, home: self.home });
                Err(StoreError::Unreadable { kind: K::KIND.to_owned(), identity, reason: Box::new(reason) })
            }
        }
    }
}

/// What `apply` did with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// The event's rows were written; the resource is at the event's sequence.
    Applied(Stamp),
    /// An expunge: the identity's entries and identity are gone, and the entry is logged.
    Expunged,
    /// The resource was already at or past the event's sequence; nothing was written.
    Duplicate(ResourceId),
    /// The event's identity was expunged: the event is a replayed expunge, or one older than the
    /// logged expunge that is its tombstone. Its identity is gone, so there is no resource to
    /// name; nothing was written, and an expunged resource never returns.
    AlreadyExpunged,
}

/// A position in one resource's entries about it: after the entry at this time, home and sequence.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AboutCursor {
    pub(crate) at: Timestamp,
    pub(crate) home: String,
    pub(crate) seq: u64,
}

/// One page of entries about a resource. `next` is present when the page is full: pass it back
/// as `after` for the next page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AboutPage {
    pub events: Vec<Event>,
    pub next: Option<AboutCursor>,
}
