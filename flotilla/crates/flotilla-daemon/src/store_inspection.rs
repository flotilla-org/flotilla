//! A host's stored records and their history, read from its store on disk without a daemon
//! (#5081): `flotilla store show` and `flotilla store log`.
//!
//! The store is opened for reading alone, so it may belong to a stopped daemon or a running one.
//! Each record and entry prints as one line of JSON, with every value under the name its kind
//! declares.

use std::{collections::BTreeMap, io::Write, path::Path, str::FromStr};

use base64::Engine;
use flotilla_core::in_process::decided::{self, EARLIER_ENGINE_STORE, ENGINE_STORE};
use flotilla_engine_store::store::{self, ResourceId, Snapshot, Store, StoreError};
use flotilla_schema::{
    Cause, Change, ChangeHeader, ColumnDef, ColumnType, Event, Hash, Identity, KindRegistry, Row, Rows, Step, Table, TableSet, Timestamp,
    Value,
};
use serde_json::{json, Map, Value as Json};

/// Records or entries printed at once.
const PAGE: u32 = 256;

/// A record as an operator names it: `<kind>/<name>`, at one home with `@<home>` after it. The kind
/// is its name (`Convoy`, in any case) or its code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordName {
    kind: String,
    name: String,
}

impl FromStr for RecordName {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (kind, name) = text
            .split_once('/')
            .filter(|(kind, name)| !kind.is_empty() && !name.is_empty())
            .ok_or_else(|| format!("`{text}` names no record: write <kind>/<name>, or <kind>/<name>@<home> for one home's"))?;
        Ok(Self { kind: kind.to_owned(), name: name.to_owned() })
    }
}

impl RecordName {
    fn kind<'k>(&self, kinds: &'k KindRegistry) -> Result<&'k TableSet, String> {
        kinds
            .iter()
            .find(|set| set.kind.eq_ignore_ascii_case(&self.kind) || set.code.as_str() == self.kind)
            .ok_or_else(|| format!("this build stores no kind `{}`; it stores {}", self.kind, names(kinds)))
    }

    /// The records this names in a store holding `homes`: a name may itself hold an `@`, so what
    /// follows the last one is a home only when the store holds that home.
    fn identities(&self, set: &TableSet, homes: &[String]) -> Vec<Identity> {
        let at = |name: &str, home: &str| Identity { kind: set.code, name: name.to_owned(), home: home.to_owned() };
        match self.name.rsplit_once('@').filter(|(name, home)| !name.is_empty() && homes.iter().any(|held| held == home)) {
            Some((name, home)) => vec![at(name, home)],
            None => homes.iter().map(|home| at(&self.name, home)).collect(),
        }
    }
}

fn names(kinds: &KindRegistry) -> String {
    kinds.iter().map(|set| set.kind.as_str()).collect::<Vec<_>>().join(", ")
}

/// The store in one state directory, opened for reading alone.
pub struct StoreInspection {
    store: Store,
    kinds: KindRegistry,
}

impl StoreInspection {
    pub fn open(state_dir: &Path) -> Result<Self, String> {
        let path = state_dir.join(ENGINE_STORE);
        if !path.exists() {
            let earlier = state_dir.join(EARLIER_ENGINE_STORE);
            return Err(match earlier.exists() {
                true => format!(
                    "{} is an earlier build's store: a daemon of this build moves it to {} as it starts, and \
                     `flotilla store rehearse-move` writes that file from a copy",
                    earlier.display(),
                    path.display()
                ),
                false => format!("no engine store at {}", path.display()),
            });
        }
        let kinds = decided::registry().map_err(|error| format!("stored kinds: {error}"))?;
        let store = Store::inspect(&path, kinds.clone()).map_err(|error| format!("open {}: {error}", path.display()))?;
        Ok(Self { store, kinds })
    }

    /// Writes `record`, or every record when it names none, one line each. A record this build
    /// cannot decode prints as its stored values.
    pub fn show(&mut self, record: Option<&RecordName>, out: &mut dyn Write) -> Result<(), String> {
        let homes = self.store.held_homes();
        let Some(record) = record else {
            let kinds = self.kinds.clone();
            for set in kinds.iter() {
                for home in &homes {
                    let mut after = None;
                    while let Some((last, lines)) = self.record_page(set, home, after)? {
                        after = Some(last);
                        write_lines(out, &lines)?;
                    }
                }
            }
            return Ok(());
        };
        let set = record.kind(&self.kinds)?;
        let mut lines = Vec::new();
        for identity in record.identities(set, &homes) {
            let mut read = self.store.read().map_err(text)?;
            let Some(id) = read.resolve(identity.kind, &identity.name, &identity.home).map_err(text)? else { continue };
            lines.extend(read.load_snapshot(id).map_err(text)?.map(|snapshot| record_json(set, &self.kinds, &snapshot)));
        }
        if lines.is_empty() {
            return Err(format!("no {} `{}` is stored here", set.kind, record.name));
        }
        write_lines(out, &lines)
    }

    /// Reads every kept snapshot and every entry with this build's kinds, and says what was read.
    /// Refused naming everything it could not read.
    pub fn check(&self) -> Result<String, String> {
        let checks = self.store.check().map_err(text)?;
        let problems: Vec<String> =
            checks.iter().flat_map(|check| check.problems.iter().map(|problem| format!("log {}: {problem}", check.log))).collect();
        if !problems.is_empty() {
            return Err(format!("this build cannot read all of the engine log:\n{}", problems.join("\n")));
        }
        let (snapshots, entries) =
            checks.iter().fold((0, 0), |(snapshots, entries), check| (snapshots + check.snapshots, entries + check.entries));
        Ok(format!("engine log: {} logs, {snapshots} snapshots and {entries} entries read", checks.len()))
    }

    /// The records of one page of `home`'s identities of `set` after `after`, with the last identity
    /// read. What reads this output may wait for a person, so no more than a page is held for it.
    fn record_page(&mut self, set: &TableSet, home: &str, after: Option<ResourceId>) -> Result<Option<(ResourceId, Vec<Json>)>, String> {
        let mut read = self.store.read().map_err(text)?;
        let ids = read.identity_page(home, set.code, after, PAGE).map_err(text)?;
        let Some(last) = ids.last().copied() else { return Ok(None) };
        let mut lines = Vec::new();
        for id in ids {
            lines.extend(read.load_snapshot(id).map_err(text)?.map(|snapshot| record_json(set, &self.kinds, &snapshot)));
        }
        Ok(Some((last, lines)))
    }

    /// Writes `record`'s history, oldest first, one line an entry: what each entry did, who wrote it,
    /// when and from what.
    pub fn log(&mut self, record: &RecordName, out: &mut dyn Write) -> Result<(), String> {
        let homes = self.store.held_homes();
        let set = record.kind(&self.kinds)?;
        let mut found = false;
        for identity in record.identities(set, &homes) {
            let mut after = 0;
            loop {
                let mut read = self.store.read().map_err(text)?;
                let Some(id) = read.resolve(identity.kind, &identity.name, &identity.home).map_err(text)? else { break };
                let events = read.changes(id, after, PAGE).map_err(text)?;
                let Some(last) = events.last() else { break };
                after = last.home_seq;
                let mut lines = Vec::with_capacity(events.len());
                for event in &events {
                    let change = read.change(&event.home, event.change).map_err(text)?;
                    lines.push(entry_json(set, &self.kinds, event, change.as_ref()));
                }
                found = true;
                write_lines(out, &lines)?;
            }
        }
        found.then_some(()).ok_or_else(|| format!("no entry of {} `{}` is stored here", set.kind, record.name))
    }
}

fn text(error: StoreError) -> String {
    error.to_string()
}

fn write_lines(out: &mut dyn Write, lines: &[Json]) -> Result<(), String> {
    lines.iter().try_for_each(|line| writeln!(out, "{line}")).map_err(|error| error.to_string())
}

fn kind_name<'k>(kinds: &'k KindRegistry, identity: &'k Identity) -> &'k str {
    kinds.get(identity.kind).map_or(identity.kind.as_str(), |set| set.kind.as_str())
}

/// `identity` as [`RecordName`] reads it.
fn named(kinds: &KindRegistry, identity: &Identity) -> String {
    format!("{}/{}@{}", kind_name(kinds, identity), identity.name, identity.home)
}

/// `at` as RFC 3339, or as stored when it is no date.
pub(crate) fn time(at: Timestamp) -> Json {
    at.to_datetime().map_or(json!(at.0), |time| json!(time.to_rfc3339()))
}

/// Who wrote a change, when and from what.
fn why(kinds: &KindRegistry, change: &ChangeHeader) -> Json {
    let items: Vec<Json> =
        change.items.iter().map(|item| json!({"record": named(kinds, &item.record), "revision": item.revision})).collect();
    let mut why = json!({"writer": change.writer, "at": time(change.at), "items": items});
    if !change.by.is_nobody() {
        why["by"] = json!(change.by);
    }
    why
}

fn record_json(set: &TableSet, kinds: &KindRegistry, snapshot: &Snapshot) -> Json {
    let mut record = json!({
        "kind": set.kind,
        "name": snapshot.name,
        "home": snapshot.home,
        "position": snapshot.version,
        "why": snapshot.cause.as_ref().map(|change| why(kinds, change)),
    });
    if let Some(created) = snapshot.created_at {
        record["created_at"] = json!(created.to_datetime().to_rfc3339());
    }
    if !snapshot.made_by.is_nobody() {
        record["made_by"] = json!(snapshot.made_by);
    }
    if snapshot.unread {
        record["unread"] = json!(true);
    }
    let values = Values { kinds, documents: &snapshot.rows.objects };
    record["value"] =
        snapshot.rows.tables.first().and_then(|rows| rows.first()).map_or(Json::Null, |root| row(&values, set, &snapshot.rows, 0, root));
    record
}

/// A CBOR document as JSON, or what it holds where it does not decode.
fn document(bytes: &[u8]) -> Json {
    crate::cbor_json::cbor_to_json(bytes, &flotilla_cbor::DEFAULT_LIMITS)
        .unwrap_or_else(|_| json!({"undecodable_cbor": base64::engine::general_purpose::STANDARD.encode(bytes)}))
}

/// How stored values print, here and in an archived bundle ([`crate::runtime::archive`]).
pub(crate) struct Values<'a> {
    pub(crate) kinds: &'a KindRegistry,
    pub(crate) documents: &'a BTreeMap<Hash, Vec<u8>>,
}

/// `at`, a row of table `table`, with the rows nested in it under the fields that hold them.
fn row(values: &Values<'_>, set: &TableSet, rows: &Rows, table: usize, at: &Row) -> Json {
    let described = &set.tables[table];
    let own = described.key.len() - described.own_key;
    let mut object = Map::new();
    for (column, value) in described.key[own..].iter().zip(&at.key[own.min(at.key.len())..]).chain(described.columns.iter().zip(&at.values))
    {
        object.insert(column.name.clone(), values.json(Some(column), value));
    }
    for (index, child) in set.tables.iter().enumerate().filter(|(_, child)| child.parent == Some(table)) {
        let nested =
            rows.tables[index].iter().filter(|nested| nested.key.starts_with(&at.key)).map(|nested| row(values, set, rows, index, nested));
        object.insert(child.field.clone(), nested.collect());
    }
    Json::Object(object)
}

impl Values<'_> {
    /// `value` as its column declares it; one its column does not allow, or of no known column,
    /// prints as it is stored.
    pub(crate) fn json(&self, column: Option<&ColumnDef>, value: &Value) -> Json {
        let ty = column.map(|column| &column.ty);
        match value {
            Value::Null => Json::Null,
            Value::Int(value) => match ty {
                Some(ColumnType::Bool) => json!(*value != 0),
                Some(ColumnType::Timestamp) => time(Timestamp(*value)),
                _ => json!(value),
            },
            Value::Text(value) => {
                let categories = column.map_or(&[][..], |column| &column.categories);
                json!(categories.iter().find(|(code, _)| code == value).map_or(value, |(_, name)| name))
            }
            Value::Str(value) => json!(value),
            Value::Blob(bytes) if matches!(ty, Some(ColumnType::Cbor)) => document(bytes),
            Value::Blob(bytes) => json!(base64::engine::general_purpose::STANDARD.encode(bytes)),
            Value::Ref(identity) => json!(named(self.kinds, identity)),
            Value::Object(hash) => {
                self.documents.get(hash).map_or_else(|| json!({"document": hex::encode(hash.0)}), |bytes| document(bytes))
            }
        }
    }

    /// Named values of `table`, when this build declares it.
    fn named(&self, table: Option<&Table>, values: &BTreeMap<String, Value>) -> Json {
        let column = |name: &str| table.and_then(|table| table.key.iter().chain(&table.columns).find(|column| column.name == name));
        Json::Object(values.iter().map(|(name, value)| (name.clone(), self.json(column(name), value))).collect())
    }
}

/// The table holding `field` of the row `path` reaches, when this build declares it.
fn table_at<'s>(set: &'s TableSet, path: &[Step], field: Option<&str>) -> Option<&'s Table> {
    let mut at = 0;
    for field in path.iter().map(|step| step.field.as_str()).chain(field) {
        at = set.tables.iter().position(|table| table.parent == Some(at) && table.field == field)?;
    }
    set.tables.get(at)
}

/// Writes an edge and its states into `entry`, by the names the kind's log is read under.
pub(crate) fn name_edge(set: &TableSet, cause: &Cause, entry: &mut Json) {
    let Cause::Edge { edge, from, to } = cause else { return };
    let log = set.log_table();
    for (column, code) in [("edge", edge), ("from", from), ("to", to)] {
        let categories = log.key.iter().chain(&log.columns).find(|found| found.name == column).map_or(&[][..], |found| &found.categories);
        entry[column] = json!(categories.iter().find(|(stored, _)| stored == code.as_str()).map_or(code.as_str(), |(_, name)| name));
    }
}

fn entry_json(set: &TableSet, kinds: &KindRegistry, event: &Event, change: Option<&ChangeHeader>) -> Json {
    let values = Values { kinds, documents: &event.effect.objects };
    let mut entry = json!({
        "kind": set.kind,
        "name": event.name,
        "home": event.home,
        "position": event.home_seq,
        "what": event.cause.name(),
        "why": change.map(|change| why(kinds, change)),
    });
    name_edge(set, &event.cause, &mut entry);
    if let Some(about) = &event.about {
        entry["about"] = json!(named(kinds, about));
    }
    if let Some(arguments) = &event.arguments {
        entry["arguments"] = document(arguments);
    }
    let path = |row: &[Step]| -> Json {
        (0..row.len())
            .map(|at| json!({"field": row[at].field, "key": values.named(table_at(set, &row[..=at], None), &row[at].key)}))
            .collect()
    };
    let changes = event.effect.changes.iter().map(|change| match change {
        Change::Set { row, field, values: set_to } | Change::State { row, field, values: set_to } => {
            json!({"set": field, "in": path(row), "values": values.named(table_at(set, row, None), set_to)})
        }
        Change::Put { row, collection, key, values: put } => {
            let table = table_at(set, row, Some(collection));
            json!({"put": collection, "in": path(row), "key": values.named(table, key), "values": values.named(table, put)})
        }
        Change::Remove { row, collection, key } => {
            json!({"remove": collection, "in": path(row), "key": values.named(table_at(set, row, Some(collection)), key)})
        }
        Change::Append { row, records, position, values: appended } => {
            json!({"append": records, "in": path(row), "at": position, "values": values.named(table_at(set, row, Some(records)), appended)})
        }
    });
    entry["changes"] = changes.collect();
    entry
}

/// Writes at `to` the log a daemon of this build would make of `from`, an earlier build's store or a
/// copy of one, which is only read; and says how long each step took, what each log brought across and
/// the name of every record that differs. Refused when any does.
pub fn rehearse_move(from: &Path, to: &Path, out: &mut dyn Write) -> Result<(), String> {
    let kinds = decided::registry().map_err(|error| format!("stored kinds: {error}"))?;
    let moved = store::rehearse_move(from, to, &kinds, &mut |_| {}).map_err(|error| error.to_string())?;
    let mut lines = Vec::new();
    for log in &moved.logs {
        lines.push(format!(
            "log {}: position {}, {} records, {} deleted, {} entries, {} changes",
            log.log, log.position, log.records, log.deleted, log.entries, log.changes
        ));
    }
    lines.extend(moved.steps.iter().map(|(step, took)| format!("{}: {:.1} s", step.describe(), took.as_secs_f64())));
    lines.push(format!("size: {} bytes before, {} after", moved.before, moved.after));
    lines.extend(moved.differences.iter().map(|difference| format!("differs: {difference}")));
    lines.iter().try_for_each(|line| writeln!(out, "{line}")).map_err(|error| error.to_string())?;
    match moved.differ {
        0 => writeln!(out, "every record and entry matches").map_err(|error| error.to_string()),
        differ => Err(format!("{differ} differences between {} and {}", from.display(), to.display())),
    }
}
