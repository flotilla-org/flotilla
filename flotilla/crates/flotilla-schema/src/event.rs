//! Log entries: one event per write, as the per-home `log` holds it (#3392 G8).
//!
//! An entry is a header (the cause, its change and, for an edge, its codes, master and arguments)
//! and an [`Effect`]: the authoritative change, in the kind's own named terms
//! (fields, collections, columns), never positional row operations. A store applies an effect
//! to its tables in one place, whether the event is its own write or another home's; replicas
//! apply effects without re-running machines, and reads never replay the log.
//!
//! An effect is ADR 0063 canonical CBOR (`flotilla_cbor::to_vec`), so equal effects are equal
//! bytes in every database that logs them. Field and variant names are one letter: an effect is
//! stored once per write and read on every catch-up. It is stored data under ADR 0047's N→N+1
//! rule once a production generation writes it: maps with named fields, so a later generation
//! adds a field with a serde `default`, and the one-letter names are stable and never reused.
//! Column, field and table names inside it are the descriptor's; a renamed field keeps its old
//! name as `#[store(alias = "old")]`, and a store resolves names through its aliases.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    by::By,
    code::Code,
    inline::{Cbor, INLINE_LIMITS},
    time::{CreatedAt, Timestamp},
    value::{Hash, Identity, KindCode, Value},
};

/// Bounds of one encoded entry or effect.
///
/// A frozen document is at most 1 MiB of canonical CBOR (`Frozen::new` uses the ADR 0063
/// defaults), so one byte string may be 1 MiB, which also bounds a `Blob` column. A write may
/// name several objects and many rows, so an entry as a whole may be 16 MiB, and one array or map
/// (the changes, or one row's values) may hold 2^20 elements; the message bound already caps
/// memory. The depth an entry reaches is 8 (entry, effect, changes, change, row path, step, key,
/// value). A write whose entry exceeds these bounds is refused rather than logged partially.
pub const LOG_LIMITS: flotilla_cbor::Limits =
    flotilla_cbor::Limits { max_message: 16 * 1024 * 1024, max_depth: 16, max_elements: 1 << 20, max_byte_string: 1024 * 1024 };

/// Column values by column name. A null column is omitted.
pub type Named = BTreeMap<String, Value>;

/// Why an entry was written: its `cause` column. An edge's header carries the kind's edge code
/// and the codes of the labels it leaves and enters, which the writer and `apply` check against
/// the kind (one table cannot hold a per-kind CHECK).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cause {
    #[serde(rename = "c")]
    Create,
    /// A spec edit.
    #[serde(rename = "s")]
    Edit,
    #[serde(rename = "e")]
    Edge {
        #[serde(rename = "e")]
        edge: Code,
        #[serde(rename = "f")]
        from: Code,
        #[serde(rename = "t")]
        to: Code,
    },
    /// The resource's rows go; its history and identity stay (G9).
    #[serde(rename = "d")]
    Delete,
    /// The resource's history and identity go; this entry alone stays, naming the identity in its
    /// effect.
    #[serde(rename = "x")]
    Expunge,
}

impl Cause {
    /// The `cause` column's text.
    pub fn name(&self) -> &'static str {
        match self {
            Cause::Create => "create",
            Cause::Edit => "edit",
            Cause::Edge { .. } => "edge",
            Cause::Delete => "delete",
            Cause::Expunge => "expunge",
        }
    }
}

/// One reason for writing at one home (#4024): who wrote, when, and the records the writes were
/// made from. Every log entry points at its change; who and when are recorded once, here, never on
/// each entry or row. A change is local to one writer at one home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeHeader {
    #[serde(rename = "h")]
    pub home: String,
    /// Taken from the home's sequence, as its entries' are.
    #[serde(rename = "s")]
    pub seq: u64,
    #[serde(rename = "w")]
    pub writer: String,
    #[serde(rename = "t")]
    pub at: Timestamp,
    #[serde(rename = "i", default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<ChangeItem>,
    /// Who asked for it, where `writer` is what of flotilla wrote it.
    #[serde(rename = "b", default, skip_serializing_if = "By::is_nobody")]
    pub by: By,
}

/// One input of a change: a record it was made from, at a revision when the record has one (a
/// ManifestRoot at the commit applied, a Repository at a commit, a record at the version read).
/// The record's kind says what the item is: there is no role.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChangeItem {
    #[serde(rename = "r")]
    pub record: Identity,
    #[serde(rename = "v", default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

impl ChangeItem {
    pub fn new(record: Identity, revision: Option<String>) -> ChangeItem {
        ChangeItem { record, revision }
    }
}

/// What a writer opens a change with; the store gives it its home and sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewChange {
    pub writer: String,
    pub at: Timestamp,
    pub items: Vec<ChangeItem>,
    pub by: By,
    /// The creation time of each record a write naming this change as new creates, when it is not
    /// `at` widened: an import's, the old record's to the nanosecond. Each create entry carries
    /// it; the change does not.
    pub created: Option<CreatedAt>,
}

impl NewChange {
    /// A change by `writer` at `at`, asked for by whoever asked for the work running here.
    pub fn new(writer: impl Into<String>, at: Timestamp) -> NewChange {
        NewChange { writer: writer.into(), at, items: Vec::new(), by: By::current(), created: None }
    }

    /// `self` creating its records at `created`.
    pub fn created_at(mut self, created: CreatedAt) -> NewChange {
        self.created = Some(created);
        self
    }

    /// `self` with `items` as its inputs.
    pub fn with_items(mut self, items: impl IntoIterator<Item = ChangeItem>) -> NewChange {
        self.items.extend(items);
        self
    }
}

/// One step of a row path: the table storing `field` of the row reached so far, and the row's own
/// key in it (`pos` for a `records` or `history` row, the map key or set value of a collection).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Step {
    #[serde(rename = "f")]
    pub field: String,
    #[serde(rename = "k")]
    pub key: Named,
}

/// One named, field-level change. Its `row` is the row it addresses: empty for the resource's own
/// row, one [`Step`] per nested table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Change {
    /// One column-shaped field of `row`: its columns, by name. Every root field of a create, the
    /// changed spec fields of an edit, and the fields an edge sets.
    #[serde(rename = "s")]
    Set {
        #[serde(rename = "r", default, skip_serializing_if = "Vec::is_empty")]
        row: Vec<Step>,
        #[serde(rename = "f")]
        field: String,
        #[serde(rename = "v")]
        values: Named,
    },
    /// A state as one unit (#3392 A3): the label field `field` of `row` and every column datum
    /// of its label, by column name. Each edge's entry therefore grows by the state's column data;
    /// collection data change row by row (`Put`, `Remove`).
    #[serde(rename = "t")]
    State {
        #[serde(rename = "r", default, skip_serializing_if = "Vec::is_empty")]
        row: Vec<Step>,
        #[serde(rename = "f")]
        field: String,
        #[serde(rename = "v")]
        values: Named,
    },
    /// A row of the collection `collection` (a `child` table or a state's collection datum) of
    /// `row`, inserted or replaced by its own key. The rows nested in it stay.
    #[serde(rename = "p")]
    Put {
        #[serde(rename = "r", default, skip_serializing_if = "Vec::is_empty")]
        row: Vec<Step>,
        #[serde(rename = "c")]
        collection: String,
        #[serde(rename = "k")]
        key: Named,
        #[serde(rename = "v")]
        values: Named,
    },
    /// A row of a collection of `row`, by its own key, with every row nested in it.
    #[serde(rename = "d")]
    Remove {
        #[serde(rename = "r", default, skip_serializing_if = "Vec::is_empty")]
        row: Vec<Step>,
        #[serde(rename = "c")]
        collection: String,
        #[serde(rename = "k")]
        key: Named,
    },
    /// A row appended at `position` of the `records` or `history` table `records` of `row`. Its
    /// version stamp is not a value here: it is always the entry's `home_seq`.
    #[serde(rename = "a")]
    Append {
        #[serde(rename = "r", default, skip_serializing_if = "Vec::is_empty")]
        row: Vec<Step>,
        #[serde(rename = "c")]
        records: String,
        #[serde(rename = "n")]
        position: u32,
        #[serde(rename = "v")]
        values: Named,
    },
}

/// What one event did, in execution order, with every object it sets.
///
/// A create sets every root field and adds every row, each parent row before its children. An
/// edit sets the spec fields that changed and puts and removes the collection rows that did. An
/// edge sets its state as one unit, then the other fields it sets, then edits state collection
/// rows and appends rows. A delete has no changes. An expunge has none either and names the
/// identity it removed, since its entry no longer references one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effect {
    #[serde(rename = "c", default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<Change>,
    /// An object named by any value the changes write: a receiver holding the resource's earlier
    /// state has every other object the rows name, so an effect applies on its own, and an edit
    /// that leaves a frozen field alone does not resend its document. The bytes are ADR 0063
    /// canonical CBOR (`Frozen` content), so an object carries no media code.
    #[serde(rename = "o", default, skip_serializing_if = "BTreeMap::is_empty", with = "objects")]
    pub objects: BTreeMap<Hash, Vec<u8>>,
    #[serde(rename = "x", default, skip_serializing_if = "Option::is_none")]
    pub expunged: Option<Identity>,
    /// A create's creation time when it is not its change's `at` widened: only an import's.
    #[serde(rename = "t", default, skip_serializing_if = "Option::is_none")]
    pub created: Option<CreatedAt>,
}

impl Effect {
    pub fn encode(&self) -> Result<Vec<u8>, EventError> {
        Ok(flotilla_cbor::to_vec(self, &LOG_LIMITS)?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Effect, EventError> {
        Ok(flotilla_cbor::from_slice(bytes, &LOG_LIMITS)?)
    }
}

/// One log entry, as `changes`, `changes_since` and `about` read it and `apply` takes it from
/// another home: the resource it changed, the home sequence it took, the change it belongs to, the
/// header and the effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Reserved coarse partition code, explicitly recorded at write time.
    #[serde(rename = "q", default = "whole_log_topic")]
    pub topic: Code,
    #[serde(rename = "k")]
    pub kind: KindCode,
    #[serde(rename = "n")]
    pub name: String,
    #[serde(rename = "h")]
    pub home: String,
    /// The home sequence the write took; the resource's version after it.
    #[serde(rename = "s")]
    pub home_seq: u64,
    /// The identity's sequence before this event: 0 for a resource never written before, the
    /// delete's sequence for one created again. A receiver whose sequence for the identity
    /// differs has missed an event (a gap).
    #[serde(rename = "p")]
    pub prev_seq: u64,
    #[serde(rename = "c")]
    pub cause: Cause,
    /// The sequence of the change it belongs to, at the same home: who wrote it, when, and from
    /// what are the change's.
    #[serde(rename = "g")]
    pub change: u64,
    /// An edge's master, the resource it is about (G11). `None` once that resource is expunged.
    #[serde(rename = "a", default, skip_serializing_if = "Option::is_none")]
    pub about: Option<Identity>,
    /// An edge's arguments, an inline CBOR document; no other entry has them.
    #[serde(rename = "y", default, skip_serializing_if = "Option::is_none", with = "optional_bytes")]
    pub arguments: Option<Vec<u8>>,
    #[serde(rename = "e")]
    pub effect: Effect,
}

impl Event {
    pub fn identity(&self) -> Identity {
        Identity { kind: self.kind, name: self.name.clone(), home: self.home.clone() }
    }

    /// Who made the record this creates, `change` its change. Shim `started-by-session`: an earlier
    /// build's change does not say who asked, and its convoys and sessions say which session did.
    pub fn made_by(&self, change: &ChangeHeader) -> By {
        if !change.by.is_nobody() {
            return change.by.clone();
        }
        let mut roots = self.effect.changes.iter().filter_map(|written| match written {
            Change::Set { row, values, .. } if row.is_empty() => values.get(STARTED_BY_SESSION),
            _ => None,
        });
        roots.next_back().map(started_by).unwrap_or_default()
    }

    /// An edge's arguments as its writer encoded them.
    pub fn arguments<P: Cbor>(&self) -> Option<Result<P, EventError>> {
        self.arguments.as_ref().map(|bytes| Ok(flotilla_cbor::from_slice(bytes, &INLINE_LIMITS)?))
    }

    pub fn encode(&self) -> Result<Vec<u8>, EventError> {
        Ok(flotilla_cbor::to_vec(self, &LOG_LIMITS)?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Event, EventError> {
        Ok(flotilla_cbor::from_slice(bytes, &LOG_LIMITS)?)
    }
}

/// The column an earlier build kept the starting session's address in ([`Event::made_by`]).
pub const STARTED_BY_SESSION: &str = "started_by_session";

/// Who a value of [`STARTED_BY_SESSION`] says asked.
pub fn started_by(value: &Value) -> By {
    match value {
        Value::Text(session) | Value::Str(session) => By::Known(session.as_str().into()),
        _ => By::Nobody,
    }
}

/// Decodes an edge entry's arguments as `P`, as [`Event::arguments`] reads them, discarding the
/// value: a kind's [`Kind::ARGUMENTS`](crate::Kind::ARGUMENTS).
pub fn decode_arguments<P: Cbor>(bytes: &[u8]) -> Result<(), crate::DecodeError> {
    flotilla_cbor::from_slice::<P>(bytes, &INLINE_LIMITS)
        .map(drop)
        .map_err(|error| crate::DecodeError::Cbor { column: "arguments".into(), kind: error.kind() })
}

/// An entry or effect that could not be encoded within [`LOG_LIMITS`], or bytes that are not one.
#[derive(Debug, thiserror::Error)]
#[error("log entry: {0}")]
pub struct EventError(#[from] pub flotilla_cbor::Error);

impl EventError {
    pub fn kind(&self) -> flotilla_cbor::ErrorKind {
        self.0.kind()
    }
}

/// Objects as an array of `{h: hash, b: bytes}`, in hash order.
pub(crate) mod objects {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::value::{byte_string, Hash};

    #[derive(Serialize, Deserialize)]
    struct Object {
        #[serde(rename = "h")]
        hash: Hash,
        #[serde(rename = "b", with = "byte_string")]
        bytes: Vec<u8>,
    }

    pub fn serialize<S: Serializer>(objects: &BTreeMap<Hash, Vec<u8>>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(objects.iter().map(|(hash, bytes)| Object { hash: *hash, bytes: bytes.clone() }))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<Hash, Vec<u8>>, D::Error> {
        let objects = Vec::<Object>::deserialize(deserializer)?;
        Ok(objects.into_iter().map(|Object { hash, bytes }| (hash, bytes)).collect())
    }
}

mod optional_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &Option<Vec<u8>>, serializer: S) -> Result<S::Ok, S::Error> {
        match bytes {
            Some(bytes) => serializer.serialize_bytes(bytes),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<u8>>, D::Error> {
        Option::<flotilla_cbor::Bytes>::deserialize(deserializer).map(|bytes| bytes.map(|bytes| bytes.0))
    }
}

/// Shim `whole-log-topic-default`: the topic a pre-stream stored entry reads as. Retires when no
/// stored log entry lacks a topic.
pub fn whole_log_topic() -> Code {
    Code::new("all")
}
