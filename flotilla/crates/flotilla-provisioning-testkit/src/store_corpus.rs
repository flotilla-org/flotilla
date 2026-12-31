//! The decided store's part of the stored-record corpus (ADR 0047, #4395): each resource of a
//! copied store as the replication feed a follower receives for it, written as tagged JSON that
//! `scripts/capture-stored-corpus` masks, and replayed into an empty store through the build's
//! own read paths.
//!
//! A feed is the resource's snapshot (the named rows a snapshot sends, the objects its frozen
//! columns name, its cause and carried entries) and every entry the store holds of it, with the
//! changes those entries belong to. Nothing here lists a kind's columns: [`capture`] reads each
//! value's column type from the registry's descriptors, to tag the values a masker treats
//! differently, and [`replay`] needs no descriptor at all.
//!
//! # Tagged JSON
//!
//! A row or effect value is `null` (null), a number (an integer), a string (text), or one object
//! with a single `$` key:
//!
//! - `{"$code": text}`: a code column's text, which a masker keeps;
//! - `{"$address": text}`: an address column's text, which a masker masks as an address;
//! - `{"$str": value}`: an interned string, where `value` is a string or one of the two above;
//! - `{"$ref": {"kind", "name", "home"}}`: a reference to an identity;
//! - `{"$cbor": document}`: a `#[store(cbor)]` column's inline document;
//! - `{"$object": document}`: a frozen column's document, held in `objects` by its hash;
//! - `{"$bytes": hex}`: any other blob.
//!
//! A CBOR document is JSON with byte strings as `{"$bytes": hex}`; the CBOR profile (ADR 0063)
//! has no tags and only text map keys, so nothing else needs tagging. A replay re-encodes each
//! document canonically and hashes each object again, so a masked document stays consistent with
//! every value naming it.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use flotilla_engine_store::store::{CarriedEntry, Read, Snapshot, Store, TableHeader, MAX_PAGE};
use flotilla_schema::{
    engine::{Entry, EntryLog},
    By, Cause, Change, ChangeHeader, ChangeItem, Code, ColumnDef, ColumnType, Effect, Event, Hash, Identity, KindCode, KindRegistry, Named,
    Row, Rows, Step, TableSet, Value,
};
use serde::{
    de::{self, MapAccess, SeqAccess, Visitor},
    ser::{SerializeMap, SerializeSeq},
    Deserialize, Deserializer, Serialize, Serializer,
};
use serde_json::{json, Map, Value as Json};

/// The decided store's kinds, as the daemon opens its store with them.
pub fn registry() -> KindRegistry {
    flotilla_provisioning::stored::decided_registry().expect("the decided registry")
}

/// Limits for reading and writing any stored document: the largest an object may be.
const DOCUMENT_LIMITS: flotilla_cbor::Limits = flotilla_schema::LOG_LIMITS;

/// The home the capture's and a replay's stores write as: never one a captured resource has.
const CORPUS_HOME: &str = "corpus-store";

/// What [`capture`] read: each registered kind's feeds, by kind name, and the resources of kinds
/// this build does not register, by kind code, with how many homes' logs name it.
#[derive(Debug, Default)]
pub struct Captured {
    pub feeds: BTreeMap<String, Vec<Json>>,
    pub unregistered: BTreeMap<String, usize>,
}

/// Every resource of the decided store copied at `copy`, as feeds. The copy is only read.
///
/// Refuses a path with a write-ahead log beside it: that is a live store, or a copy taken by
/// copying its file, which misses the log's commits. Copy a store with
/// `sqlite3 engine.sqlite ".backup copy.sqlite"`.
pub fn capture(copy: &Path) -> Result<Captured, String> {
    for suffix in ["-wal", "-shm"] {
        let mut beside = copy.as_os_str().to_owned();
        beside.push(suffix);
        if PathBuf::from(&beside).exists() {
            return Err(format!(
                "{} has a {suffix} file beside it: capture from a copy made with `sqlite3 engine.sqlite \".backup COPY\"`, never the live store",
                copy.display()
            ));
        }
    }
    let registry = registry();
    let mut store = Store::inspect(copy, registry.clone()).map_err(|error| format!("open {}: {error}", copy.display()))?;
    let mut captured = Captured::default();
    for kind in store.started().iter().flat_map(|log| &log.unknown) {
        *captured.unregistered.entry(kind.clone()).or_default() += 1;
    }
    let mut ids = Vec::new();
    for home in store.held_homes() {
        let mut read = store.read().map_err(|error| error.to_string())?;
        for set in registry.iter() {
            let mut after = None;
            loop {
                let page = read.identity_page(&home, set.code, after, MAX_PAGE).map_err(|error| error.to_string())?;
                let Some(last) = page.last() else { break };
                after = Some(*last);
                ids.extend(page);
            }
        }
    }
    ids.sort();
    for id in ids {
        let mut read = store.read().map_err(|error| error.to_string())?;
        let Some((identity, _)) = read.identity(id).map_err(|error| error.to_string())? else { continue };
        let Some(set) = registry.get(identity.kind) else { continue };
        let snapshot = read.load_snapshot(id).map_err(|error| error.to_string())?;
        let mut events = Vec::new();
        loop {
            let after = events.last().map_or(0, |event: &Event| event.home_seq);
            let page = read.changes(id, after, 1024).map_err(|error| error.to_string())?;
            if page.is_empty() {
                break;
            }
            events.extend(page);
        }
        let changes = read.changes_of(&events).map_err(|error| error.to_string())?;
        let feed = Feeds { set, read: &read }.feed(&identity, snapshot.as_ref(), &events, &changes)?;
        captured.feeds.entry(set.kind.clone()).or_default().push(feed);
    }
    Ok(captured)
}

/// Writes one kind's feeds, given the store for the objects an effect names but does not carry.
struct Feeds<'a> {
    set: &'a TableSet,
    read: &'a Read<'a>,
}

impl Feeds<'_> {
    fn feed(&self, identity: &Identity, snapshot: Option<&Snapshot>, events: &[Event], changes: &[ChangeHeader]) -> Result<Json, String> {
        let snapshot = snapshot.map(|snapshot| self.snapshot(snapshot)).transpose()?;
        let events = events.iter().map(|event| self.event(event)).collect::<Result<Vec<_>, _>>()?;
        Ok(json!({
            "kind": self.set.kind,
            "identity": reference(identity),
            "snapshot": snapshot,
            "events": events,
            "changes": changes.iter().map(change).collect::<Vec<_>>(),
        }))
    }

    fn snapshot(&self, snapshot: &Snapshot) -> Result<Json, String> {
        let objects = &snapshot.rows.objects;
        let mut tables = Vec::new();
        for (index, rows) in snapshot.rows.tables.iter().enumerate() {
            let header = snapshot.tables.get(index).ok_or("a snapshot table without a header")?;
            let table = self.table(&header.path);
            let mut written = Vec::new();
            for row in rows {
                let key = row.key.iter().zip(&header.key).map(|(value, name)| self.value(value, column(table, name), objects));
                let values = row.values.iter().zip(&header.columns).map(|(value, name)| self.value(value, column(table, name), objects));
                written.push(json!({
                    "key": key.collect::<Result<Vec<_>, _>>()?,
                    "values": values.collect::<Result<Vec<_>, _>>()?,
                }));
            }
            tables.push(json!({"path": header.path, "key": header.key, "columns": header.columns, "rows": written}));
        }
        let carried = |entries: &[CarriedEntry]| {
            let entries = entries.iter().map(|entry| Ok(json!({"event": self.event(&entry.event)?, "change": change(&entry.change)})));
            entries.collect::<Result<Vec<_>, String>>()
        };
        let mut json = json!({
            "name": snapshot.name,
            "home": snapshot.home,
            "version": snapshot.version,
            "unread": snapshot.unread,
            "created_at": snapshot.created_at.map(|created| created.0),
            "cause": snapshot.cause.as_ref().map(change),
            "tables": tables,
            "entries": carried(&snapshot.entries)?,
            "receipts": carried(&snapshot.receipts)?,
        });
        if !snapshot.made_by.is_nobody() {
            json["made_by"] = json!(snapshot.made_by);
        }
        Ok(json)
    }

    fn event(&self, event: &Event) -> Result<Json, String> {
        let cause = match event.cause {
            Cause::Create => json!({"cause": "create"}),
            Cause::Edit => json!({"cause": "edit"}),
            Cause::Delete => json!({"cause": "delete"}),
            Cause::Expunge => json!({"cause": "expunge"}),
            Cause::Edge { edge, from, to } => json!({"cause": "edge", "edge": edge.as_str(), "from": from.as_str(), "to": to.as_str()}),
        };
        let arguments = event.arguments.as_deref().map(document).transpose()?;
        let objects = &event.effect.objects;
        let changes = event.effect.changes.iter().map(|change| self.change(change, objects)).collect::<Result<Vec<_>, _>>()?;
        Ok(json!({
            "topic": event.topic.as_str(),
            "kind": event.kind.as_str(),
            "name": event.name,
            "home": event.home,
            "home_seq": event.home_seq,
            "prev_seq": event.prev_seq,
            "change": event.change,
            "cause": cause,
            "about": event.about.as_ref().map(reference),
            "arguments": arguments,
            "effect": {
                "changes": changes,
                "expunged": event.effect.expunged.as_ref().map(reference),
                "created": event.effect.created.map(|created| created.0),
            },
        }))
    }

    fn change(&self, change: &Change, objects: &BTreeMap<Hash, Vec<u8>>) -> Result<Json, String> {
        let steps = |row: &[Step]| -> Result<Json, String> {
            let mut path = Vec::new();
            let mut steps = Vec::new();
            for step in row {
                path.push(step.field.clone());
                steps.push(json!({"field": step.field, "key": self.named(&step.key, self.table(&path), objects)?}));
            }
            Ok(Json::Array(steps))
        };
        let within = |row: &[Step], field: Option<&str>| {
            let mut path: Vec<String> = row.iter().map(|step| step.field.clone()).collect();
            path.extend(field.map(str::to_owned));
            self.table(&path)
        };
        Ok(match change {
            Change::Set { row, field, values } => {
                json!({"set": {"row": steps(row)?, "field": field, "values": self.named(values, within(row, None), objects)?}})
            }
            Change::State { row, field, values } => {
                json!({"state": {"row": steps(row)?, "field": field, "values": self.named(values, within(row, None), objects)?}})
            }
            Change::Put { row, collection, key, values } => {
                let table = within(row, Some(collection));
                json!({"put": {"row": steps(row)?, "collection": collection, "key": self.named(key, table, objects)?,
                               "values": self.named(values, table, objects)?}})
            }
            Change::Remove { row, collection, key } => {
                let table = within(row, Some(collection));
                json!({"remove": {"row": steps(row)?, "collection": collection, "key": self.named(key, table, objects)?}})
            }
            Change::Append { row, records, position, values } => {
                let table = within(row, Some(records));
                json!({"append": {"row": steps(row)?, "records": records, "position": position,
                                  "values": self.named(values, table, objects)?}})
            }
        })
    }

    fn named(&self, named: &Named, table: Option<&flotilla_schema::Table>, objects: &BTreeMap<Hash, Vec<u8>>) -> Result<Json, String> {
        let mut map = Map::new();
        for (name, value) in named {
            map.insert(name.clone(), self.value(value, column(table, name), objects)?);
        }
        Ok(Json::Object(map))
    }

    /// The table `path` (the fields from the root) reaches, when this build declares it.
    fn table(&self, path: &[String]) -> Option<&flotilla_schema::Table> {
        self.set.tables.iter().enumerate().find_map(|(index, table)| (table_path(self.set, index) == path).then_some(table))
    }

    fn value(&self, value: &Value, column: Option<&ColumnDef>, objects: &BTreeMap<Hash, Vec<u8>>) -> Result<Json, String> {
        let ty = column.map(|column| &column.ty);
        let address = column.is_some_and(|column| column.address);
        let text = |text: &str| match ty {
            Some(ColumnType::Code(_)) => json!({"$code": text}),
            _ if address => json!({"$address": text}),
            _ => Json::String(text.to_owned()),
        };
        Ok(match value {
            Value::Null => Json::Null,
            Value::Int(int) => json!(int),
            Value::Text(value) => text(value),
            Value::Str(value) => json!({"$str": text(value)}),
            Value::Blob(bytes) if matches!(ty, Some(ColumnType::Cbor)) => json!({"$cbor": document(bytes)?}),
            Value::Blob(bytes) => json!({"$bytes": hex::encode(bytes)}),
            Value::Ref(identity) => json!({"$ref": reference(identity)}),
            Value::Object(hash) => {
                let bytes = match objects.get(hash) {
                    Some(bytes) => bytes.clone(),
                    None => {
                        self.read.document(hash).map_err(|error| format!("object {hash:?} named by a {} entry: {error}", self.set.kind))?
                    }
                };
                json!({"$object": document(&bytes)?})
            }
        })
    }
}

/// The fields from the root that reach table `index`, as a snapshot's header names them.
fn table_path(set: &TableSet, index: usize) -> Vec<String> {
    let mut path = Vec::new();
    let mut at = index;
    while let Some(parent) = set.tables[at].parent {
        path.push(set.tables[at].field.clone());
        at = parent;
    }
    path.reverse();
    path
}

fn column<'t>(table: Option<&'t flotilla_schema::Table>, name: &str) -> Option<&'t ColumnDef> {
    table.and_then(|table| table.key.iter().chain(&table.columns).chain(&table.generated).find(|column| column.name == name))
}

fn reference(identity: &Identity) -> Json {
    json!({"kind": identity.kind.as_str(), "name": identity.name, "home": identity.home})
}

fn change(change: &ChangeHeader) -> Json {
    let items: Vec<Json> = change.items.iter().map(|item| json!({"record": reference(&item.record), "revision": item.revision})).collect();
    let mut json = json!({"home": change.home, "seq": change.seq, "writer": change.writer, "at": change.at.0, "items": items});
    if !change.by.is_nobody() {
        json["by"] = json!(change.by);
    }
    json
}

fn unhex(text: &str) -> Result<Vec<u8>, String> {
    hex::decode(text).map_err(|error| format!("hex {text:?}: {error}"))
}

/// One CBOR data item of the ADR 0063 profile, as JSON.
struct Document(Json);

impl<'de> Deserialize<'de> for Document {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Item;
        impl<'de> Visitor<'de> for Item {
            type Value = Document;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a CBOR data item")
            }
            fn visit_bool<E>(self, value: bool) -> Result<Document, E> {
                Ok(Document(Json::Bool(value)))
            }
            fn visit_i64<E>(self, value: i64) -> Result<Document, E> {
                Ok(Document(json!(value)))
            }
            fn visit_u64<E>(self, value: u64) -> Result<Document, E> {
                Ok(Document(json!(value)))
            }
            fn visit_i128<E: de::Error>(self, value: i128) -> Result<Document, E> {
                i64::try_from(value)
                    .map(|value| Document(json!(value)))
                    .map_err(|_| E::custom(format!("integer {value} beyond JSON's range")))
            }
            fn visit_u128<E: de::Error>(self, value: u128) -> Result<Document, E> {
                u64::try_from(value)
                    .map(|value| Document(json!(value)))
                    .map_err(|_| E::custom(format!("integer {value} beyond JSON's range")))
            }
            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Document, E> {
                serde_json::Number::from_f64(value)
                    .map(|number| Document(Json::Number(number)))
                    .ok_or_else(|| E::custom("a non-finite float"))
            }
            fn visit_str<E>(self, value: &str) -> Result<Document, E> {
                Ok(Document(Json::String(value.to_owned())))
            }
            fn visit_bytes<E>(self, value: &[u8]) -> Result<Document, E> {
                Ok(Document(json!({"$bytes": hex::encode(value)})))
            }
            fn visit_unit<E>(self) -> Result<Document, E> {
                Ok(Document(Json::Null))
            }
            fn visit_none<E>(self) -> Result<Document, E> {
                Ok(Document(Json::Null))
            }
            fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Document, D::Error> {
                Document::deserialize(deserializer)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Document, A::Error> {
                let mut items = Vec::new();
                while let Some(Document(item)) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Document(Json::Array(items)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Document, A::Error> {
                let mut map = Map::new();
                while let Some((key, Document(value))) = access.next_entry::<String, Document>()? {
                    if key.starts_with('$') {
                        return Err(de::Error::custom(format!("map key {key:?} would read as a tag")));
                    }
                    map.insert(key, value);
                }
                Ok(Document(Json::Object(map)))
            }
        }
        deserializer.deserialize_any(Item)
    }
}

/// A JSON document written back as CBOR: `{"$bytes": hex}` as a byte string.
struct Written<'a>(&'a Json);

impl Serialize for Written<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Json::Null => serializer.serialize_unit(),
            Json::Bool(value) => serializer.serialize_bool(*value),
            Json::Number(number) => match (number.as_u64(), number.as_i64(), number.as_f64()) {
                (Some(value), _, _) => serializer.serialize_u64(value),
                (_, Some(value), _) => serializer.serialize_i64(value),
                (_, _, Some(value)) => serializer.serialize_f64(value),
                _ => Err(serde::ser::Error::custom("an unrepresentable number")),
            },
            Json::String(text) => serializer.serialize_str(text),
            Json::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(&Written(item))?;
                }
                seq.end()
            }
            Json::Object(map) => {
                if let Some(Json::String(text)) = map.get("$bytes").filter(|_| map.len() == 1) {
                    return serializer.serialize_bytes(&unhex(text).map_err(serde::ser::Error::custom)?);
                }
                let mut out = serializer.serialize_map(Some(map.len()))?;
                for (key, value) in map {
                    out.serialize_entry(key, &Written(value))?;
                }
                out.end()
            }
        }
    }
}

/// A stored CBOR document as JSON.
fn document(bytes: &[u8]) -> Result<Json, String> {
    flotilla_cbor::from_slice::<Document>(bytes, &DOCUMENT_LIMITS).map(|Document(json)| json).map_err(|error| format!("document: {error}"))
}

/// A JSON document as canonical CBOR.
fn encode(document: &Json) -> Result<Vec<u8>, String> {
    flotilla_cbor::to_vec(&Written(document), &DOCUMENT_LIMITS).map_err(|error| format!("document: {error}"))
}

/// What a feed's replay decoded.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Replayed {
    /// The snapshot was restored and its rows decoded as the kind.
    pub snapshot: bool,
    /// Entries applied from the resource's creation, then the resulting rows decoded.
    pub applied: usize,
    /// Edge arguments decoded as the kind's edge.
    pub arguments: usize,
}

/// Replays `feed` through this build's read paths, as a follower receives a resource:
///
/// - every edge entry's arguments, the feed's and its snapshot's carried ones, decode as the
///   kind's edge;
/// - the snapshot restores into an empty store, and the restored rows decode as the kind;
/// - when the feed holds the resource's entries from its creation, they apply in order to another
///   empty store, after the changes they belong to, and the rows they leave decode as the kind.
///
/// An effect is rebuilt carrying every object its values name, so an entry applies whether or
/// not its writer had sent the object before.
///
/// A feed of a kind this build retired is received the same way, and leaves nothing of it.
pub fn replay(feed: &Json, registry: &KindRegistry) -> Result<Replayed, String> {
    let kind = text(feed, "kind")?;
    let code = rebuild_identity(&feed["identity"])?.kind;
    if registry.retired().contains(&code) {
        return replay_retired(feed, code, registry);
    }
    let set = registry.iter().find(|set| set.kind == kind).ok_or_else(|| format!("kind {kind} is not registered"))?;
    let typed = registry.typed(set.code).ok_or_else(|| format!("kind {kind} is not registered by its type"))?;
    let mut replayed = Replayed::default();
    let snapshot = match &feed["snapshot"] {
        Json::Null => None,
        snapshot => Some(rebuild_snapshot(set.code, snapshot)?),
    };
    let events = list(feed, "events")?.iter().map(rebuild_event).collect::<Result<Vec<_>, _>>()?;
    let changes = list(feed, "changes")?.iter().map(rebuild_change).collect::<Result<Vec<_>, _>>()?;
    let carried = snapshot.iter().flat_map(|snapshot| snapshot.entries.iter().map(|entry| &entry.event));
    for event in events.iter().chain(carried) {
        if let Some(bytes) = &event.arguments {
            let decode = typed.arguments.ok_or_else(|| format!("{kind} has no edges, but entry {} has arguments", event.home_seq))?;
            decode(bytes).map_err(|error| format!("{kind} entry {} arguments: {error}", event.home_seq))?;
            replayed.arguments += 1;
        }
    }
    let decode = |store: &mut Store, identity: &Identity| -> Result<bool, String> {
        let mut read = store.read().map_err(|error| error.to_string())?;
        let Some(id) = read.resolve(identity.kind, &identity.name, &identity.home).map_err(|error| error.to_string())? else {
            return Ok(false);
        };
        let Some(snapshot) = read.load_snapshot(id).map_err(|error| error.to_string())? else { return Ok(false) };
        (typed.decode)(snapshot.rows, &snapshot.name, snapshot.version).map_err(|error| format!("{kind} rows: {error}"))?;
        Ok(true)
    };
    let open = || Store::in_memory(CORPUS_HOME, registry.clone()).map_err(|error| error.to_string());
    if let Some(snapshot) = &snapshot {
        let mut store = open()?;
        let mut write = store.write().map_err(|error| error.to_string())?;
        let restores = |error| format!("{kind} snapshot restores: {error}");
        write.reset_replica(&snapshot.home).map_err(restores)?;
        write.restore(snapshot).map_err(restores)?;
        write.finish_snapshot(&snapshot.home, snapshot.version).map_err(restores)?;
        write.commit().map_err(|error| error.to_string())?;
        let identity = Identity { kind: set.code, name: snapshot.name.clone(), home: snapshot.home.clone() };
        replayed.snapshot = decode(&mut store, &identity)?;
    }
    if events.first().is_some_and(|event| event.prev_seq == 0) {
        let mut store = open()?;
        let mut write = store.write().map_err(|error| error.to_string())?;
        for entry in alone(&events, &changes) {
            match &entry {
                Entry::Change(change) => {
                    write.record_change(change).map_err(|error| format!("{kind} change {}: {error}", change.seq))?;
                }
                Entry::Event(event) => {
                    write.apply(event).map_err(|error| format!("{kind} entry {} applies: {error}", event.home_seq))?;
                }
            }
        }
        write.commit().map_err(|error| error.to_string())?;
        let last = events.last().expect("an entry");
        decode(&mut store, &last.identity())?;
        replayed.applied = events.len();
    }
    Ok(replayed)
}

/// Receives a feed of retired kind `code`, its snapshot in one empty store and its entries in
/// another: each store's next snapshot holds nothing of the kind, nor any document only it named.
fn replay_retired(feed: &Json, code: KindCode, registry: &KindRegistry) -> Result<Replayed, String> {
    let error = |error: &dyn std::fmt::Display| format!("retired {code}: {error}");
    let nothing_left = |store: &mut Store| -> Result<(), String> {
        store.snapshot_now().map_err(|e| error(&e))?;
        let documents = store.log().unlinked_documents().map_err(|e| error(&e))?;
        let logs = store.log().logs().map_err(|e| error(&e))?;
        let mut kinds = Vec::new();
        for log in logs.into_iter().map(|info| info.name) {
            for info in store.log().snapshots(&log).map_err(|e| error(&e))? {
                let held = store.log().load_snapshot(&log, info.position).map_err(|e| error(&e))?;
                kinds.extend(held.parts.into_iter().map(|part| part.kind).filter(|kind| *kind == code.to_string()));
            }
        }
        match kinds.is_empty() && documents.is_empty() {
            true => Ok(()),
            false => Err(format!("retired {code}: its parts {kinds:?} and documents {documents:?} are left")),
        }
    };
    let open = || Store::in_memory(CORPUS_HOME, registry.clone()).map_err(|e| error(&e));
    let mut replayed = Replayed::default();
    if !feed["snapshot"].is_null() {
        let snapshot = rebuild_snapshot(code, &feed["snapshot"])?;
        let mut store = open()?;
        let mut write = store.write().map_err(|e| error(&e))?;
        write.reset_replica(&snapshot.home).map_err(|e| error(&e))?;
        write.restore(&snapshot).map_err(|e| error(&e))?;
        write.finish_snapshot(&snapshot.home, snapshot.version).map_err(|e| error(&e))?;
        write.commit().map_err(|e| error(&e))?;
        nothing_left(&mut store)?;
        replayed.snapshot = true;
    }
    let events = list(feed, "events")?.iter().map(rebuild_event).collect::<Result<Vec<_>, _>>()?;
    let changes = list(feed, "changes")?.iter().map(rebuild_change).collect::<Result<Vec<_>, _>>()?;
    if events.first().is_some_and(|event| event.prev_seq == 0) {
        let mut store = open()?;
        let mut write = store.write().map_err(|e| error(&e))?;
        for entry in alone(&events, &changes) {
            match &entry {
                Entry::Change(change) => write.record_change(change).map(drop).map_err(|e| error(&e))?,
                Entry::Event(event) => write.apply(event).map(drop).map_err(|e| error(&e))?,
            }
        }
        write.commit().map_err(|e| error(&e))?;
        nothing_left(&mut store)?;
        replayed.applied = events.len();
    }
    Ok(replayed)
}

/// One resource's entries and their changes as a log of nothing else: in order, and numbered from 1,
/// since a home's log is taken whole.
fn alone(events: &[Event], changes: &[ChangeHeader]) -> Vec<Entry> {
    let mut entries: Vec<Entry> = changes.iter().cloned().map(Entry::Change).chain(events.iter().cloned().map(Entry::Event)).collect();
    entries.sort_by_key(Entry::position);
    let numbers: BTreeMap<u64, u64> = entries.iter().map(Entry::position).zip(1..).collect();
    let numbered = |position: u64| numbers.get(&position).copied().unwrap_or(0);
    for entry in &mut entries {
        match entry {
            Entry::Change(change) => change.seq = numbered(change.seq),
            Entry::Event(event) => {
                (event.home_seq, event.prev_seq, event.change) =
                    (numbered(event.home_seq), numbered(event.prev_seq), numbered(event.change));
            }
        }
    }
    entries
}

fn text<'j>(json: &'j Json, field: &str) -> Result<&'j str, String> {
    json[field].as_str().ok_or_else(|| format!("{field}: expected text in {json}"))
}

fn number(json: &Json, field: &str) -> Result<u64, String> {
    json[field].as_u64().ok_or_else(|| format!("{field}: expected a number in {json}"))
}

fn list<'j>(json: &'j Json, field: &str) -> Result<&'j Vec<Json>, String> {
    json[field].as_array().ok_or_else(|| format!("{field}: expected a list in {json}"))
}

fn code(text: &str) -> Result<Code, String> {
    Code::parse(text).map_err(|error| format!("code {text:?}: {error:?}"))
}

fn rebuild_identity(json: &Json) -> Result<Identity, String> {
    Ok(Identity { kind: KindCode(code(text(json, "kind")?)?), name: text(json, "name")?.to_owned(), home: text(json, "home")?.to_owned() })
}

fn optional<T>(json: &Json, rebuild: impl FnOnce(&Json) -> Result<T, String>) -> Result<Option<T>, String> {
    if json.is_null() {
        Ok(None)
    } else {
        rebuild(json).map(Some)
    }
}

fn rebuild_change(json: &Json) -> Result<ChangeHeader, String> {
    let items = list(json, "items")?
        .iter()
        .map(|item| {
            Ok(ChangeItem::new(
                rebuild_identity(&item["record"])?,
                optional(&item["revision"], |revision| Ok(text_of(revision)?.to_owned()))?,
            ))
        })
        .collect::<Result<_, String>>()?;
    Ok(ChangeHeader {
        home: text(json, "home")?.to_owned(),
        seq: number(json, "seq")?,
        writer: text(json, "writer")?.to_owned(),
        at: flotilla_schema::Timestamp(json["at"].as_i64().ok_or("at: expected a number")?),
        items,
        by: rebuild_by(json, "by")?,
    })
}

/// Who asked, by `field`: nobody where a corpus says nothing.
fn rebuild_by(json: &Json, field: &str) -> Result<By, String> {
    json.get(field).map_or(Ok(By::Nobody), |by| serde_json::from_value(by.clone()).map_err(|error| format!("{field}: {error}")))
}

fn text_of(json: &Json) -> Result<&str, String> {
    json.as_str().ok_or_else(|| format!("expected text, found {json}"))
}

/// A tagged value, collecting the objects it names.
fn rebuild_value(json: &Json, objects: &mut BTreeMap<Hash, Vec<u8>>) -> Result<Value, String> {
    let untag = |json: &Json| -> Result<String, String> {
        match json {
            Json::String(text) => Ok(text.clone()),
            Json::Object(map) if map.len() == 1 => match map.iter().next() {
                Some((tag, Json::String(text))) if tag == "$code" || tag == "$address" => Ok(text.clone()),
                _ => Err(format!("expected text, found {json}")),
            },
            _ => Err(format!("expected text, found {json}")),
        }
    };
    Ok(match json {
        Json::Null => Value::Null,
        Json::Number(number) => Value::Int(number.as_i64().ok_or_else(|| format!("integer {number} out of range"))?),
        Json::String(text) => Value::Text(text.clone()),
        Json::Object(map) if map.len() == 1 => {
            let (tag, inner) = map.iter().next().expect("one entry");
            match tag.as_str() {
                "$code" | "$address" => Value::Text(untag(json)?),
                "$str" => Value::Str(untag(inner)?),
                "$ref" => Value::Ref(rebuild_identity(inner)?),
                "$cbor" => Value::Blob(encode(inner)?),
                "$bytes" => Value::Blob(unhex(text_of(inner)?)?),
                "$object" => {
                    let bytes = encode(inner)?;
                    let hash = Hash::of(&bytes);
                    objects.insert(hash, bytes);
                    Value::Object(hash)
                }
                _ => return Err(format!("unknown tag {tag}")),
            }
        }
        _ => return Err(format!("not a tagged value: {json}")),
    })
}

fn rebuild_named(json: &Json, objects: &mut BTreeMap<Hash, Vec<u8>>) -> Result<Named, String> {
    let map = json.as_object().ok_or_else(|| format!("expected named values, found {json}"))?;
    map.iter().map(|(name, value)| Ok((name.clone(), rebuild_value(value, objects)?))).collect()
}

fn rebuild_event(json: &Json) -> Result<Event, String> {
    let cause = &json["cause"];
    let cause = match text(cause, "cause")? {
        "create" => Cause::Create,
        "edit" => Cause::Edit,
        "delete" => Cause::Delete,
        "expunge" => Cause::Expunge,
        "edge" => Cause::Edge { edge: code(text(cause, "edge")?)?, from: code(text(cause, "from")?)?, to: code(text(cause, "to")?)? },
        other => return Err(format!("unknown cause {other}")),
    };
    let effect = &json["effect"];
    let mut objects = BTreeMap::new();
    let steps = |row: &Json, objects: &mut BTreeMap<Hash, Vec<u8>>| -> Result<Vec<Step>, String> {
        row.as_array()
            .ok_or("row: expected a list")?
            .iter()
            .map(|step| Ok(Step { field: text(step, "field")?.to_owned(), key: rebuild_named(&step["key"], objects)? }))
            .collect()
    };
    let mut changes = Vec::new();
    for change in list(effect, "changes")? {
        let (verb, body) = change.as_object().and_then(|map| map.iter().next()).ok_or("a change: expected one verb")?;
        let row = steps(&body["row"], &mut objects)?;
        changes.push(match verb.as_str() {
            "set" => Change::Set { row, field: text(body, "field")?.to_owned(), values: rebuild_named(&body["values"], &mut objects)? },
            "state" => Change::State { row, field: text(body, "field")?.to_owned(), values: rebuild_named(&body["values"], &mut objects)? },
            "put" => Change::Put {
                row,
                collection: text(body, "collection")?.to_owned(),
                key: rebuild_named(&body["key"], &mut objects)?,
                values: rebuild_named(&body["values"], &mut objects)?,
            },
            "remove" => {
                Change::Remove { row, collection: text(body, "collection")?.to_owned(), key: rebuild_named(&body["key"], &mut objects)? }
            }
            "append" => Change::Append {
                row,
                records: text(body, "records")?.to_owned(),
                position: u32::try_from(number(body, "position")?).map_err(|error| error.to_string())?,
                values: rebuild_named(&body["values"], &mut objects)?,
            },
            other => return Err(format!("unknown change {other}")),
        });
    }
    Ok(Event {
        topic: code(text(json, "topic")?)?,
        kind: KindCode(code(text(json, "kind")?)?),
        name: text(json, "name")?.to_owned(),
        home: text(json, "home")?.to_owned(),
        home_seq: number(json, "home_seq")?,
        prev_seq: number(json, "prev_seq")?,
        cause,
        change: number(json, "change")?,
        about: optional(&json["about"], rebuild_identity)?,
        arguments: optional(&json["arguments"], encode)?,
        effect: Effect {
            changes,
            objects,
            expunged: optional(&effect["expunged"], rebuild_identity)?,
            created: optional(&effect["created"], |created| {
                created.as_i64().map(flotilla_schema::CreatedAt).ok_or_else(|| "created: expected a number".to_owned())
            })?,
        },
    })
}

fn rebuild_snapshot(kind: KindCode, json: &Json) -> Result<Snapshot, String> {
    let mut rows = Rows::default();
    let mut tables = Vec::new();
    for table in list(json, "tables")? {
        let names = |field: &str| -> Result<Vec<String>, String> {
            list(table, field)?.iter().map(|name| text_of(name).map(str::to_owned)).collect()
        };
        tables.push(TableHeader { path: names("path")?, key: names("key")?, columns: names("columns")? });
        let mut written = Vec::new();
        for row in list(table, "rows")? {
            let key = list(row, "key")?.iter().map(|value| rebuild_value(value, &mut rows.objects)).collect::<Result<_, _>>()?;
            let values = list(row, "values")?.iter().map(|value| rebuild_value(value, &mut rows.objects)).collect::<Result<_, _>>()?;
            written.push(Row { key, values });
        }
        rows.tables.push(written);
    }
    rows.sort();
    let carried = |entries: &Vec<Json>| {
        entries
            .iter()
            .map(|entry| Ok(CarriedEntry { event: rebuild_event(&entry["event"])?, change: rebuild_change(&entry["change"])? }))
            .collect::<Result<_, String>>()
    };
    Ok(Snapshot {
        kind,
        name: text(json, "name")?.to_owned(),
        home: text(json, "home")?.to_owned(),
        version: number(json, "version")?,
        rows,
        cause: optional(&json["cause"], rebuild_change)?,
        created_at: optional(&json["created_at"], |created| {
            created.as_i64().map(flotilla_schema::CreatedAt).ok_or_else(|| "created_at: expected a number".to_owned())
        })?,
        made_by: rebuild_by(json, "made_by")?,
        entries: carried(list(json, "entries")?)?,
        // A corpus captured before snapshots carried them names none.
        receipts: json["receipts"].as_array().map(carried).transpose()?.unwrap_or_default(),
        unread: json["unread"].as_bool().unwrap_or(false),
        tables,
    })
}
