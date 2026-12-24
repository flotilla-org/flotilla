//! Carrier-neutral table reads. Sources lower conditions; paging and live reconciliation
//! have one implementation shared by every carrier and both storage adapters.
mod decided;
pub(crate) mod filter;
mod keyed;
mod position;
mod query;
#[cfg(test)]
pub(crate) mod summary_tests;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use flotilla_address::Address;
use flotilla_core::in_process::memory_tables::MemoryTable;
use flotilla_protocol::table::{Message, Row, ValueCount};
use flotilla_read_surface::{DynamicWatchRequest, ResourceReads};
use flotilla_resources::ResourceProvenance;
use flotilla_resources::{ResourceError, WatchStart};
use flotilla_schema::{ColumnType, Described, Filterable, Layout, Table, TableSet};
use flotilla_store::{keyed_table::KeyedTable, replica::ORIGIN_ROOT_ANNOTATION, ConvoyName, StoreQuery, REGISTERED_RESOURCE_KINDS};
use flotilla_verbs::SubjectTable;
use futures::{stream::BoxStream, StreamExt};
pub(crate) use position::Positions;
pub(crate) use query::QueryFeed;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, VecDeque},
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

/// `row` with its subject's address in the derived field, and its parent's in the subject's
/// parent column, from what the row is read from.
fn addressed(mut row: Row, subject: Option<&SubjectTable>, source: &Value) -> Row {
    if let Some(subject) = subject {
        let address = (subject.address)(source);
        let text = |address: Option<Address>| address.map_or(Value::Null, |address| Value::String(address.as_str().to_owned()));
        if let Some(parent) = subject.parent {
            row.insert(parent.into(), text(address.as_ref().and_then(Address::parent)));
        }
        row.insert(ADDRESS.into(), text(address));
    }
    row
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
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
fn bad(code: &str, message: impl ToString) -> Failure {
    Failure::new(code, message)
}
/// Bound batches by approximate JSON size; a single large resource stays one message.
pub(crate) fn batches(rows: Vec<Row>, sequence: u64, partial: bool, cursor: Option<String>) -> Result<Vec<Message>, String> {
    let mut messages = vec![];
    let mut batch = vec![];
    let mut size = 0;
    for row in rows {
        let bytes = serde_json::to_vec(&row).map_err(|error| error.to_string())?.len();
        if size + bytes > 512 * 1024 && !batch.is_empty() {
            messages.push(Message::Rows { rows: std::mem::take(&mut batch), sequence, partial, cursor: None });
            size = 0;
        }
        batch.push(row);
        size += bytes;
    }
    messages.push(Message::Rows { rows: batch, sequence, partial, cursor });
    Ok(messages)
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
    pub(crate) filter: Option<rigging_condition::Checked<rigging_condition::Condition>>,
    /// Every `scope`, conjoined: the rows a count's `total` counts.
    scope: Option<rigging_condition::Checked<rigging_condition::Condition>>,
    /// Each `where` apart, for the distinct values of the fields they mention.
    clauses: Vec<filter::Clause>,
    /// Each `bind.<variable>`'s value, by variable.
    bindings: BTreeMap<String, String>,
    /// The fields whose distinct values the read sends.
    distinct: Vec<String>,
    /// The fields the filter reads, for sources that evaluate it over their rows.
    fields: Filterable,
    pub(crate) sort: Vec<(String, bool)>,
    pub(crate) columns: Vec<String>,
    pub(crate) limit: usize,
    pub(crate) offset: usize,
    pub(crate) cursor: Option<String>,
    pub(crate) count: Option<String>,
    pub(crate) watch: bool,
    pub(crate) keys: Vec<String>,
    sort_types: Vec<(ColumnType, bool)>,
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
}
const CURSOR_VERSION: u8 = 2;
impl Query {
    pub(crate) fn parse(params: &[(String, String)], table: &Table) -> Result<Self, Failure> {
        let get = |name: &str| params.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());
        let fields: BTreeSet<_> = table.key.iter().chain(&table.columns).map(|column| column.name.as_str()).collect();
        let filterable = filter::fields(table);
        let filter::Conditions { filter, scope, clauses, bindings } = filter::parse(params, table, &filterable)?;
        let mut distinct = Vec::new();
        for name in params.iter().filter(|(key, _)| key == "values").flat_map(|(_, value)| value.split(',')) {
            let name = filter::distinct_field(name, table, &filterable)?;
            if !distinct.contains(&name) {
                distinct.push(name);
            }
        }

        let mut sort = Vec::new();
        let default_sort = table.key.iter().map(|column| column.name.as_str()).collect::<Vec<_>>().join(",");
        for field in get("sort").unwrap_or(&default_sort).split(',') {
            let (descending, field) = field.strip_prefix('-').map_or((false, field), |field| (true, field));
            if !fields.contains(field) {
                return Err(bad("unknown_column", field));
            }
            if !table
                .key
                .iter()
                .chain(&table.columns)
                .find(|column| column.name == field)
                .and_then(|column| column.properties.get("sortable"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Err(bad("unsupported_sort", field));
            }
            if sort.iter().any(|(name, _)| name == field) {
                return Err(bad("invalid_sort", "duplicate sort field"));
            }
            sort.push((field.into(), descending));
        }
        for key in &table.key {
            if !sort.iter().any(|(name, _)| name == &key.name) {
                sort.push((key.name.clone(), false));
            }
        }
        let mut columns: Vec<String> = get("columns")
            .map(|columns| columns.split(',').map(str::to_owned).collect())
            .unwrap_or_else(|| table.key.iter().chain(&table.columns).map(|column| column.name.clone()).collect());
        if columns.iter().any(|name| !fields.contains(name.as_str())) {
            return Err(bad("unknown_column", "unknown projected column"));
        }
        for key in table.key.iter().map(|key| &key.name).chain(table.subject.as_ref().map(|subject| &subject.field)) {
            if !columns.contains(key) {
                columns.push(key.clone());
            }
        }
        for column in table.key.iter().chain(&table.columns).filter(|column| column.reference.is_some()) {
            if columns.contains(&column.name) {
                for suffix in ["kind", "home"] {
                    let component = format!("{}.{}", column.name, suffix);
                    if fields.contains(component.as_str()) && !columns.contains(&component) {
                        columns.push(component);
                    }
                }
            }
        }
        columns.sort();
        columns.dedup();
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
        let sort_types = sort
            .iter()
            .map(|(name, _)| {
                let column = table.key.iter().chain(&table.columns).find(|column| &column.name == name).expect("validated sort field");
                (column.ty.clone(), column.nullable)
            })
            .collect();
        Ok(Self {
            sort_types,
            retired: Retired::Skip,
            keys: table.key.iter().map(|column| column.name.clone()).collect(),
            namespace: get("namespace").map(Into::into),
            filter,
            scope,
            clauses,
            bindings,
            distinct,
            fields: filterable,
            sort,
            columns,
            limit,
            offset: number("offset", 0)?,
            cursor: get("cursor").map(str::to_owned),
            count,
            watch: get("watch").is_some_and(|value| value.is_empty() || value == "true"),
        })
    }
    fn filter_text(&self) -> Option<String> {
        self.filter.as_ref().map(ToString::to_string)
    }
    /// Whether the filter keeps `row`, for sources that evaluate it in memory.
    fn keeps(&self, row: &Row) -> bool {
        self.filter.as_ref().is_none_or(|filter| filter::keeps(filter, &self.fields, row))
    }
    /// Whether `row` is in the read's scope.
    fn scopes(&self, row: &Row) -> bool {
        self.scope.as_ref().is_none_or(|scope| filter::keeps(scope, &self.fields, row))
    }
    /// Which `where`s keep `row`.
    fn kept(&self, row: &Row) -> Vec<bool> {
        self.clauses.iter().map(|clause| filter::keeps(&clause.condition, &self.fields, row)).collect()
    }
    /// Whether the read sends a summary of its scope: a count with its total, or distinct values.
    fn summarised(&self) -> bool {
        self.count.is_some() || !self.distinct.is_empty()
    }
    /// This query reading the rows of its scope alone.
    fn scoped(&self) -> Self {
        Self { filter: self.scope.clone(), ..self.clone() }
    }
    /// `scoped`, the rows matching the scope, narrowed by every `where`, with the summary of the
    /// scope: its total, and each requested field's distinct values over the rows matching every
    /// `where` but those mentioning only that field.
    fn summarise(&self, mut scoped: Snapshot) -> Snapshot {
        let mut tally = Tally::new(self);
        scoped.rows.retain(|row| tally.weigh(self, row, Weigh::In));
        scoped.summary = Some(tally.summary());
        scoped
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
                messages.push(Message::Values { field: field.clone(), values, more: after.more, sequence });
            }
        }
        messages
    }
    pub(crate) fn values(&self, row: &Row) -> Vec<Value> {
        self.sort.iter().map(|(name, _)| row.get(name).cloned().unwrap_or(Value::Null)).collect()
    }
    pub(crate) fn compare(&self, a: &[Value], b: &[Value]) -> Ordering {
        for (((a, b), (_, descending)), (ty, _)) in a.iter().zip(b).zip(&self.sort).zip(&self.sort_types) {
            let order = if *ty == ColumnType::Timestamp {
                match (
                    a.as_str().and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok()),
                    b.as_str().and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok()),
                ) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    _ => compare(a, b),
                }
            } else {
                compare(a, b)
            };
            let order = if *descending { order.reverse() } else { order };
            if order != Ordering::Equal {
                return order;
            }
        }
        Ordering::Equal
    }
    pub(crate) fn project(&self, row: &Row) -> Row {
        self.columns.iter().map(|name| (name.clone(), row.get(name).cloned().unwrap_or(Value::Null))).collect()
    }
    pub(crate) fn cursor(&self, table: &str, row: &Row) -> Result<String, String> {
        let cursor = Cursor {
            version: CURSOR_VERSION,
            table: table.into(),
            namespace: self.namespace.clone(),
            sort: self.sort.clone(),
            filter: self.filter_text(),
            values: self.values(row),
            bindings: self.bindings.clone(),
        };
        flotilla_cbor::to_vec(&cursor, &Default::default()).map(|bytes| URL_SAFE_NO_PAD.encode(bytes)).map_err(|error| error.to_string())
    }
    pub(crate) fn after(&self, table: &str) -> Result<Option<Vec<Value>>, String> {
        let Some(cursor) = &self.cursor else { return Ok(None) };
        let bytes = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| "invalid cursor")?;
        let cursor: Cursor = flotilla_cbor::from_slice(&bytes, &Default::default()).map_err(|_| "invalid cursor")?;
        if cursor.version != CURSOR_VERSION
            || cursor.table != table
            || cursor.namespace != self.namespace
            || cursor.sort != self.sort
            || cursor.filter != self.filter_text()
            || cursor.bindings != self.bindings
            || cursor.values.len() != self.sort.len()
        {
            return Err("cursor does not describe this query".into());
        }
        for (value, (ty, nullable)) in cursor.values.iter().zip(&self.sort_types) {
            let valid = match (value, ty) {
                (Value::Null, _) => *nullable,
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
fn row(value: &Value, table: &Table, subject: Option<&SubjectTable>) -> Row {
    let row: Row = table
        .key
        .iter()
        .chain(&table.columns)
        .map(|column| {
            let pointer = format!("/{}", column.name.replace('.', "/"));
            (column.name.clone(), value.pointer(&pointer).cloned().unwrap_or(Value::Null))
        })
        .collect();
    addressed(row, subject, value)
}
/// A complete source snapshot. The carrier never sees backend ids or watch tokens.
#[derive(Clone)]
pub(crate) struct Snapshot {
    pub rows: Vec<Row>,
    pub sequence: u64,
    pub incarnation: String,
    /// The scope's total and distinct values, when the query asks for them.
    summary: Option<Summary>,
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

/// A field's distinct values by their text, each with how many rows hold it.
type Weighed = BTreeMap<String, (Value, u64)>;

/// A [`Summary`] as its rows are counted, one at a time.
#[derive(Clone)]
struct Tally {
    count: u64,
    total: u64,
    /// Every distinct value of each requested field, by its text.
    values: Vec<(String, Weighed)>,
}

impl Tally {
    fn new(query: &Query) -> Self {
        Self { count: 0, total: 0, values: query.distinct.iter().map(|field| (field.clone(), BTreeMap::new())).collect() }
    }

    /// Counts `row`, which matches the scope, in or out. Whether it matches every `where`.
    fn weigh(&mut self, query: &Query, row: &Row, way: Weigh) -> bool {
        let kept = query.kept(row);
        let all = kept.iter().all(|kept| *kept);
        way.step(&mut self.total);
        if all {
            way.step(&mut self.count);
        }
        for field in 0..self.values.len() {
            self.weigh_value_kept(query, field, row, &kept, way);
        }
        all
    }

    /// Counts the value of requested field `field` alone, as [`Self::weigh`] does.
    fn weigh_value(&mut self, query: &Query, field: usize, row: &Row, way: Weigh) {
        let kept = query.kept(row);
        self.weigh_value_kept(query, field, row, &kept, way);
    }

    fn weigh_value_kept(&mut self, query: &Query, field: usize, row: &Row, kept: &[bool], way: Weigh) {
        let (field, counts) = &mut self.values[field];
        if !query.clauses.iter().zip(kept).all(|(clause, kept)| *kept || clause.only.as_ref() == Some(field)) {
            return;
        }
        let value = row.get(field).cloned().unwrap_or(Value::Null);
        let text = value.to_string();
        let held = counts.entry(text.clone()).or_insert((value, 0));
        way.step(&mut held.1);
        if held.1 == 0 {
            counts.remove(&text);
        }
    }

    fn summary(&self) -> Summary {
        let ranked = |counts: &BTreeMap<String, (Value, u64)>| {
            let mut ranked: Vec<(Value, u64)> = counts.values().cloned().collect();
            ranked.sort_by(|(a, a_count), (b, b_count)| b_count.cmp(a_count).then_with(|| compare(a, b)));
            let more = ranked.len() > DISTINCT;
            ranked.truncate(DISTINCT);
            Distinct { ranked, more }
        };
        let values = self.values.iter().map(|(field, counts)| (field.clone(), ranked(counts))).collect();
        Summary { count: self.count, total: self.total, values }
    }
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
    pub service: Option<Arc<flotilla_schema_sqlite::stream::Service>>,
    pub subjects: SubjectTables,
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
        service: Option<Arc<flotilla_schema_sqlite::stream::Service>>,
        memory: Vec<Arc<dyn MemoryTable>>,
        subjects: SubjectTables,
        incarnation: String,
    ) -> Self {
        Self {
            reads,
            service,
            subjects,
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
    /// record it is. An engine kind's record is found by its record name
    /// (`flotilla_address::record_name`) among every home's, and is the subject's only when the
    /// address it carries is `address`; a kind not yet moved is read from the resource store in
    /// `namespace` (`flotilla_store::subject_record_name`, whose lookup decides which addresses
    /// name a record), its replicas carrying their home.
    pub(crate) async fn subject_held(&self, table: &Table, namespace: &str, address: &Address) -> Result<Held, String> {
        let Some(subject) = self.subjects.iter().find(|subject| subject.kind == address.kind()) else {
            return Err(format!("no table serves `{}` subjects", address.kind()));
        };
        match TableSource::open(subject.table.to_owned(), self).map_err(|failure| failure.to_string())? {
            TableSource::Resource { reads, name, subject, .. } => {
                let record = match subject_record(&reads, namespace, address).await? {
                    Subject::Nowhere => return Ok(Held::Nowhere),
                    // The copy a convoy address chose is another home's: the subject is held there,
                    // whatever copy of the same name this home holds.
                    Subject::Copy(copy) => match copy.provenance {
                        ResourceProvenance::Replica { origin_root, .. } => return Ok(Held::At(origin_root.as_str().to_owned())),
                        ResourceProvenance::Local => copy.object.metadata.name,
                    },
                    Subject::Named(record) => record,
                };
                let query = StoreQuery::names([record.clone()], true);
                let mut document = reads.query(namespace, &name, &query).await.map_err(|error| error.to_string())?;
                one_per_name(&mut document);
                let copy = match document["items"].as_array().and_then(|items| items.first()) {
                    Some(copy) => copy.clone(),
                    // A record its listing leaves out, such as a retired convoy, still reads by name.
                    None => match reads.get_including_replicas(namespace, &name, &record).await {
                        Ok(read) => read.value,
                        Err(ResourceError::NotFound { .. }) => return Ok(Held::Nowhere),
                        Err(error) => return Err(error.to_string()),
                    },
                };
                let origin = copy.pointer("/metadata/annotations").and_then(|annotations| annotations.get(ORIGIN_ROOT_ANNOTATION));
                if let Some(home) = origin.and_then(Value::as_str) {
                    return Ok(Held::At(home.to_owned()));
                }
                let row = resource_rows(&json!({ "items": [copy] }), table, subject.as_ref())?.into_iter().next();
                Ok(row.map_or(Held::Nowhere, Held::Here))
            }
            TableSource::Decided { service, name, subject } => {
                let Some(record) = flotilla_address::record_name(address) else { return Ok(Held::Nowhere) };
                let here = service.home().to_owned();
                let source = TableSource::Decided { service, name, subject };
                let params = [("where".into(), format!("resource.name == {}", json!(record)))];
                let mut query = Query::parse(&params, table).map_err(|failure| failure.to_string())?;
                query.retired = Retired::Read;
                let rows = source.read(table, &query).await.map_err(|failure| failure.to_string())?.rows;
                let mut homes = Vec::new();
                for row in rows.into_iter().filter(|row| row.get(ADDRESS).and_then(Value::as_str) == Some(address.as_str())) {
                    match row.get("resource.home").and_then(Value::as_str) {
                        Some(home) if home == here => return Ok(Held::Here(row)),
                        Some(home) => homes.push(home.to_owned()),
                        None => {}
                    }
                }
                Ok(homes.into_iter().next().map_or(Held::Nowhere, Held::At))
            }
            source @ TableSource::Memory { .. } => {
                let query = Query::parse(&[], table).map_err(|failure| failure.to_string())?;
                let rows = source.read(table, &query).await.map_err(|failure| failure.to_string())?.rows;
                let Some(row) = rows.into_iter().find(|row| row.get(ADDRESS).and_then(Value::as_str) == Some(address.as_str())) else {
                    return Ok(Held::Nowhere);
                };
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

/// A watch of every home's copies from now, with no members listed first.
fn now_including_replicas() -> DynamicWatchRequest {
    DynamicWatchRequest { start: Some(WatchStart::Now), include_replicas: true, bookmarks: false }
}

/// What a subject address names.
enum Subject {
    /// The copy of the convoy a convoy address answers with, at its home or a replica of it.
    Copy(Box<flotilla_resources::ReadResourceObject<flotilla_resources::Convoy>>),
    /// The record any other address names by its record name.
    Named(String),
    Nowhere,
}

/// What a subject address names: a convoy address the copy of the convoy it answers with, as the
/// command route resolves it (the live holder of its role first, then the ended ones, then a
/// launch of its name, the newest launch when all have retired); any other address its record
/// name.
async fn subject_record(reads: &ResourceReads, namespace: &str, address: &Address) -> Result<Subject, String> {
    if address.kind() == flotilla_address::Kind::Fleet {
        return Ok(flotilla_store::fleet_subject_record(namespace, address).map_or(Subject::Nowhere, Subject::Named));
    }
    if address.kind() != flotilla_address::Kind::Convoy {
        return Ok(flotilla_address::record_name(address).map_or(Subject::Nowhere, Subject::Named));
    }
    let convoys = reads.of::<flotilla_resources::Convoy>().map_err(|error| error.to_string())?;
    let name = ConvoyName::of(address);
    Ok(name.lookup(&convoys, namespace).await?.map_or(Subject::Nowhere, |found| Subject::Copy(Box::new(found))))
}

/// A watch's resume point: the `incarnation` and `sequence` of the last message a client applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resume {
    pub incarnation: String,
    pub sequence: u64,
}

#[derive(Clone)]
pub(crate) enum TableSource {
    /// A resource kind's table, positioned in the decided store's log (`service`), plus the
    /// changes its port counts outside the log; those last only this daemon run (`run`).
    Resource {
        reads: ResourceReads,
        kind: &'static str,
        name: String,
        service: Arc<flotilla_schema_sqlite::stream::Service>,
        positions: Arc<Positions>,
        run: String,
        subject: Option<SubjectTable>,
    },
    Decided {
        service: Arc<flotilla_schema_sqlite::stream::Service>,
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
pub(crate) struct Description {
    pub table: Table,
    pub schema: Value,
    pub markdown: String,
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
    pub(crate) async fn list(catalog: &Catalog) -> Result<Value, Failure> {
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
            kinds.extend(decided::list(service).await?);
        }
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
        Ok(json!({"kinds":kinds}))
    }
    pub(crate) fn open(name: String, catalog: &Catalog) -> Result<Self, Failure> {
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
        catalog.service.clone().map(|service| Self::Decided { service, name, subject }).ok_or_else(|| bad("not_found", "unknown table"))
    }
    /// Reads the named query `query` (JSON text of a query id) instead of the table's default.
    pub(crate) fn with_query(self, query: Option<&str>) -> Result<Self, Failure> {
        let query = query.map(serde_json::from_str).transpose().map_err(|error| bad("invalid_request", format!("query: {error}")))?;
        self.with_query_id(query)
    }
    /// `params` as this table reads them: in its own order where they name no sort and it has one.
    pub(crate) fn ordered(&self, mut params: Vec<(String, String)>) -> Vec<(String, String)> {
        if let Self::Keyed { table, .. } = self {
            if !params.iter().any(|(name, _)| name == "sort") {
                params.push(("sort".into(), table.shape().order.into()));
            }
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
        match self {
            Self::Resource { .. } => self.describe_stored(),
            Self::Decided { .. } => {
                let source = self.clone();
                tokio::task::spawn_blocking(move || source.describe_stored()).await.map_err(|error| Failure::from(error.to_string()))?
            }
            Self::Derived { derived, name, .. } => {
                let mut table = derived.set.tables[derived.table(name).expect("opened table")].clone();
                mark_scalar_columns(&mut table);
                Ok(Description { schema: derived.set.frictionless(&table), markdown: flotilla_schema::render_view([&derived.set]), table })
            }
            Self::Memory { table, .. } => Ok(one_table(table.description())),
            Self::Keyed { table, .. } => Ok(one_table(table.description())),
            Self::Query(source) => {
                let set = source.set();
                let mut table = set.tables.iter().find(|table| table.name == source.name()).expect("opened table").clone();
                mark_scalar_columns(&mut table);
                Ok(Description { schema: set.frictionless(&table), markdown: flotilla_schema::render_view([set]), table })
            }
        }
    }
    /// The description of a resource or engine table, reading the engine store's kinds in place:
    /// for a blocking caller, or one describing tables once at startup.
    pub(crate) fn describe_stored(&self) -> Result<Description, Failure> {
        match self {
            Self::Resource { name, subject, .. } => {
                let table = descriptor(name, subject.as_ref());
                Ok(Description { schema: table.frictionless(), markdown: flotilla_schema::render_table_view(&table), table })
            }
            Self::Decided { service, name, subject } => {
                let mut set = decided::kind_of(service, name)?.ok_or_else(|| bad("not_found", "unknown table"))?;
                if name != decided::UNREADABLE {
                    set.tables.push(set.log_projection());
                }
                let markdown = flotilla_schema::render_view([&set]);
                let mut table = set.tables.iter().find(|table| table.name == *name).expect("described table").clone();
                if !name.ends_with(".log") {
                    let mut owner = vec![
                        flotilla_schema::ColumnDef::new("resource.home", ColumnType::Text, false),
                        flotilla_schema::ColumnDef::new("resource.name", ColumnType::Text, false),
                    ];
                    for key in &mut owner {
                        key.add_role("key");
                    }
                    owner.extend(table.key);
                    table.key = owner;
                }
                // The rows wire names enum values; codes stay in storage (ADR 0047: wire only).
                table = table.with_natural_references().with_read_fields().readable();
                if let Some(subject) = subject {
                    table.columns.push(address_column(ADDRESS, "Address"));
                    table.subject = Some(flotilla_schema::Subject { kind: Some(subject.kind), field: ADDRESS.into() });
                }
                mark_scalar_columns(&mut table);
                Ok(Description { schema: set.frictionless(&table), table, markdown })
            }
            Self::Derived { .. } | Self::Memory { .. } | Self::Keyed { .. } | Self::Query(_) => Err(bad("not_found", "not a stored table")),
        }
    }
    /// The table serving `subject`, from what its owner declared: a resource kind's table from the
    /// kind, whether or not its engine port is installed yet (the runtime installs the lifecycle
    /// kinds' ports, Convoy's among them, after the router is built), or an engine kind's from
    /// the decided store's registry.
    pub(crate) fn describe_subject(subject: &SubjectTable, catalog: &Catalog) -> Result<Table, Failure> {
        if REGISTERED_RESOURCE_KINDS.iter().any(|kind| kind.plural == subject.table) {
            return Ok(descriptor(subject.table, Some(subject)));
        }
        let memory = catalog.memory.iter().map(|memory| memory.description()).find(|set| set.tables[0].name == subject.table);
        if let Some(set) = memory {
            return Ok(one_table(set).table);
        }
        let service = catalog.service.clone().ok_or_else(|| bad("not_found", "no decided store serves engine tables"))?;
        let source = Self::Decided { service, name: subject.table.to_owned(), subject: Some(*subject) };
        source.describe_stored().map(|description| description.table)
    }
    pub(crate) async fn diagram(&self, observed: bool, namespace: Option<String>, record: Option<String>) -> Result<String, Failure> {
        let Self::Decided { service, name, .. } = self else { return Err(bad("no_machine", "resource kind has no declared machine")) };
        let (lookup, name) = (Arc::clone(service), name.clone());
        let kind = tokio::task::spawn_blocking(move || decided::kind_of(&lookup, &name))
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
    /// A snapshot whose incarnation also names the subscription's parameters, so a cursor
    /// resumes only the subscription it came from.
    async fn snapshot(&self, table: &Table, query: &Query) -> Result<Snapshot, Failure> {
        // A summary reads the scope, and narrows it by each `where` here, once for every source.
        let mut snapshot =
            if query.summarised() { query.summarise(self.read(table, &query.scoped()).await?) } else { self.read(table, query).await? };
        snapshot.incarnation = self.incarnation(&snapshot.incarnation, query)?;
        Ok(snapshot)
    }
    /// The incarnation of a subscription to a source whose own is `source`: `query`'s parameters
    /// named beside it.
    fn incarnation(&self, source: &str, query: &Query) -> Result<String, Failure> {
        let named = match self {
            Self::Query(source) => Some(source.query()?),
            _ => None,
        };
        let parameters = (self.name(), named, &query.namespace, query.filter_text(), &query.sort, &query.columns);
        // A read binding nothing names the parameters it named before bindings existed.
        let parameters =
            if query.bindings.is_empty() { serde_json::to_vec(&parameters) } else { serde_json::to_vec(&(parameters, &query.bindings)) }
                .map_err(|error| Failure::from(error.to_string()))?;
        let digest = Sha256::digest(parameters);
        Ok(format!("{source}~{}", hex::encode(&digest[..8])))
    }
    async fn read(&self, table: &Table, query: &Query) -> Result<Snapshot, Failure> {
        match self {
            Self::Resource { reads, kind, name, service, positions, run, subject } => {
                let codes = reads.codes(kind).ok_or_else(|| bad("unavailable", format!("{kind} is not served here")))?;
                // The position before the rows: each port's read applies the log at least up to it,
                // and sees at least the changes it has counted outside the log.
                let unlogged = reads.unlogged_changes(kind);
                let position = positions.read(service, kind, codes).await?;
                // A table with state in memory starts again with each daemon run; one read wholly
                // from the log resumes across them.
                let incarnation = match unlogged {
                    Some(_) => format!("{run}~{}", position.resets),
                    None => format!("durable~{}", position.resets),
                };
                let declared = flotilla_store::declared_resource_kinds().into_iter().find(|entry| entry.paths.plural == *name);
                let queryable = declared.map_or(&[][..], |entry| entry.queryable_fields);
                // Every home's records this daemon holds, as the kind's own readers read them.
                let filter = filter::pushdown(query.filter.as_ref(), &query.fields, queryable).with_replicas();
                let mut document =
                    reads.query(&reads.in_namespace(query.namespace.as_deref()), name, &filter).await.map_err(source_failure)?;
                one_per_name(&mut document);
                Ok(Snapshot {
                    rows: resource_rows(&document, table, subject.as_ref())?.into_iter().filter(|row| query.keeps(row)).collect(),
                    sequence: position.sequence + unlogged.unwrap_or(0),
                    incarnation,
                    summary: None,
                })
            }
            Self::Decided { service, name, subject: None } => {
                let (sequence, rows) = decided::read(service, name, query).await?;
                Ok(Snapshot { rows, sequence, incarnation: "durable".into(), summary: None })
            }
            Self::Decided { service, name, subject: Some(subject) } => {
                // The rows hold no address column: the filter, which may read the derived
                // address, is evaluated over the addressed rows.
                let unfiltered = Query { filter: None, ..query.clone() };
                let (sequence, rows) = decided::read(service, name, &unfiltered).await?;
                let rows = rows
                    .into_iter()
                    .map(|row| {
                        let source = Value::Object(row.clone().into_iter().collect());
                        addressed(row, Some(subject), &source)
                    })
                    .filter(|row| query.keeps(row))
                    .collect();
                Ok(Snapshot { rows, sequence, incarnation: "durable".into(), summary: None })
            }
            Self::Derived { derived, name, incarnation } => {
                let rows =
                    derived.rows[derived.table(name).expect("opened table")].iter().filter(|row| query.keeps(row)).cloned().collect();
                // Derived rows change only with the daemon, so one snapshot serves its life. A catalog
                // that reloads (verbs from `verbs/*.yaml`, #4198) needs events here.
                Ok(Snapshot { rows, sequence: 1, incarnation: incarnation.clone(), summary: None })
            }
            Self::Memory { table, incarnation, .. } => {
                let table = Arc::clone(table);
                let read = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || table.rows()));
                let (rows, sequence) = read.await.map_err(|error| Failure::from(error.to_string()))?.map_err(Failure::from)?;
                Ok(Snapshot {
                    rows: rows.into_iter().filter(|row| query.keeps(row)).collect(),
                    sequence,
                    incarnation: incarnation.clone(),
                    summary: None,
                })
            }
            Self::Keyed { .. } => unreachable!("a keyed table is read by its indexes"),
            Self::Query(source) => {
                let (rows, sequence, incarnation) = source.rows().await?;
                Ok(Snapshot { rows: rows.into_iter().filter(|row| query.keeps(row)).collect(), sequence, incarnation, summary: None })
            }
        }
    }
    /// A snapshot and the events that follow it. A resource kind's events cannot resume from a
    /// snapshot, so they are opened before it: a change committed during the read wakes a read.
    async fn watched(&self, table: &Table, query: &Query) -> Result<(Snapshot, BoxStream<'static, Result<(), String>>), Failure> {
        if let Self::Resource { reads, name, .. } = self {
            let watch = reads
                .watch(&reads.in_namespace(query.namespace.as_deref()), name, now_including_replicas())
                .await
                .map_err(source_failure)?;
            let snapshot = self.snapshot(table, query).await?;
            return Ok((snapshot, self.resource_events(query, watch.stream)));
        }
        let snapshot = self.snapshot(table, query).await?;
        Ok((snapshot, self.events()))
    }
    fn resource_events(
        &self,
        query: &Query,
        opened: BoxStream<'static, Result<Value, flotilla_resources::ResourceError>>,
    ) -> BoxStream<'static, Result<(), String>> {
        let Self::Resource { reads, name, .. } = self else { unreachable!("a resource table's events") };
        let (reads, name) = (reads.clone(), name.clone());
        let namespace = reads.in_namespace(query.namespace.as_deref());
        let opener: Opener = Box::new(move || {
            let (reads, name, namespace) = (reads.clone(), name.clone(), namespace.clone());
            Box::pin(async move { reads.watch(&namespace, &name, now_including_replicas()).await })
        });
        resource_events(opener, opened).boxed()
    }
    /// The events of a source whose snapshot comes first; a resource table's open in `watched`.
    fn events(&self) -> BoxStream<'static, Result<(), String>> {
        match self {
            Self::Resource { .. } => unreachable!("a resource table's events open before its snapshot"),
            Self::Decided { service, name, .. } => decided::events(service, name),
            Self::Derived { .. } => futures::stream::pending().boxed(),
            Self::Memory { table, .. } => {
                // The first read covers changes between the snapshot and this receiver.
                let changes = futures::stream::unfold(table.changes(), |mut changes| async move {
                    changes.changed().await.ok().map(|()| (Ok(()), changes))
                });
                futures::stream::once(async { Ok(()) }).chain(changes).boxed()
            }
            Self::Keyed { .. } => unreachable!("a keyed table's changes are its own"),
            Self::Query(source) => source.events(),
        }
    }
    /// The row messages of `query`. A `resume` naming the snapshot's incarnation and sequence
    /// continues from it with `synced` alone; any other gets `resync` and a fresh snapshot.
    pub(crate) async fn messages(
        self,
        description: Description,
        query: Query,
        resume: Option<Resume>,
    ) -> Result<BoxStream<'static, Message>, Failure> {
        if self.name().ends_with(".log") {
            if query.watch {
                return Err(bad("unsupported_watch", "log watches require an incremental log port"));
            }
            if query.cursor.is_some()
                || query.offset != 0
                || query.summarised()
                || query.sort != vec![("home".into(), false), ("sequence".into(), false)]
            {
                return Err(bad(
                    "unsupported_log_paging",
                    "log reads support only bounded sequence-order snapshots without counts or values",
                ));
            }
        }
        if let Self::Keyed { table, incarnation, .. } = &self {
            let incarnation = self.incarnation(incarnation, &query)?;
            return keyed::messages(Arc::clone(table), description, query, incarnation, resume).await;
        }
        let (snapshot, events) = if query.watch {
            let (snapshot, events) = self.watched(&description.table, &query).await?;
            (snapshot, Some(events))
        } else {
            (self.snapshot(&description.table, &query).await?, None)
        };
        let resumed =
            resume.as_ref().is_some_and(|resume| resume.incarnation == snapshot.incarnation && resume.sequence == snapshot.sequence);
        let initial = match resume {
            Some(_) if resumed => {
                let mut messages = query.summary(snapshot.summary.as_ref(), snapshot.sequence);
                messages.push(Message::Synced { sequence: snapshot.sequence });
                messages
            }
            Some(_) => {
                let mut messages = vec![Message::Resync { reason: "stale cursor".into() }];
                messages.extend(page(self.name(), description.schema.clone(), &query, &snapshot)?);
                messages
            }
            None => page(self.name(), description.schema.clone(), &query, &snapshot)?,
        };
        let Some(events) = events else {
            return Ok(futures::stream::iter(initial).boxed());
        };
        let quiet = tokio::time::Instant::now() + PROGRESS;
        let state = Live { source: self, description, query, snapshot, events, pending: initial.into(), failures: 0, done: false, quiet };
        Ok(live(state))
    }
}

/// The description of a set of one table this host serves from its memory.
fn one_table(set: TableSet) -> Description {
    let mut table = set.tables[0].clone();
    mark_scalar_columns(&mut table);
    Description { schema: set.frictionless(&table), markdown: flotilla_schema::render_view([&set]), table }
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

fn live(state: Live) -> BoxStream<'static, Message> {
    futures::stream::unfold(state, |mut state| async move {
        loop {
            if let Some(message) = state.pending.pop_front() {
                state.quiet = tokio::time::Instant::now() + PROGRESS;
                return Some((message, state));
            }
            if state.done {
                return None;
            }
            let event = tokio::select! {
                event=state.events.next()=>event.unwrap_or_else(||Err("table change feed ended".into())),
                _=tokio::time::sleep_until(state.quiet)=>{
                    state.pending.push_back(Message::Progress{sequence:state.snapshot.sequence});
                    continue;
                }
            };
            let next = match event {
                Ok(()) => state.source.snapshot(&state.description.table, &state.query).await,
                Err(error) => Err(Failure::from(error)),
            };
            match next {
                Ok(next) => {
                    if next.sequence == state.snapshot.sequence && next.incarnation == state.snapshot.incarnation {
                        continue;
                    }
                    if next.incarnation != state.snapshot.incarnation {
                        state.pending.push_back(Message::Resync { reason: "source incarnation changed".into() });
                        let mut fresh = state.query.clone();
                        fresh.cursor = None;
                        fresh.offset = 0;
                        match page(state.source.name(), state.description.schema.clone(), &fresh, &next) {
                            Ok(messages) => state.pending.extend(messages),
                            Err(error) => {
                                state.pending.push_back(Message::Resync { reason: error.to_string() });
                                state.done = true;
                            }
                        }
                    } else {
                        match diff(&state.snapshot, &next, &state.query) {
                            Ok(messages) => state.pending.extend(messages),
                            Err(error) => {
                                state.pending.push_back(Message::Resync { reason: error });
                                state.done = true;
                            }
                        }
                    }
                    state.snapshot = next;
                    state.failures = 0;
                }
                Err(error) => {
                    state.pending.push_back(Message::Resync { reason: error.to_string() });
                    state.failures += 1;
                    if state.failures >= 3 {
                        state.done = true;
                        continue;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let mut fresh = state.query.clone();
                    fresh.cursor = None;
                    fresh.offset = 0;
                    match state.source.watched(&state.description.table, &fresh).await {
                        Ok((snapshot, events)) => {
                            match page(state.source.name(), state.description.schema.clone(), &fresh, &snapshot) {
                                Ok(messages) => state.pending.extend(messages),
                                Err(error) => {
                                    state.pending.push_back(Message::Resync { reason: error.to_string() });
                                    state.done = true;
                                }
                            }
                            state.events = events;
                            state.snapshot = snapshot;
                        }
                        Err(error) => {
                            state.pending.push_back(Message::Resync { reason: error.to_string() });
                            state.done = true;
                        }
                    }
                }
            }
        }
    })
    .boxed()
}

struct Live {
    source: TableSource,
    description: Description,
    query: Query,
    snapshot: Snapshot,
    events: BoxStream<'static, Result<(), String>>,
    pending: VecDeque<Message>,
    failures: u8,
    done: bool,
    /// When a silent subscription next sends `progress`.
    quiet: tokio::time::Instant,
}
fn source_failure(error: flotilla_resources::ResourceError) -> Failure {
    use flotilla_resources::ResourceError;
    match error {
        ResourceError::Invalid { .. } => bad("invalid_request", error),
        ResourceError::Unauthorized { .. } => bad("unauthorized", error),
        _ => Failure::from(error.to_string()),
    }
}
fn page(name: &str, schema: Value, query: &Query, snapshot: &Snapshot) -> Result<Vec<Message>, Failure> {
    let (mut messages, after) = resumed_after(name, query);
    let mut rows = snapshot.rows.clone();
    rows.sort_by(|a, b| query.compare(&query.values(a), &query.values(b)));
    if let Some(after) = after {
        rows.retain(|row| query.compare(&query.values(row), &after) == Ordering::Greater)
    }
    let summary = query.summary(snapshot.summary.as_ref(), snapshot.sequence);
    let opened = Opened { incarnation: &snapshot.incarnation, sequence: snapshot.sequence, summary };
    messages.extend(opening(name, schema, query, opened, rows)?);
    Ok(messages)
}
/// The sort values `query`'s cursor continues after; a cursor of another query starts again, saying why.
fn resumed_after(name: &str, query: &Query) -> (Vec<Message>, Option<Vec<Value>>) {
    match query.after(name) {
        Ok(after) => (Vec::new(), after),
        Err(reason) => (vec![Message::Resync { reason }], None),
    }
}
/// What a read's first messages say beside its rows.
struct Opened<'a> {
    incarnation: &'a str,
    sequence: u64,
    summary: Vec<Message>,
}
/// The messages that open a read whose rows after its cursor, in order, are `rows`: those past its
/// page only say that there are more.
fn opening(name: &str, mut schema: Value, query: &Query, opened: Opened<'_>, rows: Vec<Row>) -> Result<Vec<Message>, Failure> {
    let Opened { incarnation, sequence, summary } = opened;
    schema["fields"]
        .as_array_mut()
        .expect("fields")
        .retain(|field| query.columns.iter().any(|name| Some(name.as_str()) == field["name"].as_str()));
    if let Some(keys) = schema.get_mut("foreignKeys").and_then(Value::as_array_mut) {
        keys.retain(|key| {
            key["fields"].as_array().is_some_and(|fields| {
                fields.iter().all(|field| field.as_str().is_some_and(|field| query.columns.iter().any(|name| name == field)))
            })
        });
    }
    let mut messages = vec![Message::Table { table: name.into(), schema, incarnation: incarnation.to_owned(), sequence }];
    messages.extend(summary);
    let mut rows: Vec<_> = rows.into_iter().skip(query.offset).collect();
    let more = rows.len() > query.limit;
    let partial = more || query.offset > 0 || query.cursor.is_some();
    rows.truncate(query.limit);
    let cursor = if more && !name.ends_with(".log") { rows.last().map(|row| query.cursor(name, row)).transpose()? } else { None };
    messages.extend(batches(rows.iter().map(|row| query.project(row)).collect(), sequence, partial, cursor)?);
    messages.push(Message::Synced { sequence });
    Ok(messages)
}
type RowIndex = BTreeMap<Vec<u8>, (Vec<Value>, Row)>;
fn indexed(rows: &[Row], keys: &[String]) -> Result<RowIndex, String> {
    rows.iter()
        .map(|row| {
            let tuple: Vec<_> = keys.iter().map(|key| row.get(key).cloned().unwrap_or(Value::Null)).collect();
            Ok((flotilla_cbor::to_vec(&tuple, &Default::default()).map_err(|e| e.to_string())?, (tuple, row.clone())))
        })
        .collect()
}
fn diff(previous: &Snapshot, next: &Snapshot, query: &Query) -> Result<Vec<Message>, String> {
    let summaries = (&previous.summary, &next.summary);
    let previous = indexed(&previous.rows, &query.keys)?;
    let current = indexed(&next.rows, &query.keys)?;
    let mut messages = vec![];
    for (key, (tuple, row)) in &current {
        if previous.get(key).map(|(_, row)| query.project(row)) != Some(query.project(row)) {
            messages.push(Message::Upsert { key: tuple.clone(), row: query.project(row), sequence: next.sequence })
        }
    }
    for (key, (tuple, _)) in &previous {
        if !current.contains_key(key) {
            messages.push(Message::Delete { key: tuple.clone(), sequence: next.sequence })
        }
    }
    if let (Some(before), Some(after)) = summaries {
        messages.extend(query.summary_changes(before, after, next.sequence));
    }
    if messages.is_empty() {
        messages.push(Message::Progress { sequence: next.sequence })
    }
    Ok(messages)
}
type WatchReply = Result<flotilla_read_surface::DynamicResourceWatch, flotilla_resources::ResourceError>;
type Opener = Box<dyn FnMut() -> futures::future::BoxFuture<'static, WatchReply> + Send>;
/// A resource kind's change events, from the already `opened` watch. A failed watch reopens from
/// now and wakes a read, which covers whatever the gap held.
fn resource_events(
    opener: Opener,
    opened: BoxStream<'static, Result<Value, flotilla_resources::ResourceError>>,
) -> impl futures::Stream<Item = Result<(), String>> + Send {
    futures::stream::unfold((opener, Some(opened), 0u8, false), move |(mut opener, mut stream, mut failures, mut done)| async move {
        if done {
            return None;
        }
        loop {
            if stream.is_none() {
                match opener().await {
                    Ok(watch) => stream = Some(watch.stream),
                    Err(error) => return Some((Err(error.to_string()), (opener, stream, failures, true))),
                }
                return Some((Ok(()), (opener, stream, failures, false)));
            }
            match stream.as_mut().expect("opened").next().await {
                Some(Ok(_)) => return Some((Ok(()), (opener, stream, 0, false))),
                Some(Err(error)) => {
                    failures += 1;
                    if failures >= 3 {
                        done = true;
                        return Some((Err(error.to_string()), (opener, stream, failures, done)));
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    stream = None;
                }
                None => return Some((Err("table watch ended".into()), (opener, stream, failures, true))),
            }
        }
    })
}
#[cfg(test)]
pub(crate) fn test_ordering() {
    assert_eq!(compare(&Value::Null, &json!("a")), Ordering::Less);
    assert_eq!(compare(&json!("\u{10000}"), &json!("\u{e000}")), Ordering::Greater);
}

#[cfg(test)]
mod properties {
    use super::*;
    use std::sync::atomic::Ordering as AtomicOrdering;
    #[test]
    fn timestamp_keysets_compare_instants_across_precision_and_offsets() {
        let table = descriptor("convoys", None);
        for descending in [false, true] {
            let field = if descending { "-metadata.deletionTimestamp" } else { "metadata.deletionTimestamp" };
            let query = Query::parse(&[("sort".into(), field.into())], &table).unwrap();
            let whole = vec![json!("2026-10-20T00:00:05Z"), json!("a")];
            let fraction = vec![json!("2026-10-20T00:00:05.123Z"), json!("a")];
            let equivalent = vec![json!("2026-10-20T01:00:05.000+01:00"), json!("a")];
            let null = vec![Value::Null, json!("a")];
            let before = if descending { Ordering::Greater } else { Ordering::Less };
            assert_eq!(query.compare(&whole, &fraction), before);
            assert_eq!(query.compare(&whole, &equivalent), Ordering::Equal);
            assert_eq!(query.compare(&null, &whole), before);
            let row = Row::from([("metadata.name".into(), json!("a")), ("metadata.deletionTimestamp".into(), whole[0].clone())]);
            let cursor = query.cursor("convoys", &row).unwrap();
            let continued = Query::parse(&[("sort".into(), field.into()), ("cursor".into(), cursor)], &table).unwrap();
            let boundary = continued.after("convoys").unwrap().unwrap();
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
            assert!(resource_rows(&document, &descriptor("convoys", None), None).is_err());
        }
    }

    fn watch_of(
        stream: BoxStream<'static, Result<Value, flotilla_resources::ResourceError>>,
    ) -> flotilla_read_surface::DynamicResourceWatch {
        flotilla_read_surface::DynamicResourceWatch {
            kind: "Convoy".into(),
            plural: "convoys".into(),
            namespace: "test".into(),
            resource_version: "0".into(),
            generation: None,
            initial: vec![],
            stream,
        }
    }

    // A lost feed cannot resume, so the reopened watch's first item is a wake: the read it
    // starts covers whatever the gap held.
    #[tokio::test(start_paused = true)]
    async fn a_lost_resource_feed_reopens_from_now_and_wakes_a_read() {
        use std::sync::atomic::AtomicUsize;
        let opens = Arc::new(AtomicUsize::new(0));
        let observed = opens.clone();
        let opener: Opener = Box::new(move || {
            observed.fetch_add(1, AtomicOrdering::SeqCst);
            Box::pin(async {
                Ok(watch_of(futures::stream::once(async { Ok(json!({"type":"MODIFIED"})) }).chain(futures::stream::pending()).boxed()))
            })
        });
        let opened = futures::stream::iter(vec![Ok(json!({"type":"ADDED"})), Err(flotilla_resources::ResourceError::other("lost feed"))]);
        let events = resource_events(opener, opened.boxed());
        futures::pin_mut!(events);
        for _ in 0..3 {
            assert!(events.next().await.unwrap().is_ok());
        }
        assert_eq!(opens.load(AtomicOrdering::SeqCst), 1);
    }

    // The watch opener stands in for the store subscription boundary. Even if every
    // open succeeds and its stream immediately fails, retries are delayed and bounded.
    #[tokio::test(start_paused = true)]
    async fn immediately_failing_reopened_watches_stop_after_three_attempts() {
        use std::sync::atomic::AtomicUsize;
        let opens = Arc::new(AtomicUsize::new(0));
        let observed = opens.clone();
        let broken = || futures::stream::once(async { Err(flotilla_resources::ResourceError::other("broken watch")) }).boxed();
        let opener: Opener = Box::new(move || {
            observed.fetch_add(1, AtomicOrdering::SeqCst);
            Box::pin(async move { Ok(watch_of(broken())) })
        });
        let stream = resource_events(opener, broken());
        let started = tokio::time::Instant::now();
        let items: Vec<_> = tokio::time::timeout(Duration::from_secs(1), stream.collect()).await.expect("bounded retries");
        // Each reopen wakes a read; the third failure ends the stream.
        assert_eq!(items.iter().map(Result::is_ok).collect::<Vec<_>>(), [true, true, false]);
        assert_eq!(opens.load(AtomicOrdering::SeqCst), 2, "two reopens after the first watch");
        assert!(started.elapsed() >= Duration::from_millis(200));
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
        let query = Query::parse(&params, &descriptor("convoys", None)).unwrap_or_else(|_| panic!("valid query"));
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
        let cursor = query.cursor("convoys", &row).unwrap();
        let mut resumed = query.clone();
        resumed.cursor = Some(cursor);
        let values = resumed.after("convoys").unwrap().unwrap();
        assert_eq!(query.values(&row), values);
        assert_eq!(query.compare(&values, &query.values(&row)), Ordering::Equal);
        assert!(query.project(&row).contains_key(KEY));
        assert!(resumed.after("other-table").is_err());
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
        let mut table = descriptor("convoys", None);
        let column = table.columns.iter_mut().find(|column| column.name == "status.phase").expect("phase column");
        column.ty = ColumnType::Number;
        column.nullable = true;
        let descending = tc.draw(gs::booleans());
        let limit = tc.draw(gs::integers::<usize>().min_value(1).max_value(5));
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(20));
        let rows: Vec<Row> =
            (0..count).map(|i| Row::from([(KEY.into(), json!(format!("r{i:02}"))), ("status.phase".into(), numeric_value(&tc))])).collect();
        let sort = format!("{}status.phase", if descending { "-" } else { "" });
        let mut query = Query::parse(&[("sort".into(), sort)], &table).unwrap_or_else(|_| panic!("valid query"));
        query.limit = limit;

        let mut sorted = rows.clone();
        sorted.sort_by(|a, b| query.compare(&query.values(a), &query.values(b)));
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
            let snapshot = Snapshot { rows: rows.clone(), sequence: 1, incarnation: "same".into(), summary: None };
            let messages = page("convoys", json!({"fields": []}), &page_query, &snapshot).unwrap();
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

pub(crate) fn resource_rows(document: &Value, table: &Table, subject: Option<&SubjectTable>) -> Result<Vec<Row>, String> {
    document["items"]
        .as_array()
        .ok_or("missing resource items")?
        .iter()
        .map(|value| {
            value.pointer("/metadata/name").and_then(Value::as_str).ok_or("missing resource name")?;
            Ok(row(value, table, subject))
        })
        .collect()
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
        let service = Arc::new(flotilla_schema_sqlite::stream::Service::open(&directory.path().join("feed.db"), "home", kinds).unwrap());
        // Convoys are served from the engine, composed with its vessels, as on the daemon.
        let home = flotilla_engine_convoys_testkit::EngineHome::open_in("home", "default");
        let decided = Arc::clone(home.service());
        for source in [
            TableSource::Resource {
                reads: home.reads().clone(),
                kind: "Convoy",
                name: "convoys".into(),
                service: decided.clone(),
                positions: Arc::default(),
                run: "run".into(),
                subject: None,
            },
            TableSource::Decided { service: service.clone(), name: "feed_sample".into(), subject: None },
        ] {
            let description = source.describe().await.unwrap();
            let query = Query::parse(&[("watch".into(), "true".into())], &description.table).unwrap();
            let snapshot = source.snapshot(&description.table, &query).await.unwrap();
            let mut messages = live(Live {
                source,
                description,
                query,
                snapshot,
                events: futures::stream::once(async { Err("lost change feed".into()) }).boxed(),
                pending: VecDeque::new(),
                failures: 0,
                done: false,
                quiet: tokio::time::Instant::now() + PROGRESS,
            });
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
        let service = Arc::new(flotilla_schema_sqlite::stream::Service::open(&directory.path().join("feed.db"), "home", kinds).unwrap());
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
        let source = TableSource::Decided { service, name: "frozen_sample".into(), subject: None };
        let description = source.describe().await.unwrap();
        let query = Query::parse(&[], &description.table).unwrap();
        let snapshot = source.read(&description.table, &query).await.unwrap();
        let [row] = snapshot.rows.as_slice() else { panic!("one row: {:?}", snapshot.rows) };
        assert_eq!(row["admission"], json!({"workflow": "implement", "opaque": "oQA="}));
    }
    #[test]
    fn live_diff_observes_projected_values_only() {
        let table = descriptor("convoys", None);
        let query = Query::parse(&[("columns".into(), "spec".into())], &table).unwrap();
        let row = Row::from([(KEY.into(), json!("one")), ("spec".into(), json!({})), ("metadata.labels".into(), json!({"group":"a"}))]);
        let before = Snapshot { rows: vec![row.clone()], sequence: 1, incarnation: "same".into(), summary: None };
        let mut row = row;
        row.insert("metadata.labels".into(), json!({"group":"b"}));
        let after = Snapshot { rows: vec![row], sequence: 2, incarnation: "same".into(), summary: None };
        assert!(matches!(diff(&before, &after, &query).unwrap().as_slice(), [Message::Progress { sequence: 2 }]));
    }
}
