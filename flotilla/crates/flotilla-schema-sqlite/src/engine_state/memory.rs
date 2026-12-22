//! The state in memory: each log's records as rows moved by the same lowering the store runs on
//! its tables ([`Lowering`]). Rows name documents by hash; the bytes stay in the log.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_schema::{
    engine::{DocumentSource, EngineState, Entry, SnapshotPart, StateError, StateRecord, Why},
    Cause, ChangeHeader, CreatedAt, Event, Hash, KindCode, KindRegistry,
};

use super::codec::{row_documents, Codec, Held, RecordExtras};
use crate::memory::{Lowered, Lowering};

/// The engine's state held in memory.
pub struct MemoryState {
    codec: Codec,
    lowering: Lowering,
    logs: BTreeMap<String, LogState>,
}

#[derive(Default)]
struct LogState {
    position: u64,
    kinds: BTreeMap<KindCode, KindState>,
    /// Parts of kinds this build does not know, as the snapshot it was restored from held them.
    unknown: BTreeMap<String, Vec<u8>>,
}

#[derive(Default)]
struct KindState {
    records: BTreeMap<String, Held>,
    /// Deleted and not yet expunged, at their delete's position.
    deleted: BTreeMap<String, u64>,
}

impl MemoryState {
    pub fn new(kinds: &KindRegistry) -> MemoryState {
        MemoryState { codec: Codec::new(kinds), lowering: Lowering::new(kinds), logs: BTreeMap::new() }
    }

    fn apply_event(&mut self, event: &Event, change: Option<&ChangeHeader>) -> Result<(), StateError> {
        let refuse = |reason: String| StateError::Refused { log: event.home.clone(), position: event.home_seq, reason };
        let Some(kind) = self.codec.knows(event.kind.as_str()) else { return Ok(()) };
        let change = change.ok_or_else(|| refuse(format!("an event without its change {}", event.change)))?;
        if change.home != event.home || change.seq != event.change {
            return Err(refuse(format!("the event's change is {}, not {}@{}", event.change, change.seq, change.home)));
        }
        let log = self.logs.entry(event.home.clone()).or_default();
        if let Cause::Expunge = event.cause {
            let identity = event.effect.expunged.clone().unwrap_or_else(|| event.identity());
            if let Some(kind_state) = log.kinds.get_mut(&identity.kind) {
                kind_state.records.remove(&identity.name);
                kind_state.deleted.remove(&identity.name);
            }
            return Ok(());
        }
        let kind_state = log.kinds.entry(kind).or_default();
        let held = kind_state.records.remove(&event.name);
        let create = matches!(event.cause, Cause::Create);
        let lowered = match self.lowering.apply(held.as_ref().map(|held| held.record.rows.clone()), event) {
            Ok(lowered) => lowered,
            Err(error) => {
                if let Some(held) = held {
                    kind_state.records.insert(event.name.clone(), held);
                }
                return Err(refuse(error.to_string()));
            }
        };
        match lowered {
            None => {
                kind_state.deleted.insert(event.name.clone(), event.home_seq);
            }
            Some(Lowered { mut rows, unread }) => {
                rows.objects.clear();
                rows.sort();
                let (created, marked, extras) = match (create, held) {
                    (true, _) | (false, None) => {
                        (Some(event.effect.created.unwrap_or_else(|| CreatedAt::from(change.at))), false, RecordExtras::default())
                    }
                    (false, Some(held)) => (held.record.created, held.marked, held.extras),
                };
                if create {
                    kind_state.deleted.remove(&event.name);
                }
                let record = StateRecord {
                    kind,
                    name: event.name.clone(),
                    position: event.home_seq,
                    created,
                    why: Some(Why::from(change)),
                    rows,
                    unread: false,
                };
                kind_state.records.insert(event.name.clone(), Held { record, marked: marked || unread, extras });
            }
        }
        Ok(())
    }
}

impl EngineState for MemoryState {
    fn needs_documents(&self) -> bool {
        false
    }

    fn knows(&self, kind: &str) -> bool {
        self.codec.knows(kind).is_some()
    }

    fn apply(&mut self, entry: &Entry, change: Option<&ChangeHeader>) -> Result<(), StateError> {
        let position = entry.position();
        let current = self.logs.get(entry.log()).map_or(0, |log| log.position);
        if position <= current {
            return Err(StateError::Refused {
                log: entry.log().to_owned(),
                position,
                reason: format!("the state already holds the log through {current}"),
            });
        }
        if let Entry::Event(event) = entry {
            self.apply_event(event, change)?;
        }
        self.logs.entry(entry.log().to_owned()).or_default().position = position;
        Ok(())
    }

    fn position(&mut self, log: &str) -> Result<u64, StateError> {
        Ok(self.logs.get(log).map_or(0, |log| log.position))
    }

    fn logs(&mut self) -> Result<Vec<String>, StateError> {
        Ok(self.logs.keys().cloned().collect())
    }

    fn record(&mut self, log: &str, kind: KindCode, name: &str) -> Result<Option<StateRecord>, StateError> {
        let closed = self.codec.closed(kind);
        Ok(self.logs.get(log).and_then(|log| log.kinds.get(&kind)).and_then(|kind| kind.records.get(name)).map(|held| held.seen(closed)))
    }

    fn records(&mut self, log: &str, kind: KindCode) -> Result<Vec<StateRecord>, StateError> {
        let closed = self.codec.closed(kind);
        Ok(self
            .logs
            .get(log)
            .and_then(|log| log.kinds.get(&kind))
            .map(|kind| kind.records.values().map(|held| held.seen(closed)).collect())
            .unwrap_or_default())
    }

    fn deleted(&mut self, log: &str, kind: KindCode) -> Result<Vec<(String, u64)>, StateError> {
        Ok(self
            .logs
            .get(log)
            .and_then(|log| log.kinds.get(&kind))
            .map(|kind| kind.deleted.iter().map(|(name, position)| (name.clone(), *position)).collect())
            .unwrap_or_default())
    }

    fn snapshot(&mut self, log: &str) -> Result<Vec<SnapshotPart>, StateError> {
        let Some(state) = self.logs.get(log) else { return Ok(Vec::new()) };
        let mut parts = Vec::new();
        for (kind, kind_state) in &state.kinds {
            if kind_state.records.is_empty() && kind_state.deleted.is_empty() {
                continue;
            }
            parts.push(self.codec.write(*kind, kind_state.records.values(), &kind_state.deleted)?);
        }
        parts.extend(state.unknown.iter().map(|(kind, body)| SnapshotPart { kind: kind.clone(), body: body.clone() }));
        parts.sort_by(|left, right| left.kind.cmp(&right.kind));
        Ok(parts)
    }

    fn restore(&mut self, log: &str, position: u64, parts: &[SnapshotPart], _documents: &dyn DocumentSource) -> Result<(), StateError> {
        let mut state = LogState { position, ..LogState::default() };
        for part in parts {
            let duplicate =
                || StateError::Snapshot { log: log.to_owned(), kind: part.kind.clone(), reason: "a second part of the kind".into() };
            match self.codec.knows(&part.kind) {
                Some(kind) => {
                    let read = self.codec.read(log, kind, part)?;
                    if state.kinds.insert(kind, KindState { records: read.records, deleted: read.deleted }).is_some() {
                        return Err(duplicate());
                    }
                }
                None => {
                    if state.unknown.insert(part.kind.clone(), part.body.clone()).is_some() {
                        return Err(duplicate());
                    }
                }
            }
        }
        self.logs.insert(log.to_owned(), state);
        Ok(())
    }

    fn documents(&mut self, log: &str) -> Result<BTreeSet<Hash>, StateError> {
        let mut named = BTreeSet::new();
        if let Some(state) = self.logs.get(log) {
            for held in state.kinds.values().flat_map(|kind| kind.records.values()) {
                row_documents(&held.record.rows, &mut named);
                let mut extras = super::codec::Extras::default();
                extras.set(held.record.kind, &held.record.name, held.extras.clone());
                extras.documents(&mut named);
            }
        }
        Ok(named)
    }
}
