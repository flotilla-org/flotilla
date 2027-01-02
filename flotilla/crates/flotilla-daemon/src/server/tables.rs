//! Carrier-neutral table reads. Sources lower conditions; paging and live reconciliation
//! have one implementation shared by every carrier and both storage adapters.
mod catalogue;
mod decided;
mod encode;
pub(crate) mod filter;
mod keyed;
mod live;
#[cfg(test)]
mod log_tests;
pub(crate) mod login;
mod place;
mod position;
mod query;
mod read;
#[cfg(test)]
mod resume_tests;
mod row;
#[cfg(test)]
pub(crate) mod summary_tests;
#[cfg(test)]
mod watch_tests;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
pub(crate) use encode::{Carrier, Sent};
use flotilla_address::Address;
use flotilla_core::in_process::memory_tables::MemoryTable;
use flotilla_engine_store::store::{LogOrder, Positions as LogPositions};
use flotilla_muster::People;
use flotilla_protocol::table::{Message, Row, ValueCount};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::engine_records::{LogPosition, Since};
use flotilla_schema::{respell, ColumnType, Described, Layout, Table, TableSet, ADDRESS_DOMAIN};
use flotilla_store::{keyed_table::KeyedTable, replica::ORIGIN_ROOT_ANNOTATION, StoreQuery, REGISTERED_RESOURCE_KINDS};
use flotilla_verbs::SubjectTable;
use futures::{stream::BoxStream, StreamExt};
pub(crate) use position::Positions;
pub(crate) use query::QueryFeed;
use read::{whole, Document, Reading, Rows};
use rigging_alloc::held::{Claim, HeapBytes};
use rigging_condition::{Checked, Condition};
use rigging_old_names::{Kind as OldKind, OldName};
pub(crate) use row::Shape;
use row::{Called, Cells, SortValue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
const LIMIT: usize = 200;
/// The most distinct values a `values` message lists for one field.
pub(crate) const DISTINCT: usize = 100;
pub(crate) const MAX_LIMIT: usize = 10_000;
/// The longest a watch goes without a message.
const PROGRESS: Duration = Duration::from_secs(15);
const KEY: &str = "metadata.name";
/// The derived field holding a subject row's address (#4199).
pub(crate) const ADDRESS: &str = "address";
/// Who asked for a record of the engine's store: null where flotilla made it itself, or its change is
/// of a build that did not say.
pub(crate) const MADE_BY: &str = "made_by";
/// [`MADE_BY`], a person by the name they go by.
pub(crate) const MADE_BY_NAME: &str = "made_by_name";

/// The subject tables the kinds' owning crates register (#4355): which table serves each subject
/// kind, and how its rows find their address. The daemon names no kind.
#[derive(Clone, Default)]
pub(crate) struct SubjectTables(Arc<[SubjectTable]>);

impl SubjectTables {
    pub(crate) fn new(tables: &[SubjectTable]) -> Self {
        Self(tables.into())
    }

    /// The composition root's subject tables.
    #[cfg(test)]
    pub(crate) fn registered() -> Self {
        Self::new(crate::runtime::verb_registry(None, None).expect("each subject table is registered once").subjects())
    }

    /// The subject served by the table `name`.
    pub(crate) fn of_table(&self, name: &str) -> Option<SubjectTable> {
        self.0.iter().find(|subject| subject.table == name).copied()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &SubjectTable> {
        self.0.iter()
    }
}

/// The address column `name`, titled `title`.
fn address_column(name: &str, title: &str) -> flotilla_schema::ColumnDef {
    let mut column = flotilla_schema::ColumnDef::new(name, ColumnType::Text, false);
    column.address = true;
    column.properties.insert("title".into(), json!(title));
    column
}
#[derive(Debug, Clone)]
pub(crate) struct Failure {
    pub code: String,
    pub message: String,
}
impl Failure {
    pub(crate) fn new(code: &str, message: impl ToString) -> Self {
        Self { code: code.into(), message: message.to_string() }
    }
}
impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::new("table_source", message)
    }
}
impl std::error::Error for Failure {}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
fn bad(code: &str, message: impl ToString) -> Failure {
    Failure::new(code, message)
}
/// A resource kind's table, with the derived address column when its rows are `subject`'s.
pub(crate) fn descriptor(kind: &str, subject: Option<&SubjectTable>) -> Table {
    let condition_items = json!({
        "type":"object",
        "properties":{
            "type":{"type":"string"},"status":{"type":"string"},
            "reason":{"type":"string"},"message":{"type":"string"},
            "lastTransitionTime":{"type":"string","format":"date-time"}
        }
    });
    let label_values = json!({"type":"string","sortable":false});
    let mut layout = Layout::description(kind);
    layout.key(|layout| layout.column(KEY, ColumnType::Text, true));
    if let Some(subject) = subject {
        layout.column(ADDRESS, ColumnType::Text, true);
        layout.address();
        layout.subject(subject.kind, ADDRESS);
    }
    for (name, ty, required) in [
        ("metadata.namespace", ColumnType::Text, true),
        ("metadata.resourceVersion", ColumnType::Text, true),
        ("metadata.creationTimestamp", ColumnType::Timestamp, true),
        ("metadata.deletionTimestamp", ColumnType::Timestamp, false),
        ("metadata.labels", ColumnType::Cbor, true),
        ("metadata.annotations", ColumnType::Cbor, true),
        ("status.phase", ColumnType::Text, false),
        ("status.conditions", ColumnType::Cbor, false),
        ("spec", ColumnType::Cbor, true),
        ("status", ColumnType::Cbor, false),
    ] {
        layout.column(name, ty, required);
        match name {
            "metadata.labels" => layout.property("additionalProperties", label_values.clone()),
            "status.phase" => layout.role("state"),
            "metadata.resourceVersion" => layout.role("identity"),
            "status.conditions" => {
                layout.property("type", json!("array"));
                layout.property("items", condition_items.clone());
            }
            _ => (),
        }
    }
    let mut table = layout.finish().tables.remove(0);
    if let Some(parent) = subject.and_then(|subject| subject.parent) {
        table.columns.push(address_column(parent, "Parent"));
    }
    let marks = subject.map_or(&[][..], |subject| subject.described);
    for mark in marks {
        let (Described::Role { column, .. } | Described::Parent { column, .. }) = *mark else { continue };
        if !table.key.iter().chain(&table.columns).any(|declared| declared.name == column) {
            table.columns.push(flotilla_schema::ColumnDef::new(column, ColumnType::Text, true));
        }
    }
    table.described.extend_from_slice(marks);
    for field in
        [KEY, "metadata.namespace", "metadata.resourceVersion", "metadata.creationTimestamp", "metadata.deletionTimestamp", "status.phase"]
    {
        let column = table.key.iter_mut().chain(&mut table.columns).find(|column| column.name == field).expect("declared column");
        column.properties.insert("sortable".into(), json!(field != "metadata.resourceVersion"));
    }
    if let Some(column) = table.columns.iter_mut().find(|column| column.name == ADDRESS) {
        column.properties.insert("sortable".into(), json!(true));
        column.properties.insert("title".into(), json!("Address"));
    }
    for column in table.key.iter_mut().chain(&mut table.columns) {
        column.properties.entry("sortable".into()).or_insert(json!(false));
    }
    filter::describe_operators(&mut table);
    for (field, title) in [
        (KEY, "Name"),
        ("metadata.namespace", "Namespace"),
        ("metadata.creationTimestamp", "Created"),
        ("metadata.deletionTimestamp", "Deleted"),
        ("status.phase", "Phase"),
        ("status.conditions", "Conditions"),
        ("spec", "Spec"),
        ("status", "Status"),
    ] {
        table
            .key
            .iter_mut()
            .chain(&mut table.columns)
            .find(|column| column.name == field)
            .expect("declared column")
            .properties
            .insert("title".into(), json!(title));
    }
    table
}

#[derive(Clone)]
pub(crate) struct Query {
    /// The namespace a resource kind's table reads; absent, every namespace.
    pub(crate) namespace: Option<String>,
    /// Every `scope` and `where`, conjoined and checked against the description.
    pub(crate) filter: Option<Checked<Condition>>,
    /// Every `scope`, conjoined: the rows a count's `total` counts.
    scope: Option<Checked<Condition>>,
    /// Each `where` apart, for the distinct values of the fields they mention.
    clauses: Vec<filter::Clause>,
    /// Each `bind.<variable>`'s value, by variable.
    bindings: BTreeMap<String, String>,
    /// The table it reads, whose columns it names by their places there.
    pub(crate) shape: Arc<Shape>,
    /// The fields whose distinct values the read sends.
    distinct: Vec<u16>,
    /// The names it gives that columns had before, and those of columns since removed.
    old: BTreeSet<String>,
    /// Each column sorted by, and whether from its last value down.
    sort: Vec<(u16, bool)>,
    /// The columns served, in the order they are written.
    columns: Vec<u16>,
    pub(crate) limit: usize,
    pub(crate) offset: usize,
    pub(crate) cursor: Option<String>,
    pub(crate) count: Option<String>,
    pub(crate) watch: bool,
    /// Whether an engine table serves retired records' rows: only a read of a record by name does.
    pub(crate) retired: Retired,
}
/// Whether a read serves the rows of retired records ([`Described::Retired`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retired {
    /// A listing: a retired record's rows are left out.
    Skip,
    /// A read of records by name, which still finds a retired one.
    Read,
}
/// Version 2 binds the filter's canonical text (#4108); a version 1 cursor, which embedded the
/// former comparisons, does not decode and answers `resync`.
#[derive(Debug, Serialize, Deserialize)]
struct Cursor {
    version: u8,
    table: String,
    namespace: Option<String>,
    sort: Vec<(String, bool)>,
    filter: Option<String>,
    values: Vec<Value>,
    /// The bound values; absent in a cursor of a read that bound none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    bindings: BTreeMap<String, String>,
    /// Where a log table's next page starts, in place of `values`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    positions: Option<LogPositions>,
}
const CURSOR_VERSION: u8 = 2;
impl Query {
    pub(crate) fn parse(params: &[(String, String)], shape: &Arc<Shape>) -> Result<Self, Failure> {
        let table = &shape.table;
        let get = |name: &str| params.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());
        let mut old = BTreeSet::new();
        // The place of the column a parameter calls `name`; none for one the table no longer has.
        let called = |name: &str, old: &mut BTreeSet<String>| match shape.called(name) {
            Called::Now(at) => Ok(Some(at)),
            Called::Before(at) => {
                old.insert(name.to_owned());
                Ok(Some(at))
            }
            Called::Removed => {
                old.insert(name.to_owned());
                Ok(None)
            }
            Called::Unknown => Err(bad("unknown_column", name)),
        };
        let filterable = &shape.fields;
        let filter::Conditions { filter, scope, clauses, bindings } = filter::parse(params, shape, &mut old)?;
        let mut distinct = Vec::new();
        for name in params.iter().filter(|(key, _)| key == "values").flat_map(|(_, value)| value.split(',')) {
            let Some(at) = called(name, &mut old)? else { continue };
            filter::distinct_field(shape.name(shape.itself(at)), table, filterable)?;
            if !distinct.contains(&(at as u16)) {
                distinct.push(at as u16);
            }
        }

        let mut sort: Vec<(u16, bool)> = Vec::new();
        let default_sort = table.key.iter().map(|column| column.name.as_str()).collect::<Vec<_>>().join(",");
        for field in get("sort").unwrap_or(&default_sort).split(',') {
            let (descending, field) = field.strip_prefix('-').map_or((false, field), |field| (true, field));
            let Some(at) = called(field, &mut old)?.map(|at| shape.itself(at)) else { continue };
            if !shape.column(at).properties.get("sortable").and_then(Value::as_bool).unwrap_or(false) {
                return Err(bad("unsupported_sort", field));
            }
            if sort.iter().any(|(sorted, _)| usize::from(*sorted) == at) {
                return Err(bad("invalid_sort", "duplicate sort field"));
            }
            sort.push((at as u16, descending));
        }
        for key in shape.keys() {
            if !sort.iter().any(|(sorted, _)| usize::from(*sorted) == key) {
                sort.push((key as u16, false));
            }
        }
        let mut columns: BTreeSet<usize> = match get("columns") {
            Some(columns) => {
                let places: Vec<_> = columns.split(',').map(|name| called(name, &mut old)).collect::<Result<_, _>>()?;
                places.into_iter().flatten().collect()
            }
            None => (0..shape.len()).collect(),
        };
        columns.extend(shape.keys());
        columns.extend(table.subject.as_ref().and_then(|subject| shape.place(&subject.field)));
        let references: BTreeSet<_> = columns.iter().map(|at| shape.itself(*at)).collect();
        for column in references.into_iter().map(|at| shape.column(at)).filter(|column| column.reference.is_some()) {
            columns.extend(["kind", "home"].into_iter().filter_map(|part| shape.place(&format!("{}.{part}", column.name))));
        }
        let mut columns: Vec<u16> = columns.into_iter().map(|at| at as u16).collect();
        columns.sort_by(|a, b| shape.name(usize::from(*a)).cmp(shape.name(usize::from(*b))));
        let number = |name, default| -> Result<usize, Failure> {
            get(name).map_or(Ok(default), |value| value.parse().map_err(|_| bad("invalid_paging", name)))
        };
        let limit = number("limit", LIMIT)?;
        if limit == 0 || limit > MAX_LIMIT {
            return Err(bad("invalid_paging", "limit must be between 1 and 10000"));
        }
        let count = get("count").map(str::to_owned);
        if count.as_ref().is_some_and(|count| count != "exact" && count != "estimate") {
            return Err(bad("invalid_count", "expected exact or estimate"));
        }
        for name in &old {
            rigging_old_names::used(OldKind::Column, &table.name, name);
        }
        Ok(Self {
            old,
            retired: Retired::Skip,
            namespace: get("namespace").map(Into::into),
            filter,
            scope,
            clauses,
            bindings,
            distinct,
            sort,
            columns,
            shape: Arc::clone(shape),
            limit,
            offset: number("offset", 0)?,
            cursor: get("cursor").map(str::to_owned),
            count,
            watch: get("watch").is_some_and(watches),
        })
    }
    fn filter_text(&self) -> Option<String> {
        self.filter.as_ref().map(ToString::to_string)
    }
    /// Whether the read sends a summary of its scope: a count with its total, or distinct values.
    fn summarised(&self) -> bool {
        self.count.is_some() || !self.distinct.is_empty()
    }
    /// The sort, by the columns' names.
    fn sorted(&self) -> Vec<(&str, bool)> {
        self.sort.iter().map(|(at, descending)| (self.shape.name(usize::from(*at)), *descending)).collect()
    }
    /// Whether it sorts by the table's key alone, each column from its first value up.
    fn in_key_order(&self) -> bool {
        self.sort.iter().copied().eq(self.shape.keys().map(|at| (at as u16, false)))
    }
    /// The `count` and `values` messages of `summary`, in full.
    fn summary(&self, summary: Option<&Summary>, sequence: u64) -> Vec<Message> {
        let Some(summary) = summary else { return Vec::new() };
        let count = self.count.as_ref().map(|mode| Message::Count {
            count: summary.count,
            total: summary.total,
            estimate: mode == "estimate",
            sequence,
        });
        let values = summary.values.iter().map(|(field, distinct)| Message::Values {
            field: field.clone(),
            values: distinct.ranked.iter().map(|(value, count)| ValueCount { value: value.clone(), count: *count }).collect(),
            more: distinct.more,
            sequence,
            whole: false,
        });
        count.into_iter().chain(values).collect()
    }
    /// The `count` and `values` messages of what changed from `before` to `after`.
    fn summary_changes(&self, before: &Summary, after: &Summary, sequence: u64) -> Vec<Message> {
        let mut messages = Vec::new();
        if let Some(mode) = self.count.as_ref().filter(|_| (before.count, before.total) != (after.count, after.total)) {
            messages.push(Message::Count { count: after.count, total: after.total, estimate: mode == "estimate", sequence });
        }
        for ((field, before), (_, after)) in before.values.iter().zip(&after.values) {
            let values = before.changes(after);
            if !values.is_empty() || before.more != after.more {
                messages.push(Message::Values { field: field.clone(), values, more: after.more, sequence, whole: false });
            }
        }
        messages
    }
    /// The order its page of a log table is read in; none for one no page is found in.
    fn log_order(&self) -> Option<LogOrder> {
        match self.sorted()[..] {
            [("home", false), ("sequence", false)] => Some(LogOrder::Oldest),
            [("at", true), ("home", false), ("sequence", false)] => Some(LogOrder::Newest),
            _ => None,
        }
    }
    /// The cursor a read continues from after `row`.
    fn cursor(&self, row: &dyn Cells) -> Result<String, String> {
        self.sealed(self.sort.iter().map(|(at, _)| row.field(usize::from(*at))?.value()).collect::<Result<_, _>>()?, None)
    }
    /// The cursor a read of a log table continues from at `next`.
    fn log_cursor(&self, next: &LogPositions) -> Result<String, String> {
        self.sealed(Vec::new(), Some(next.clone()))
    }
    fn sealed(&self, values: Vec<Value>, positions: Option<LogPositions>) -> Result<String, String> {
        let cursor = Cursor {
            version: CURSOR_VERSION,
            table: self.shape.table.name.clone(),
            namespace: self.namespace.clone(),
            sort: self.sorted().into_iter().map(|(name, descending)| (name.to_owned(), descending)).collect(),
            filter: self.filter_text(),
            values,
            bindings: self.bindings.clone(),
            positions,
        };
        flotilla_cbor::to_vec(&cursor, &Default::default()).map(|bytes| URL_SAFE_NO_PAD.encode(bytes)).map_err(|error| error.to_string())
    }
    /// The sort values its cursor continues after, as a sort compares them.
    fn after(&self) -> Result<Option<Vec<SortValue>>, String> {
        if self.shape.is_log() {
            return self.log_place().map(|_| None);
        }
        let sorted = |values: Vec<Value>| {
            let columns = self.sort.iter().map(|(at, _)| self.shape.column(usize::from(*at)));
            values.iter().zip(columns).map(|(value, column)| SortValue::of(value, &column.ty)).collect()
        };
        Ok(self.continued()?.map(sorted))
    }
    /// Where its cursor continues a log table's page.
    fn log_place(&self) -> Result<Option<LogPositions>, String> {
        let Some(cursor) = self.opened()? else { return Ok(None) };
        cursor.positions.map(Some).ok_or_else(|| "cursor does not describe this query".into())
    }
    /// Its cursor, which must be of this query.
    fn opened(&self) -> Result<Option<Cursor>, String> {
        let Some(cursor) = &self.cursor else { return Ok(None) };
        let bytes = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| "invalid cursor")?;
        let mut cursor: Cursor = flotilla_cbor::from_slice(&bytes, &Default::default()).map_err(|_| "invalid cursor")?;
        for (name, _) in &mut cursor.sort {
            if let Called::Before(at) = self.shape.called(name) {
                *name = self.shape.name(self.shape.itself(at)).to_owned();
            }
        }
        // Shim `address-of-qualifier`: a view open across the update holds what the build before gave it.
        self.respell(&mut cursor);
        if cursor.version != CURSOR_VERSION
            || cursor.table != self.shape.table.name
            || cursor.namespace != self.namespace
            || !cursor.sort.iter().map(|(name, descending)| (name.as_str(), *descending)).eq(self.sorted())
            || cursor.filter != self.filter_text()
            || cursor.bindings != self.bindings
        {
            return Err("cursor does not describe this query".into());
        }
        Ok(Some(cursor))
    }
    /// Puts the spelling this build gives an address in place of any other in `cursor`, in its
    /// condition and in the row it continues after.
    fn respell(&self, cursor: &mut Cursor) {
        if let Some(filter) = &mut cursor.filter {
            let read = Condition::parse_lenient(filter).ok().and_then(|condition| {
                let mut old = BTreeSet::new();
                let mut condition = filter::renamed(condition, &self.shape, &mut old)?;
                // Without a removed column's term it matches rows from before the cursor, which
                // going on from it would pass over: its text stays, and the table starts again.
                if old.iter().any(|name| matches!(self.shape.called(name), Called::Removed)) {
                    return None;
                }
                filter::respell_conditions(&mut condition, &self.shape.table, &self.shape.fields);
                Checked::new(condition, self.shape.fields.schema()).ok()
            });
            if let Some(read) = read {
                *filter = read.to_string();
            }
        }
        for (value, (at, _)) in cursor.values.iter_mut().zip(&self.sort) {
            if let (Value::String(text), ColumnType::Interned(ADDRESS_DOMAIN)) = (value, &self.shape.column(usize::from(*at)).ty) {
                if let Some(spelled) = respell(text) {
                    *text = spelled;
                }
            }
        }
    }
    /// The sort values its cursor continues after.
    fn continued(&self) -> Result<Option<Vec<Value>>, String> {
        let Some(cursor) = self.opened()? else { return Ok(None) };
        if cursor.values.len() != self.sort.len() {
            return Err("cursor does not describe this query".into());
        }
        for (value, (at, _)) in cursor.values.iter().zip(&self.sort) {
            let column = self.shape.column(usize::from(*at));
            let valid = match (value, &column.ty) {
                (Value::Null, _) => column.nullable,
                (Value::String(value), ColumnType::Timestamp) => chrono::DateTime::parse_from_rfc3339(value).is_ok(),
                (Value::String(value), ColumnType::Code(codes)) => codes.iter().any(|code| code.as_str() == value),
                (Value::String(_), ColumnType::Text | ColumnType::Ref | ColumnType::Interned(_)) => true,
                (Value::Number(value), ColumnType::Integer) => value.is_i64() || value.is_u64(),
                (Value::Number(_), ColumnType::Number) => true,
                (Value::Bool(_), ColumnType::Bool) => true,
                _ => false,
            };
            if !valid {
                return Err("cursor sort values do not match the description".into());
            }
        }
        Ok(Some(cursor.values))
    }
    /// `schema`, of the columns it serves alone.
    fn narrowed(&self, mut schema: Value) -> Value {
        let served =
            |name: Option<&str>| name.is_some_and(|name| self.shape.place(name).is_some_and(|at| self.columns.contains(&(at as u16))));
        let fields = schema["fields"].as_array_mut().expect("fields");
        let before = self.columns.iter().map(|at| usize::from(*at)).filter(|at| self.shape.itself(*at) != *at);
        let before: Vec<Value> = before
            .filter_map(|at| {
                let now = self.shape.name(self.shape.itself(at));
                let mut field = fields.iter().find(|field| field["name"] == now)?.clone();
                field["name"] = json!(self.shape.name(at));
                Some(field)
            })
            .collect();
        fields.retain(|field| served(field["name"].as_str()));
        fields.extend(before);
        if let Some(keys) = schema.get_mut("foreignKeys").and_then(Value::as_array_mut) {
            keys.retain(|key| key["fields"].as_array().is_some_and(|fields| fields.iter().all(|field| served(field.as_str()))));
        }
        if !self.old.is_empty() {
            let told = self.old.iter().map(|name| match self.shape.called(name) {
                Called::Before(at) => json!({"name": name, "now": self.shape.name(self.shape.itself(at))}),
                _ => json!({"name": name}),
            });
            schema["oldNames"] = told.collect();
        }
        schema
    }
}
/// Whether a `watch` parameter of `value` asks for one.
fn watches(value: &str) -> bool {
    value.is_empty() || value == "true"
}
/// Whether `table` names a kind's log.
fn is_log(table: &str) -> bool {
    table.ends_with(".log")
}
fn rank(value: &Value) -> u8 {
    match value {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        Value::Array(_) => 4,
        Value::Object(_) => 5,
    }
}
fn compare_numbers(a: &serde_json::Number, b: &serde_json::Number) -> Ordering {
    let integer = |n: &serde_json::Number| n.as_i64().map(i128::from).or_else(|| n.as_u64().map(i128::from));
    match (integer(a), integer(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(a), None) => compare_integer_float(a, b.as_f64().unwrap_or(f64::NAN)),
        (None, Some(b)) => compare_integer_float(b, a.as_f64().unwrap_or(f64::NAN)).reverse(),
        (None, None) => a.as_f64().partial_cmp(&b.as_f64()).unwrap_or(Ordering::Equal),
    }
}
/// JSON carries no NaN, so the `unwrap_or` fallbacks above are unreachable.
fn compare_integer_float(integer: i128, float: f64) -> Ordering {
    const LIMIT: f64 = 1.7014118346046923e38;
    if float >= LIMIT {
        return Ordering::Less;
    }
    if float <= -LIMIT {
        return Ordering::Greater;
    }
    let floor = float.floor();
    integer.cmp(&(floor as i128)).then(if float > floor { Ordering::Less } else { Ordering::Equal })
}
fn compare(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::String(a), Value::String(b)) => a.cmp(b),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Number(a), Value::Number(b)) => compare_numbers(a, b),
        // Same-rank arrays and objects tie-break on their text; other mismatched pairs order by rank.
        _ => rank(a).cmp(&rank(b)).then_with(|| if rank(a) >= 4 { a.to_string().cmp(&b.to_string()) } else { Ordering::Equal }),
    }
}
/// What a read sends about its scope beside its rows.
#[derive(Clone, Debug, PartialEq)]
struct Summary {
    /// The rows matching the scope and every `where`.
    count: u64,
    /// The rows matching the scope.
    total: u64,
    /// Each requested field's distinct values, in the query's order.
    values: Vec<(String, Distinct)>,
}

/// Whether a row joins a tally or leaves it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Weigh {
    In,
    Out,
}

impl Weigh {
    fn step(self, count: &mut u64) {
        match self {
            Weigh::In => *count += 1,
            Weigh::Out => *count = count.saturating_sub(1),
        }
    }
}

/// A [`Summary`] as its rows are counted, one at a time.
#[derive(Clone, HeapBytes)]
struct Tally {
    count: u64,
    total: u64,
    /// Every distinct value of each requested field, as its JSON text, and how many rows hold it.
    values: Vec<(String, BTreeMap<Box<str>, u64>)>,
}

impl Tally {
    fn new(query: &Query) -> Self {
        let values = query.distinct.iter().map(|at| (query.shape.name(usize::from(*at)).to_owned(), BTreeMap::new())).collect();
        Self { count: 0, total: 0, values }
    }

    fn summary(&self) -> Summary {
        let ranked = |counts: &BTreeMap<Box<str>, u64>| {
            // Only what is listed is kept while the rest pass, however many values there are.
            let mut ranked: Vec<(&str, u64)> = Vec::with_capacity(2 * DISTINCT);
            let order = |(a, a_count): &(&str, u64), (b, b_count): &(&str, u64)| b_count.cmp(a_count).then_with(|| compare_texts(a, b));
            for (text, count) in counts {
                ranked.push((text, *count));
                if ranked.len() == 2 * DISTINCT {
                    ranked.sort_by(order);
                    ranked.truncate(DISTINCT);
                }
            }
            ranked.sort_by(order);
            ranked.truncate(DISTINCT);
            let ranked = ranked.into_iter().map(|(text, count)| (serde_json::from_str(text).unwrap_or(Value::Null), count)).collect();
            Distinct { ranked, more: counts.len() > DISTINCT }
        };
        let values = self.values.iter().map(|(field, counts)| (field.clone(), ranked(counts))).collect();
        Summary { count: self.count, total: self.total, values }
    }
}

/// The order of two values by their JSON texts, as [`compare`] orders the values.
fn compare_texts(a: &str, b: &str) -> Ordering {
    let plain = |text: &str| text.len() > 1 && text.starts_with('"') && !text.contains('\\');
    if plain(a) && plain(b) {
        // Between its quotes, a string without an escape is its own text.
        return a[1..a.len() - 1].cmp(&b[1..b.len() - 1]);
    }
    let value = |text: &str| serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
    compare(&value(a), &value(b))
}

/// A field's most frequent values, most frequent first, ties in value order.
#[derive(Clone, Debug, PartialEq)]
struct Distinct {
    ranked: Vec<(Value, u64)>,
    /// Whether more distinct values exist than `ranked` holds.
    more: bool,
}

impl Distinct {
    /// The entries of `next` that differ from `self`: a changed count, a value new to the list,
    /// and one gone from it with a count of 0.
    fn changes(&self, next: &Distinct) -> Vec<ValueCount> {
        let before: BTreeMap<String, u64> = self.ranked.iter().map(|(value, count)| (value.to_string(), *count)).collect();
        let after: BTreeSet<String> = next.ranked.iter().map(|(value, _)| value.to_string()).collect();
        let changed = next
            .ranked
            .iter()
            .filter(|(value, count)| before.get(&value.to_string()) != Some(count))
            .map(|(value, count)| ValueCount { value: value.clone(), count: *count });
        let gone = self
            .ranked
            .iter()
            .filter(|(value, _)| !after.contains(&value.to_string()))
            .map(|(value, _)| ValueCount { value: value.clone(), count: 0 });
        changed.chain(gone).collect()
    }
}
/// Tables computed from code rather than stored, such as `verbs` (#4197): a description and
/// every row of each table, in the set's table order, fixed for the daemon's life.
pub(crate) struct DerivedSet {
    pub set: TableSet,
    pub rows: Vec<Vec<Row>>,
    /// What both hold.
    pub _held: Claim,
}

impl DerivedSet {
    fn table(&self, name: &str) -> Option<usize> {
        self.set.tables.iter().position(|table| table.name == name)
    }
}

/// Where tables come from: resource kinds, the engine's store, tables derived from code, and
/// named queries read through a feed.
#[derive(Clone)]
pub(crate) struct Catalog {
    pub reads: ResourceReads,
    pub service: Option<Arc<flotilla_engine_store::stream::Service>>,
    pub subjects: SubjectTables,
    /// The fleet's people, for what each is called.
    pub people: Arc<People>,
    pub derived: Vec<Arc<DerivedSet>>,
    /// Tables this host serves from its memory.
    pub memory: Vec<Arc<dyn MemoryTable>>,
    /// Tables this host keeps up by change and reads by their indexes.
    pub keyed: Vec<Arc<dyn KeyedTable>>,
    pub queries: Option<Arc<QueryFeed>>,
    /// The daemon run, the incarnation of tables whose sequences restart with it.
    pub incarnation: String,
    /// The resource tables' positions in the decided store's log.
    pub positions: Arc<Positions>,
}

impl Catalog {
    /// The tables that hold subjects: the stored ones and those served from memory. No derived
    /// table or named query serves a subject.
    pub(crate) fn stores(
        reads: ResourceReads,
        service: Option<Arc<flotilla_engine_store::stream::Service>>,
        memory: Vec<Arc<dyn MemoryTable>>,
        subjects: SubjectTables,
        people: Arc<People>,
        incarnation: String,
    ) -> Self {
        Self {
            reads,
            service,
            subjects,
            people,
            derived: Vec::new(),
            memory,
            keyed: Vec::new(),
            queries: None,
            incarnation,
            positions: Arc::default(),
        }
    }

    /// Where the subject at `address` is held, read from `table`, the table its kind's owner
    /// registered (#4355): its row when its record is this daemon's own, else the home whose
    /// record it is. A table served from memory says which of its rows an address names. An engine
    /// kind's record is found by its record name (`flotilla_address::record_name`) among every
    /// home's, and is the subject's only when the address it carries is `address`; a resource kind's
    /// is read by that name in `namespace`, its replicas carrying their home.
    pub(crate) async fn subject_held(&self, shape: &Arc<Shape>, namespace: &str, address: &Address) -> Result<Held, String> {
        let Some(subject) = self.subjects.iter().find(|subject| subject.kind == address.kind().token()) else {
            return Err(format!("no table serves `{}` subjects", address.kind()));
        };
        match TableSource::open(subject.table.to_owned(), self).map_err(|failure| failure.to_string())? {
            TableSource::Resource { reads, name, subject, .. } => {
                let record = match address.kind() {
                    flotilla_address::Kind::Fleet => flotilla_store::fleet_subject_record(namespace, address),
                    _ => flotilla_address::record_name(address),
                };
                let Some(record) = record else { return Ok(Held::Nowhere) };
                let query = StoreQuery::names([record.clone()], true);
                let mut document = reads.query(namespace, &name, &query).await.map_err(|error| error.to_string())?;
                one_per_name(&mut document);
                let Some(copy) = document["items"].as_array().and_then(|items| items.first()).cloned() else { return Ok(Held::Nowhere) };
                let origin = copy.pointer("/metadata/annotations").and_then(|annotations| annotations.get(ORIGIN_ROOT_ANNOTATION));
                if let Some(home) = origin.and_then(Value::as_str) {
                    return Ok(Held::At(home.to_owned()));
                }
                Ok(Held::Here(whole(shape, &Document { document: &copy, subject: subject.as_ref(), shape })?))
            }
            TableSource::Decided { service, people, .. } => {
                let Some(record) = flotilla_address::record_name(address) else { return Ok(Held::Nowhere) };
                let (shape, address, people) = (Arc::clone(shape), address.clone(), Arc::clone(&people));
                decided::off_runtime(move || {
                    let state = decided::State::now(&service, &people)?;
                    let at = shape.place(ADDRESS).ok_or("a subject's table without its address")?;
                    for (nth, home) in state.homes().into_iter().enumerate() {
                        let mut found = None;
                        // A read by name still finds a retired record.
                        state.record(&shape, Retired::Read, (home, &record), None, &mut |row, _| {
                            if row.held(at)?.text().is_some_and(|text| text == address.as_str()) {
                                found = Some(match nth {
                                    0 => Held::Here(whole(&shape, row)?),
                                    _ => Held::At(home.to_owned()),
                                });
                            }
                            Ok(())
                        })?;
                        if let Some(found) = found {
                            return Ok(found);
                        }
                    }
                    Ok(Held::Nowhere)
                })
                .await?
            }
            TableSource::Memory { table, .. } => {
                let address = address.clone();
                let read = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || table.subject(&address)));
                let Some(row) = read.await.map_err(|error| error.to_string())?? else { return Ok(Held::Nowhere) };
                let here = self.service.as_ref().map(|service| service.home());
                match row.get("home").and_then(Value::as_str) {
                    Some(home) if Some(home) != here => Ok(Held::At(home.to_owned())),
                    _ => Ok(Held::Here(row)),
                }
            }
            _ => Err(format!("`{}` serves no subjects", subject.table)),
        }
    }
}

/// Where a subject is held: its row here, or the home whose record it is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Held {
    Here(Row),
    /// The home, by its node id, whose record the subject is.
    At(String),
    Nowhere,
}

/// A watch's resume point: the `incarnation` and `sequence` of the last message a client applied, and
/// the `position` it was last given, where the server gave one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resume {
    pub incarnation: String,
    pub sequence: u64,
    pub position: Option<String>,
}

#[derive(Clone)]
pub(crate) enum TableSource {
    /// A resource kind's table, positioned in the decided store's log (`service`), plus the
    /// changes its port counts outside the log; those last only this daemon run (`run`).
    Resource {
        reads: ResourceReads,
        kind: &'static str,
        name: String,
        service: Arc<flotilla_engine_store::stream::Service>,
        positions: Arc<Positions>,
        run: String,
        subject: Option<SubjectTable>,
    },
    Decided {
        service: Arc<flotilla_engine_store::stream::Service>,
        people: Arc<People>,
        name: String,
        subject: Option<SubjectTable>,
    },
    Derived {
        derived: Arc<DerivedSet>,
        name: String,
        incarnation: String,
    },
    /// A table this host reads from its memory, whose positions start again with each daemon run.
    Memory {
        table: Arc<dyn MemoryTable>,
        name: String,
        incarnation: String,
    },
    /// A table this host keeps up by change, whose positions start again with each daemon run.
    Keyed {
        table: Arc<dyn KeyedTable>,
        name: String,
        incarnation: String,
    },
    Query(query::Source),
}
/// What [`TableSource::list`] lists: each kind with its tables, and each table's own entry.
struct Listed {
    kinds: Vec<Value>,
    tables: Vec<Row>,
}
pub(crate) struct Description {
    pub shape: Arc<Shape>,
    pub schema: Value,
    pub markdown: String,
}

impl Description {
    /// `table` of `set`, whose rows are given with their columns.
    fn of(set: &TableSet, mut table: Table) -> Self {
        mark_scalar_columns(&mut table);
        Self { schema: set.frictionless(&table), markdown: flotilla_schema::render_view([set]), shape: Shape::of(table, None) }
    }
}
/// The registered kinds read as resource tables: those a subject registration reads its rows
/// from. Every other kind is read as its engine table alone. A kind's table is served only where
/// the engine serves the kind from the decided store its position is read from.
fn resource_tables(catalog: &Catalog) -> impl Iterator<Item = &'static flotilla_store::RegisteredResourceKind> + '_ {
    REGISTERED_RESOURCE_KINDS
        .iter()
        .filter(|kind| catalog.subjects.of_table(kind.plural).is_some())
        .filter(|kind| catalog.service.is_some() && catalog.reads.codes(kind.kind).is_some())
}

impl TableSource {
    /// Every table served, by kind and one by one.
    pub(crate) async fn list(catalog: &Catalog) -> Result<Value, Failure> {
        let catalog = catalog.clone();
        let Listed { kinds, tables } = decided::off_runtime(move || Self::listed(&catalog)).await??;
        Ok(json!({"kinds":kinds,"tables":tables}))
    }
    /// Blocking.
    fn listed(catalog: &Catalog) -> Result<Listed, Failure> {
        let mut kinds: Vec<_> =
            resource_tables(catalog).map(|kind| json!({"kind":kind.kind,"root":kind.plural,"tables":[kind.plural]})).collect();
        kinds.extend(catalog.derived.iter().map(|derived| {
            let names: Vec<_> = derived.set.tables.iter().map(|table| table.name.clone()).collect();
            json!({"kind":derived.set.kind,"root":names[0],"tables":names})
        }));
        kinds.extend(catalog.memory.iter().map(|memory| {
            let set = memory.description();
            let table = &set.tables[0];
            let subjects: Vec<_> = table.subject.iter().map(|_| table.name.clone()).collect();
            json!({"kind":set.kind,"root":table.name,"tables":[table.name],"subjects":subjects})
        }));
        // A surface reads its subject tables whole, which a keyed table can't be.
        kinds.extend(catalog.keyed.iter().map(|keyed| {
            let set = keyed.description();
            json!({"kind":set.kind,"root":set.tables[0].name,"tables":[set.tables[0].name]})
        }));
        if catalog.queries.is_some() {
            kinds.extend(query::list());
        }
        if let Some(service) = &catalog.service {
            kinds.extend(decided::list(service)?);
        }
        kinds.push(json!({"kind":catalogue::description().kind,"root":catalogue::TABLES,"tables":[catalogue::TABLES]}));
        // One entry per kind: a kind read both as its resource table and as its engine tables
        // lists them all, rooted at the resource table its subject registration names.
        let mut merged: Vec<Value> = Vec::with_capacity(kinds.len());
        for kind in kinds {
            let Some(first) = merged.iter_mut().find(|first| first["kind"] == kind["kind"]) else {
                merged.push(kind);
                continue;
            };
            for field in ["tables", "facets", "subjects"] {
                let Some(more) = kind[field].as_array() else { continue };
                match first[field].as_array_mut() {
                    Some(names) => names.extend(more.iter().cloned()),
                    None => first[field] = json!(more),
                }
            }
        }
        let mut kinds = merged;
        // A surface finds the tables it builds its tree from without a compiled-in list (#4438).
        for kind in &mut kinds {
            let listed = |field: &str| kind[field].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned);
            let declared: BTreeSet<String> = listed("subjects").collect();
            let subjects: Vec<String> =
                listed("tables").filter(|table| catalog.subjects.of_table(table).is_some() || declared.contains(table)).collect();
            if !subjects.is_empty() {
                let facets: BTreeSet<String> = listed("facets").chain(subjects.iter().cloned()).collect();
                kind["facets"] = json!(facets);
                kind["subjects"] = json!(subjects);
            }
        }
        let tables = catalogue::entries(catalog, &kinds)?;
        Ok(Listed { kinds, tables })
    }
    /// The old names the tables of `catalog` read columns by. Blocking.
    pub(crate) fn old_names(catalog: &Catalog) -> Result<Vec<OldName>, Failure> {
        let mut names = Vec::new();
        for table in Self::listed(catalog)?.tables {
            let name = table["name"].as_str().expect("a table is listed by its name");
            names.extend(Self::open(name.to_owned(), catalog)?.described()?.shape.table.old_names());
        }
        Ok(names)
    }
    pub(crate) fn open(name: String, catalog: &Catalog) -> Result<Self, Failure> {
        if name == catalogue::TABLES {
            let table = Arc::new(catalogue::Tables::new(catalog.clone()));
            return Ok(Self::Memory { table, name, incarnation: catalog.incarnation.clone() });
        }
        let subject = catalog.subjects.of_table(&name);
        if let Some(kind) = resource_tables(catalog).find(|kind| kind.plural == name) {
            let service = catalog.service.clone().expect("a served resource table's store");
            return Ok(Self::Resource {
                reads: catalog.reads.clone(),
                kind: kind.kind,
                name,
                service,
                positions: Arc::clone(&catalog.positions),
                run: catalog.incarnation.clone(),
                subject,
            });
        }
        if let Some(derived) = catalog.derived.iter().find(|derived| derived.table(&name).is_some()) {
            return Ok(Self::Derived { derived: Arc::clone(derived), name, incarnation: catalog.incarnation.clone() });
        }
        if let Some(table) = catalog.memory.iter().find(|memory| memory.description().tables[0].name == name) {
            return Ok(Self::Memory { table: Arc::clone(table), name, incarnation: catalog.incarnation.clone() });
        }
        if let Some(table) = catalog.keyed.iter().find(|keyed| keyed.description().tables[0].name == name) {
            return Ok(Self::Keyed { table: Arc::clone(table), name, incarnation: catalog.incarnation.clone() });
        }
        if let Some(source) = query::Source::open(&name, catalog.queries.as_ref()) {
            return Ok(Self::Query(source));
        }
        catalog
            .service
            .clone()
            .map(|service| Self::Decided { service, people: Arc::clone(&catalog.people), name, subject })
            .ok_or_else(|| bad("not_found", "unknown table"))
    }
    /// Reads the named query `query` (JSON text of a query id) instead of the table's default.
    pub(crate) fn with_query(self, query: Option<&str>) -> Result<Self, Failure> {
        let query = query.map(serde_json::from_str).transpose().map_err(|error| bad("invalid_request", format!("query: {error}")))?;
        self.with_query_id(query)
    }
    /// `params` as this table reads them: in its own order where they name no sort and it has one. A
    /// log's is from its newest entry back when it is watched: a watch opens beside what it follows.
    pub(crate) fn ordered(&self, mut params: Vec<(String, String)>) -> Vec<(String, String)> {
        let named = |wanted: &str| params.iter().find(|(name, _)| name == wanted).map(|(_, value)| value.as_str());
        let order = match self {
            Self::Keyed { table, .. } => Some(table.shape().order),
            Self::Decided { name, .. } if is_log(name) && named("watch").is_some_and(watches) => Some("-at"),
            _ => None,
        };
        if let Some(order) = order.filter(|_| named("sort").is_none()) {
            params.push(("sort".into(), order.into()));
        }
        params
    }
    /// Holds a named query's demand for one read; other sources need none.
    pub(crate) async fn hold(&self) -> Result<Option<query::Hold>, Failure> {
        match self {
            Self::Query(source) => source.hold().await.map(Some),
            _ => Ok(None),
        }
    }
    pub(crate) fn with_query_id(self, query: Option<flotilla_protocol::QueryId>) -> Result<Self, Failure> {
        let Some(query) = query else { return Ok(self) };
        let Self::Query(source) = self else { return Err(bad("invalid_request", "only a named query's tables take a query")) };
        source.with_query(query).map(Self::Query)
    }
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Resource { name, .. }
            | Self::Decided { name, .. }
            | Self::Derived { name, .. }
            | Self::Memory { name, .. }
            | Self::Keyed { name, .. } => name,
            Self::Query(source) => source.name(),
        }
    }
    pub(crate) async fn describe(&self) -> Result<Description, Failure> {
        let Self::Decided { .. } = self else { return self.described() };
        let source = self.clone();
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || source.described()))
            .await
            .map_err(|error| Failure::from(error.to_string()))?
    }
    /// [`describe`](Self::describe) on the caller's thread. Blocking for an engine table.
    fn described(&self) -> Result<Description, Failure> {
        match self {
            Self::Resource { .. } | Self::Decided { .. } => self.describe_stored(),
            Self::Derived { derived, name, .. } => {
                Ok(Description::of(&derived.set, derived.set.tables[derived.table(name).expect("opened table")].clone()))
            }
            Self::Memory { table, .. } => Ok(one_table(table.description())),
            Self::Keyed { table, .. } => Ok(one_table(table.description())),
            Self::Query(source) => {
                let set = source.set();
                Ok(Description::of(set, set.tables.iter().find(|table| table.name == source.name()).expect("opened table").clone()))
            }
        }
    }
    /// The description of a resource or engine table, reading the engine store's kinds in place:
    /// for a blocking caller, or one describing tables once at startup.
    pub(crate) fn describe_stored(&self) -> Result<Description, Failure> {
        match self {
            Self::Resource { name, subject, .. } => {
                let table = descriptor(name, subject.as_ref());
                Ok(Description {
                    schema: table.frictionless(),
                    markdown: flotilla_schema::render_table_view(&table),
                    shape: Shape::of(table, None),
                })
            }
            Self::Decided { service, name, subject, .. } => {
                let mut set = decided::kind_of(service, name)?.ok_or_else(|| bad("not_found", "unknown table"))?;
                if name != decided::UNREADABLE {
                    set.tables.push(set.log_projection());
                }
                let markdown = flotilla_schema::render_view([&set]);
                let mut table = set.tables.iter().find(|table| table.name == *name).expect("described table").clone();
                if !is_log(name) {
                    let mut owner = vec![
                        flotilla_schema::ColumnDef::new("resource.home", ColumnType::Text, false),
                        flotilla_schema::ColumnDef::new("resource.name", ColumnType::Text, false),
                    ];
                    for key in &mut owner {
                        key.add_role("key");
                    }
                    owner[0].add_role("identity");
                    owner[1].properties.insert("title".into(), json!("Name"));
                    owner.extend(table.key);
                    table.key = owner;
                    if name == &set.tables[0].name && name != decided::UNREADABLE {
                        let mut made_by = flotilla_schema::ColumnDef::new(MADE_BY, ColumnType::Text, false);
                        made_by.properties.insert("title".into(), json!("Made by"));
                        table.columns.push(made_by);
                        let mut name = flotilla_schema::ColumnDef::new(MADE_BY_NAME, ColumnType::Text, false);
                        name.properties.insert("title".into(), json!("Made by (name)"));
                        table.columns.push(name);
                    }
                }
                // The rows wire names enum values; codes stay in storage (ADR 0047: wire only).
                table = table.with_natural_references().with_read_fields().readable();
                if let Some(subject) = subject {
                    table.columns.push(address_column(ADDRESS, "Address"));
                    table.subject = Some(flotilla_schema::Subject { kind: Some(subject.kind), field: ADDRESS.into() });
                }
                // A record nothing else names is called by its own name. A subject keeps to what its
                // table says, since a surface takes the first caption given it by any table.
                let captioned = table.described.iter().any(|mark| matches!(mark, Described::Role { role: "caption", .. }));
                if *name == set.tables[0].name && table.subject.is_none() && !captioned {
                    table.described.push(Described::Role { column: "resource.name", role: "caption" });
                }
                mark_scalar_columns(&mut table);
                let plan = decided::plan(service, &table, *subject)?;
                Ok(Description { schema: set.frictionless(&table), shape: Shape::of(table, plan), markdown })
            }
            Self::Derived { .. } | Self::Memory { .. } | Self::Keyed { .. } | Self::Query(_) => Err(bad("not_found", "not a stored table")),
        }
    }
    /// The table serving `subject`, from what its owner declared: a resource kind's table from the
    /// kind, whether or not its engine port is installed yet (the runtime installs the lifecycle
    /// kinds' ports after the router is built), or an engine kind's from
    /// the decided store's registry.
    pub(crate) fn describe_subject(subject: &SubjectTable, catalog: &Catalog) -> Result<Arc<Shape>, Failure> {
        if REGISTERED_RESOURCE_KINDS.iter().any(|kind| kind.plural == subject.table) {
            return Ok(Shape::of(descriptor(subject.table, Some(subject)), None));
        }
        let memory = catalog.memory.iter().map(|memory| memory.description()).find(|set| set.tables[0].name == subject.table);
        if let Some(set) = memory {
            return Ok(one_table(set).shape);
        }
        let service = catalog.service.clone().ok_or_else(|| bad("not_found", "no decided store serves engine tables"))?;
        let source =
            Self::Decided { service, people: Arc::clone(&catalog.people), name: subject.table.to_owned(), subject: Some(*subject) };
        source.describe_stored().map(|description| description.shape)
    }
    pub(crate) async fn diagram(&self, observed: bool, namespace: Option<String>, record: Option<String>) -> Result<String, Failure> {
        let Self::Decided { service, name, .. } = self else { return Err(bad("no_machine", "resource kind has no declared machine")) };
        let (lookup, name) = (Arc::clone(service), name.clone());
        let kind = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || decided::kind_of(&lookup, &name)))
            .await
            .map_err(|error| Failure::from(error.to_string()))??
            .map(|set| (set.kind, set.code.to_string()))
            .ok_or_else(|| bad("not_found", "unknown table"))?;
        let declared = crate::runtime::decided_diagrams()
            .map_err(|error| Failure::from(error.to_string()))?
            .remove(&kind.0)
            .ok_or_else(|| bad("no_machine", "kind has no declared machine"))?;
        if !observed {
            return Ok(declared);
        }
        let edges = decided::blocking(service, move |store| {
            store.observed_edges(&kind.1, namespace.map(|namespace| decided::home(&namespace, store.home())).as_deref(), record.as_deref())
        })
        .await?;
        let mut diagram = String::from("stateDiagram-v2\n");
        for (from, to, count) in edges {
            diagram.push_str(&format!("  {from} --> {to}: {count}\n"));
        }
        Ok(diagram)
    }
    /// The incarnation of a subscription to a source whose own is `source`: `query`'s parameters
    /// named beside it.
    fn incarnation(&self, source: &str, query: &Query) -> Result<String, Failure> {
        let named = match self {
            Self::Query(source) => Some(source.query()?),
            _ => None,
        };
        let mut columns: Vec<&str> = query.columns.iter().map(|at| query.shape.name(usize::from(*at))).collect();
        columns.sort_unstable();
        let parameters = (self.name(), named, &query.namespace, query.filter_text(), query.sorted(), columns);
        // A read binding nothing names the parameters it named before bindings existed.
        let parameters =
            if query.bindings.is_empty() { serde_json::to_vec(&parameters) } else { serde_json::to_vec(&(parameters, &query.bindings)) }
                .map_err(|error| Failure::from(error.to_string()))?;
        let digest = Sha256::digest(parameters);
        Ok(format!("{source}~{}", hex::encode(&digest[..8])))
    }
    /// The table's rows now, computed or to be read in place, before the query is asked of any.
    async fn reading(&self, query: &Query) -> Result<Reading, Failure> {
        Ok(match self {
            Self::Resource { subject, .. } => {
                // The position before the rows: each port's read applies the log at least up to it,
                // and sees at least the changes it has counted outside the log.
                let (sequence, incarnation) = self.position().await?;
                let documents = self.documents(query, None).await?;
                Reading { rows: Rows::Documents(documents, *subject), sequence, incarnation }
            }
            Self::Decided { service, name, people, .. } => {
                let (service, name, people) = (Arc::clone(service), name.clone(), Arc::clone(people));
                let (stored, filter, limit) = (query.shape.plan.is_some(), query.filter.clone(), query.limit);
                // A cursor that is not this query's reads the first page, which the answer says.
                let (order, from) = (query.log_order(), query.log_place().ok().flatten());
                let read = decided::off_runtime(move || {
                    if stored {
                        let state = decided::State::now(&service, &people)?;
                        let sequence = state.positions().values().sum();
                        return Ok((Rows::Held(state), sequence));
                    }
                    if name == decided::UNREADABLE {
                        return decided::read_unreadable(&service).map(|(records, sequence)| (Rows::Unreadable(records), sequence));
                    }
                    // A kind's log, which only the store holds: it applies the filter and the limit.
                    let order = order.ok_or("a log is read from either end")?;
                    let read = service.with_reader(|store| store.log_read(&name, order, from.as_ref(), filter.as_ref(), limit));
                    let read = read.map_err(|error| error.to_string())?;
                    let sequence = read.positions.values().sum();
                    Ok((Rows::Logged(Box::new(read)), sequence))
                });
                let (rows, sequence) = read.await??;
                Reading { rows, sequence, incarnation: "durable".into() }
            }
            // Derived rows change only with the daemon, so one reading serves its life. A catalog
            // that reloads (verbs from `verbs/*.yaml`, #4198) needs wakes here.
            Self::Derived { derived, name, incarnation } => {
                let rows = Rows::Derived(Arc::clone(derived), derived.table(name).expect("opened table"));
                Reading { rows, sequence: 1, incarnation: incarnation.clone() }
            }
            Self::Memory { table, incarnation, .. } => {
                let table = Arc::clone(table);
                // A read of one subject no listing holds finds a retired one's row; a watch follows the listing.
                let address = (query.filter.as_ref().filter(|_| !query.watch))
                    .and_then(|filter| filter::equal_to(filter, &query.shape.fields, ADDRESS)?.parse::<Address>().ok());
                let read = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
                    let (mut rows, sequence) = table.rows()?;
                    if let Some(address) = address {
                        if !rows.iter().any(|row| row.get(ADDRESS).and_then(Value::as_str) == Some(address.as_str())) {
                            // An ended convoy's row has its record's address; asked by its role's, it answers to that.
                            rows.extend(table.subject(&address)?.map(|mut row| {
                                row.insert(ADDRESS.to_owned(), json!(address.as_str()));
                                row
                            }));
                        }
                    }
                    Ok::<_, String>((rows, sequence))
                }));
                let (rows, sequence) = read.await.map_err(|error| Failure::from(error.to_string()))?.map_err(Failure::from)?;
                Reading { rows: Rows::Computed(rows), sequence, incarnation: incarnation.clone() }
            }
            Self::Keyed { .. } => unreachable!("a keyed table is read by its indexes"),
            Self::Query(source) => {
                let (rows, sequence, incarnation) = source.rows().await?;
                Reading { rows: Rows::Computed(rows), sequence, incarnation }
            }
        })
    }
    /// A resource table's sequence and its source's incarnation.
    async fn position(&self) -> Result<(u64, String), Failure> {
        let Self::Resource { reads, kind, service, positions, run, .. } = self else { unreachable!("a resource table's position") };
        let codes = reads.codes(kind).ok_or_else(|| bad("unavailable", format!("{kind} is not served here")))?;
        let unlogged = reads.unlogged_changes(kind);
        let position = positions.read(service, kind, codes).await?;
        // A table with state in memory starts again with each daemon run; one read wholly
        // from the log resumes across them.
        let incarnation = match unlogged {
            Some(_) => format!("{run}~{}", position.resets),
            None => format!("durable~{}", position.resets),
        };
        Ok((position.sequence + unlogged.unwrap_or(0), incarnation))
    }
    /// A resource table's documents, one per name: every home's records this daemon holds, as the
    /// kind's own readers read them, of `names` alone where it is given them.
    async fn documents(&self, query: &Query, names: Option<Vec<String>>) -> Result<Vec<Value>, Failure> {
        let Self::Resource { reads, name, .. } = self else { unreachable!("a resource table's documents") };
        let declared = flotilla_store::declared_resource_kinds().into_iter().find(|entry| entry.paths.plural == *name);
        let queryable = declared.map_or(&[][..], |entry| entry.queryable_fields);
        let selected = match names {
            Some(names) => StoreQuery::names(names, true),
            // A summary's total counts the rows of the scope, which the filter narrows.
            None => {
                let filter = if query.summarised() { query.scope.as_ref() } else { query.filter.as_ref() };
                filter::pushdown(filter, &query.shape.fields, queryable).with_replicas()
            }
        };
        let namespace = reads.in_namespace(query.namespace.as_deref());
        let mut document = reads.query(&namespace, name, &selected).await.map_err(source_failure)?;
        one_per_name(&mut document);
        Ok(resource_documents(document)?)
    }
    /// Where a resource kind's changes are to be followed from; none for a table followed otherwise.
    async fn log_position(&self) -> Result<Option<LogPosition>, Failure> {
        let Self::Resource { reads, kind, .. } = self else { return Ok(None) };
        reads.log_position(kind).await.map(Some).map_err(source_failure)
    }
    /// What happened to a resource kind's records since `position`.
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, Failure> {
        let Self::Resource { reads, kind, .. } = self else { unreachable!("a resource table's changes") };
        reads.changed_since(kind, position).await.map_err(source_failure)
    }
    /// The store its rows are read from in place.
    fn service(&self) -> Option<Arc<flotilla_engine_store::stream::Service>> {
        match self {
            Self::Decided { service, .. } => Some(Arc::clone(service)),
            _ => None,
        }
    }
    /// The people its rows name.
    fn people(&self) -> Option<&Arc<People>> {
        match self {
            Self::Decided { people, .. } => Some(people),
            _ => None,
        }
    }
    fn subject(&self) -> Option<SubjectTable> {
        match self {
            Self::Resource { subject, .. } | Self::Decided { subject, .. } => *subject,
            _ => None,
        }
    }
    /// Wakes a watch of `query` at each change from now that may concern its rows.
    async fn wakes(&self, query: &Query) -> Result<BoxStream<'static, Result<(), String>>, Failure> {
        Ok(match self {
            Self::Resource { reads, kind, .. } => reads.ticks(kind).await.map_err(source_failure)?.map(Ok).boxed(),
            Self::Decided { service, .. } => {
                let (service, shape) = (Arc::clone(service), Arc::clone(&query.shape));
                if let Some(plan) = &shape.plan {
                    plan.followed().map_err(|error| bad("unsupported_watch", error))?;
                }
                let subscription = decided::off_runtime(move || decided::subscribe(&service, &shape)).await??;
                futures::stream::unfold(subscription, |mut subscription| async move {
                    subscription.woken().await;
                    subscription.take();
                    Some((Ok(()), subscription))
                })
                .boxed()
            }
            Self::Derived { .. } => futures::stream::pending().boxed(),
            Self::Memory { table, .. } => {
                let changes = futures::stream::unfold(table.changes(), |mut changes| async move {
                    changes.changed().await.ok().map(|()| (Ok(()), changes))
                });
                changes.boxed()
            }
            Self::Keyed { .. } => unreachable!("a keyed table's changes are its own"),
            Self::Query(source) => source.events(),
        })
    }
    /// The row messages of `query`. A `resume` with a position its logs reach back to gets what changed
    /// since, then `synced`. One without, naming the snapshot's incarnation and sequence, gets `synced`
    /// alone. Any other gets `resync` and a fresh snapshot.
    pub(crate) async fn messages(
        self,
        description: Description,
        mut query: Query,
        resume: Option<Resume>,
        carrier: Carrier,
    ) -> Result<BoxStream<'static, Result<Sent, Failure>>, Failure> {
        carrier.arrange(&mut query);
        if query.shape.is_log() {
            if query.offset != 0 || query.log_order().is_none() {
                return Err(bad(
                    "unsupported_log_paging",
                    "a log is read a page at a time by its cursor, in its own order or with `sort=-at` from its newest entry",
                ));
            }
            // Counting its rows, or a field's values, would read the whole of it for one page.
            query.count = None;
            query.distinct.clear();
        }
        if let Self::Keyed { table, incarnation, .. } = &self {
            let incarnation = self.incarnation(incarnation, &query)?;
            return keyed::messages(Arc::clone(table), description.schema, query, carrier, incarnation, resume).await;
        }
        let flow = live::start(self, description.schema, query, carrier, resume, Vec::new()).await?;
        Ok(flow.messages())
    }
}

/// The description of a set of one table this host serves from its memory.
fn one_table(set: TableSet) -> Description {
    let table = set.tables[0].clone();
    Description::of(&set, table)
}

/// Marks a decided, derived or query table's scalar columns sortable, and describes each column's
/// `where` operators.
fn mark_scalar_columns(table: &mut Table) {
    for column in table.key.iter_mut().chain(&mut table.columns) {
        let scalar = !matches!(column.ty, ColumnType::Blob | ColumnType::Cbor | ColumnType::Frozen);
        column.properties.insert("sortable".into(), json!(scalar));
    }
    filter::describe_operators(table);
}

fn source_failure(error: flotilla_resources::ResourceError) -> Failure {
    use flotilla_resources::ResourceError;
    match error {
        ResourceError::Invalid { .. } => bad("invalid_request", error),
        ResourceError::Unauthorized { .. } => bad("unauthorized", error),
        _ => Failure::from(error.to_string()),
    }
}
#[cfg(test)]
pub(crate) fn test_ordering() {
    assert_eq!(compare(&Value::Null, &json!("a")), Ordering::Less);
    assert_eq!(compare(&json!("\u{10000}"), &json!("\u{e000}")), Ordering::Greater);
}

/// Reads as the tests make them: messages as a client decodes them.
#[cfg(test)]
mod testing {
    use super::{row::Named, *};
    use flotilla_protocol::table::Message;

    pub(super) fn carrier() -> Carrier {
        Carrier { encoding: rigging_http_wire::Encoding::Json, id: None, lines: false }
    }

    pub(super) fn decoded(sent: BoxStream<'static, Result<Sent, Failure>>) -> BoxStream<'static, Message> {
        sent.map(|sent| serde_json::from_slice(&sent.expect("a message").bytes).expect("a table message")).boxed()
    }

    pub(super) async fn messages(source: &TableSource, params: &[(String, String)]) -> BoxStream<'static, Message> {
        let description = source.describe().await.unwrap_or_else(|failure| panic!("{failure}"));
        let query = Query::parse(params, &description.shape).unwrap_or_else(|failure| panic!("{failure}: {params:?}"));
        decoded(source.clone().messages(description, query, None, carrier()).await.unwrap_or_else(|failure| panic!("{failure}")))
    }

    /// The next message past `seen`. The store wakes a watch from a thread of its own, which virtual
    /// time does not wait for: a watch may first say, once or more, that it is still where it was.
    pub(super) async fn next_past(messages: &mut BoxStream<'static, Message>, seen: u64) -> Message {
        for _ in 0..10_000 {
            match messages.next().await.expect("the watch continues") {
                Message::Progress { sequence, .. } if sequence <= seen => std::thread::sleep(Duration::from_millis(1)),
                message => return message,
            }
        }
        panic!("nothing past {seen}");
    }

    /// The first answer's messages, through `synced`, and its position.
    pub(super) async fn synced(messages: &mut BoxStream<'static, Message>) -> (Vec<Message>, u64) {
        let mut answer = Vec::new();
        loop {
            let message = messages.next().await.expect("the first answer");
            answer.push(message.clone());
            if let Message::Synced { sequence, .. } = message {
                return (answer, sequence);
            }
        }
    }

    pub(super) fn named<'a>(query: &'a Query, row: &'a Row) -> Named<'a> {
        Named { row, shape: &query.shape }
    }
}

#[cfg(test)]
mod properties {
    use super::{
        read::{Found, Opening, Said},
        testing::{carrier, named},
        *,
    };
    use flotilla_protocol::table::Message;
    #[test]
    fn timestamp_keysets_compare_instants_across_precision_and_offsets() {
        let shape = Shape::of(descriptor("projects", None), None);
        for descending in [false, true] {
            let field = if descending { "-metadata.deletionTimestamp" } else { "metadata.deletionTimestamp" };
            let query = Query::parse(&[("sort".into(), field.into())], &shape).unwrap();
            let row = |at: Value| Row::from([("metadata.name".into(), json!("a")), ("metadata.deletionTimestamp".into(), at)]);
            let values = |at: Value| query.values(&named(&query, &row(at))).unwrap();
            let whole = values(json!("2026-10-20T00:00:05Z"));
            let fraction = values(json!("2026-10-20T00:00:05.123Z"));
            let equivalent = values(json!("2026-10-20T01:00:05.000+01:00"));
            let null = values(Value::Null);
            let before = if descending { Ordering::Greater } else { Ordering::Less };
            assert_eq!(query.compare(&whole, &fraction), before);
            assert_eq!(query.compare(&whole, &equivalent), Ordering::Equal);
            assert_eq!(query.compare(&null, &whole), before);
            let cursor = query.cursor(&named(&query, &row(json!("2026-10-20T00:00:05Z")))).unwrap();
            let continued = Query::parse(&[("sort".into(), field.into()), ("cursor".into(), cursor)], &shape).unwrap();
            let boundary = continued.after().unwrap().unwrap();
            assert_eq!(continued.compare(&fraction, &boundary), before.reverse());
        }
    }

    // Backend failures are server errors, and malformed snapshots are refused rather
    // than panicking in either snapshot or live-stream decoding (review findings 2–3).
    #[test]
    fn source_failures_and_malformed_documents_are_errors() {
        assert_eq!(source_failure(flotilla_resources::ResourceError::other("disk unavailable")).code, "table_source");
        assert_eq!(source_failure(flotilla_resources::ResourceError::invalid("unsupported predicate")).code, "invalid_request");
        for document in [json!({}), json!({"items":null}), json!({"items":[{}]}), json!({"items":[{"metadata":{"name":3}}]})] {
            assert!(resource_documents(document).is_err());
        }
    }

    // ADR 0067 keysets use every sort value and the primary key, independent of
    // projection. Generate ties, nulls, both directions, and all cursor boundaries.
    #[hegel::test]
    fn portable_cursor_roundtrips_total_sort_position(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let descending = tc.draw(gs::booleans());
        let index = tc.draw(gs::integers::<usize>().min_value(0).max_value(11));
        let phase = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
        let params = vec![("sort".into(), format!("{}status.phase", if descending { "-" } else { "" })), ("columns".into(), "spec".into())];
        let query = Query::parse(&params, &Shape::of(descriptor("projects", None), None)).unwrap_or_else(|_| panic!("valid query"));
        let row = Row::from([
            (KEY.into(), json!(format!("row-{index}"))),
            (
                "status.phase".into(),
                match phase {
                    0 => Value::Null,
                    1 => json!("a"),
                    2 => json!("\u{10000}"),
                    _ => json!("\u{e000}"),
                },
            ),
        ]);
        let cursor = query.cursor(&named(&query, &row)).unwrap();
        let mut resumed = query.clone();
        resumed.cursor = Some(cursor);
        let values = resumed.after().unwrap().unwrap();
        assert_eq!(query.compare(&values, &query.values(&named(&query, &row)).unwrap()), Ordering::Equal);
        let served: Value = serde_json::from_slice(&carrier().row(&query, &named(&query, &row)).unwrap()).unwrap();
        assert!(served.get(KEY).is_some(), "the key is served whatever is projected");
        let mut other = descriptor("projects", None);
        other.name = "other-table".into();
        resumed.shape = Shape::of(other, None);
        assert!(resumed.after().is_err());
    }

    #[test]
    fn numbers_compare_exactly_at_integer_float_boundaries() {
        assert_eq!(compare(&json!(u64::MAX), &json!(1.8446744073709552e19)), Ordering::Less);
        assert_eq!(compare(&json!(i64::MAX), &json!(9.223372036854776e18)), Ordering::Less);
        assert_eq!(compare(&json!(-0.0), &json!(0)), Ordering::Equal);
        assert_eq!(compare(&json!(-0.0), &json!(0.0)), Ordering::Equal);
    }

    fn numeric_value(tc: &hegel::TestCase) -> Value {
        use hegel::generators as gs;
        match tc.draw(gs::integers::<u8>().min_value(0).max_value(5)) {
            0 => Value::Null,
            1 => json!(tc.draw(gs::integers::<i64>())),
            2 => json!(tc.draw(gs::integers::<u64>().min_value(i64::MAX as u64))),
            3 => json!(tc.draw(gs::integers::<i16>()) as f64 / 4.0),
            4 => json!(tc.draw(gs::floats::<f64>().allow_nan(false).allow_infinity(false))),
            _ => json!(tc.draw(gs::integers::<i64>().min_value(-(1 << 53)).max_value(1 << 53)) as f64),
        }
    }

    #[hegel::test]
    fn numeric_sort_orders_rows_and_cursors_page_every_row_once(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let mut table = descriptor("projects", None);
        let column = table.columns.iter_mut().find(|column| column.name == "status.phase").expect("phase column");
        column.ty = ColumnType::Number;
        column.nullable = true;
        let descending = tc.draw(gs::booleans());
        let limit = tc.draw(gs::integers::<usize>().min_value(1).max_value(5));
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(20));
        let rows: Vec<Row> =
            (0..count).map(|i| Row::from([(KEY.into(), json!(format!("r{i:02}"))), ("status.phase".into(), numeric_value(&tc))])).collect();
        let sort = format!("{}status.phase", if descending { "-" } else { "" });
        let mut query = Query::parse(&[("sort".into(), sort)], &Shape::of(table, None)).unwrap_or_else(|_| panic!("valid query"));
        query.limit = limit;

        let mut sorted = rows.clone();
        let values = |row: &Row| query.values(&named(&query, row)).unwrap();
        sorted.sort_by(|a, b| query.compare(&values(a), &values(b)));
        let oracle = |row: &Row| {
            let n = row["status.phase"].as_f64().unwrap_or(f64::NEG_INFINITY);
            if descending {
                -n
            } else {
                n
            }
        };
        for pair in sorted.windows(2) {
            assert!(oracle(&pair[0]) <= oracle(&pair[1]), "{:?} before {:?}", pair[0], pair[1]);
        }

        let mut seen = Vec::new();
        let mut page_query = query.clone();
        loop {
            let reading = Reading { rows: Rows::Computed(rows.clone()), sequence: 1, incarnation: "same".into() };
            let found = Found::of(&reading, &page_query, page_query.after().unwrap(), None).unwrap();
            let said = Said { incarnation: "same", schema: json!({"fields": []}), summary: None, before: Vec::new(), position: None };
            let mut opening = Opening::new(page_query.clone(), carrier(), reading, found, said).unwrap();
            let messages = std::iter::from_fn(|| opening.next().unwrap()).map(|sent| serde_json::from_slice(&sent.bytes).unwrap());
            let mut cursor = None;
            for message in messages {
                if let Message::Rows { rows, cursor: next, .. } = message {
                    seen.extend(rows.iter().map(|row| row[KEY].clone()));
                    cursor = next;
                }
            }
            match cursor {
                Some(cursor) => page_query.cursor = Some(cursor),
                None => break,
            }
        }
        let expected: Vec<_> = sorted.iter().map(|row| row[KEY].clone()).collect();
        assert_eq!(seen, expected);
    }
}
/// One item per name, the key of a resource table: this home's where it holds one, else the
/// copy of the least origin, as the kind's typed list chooses between homes.
fn one_per_name(document: &mut Value) {
    let Some(items) = document["items"].as_array_mut() else { return };
    let origin =
        |item: &Value| item.pointer("/metadata/annotations").and_then(|annotations| annotations.get(ORIGIN_ROOT_ANNOTATION)).cloned();
    let (mut chosen, mut unnamed) = (BTreeMap::<String, Value>::new(), Vec::new());
    for item in items.drain(..) {
        let Some(name) = item.pointer("/metadata/name").and_then(Value::as_str).map(str::to_owned) else {
            unnamed.push(item);
            continue;
        };
        let keep = chosen.get(&name).is_some_and(|held| match (origin(held), origin(&item)) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(held), Some(other)) => held.as_str() <= other.as_str(),
        });
        if !keep {
            chosen.insert(name, item);
        }
    }
    items.extend(chosen.into_values().chain(unnamed));
}

/// The items of a list document, each named.
fn resource_documents(mut document: Value) -> Result<Vec<Value>, String> {
    let Some(Value::Array(items)) = document.get_mut("items").map(Value::take) else { return Err("missing resource items".into()) };
    match items.iter().all(|item| item.pointer("/metadata/name").is_some_and(Value::is_string)) {
        true => Ok(items),
        false => Err("missing resource name".into()),
    }
}

#[cfg(test)]
mod source_contract_tests {
    use super::*;
    #[derive(flotilla_schema::Stored)]
    #[store(kind = "FeedSample", code = "fs")]
    struct FeedSample {
        value: i64,
    }
    #[tokio::test(start_paused = true)]
    async fn every_source_emits_resync_and_a_new_snapshot_on_feed_failure() {
        let directory = tempfile::tempdir().unwrap();
        let mut kinds = flotilla_schema::KindRegistry::new();
        kinds.register::<FeedSample>().unwrap();
        let service = Arc::new(flotilla_engine_store::stream::Service::open(&directory.path().join("feed.db"), "home", kinds).unwrap());
        let home = flotilla_engine_convoys_testkit::EngineHome::open_in("home", "default");
        let decided = Arc::clone(home.service());
        for source in [
            TableSource::Resource {
                reads: home.reads().clone(),
                kind: "Project",
                name: "projects".into(),
                service: decided.clone(),
                positions: Arc::default(),
                run: "run".into(),
                subject: None,
            },
            TableSource::Decided {
                service: service.clone(),
                people: Arc::new(People::in_memory()),
                name: "feed_sample".into(),
                subject: None,
            },
        ] {
            let description = source.describe().await.unwrap();
            let query = Query::parse(&[("watch".into(), "true".into())], &description.shape).unwrap();
            let lost = futures::stream::once(async { Err("lost change feed".into()) }).boxed();
            let flow = live::woken_by(Some(lost), source, description.schema, query, testing::carrier(), None, Vec::new()).await.unwrap();
            let mut messages = testing::decoded(flow.messages());
            while !matches!(messages.next().await, Some(Message::Synced { .. })) {}
            assert!(matches!(messages.next().await, Some(Message::Resync { .. })));
            assert!(matches!(messages.next().await, Some(Message::Table { .. })));
            assert!(matches!(messages.next().await, Some(Message::Rows { .. })));
            assert!(matches!(messages.next().await, Some(Message::Synced { .. })));
        }
    }
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Admission {
        workflow: String,
        opaque: flotilla_cbor::Bytes,
    }
    #[derive(flotilla_schema::Stored)]
    #[store(kind = "FrozenSample", code = "fz")]
    struct FrozenSample {
        #[store(frozen)]
        admission: flotilla_schema::Frozen<Admission>,
    }
    // A frozen document holding a byte string, as a convoy's admission document does, reads
    // with the bytes as base64.
    #[tokio::test]
    async fn a_frozen_document_with_a_byte_string_reads_as_json() {
        let directory = tempfile::tempdir().unwrap();
        let mut kinds = flotilla_schema::KindRegistry::new();
        kinds.register::<FrozenSample>().unwrap();
        let service = Arc::new(flotilla_engine_store::stream::Service::open(&directory.path().join("feed.db"), "home", kinds).unwrap());
        let admission =
            flotilla_schema::Frozen::new(Admission { workflow: "implement".into(), opaque: flotilla_cbor::Bytes(vec![0xa1, 0]) }).unwrap();
        service
            .with_store(|store| {
                let mut write = store.write()?;
                write.insert(
                    "one",
                    &FrozenSample { admission },
                    &flotilla_schema::NewChange::new("test", flotilla_schema::Timestamp(1)),
                )?;
                write.commit()
            })
            .unwrap();
        let source = TableSource::Decided { service, people: Arc::new(People::in_memory()), name: "frozen_sample".into(), subject: None };
        let messages: Vec<Message> = testing::messages(&source, &[]).await.collect().await;
        let rows = messages.iter().find_map(|message| match message {
            Message::Rows { rows, .. } => Some(rows.as_slice()),
            _ => None,
        });
        let Some([row]) = rows else { panic!("one row: {messages:?}") };
        assert_eq!(row["admission"], json!({"workflow": "implement", "opaque": "oQA="}));
    }
    // A watch is told of the columns it asked for: a write to another moves its position alone.
    #[tokio::test(start_paused = true)]
    async fn a_write_to_a_column_not_served_is_progress() {
        #[derive(flotilla_schema::Stored, Clone)]
        #[store(kind = "ProjectedSample", code = "pj")]
        struct ProjectedSample {
            served: i64,
            other: i64,
        }
        let directory = tempfile::tempdir().unwrap();
        let mut kinds = flotilla_schema::KindRegistry::new();
        kinds.register::<ProjectedSample>().unwrap();
        let service = Arc::new(flotilla_engine_store::stream::Service::open(&directory.path().join("feed.db"), "home", kinds).unwrap());
        let change = flotilla_schema::NewChange::new("test", flotilla_schema::Timestamp(1));
        let id = service
            .with_store(|store| {
                let mut write = store.write()?;
                let id = write.insert("one", &ProjectedSample { served: 1, other: 1 }, &change)?.id;
                write.commit()?;
                Ok(id)
            })
            .unwrap();
        let write = |sample: ProjectedSample| {
            service
                .with_store(|store| {
                    let mut write = store.write()?;
                    let current = write.load::<ProjectedSample>(id)?.unwrap();
                    write.update(&current, &sample, &change)?;
                    write.commit()
                })
                .unwrap();
        };
        let source = TableSource::Decided {
            service: service.clone(),
            people: Arc::new(People::in_memory()),
            name: "projected_sample".into(),
            subject: None,
        };
        let params = [("watch".to_owned(), "true".to_owned()), ("columns".to_owned(), "served".to_owned())];
        let mut messages = testing::messages(&source, &params).await;
        let (_, read) = testing::synced(&mut messages).await;
        write(ProjectedSample { served: 1, other: 2 });
        let told = testing::next_past(&mut messages, read).await;
        let Message::Progress { sequence: moved, .. } = told else { panic!("not progress: {told:?}") };
        write(ProjectedSample { served: 2, other: 2 });
        let told = testing::next_past(&mut messages, moved).await;
        assert!(
            matches!(&told, Message::Upsert { sequence, row, .. } if *sequence > moved && row["served"] == 2 && !row.contains_key("other")),
            "{told:?}"
        );
    }
}
