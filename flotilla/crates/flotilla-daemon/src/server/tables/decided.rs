//! The engine's tables, read from the views; a kind's log, which the views do not hold, from the
//! store. Every view and store operation runs on blocking workers.
use super::{addressed, Gathered, Query, Retired, Row, SubjectTable, Table};
use flotilla_engine_store::stream::Service;
use flotilla_engine_store::views::{ViewRead, Views};
use flotilla_provisioning::engine::reads::unreadable_of;
use flotilla_resources::convoy::engine::seat_address;
use flotilla_schema::{
    reads::{caller, within, ReadShape},
    ColumnDef, ColumnType, Described, KindRegistry, Layout, Part, Rows, TableSet, Value as Cell,
};
use futures::{stream::BoxStream, StreamExt};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

/// The caller the table routes' reads count for.
const TABLE_ROUTES: &str = "table routes";

/// `op`, its reads counted for the table routes.
pub(super) fn within_routes<T>(op: impl FnOnce() -> T) -> T {
    within(&caller(TABLE_ROUTES), op)
}

/// `op` over the store, for what only the log holds.
pub(super) async fn blocking<T: Send + 'static>(
    service: &Arc<Service>,
    op: impl FnOnce(&mut flotilla_engine_store::store::Store) -> Result<T, flotilla_engine_store::store::StoreError> + Send + 'static,
) -> Result<T, String> {
    let service = Arc::clone(service);
    tokio::task::spawn_blocking(move || within_routes(|| service.with_reader(op)))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// `op` over the views of `service`'s log.
async fn viewed<T: Send + 'static>(
    service: &Arc<Service>,
    op: impl FnOnce(&Views) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let service = Arc::clone(service);
    tokio::task::spawn_blocking(move || within_routes(|| op(&Views::of(&service.store()).map_err(|error| error.to_string())?)))
        .await
        .map_err(|error| error.to_string())?
}

/// The table of every record held here, of any kind and home, that this build cannot decode
/// (#5339): no kind's own table shows them.
pub(super) const UNREADABLE: &str = "unreadable";

fn unreadable_description() -> TableSet {
    let mut layout = Layout::description(UNREADABLE);
    layout.key(|layout| layout.column("kind", ColumnType::Text, true));
    layout.column("column", ColumnType::Text, false);
    layout.property("description", json!("the stored column whose value does not decode, where one is why"));
    layout.column("value", ColumnType::Text, false);
    layout.property("description", json!("that value, as stored"));
    layout.column("reason", ColumnType::Text, true);
    layout.column("created_at", ColumnType::Timestamp, false);
    let mut set = layout.finish();
    set.kind = "Unreadable".into();
    set
}

/// The [`UNREADABLE`] rows `query` keeps, and the position they are read at.
fn read_unreadable(service: &Service, query: &Query) -> Result<(u64, Vec<Row>), String> {
    let views = Views::of(&service.store()).map_err(|error| error.to_string())?;
    let read = views.read().map_err(|error| error.to_string())?;
    let kinds: Vec<_> = views.kinds().iter().map(|set| set.code).collect();
    let rows = unreadable_of(&read, &kinds).into_iter().map(|record| {
        Row::from([
            ("resource.home".into(), json!(record.home)),
            ("resource.name".into(), json!(record.name)),
            ("kind".into(), json!(record.kind)),
            ("column".into(), json!(record.column)),
            ("value".into(), json!(record.value)),
            ("reason".into(), json!(record.reason)),
            ("created_at".into(), json!(record.created_at.map(|at| at.to_rfc3339()))),
        ])
    });
    Ok((read.watermarks().values().sum(), rows.filter(|row| query.keeps(row)).collect()))
}

/// The kind whose tables, or log, include table `name`. Blocking.
pub(super) fn kind_of(service: &Service, name: &str) -> Result<Option<TableSet>, String> {
    if name == UNREADABLE {
        return Ok(Some(unreadable_description()));
    }
    let views = Views::of(&service.store()).map_err(|error| error.to_string())?;
    Ok(owner(views.kinds(), name).cloned())
}

fn owner<'a>(kinds: &'a KindRegistry, name: &str) -> Option<&'a TableSet> {
    kinds.iter().find(|set| set.tables.iter().any(|table| table.name == name) || set.log_projection().name == name)
}

pub(super) async fn list(service: &Arc<Service>) -> Result<Vec<Value>, String> {
    viewed(service, |views| {
        Ok(views
            .kinds()
            .iter()
            .map(|set| {
                let names: Vec<_> =
                    set.tables.iter().map(|table| table.name.clone()).chain(std::iter::once(set.log_projection().name)).collect();
                let facets: Vec<_> = set
                    .tables
                    .iter()
                    .filter(|table| table.described.iter().any(|mark| matches!(mark, Described::Facet { .. })))
                    .map(|table| &table.name)
                    .collect();
                // A table the machine declares a subject table, such as a convoy's subject links.
                let subjects: Vec<_> = set.tables.iter().filter(|table| table.subject.is_some()).map(|table| &table.name).collect();
                let mut kind = json!({"kind":set.kind,"root":set.tables[0].name,"tables":names});
                if !facets.is_empty() {
                    kind["facets"] = json!(facets);
                }
                if !subjects.is_empty() {
                    kind["subjects"] = json!(subjects);
                }
                kind
            })
            .chain(std::iter::once(json!({"kind":unreadable_description().kind,"root":UNREADABLE,"tables":[UNREADABLE]})))
            .collect())
    })
    .await
}

pub(super) fn home(namespace: &str, local: &str) -> String {
    if namespace == "default" {
        local.into()
    } else {
        namespace.into()
    }
}

/// Table `name`'s rows `query` reads, each a subject's with its address, and the position they are
/// read at.
pub(super) async fn read(
    service: &Arc<Service>,
    name: &str,
    subject: Option<SubjectTable>,
    query: &Query,
) -> Result<(u64, Vec<Row>), String> {
    let (service, name, query) = (Arc::clone(service), name.to_owned(), query.clone());
    tokio::task::spawn_blocking(move || {
        within_routes(|| match name.as_str() {
            UNREADABLE => read_unreadable(&service, &query),
            log if log.ends_with(".log") => read_log(&service, log, &query),
            table => read_records(&service, table, subject.as_ref(), &query),
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Wakes once at once, then as the views take each write of a kind table `name` reads.
pub(super) fn events(service: &Arc<Service>, name: &str) -> BoxStream<'static, Result<(), String>> {
    let (service, name) = (Arc::clone(service), name.to_owned());
    let subscribed = async move {
        viewed(&service, move |views| {
            if name == UNREADABLE {
                return Ok(views.subscribe(views.kinds().iter().map(|set| set.code)));
            }
            let set = owner(views.kinds(), &name).ok_or("unknown table")?;
            let table = set.tables.iter().find(|table| table.name == name).ok_or("unknown table")?;
            let mut kinds = vec![set.code];
            for mark in &table.described {
                let Described::Joined { table: joined, .. } = *mark else { continue };
                kinds.extend(views.kinds().iter().filter(|set| set.tables[0].name == joined).map(|set| set.code));
            }
            Ok(views.subscribe(kinds))
        })
        .await
    };
    futures::stream::once(subscribed)
        .flat_map(|subscribed| match subscribed {
            // The first read covers the writes before the subscription.
            Ok(subscription) => futures::stream::once(async { Ok(()) })
                .chain(futures::stream::unfold(subscription, |mut subscription| async move {
                    subscription.woken().await;
                    subscription.take();
                    Some((Ok(()), subscription))
                }))
                .boxed(),
            Err(error) => futures::stream::once(async { Err(error) }).boxed(),
        })
        .boxed()
}

/// The table as a read serves it: each reference's natural key, the fields its marks add, and
/// the record's home and name before its key.
fn described(source: &Table) -> Table {
    let mut table = source.with_natural_references().with_read_fields();
    let mut key = vec![ColumnDef::new("resource.home", ColumnType::Text, false), ColumnDef::new("resource.name", ColumnType::Text, false)];
    for column in &mut key {
        column.add_role("key");
    }
    key.extend(table.key);
    table.key = key;
    table
}

fn read_records(service: &Service, name: &str, subject: Option<&SubjectTable>, query: &Query) -> Result<(u64, Vec<Row>), String> {
    let views = Views::of(&service.store()).map_err(|error| error.to_string())?;
    let read = views.read().map_err(|error| error.to_string())?;
    let kinds = views.kinds();
    let (set, at) =
        kinds.iter().find_map(|set| Some((set, set.tables.iter().position(|table| table.name == name)?))).ok_or("unknown table")?;
    let source = &set.tables[at];
    let table = described(source);
    let readable = table.readable();
    let withdrawn = withdrawn(source)?;
    let retired = match query.retired {
        Retired::Skip => retired(set)?,
        Retired::Read => None,
    };
    let reader = Reader { read: &read, here: service.home(), kinds, source, table: &table };
    let mut rows = Gathered::new(name, query);
    let mut records = 0;
    for (home, record, held) in read.every_held(set.code) {
        let stored = read.rows(set.code, held).map_err(|error| error.to_string())?;
        if retired.as_ref().is_some_and(|(column, code)| stored.tables[0].first().is_none_or(|root| !listed(&root.values[*column], code))) {
            continue;
        }
        records += 1;
        for row in &stored.tables[at] {
            // A withdrawn row is read as the store reads it: kept only while its flag is false.
            if withdrawn.iter().any(|column| row.values[*column] != Cell::Int(0)) {
                continue;
            }
            let row = wire(reader.cells(home, record, &stored, row)?, &readable)?;
            // Addressed before it is filtered: the filter may read the derived address.
            rows.push(match subject {
                Some(_) => {
                    let source = Value::Object(row.clone().into_iter().collect());
                    addressed(row, subject, &source)
                }
                None => row,
            });
        }
    }
    flotilla_schema::reads::read(&set.kind, ReadShape::WholeKind);
    flotilla_schema::reads::rows(&set.kind, records);
    Ok((read.watermarks().values().sum(), rows.rows()))
}

/// Whether a record whose state column holds `value` is listed, its kind's retired state `code`:
/// as the store compares them, a record whose state is null is not listed either.
fn listed(value: &Cell, code: &str) -> bool {
    !matches!(value, Cell::Null) && *value != Cell::Text(code.to_owned())
}

/// The boolean columns of `source` its [`Described::Withdrawn`] marks name.
fn withdrawn(source: &Table) -> Result<Vec<usize>, String> {
    source
        .described
        .iter()
        .filter_map(|mark| match *mark {
            Described::Withdrawn { column } => Some(column),
            _ => None,
        })
        .map(|column| {
            source
                .columns
                .iter()
                .position(|stored| stored.name == column && stored.ty == ColumnType::Bool)
                .ok_or_else(|| format!("withdrawn rows' boolean column {column}"))
        })
        .collect()
}

/// The root column and code of `set`'s [`Described::Retired`] state, when it has one.
fn retired(set: &TableSet) -> Result<Option<(usize, String)>, String> {
    let root = &set.tables[0];
    let Some((column, state)) = root.described.iter().find_map(|mark| match *mark {
        Described::Retired { column, state } => Some((column, state)),
        _ => None,
    }) else {
        return Ok(None);
    };
    root.columns
        .iter()
        .enumerate()
        .find(|(_, stored)| stored.name == column)
        .and_then(|(at, stored)| Some((at, stored.categories.iter().find(|(_, name)| name == state)?.0.clone())))
        .map(Some)
        .ok_or_else(|| format!("retired records' state {state} of column {column}"))
}

/// One table's rows, as a read serves them.
struct Reader<'a> {
    read: &'a ViewRead,
    /// The home reading, whose own copy of a joined record it takes.
    here: &'a str,
    kinds: &'a KindRegistry,
    source: &'a Table,
    /// The source as [`described`].
    table: &'a Table,
}

impl Reader<'_> {
    /// `row` of record `name` homed at `home`, whose rows are `stored`: each column of the read.
    fn cells(&self, home: &str, name: &str, stored: &Rows, row: &flotilla_schema::Row) -> Result<BTreeMap<String, Cell>, String> {
        let mut cells =
            BTreeMap::from([("resource.home".to_owned(), Cell::Text(home.into())), ("resource.name".to_owned(), Cell::Text(name.into()))]);
        for column in self.table.key.iter().skip(2).chain(&self.table.columns) {
            let value = if let Some((original, value)) = self.stored(row, &column.name) {
                match (&original.ty, value) {
                    (_, Cell::Null) => Cell::Null,
                    (ColumnType::Ref, Cell::Ref(target)) => Cell::Text(target.name.clone()),
                    (ColumnType::Frozen, Cell::Object(hash)) => {
                        stored.objects.get(hash).map_or(Cell::Null, |bytes| Cell::Blob(bytes.clone()))
                    }
                    (ColumnType::Code(_), Cell::Text(code)) if !original.categories.is_empty() => original
                        .categories
                        .iter()
                        .find(|(stored, _)| stored == code)
                        .map_or(Cell::Null, |(_, named)| Cell::Text(named.clone())),
                    (_, value) => value.clone(),
                }
            } else if let Some(value) = self.read_field(home, name, &column.name, &cells)? {
                value
            } else if let Some(reference) = column.name.strip_suffix(".home") {
                self.target(row, reference).map_or(Cell::Null, |target| Cell::Text(target.home.clone()))
            } else if let Some(reference) = column.name.strip_suffix(".kind") {
                self.target(row, reference).map_or(Cell::Null, |target| Cell::Text(target.kind.as_str().to_owned()))
            } else {
                return Err("unknown reference component".into());
            };
            cells.insert(column.name.clone(), value);
        }
        Ok(cells)
    }

    /// The source column `name` and its value in `row`.
    fn stored<'r>(&self, row: &'r flotilla_schema::Row, name: &str) -> Option<(&ColumnDef, &'r Cell)> {
        let key = self.source.key.iter().position(|column| column.name == name).map(|at| (&self.source.key[at], &row.key[at]));
        key.or_else(|| {
            self.source.columns.iter().position(|column| column.name == name).map(|at| (&self.source.columns[at], &row.values[at]))
        })
    }

    /// The record reference column `name` of `row` names.
    fn target<'r>(&self, row: &'r flotilla_schema::Row, name: &str) -> Option<&'r flotilla_schema::Identity> {
        match self.stored(row, name)? {
            (_, Cell::Ref(target)) => Some(target),
            _ => None,
        }
    }

    /// The value of `field` when one of the source's [`Described::NamedByAddress`],
    /// [`Described::Joined`] or [`Described::Computed`] marks adds it, from the fields before it
    /// in `cells`.
    fn read_field(&self, home: &str, name: &str, field: &str, cells: &BTreeMap<String, Cell>) -> Result<Option<Cell>, String> {
        let unknown = |what: &str| format!("{what} of read field {field}");
        for mark in &self.source.described {
            match *mark {
                Described::Joined { table, on, columns } => {
                    let Some((_, column)) = columns.iter().find(|(joined, _)| *joined == field) else { continue };
                    let (set, at, stored) = self
                        .kinds
                        .iter()
                        .find_map(|set| {
                            let joined = set.tables.iter().find(|candidate| candidate.name == table && candidate.parent.is_none())?;
                            let at = joined.columns.iter().position(|stored| stored.name == *column)?;
                            Some((set, at, &joined.columns[at]))
                        })
                        .ok_or_else(|| unknown("joined column"))?;
                    if !matches!(stored.ty, ColumnType::Text | ColumnType::Interned(_) | ColumnType::Ref | ColumnType::Code(_)) {
                        return Err(unknown("joined text, reference or enum column"));
                    }
                    // One that does not read adds no field; [`UNREADABLE`] lists it.
                    let held = |name: &str, home: &str| self.read.held(set.code, name, home).ok().flatten();
                    let records: Vec<_> = match on {
                        None => held(name, home).into_iter().collect(),
                        Some(on) => match cells.get(on).ok_or_else(|| unknown("earlier field"))? {
                            Cell::Text(on) | Cell::Str(on) => match held(on, self.here) {
                                Some(own) => vec![own],
                                None if self.read.unreadable(set.code, on, self.here).is_some() => Vec::new(),
                                None => self.read.homes().filter_map(|home| held(on, home)).collect(),
                            },
                            _ => Vec::new(),
                        },
                    };
                    // A fact of a record the row names is absent while several other homes hold one.
                    let [held] = records.as_slice() else { return Ok(Some(Cell::Null)) };
                    let rows = self.read.rows(set.code, held).map_err(|error| error.to_string())?;
                    let value = rows.tables[0].first().map_or(Cell::Null, |root| root.values[at].clone());
                    return Ok(Some(match value {
                        Cell::Ref(target) => Cell::Text(target.name),
                        Cell::Text(code) if !stored.categories.is_empty() => stored
                            .categories
                            .iter()
                            .find(|(value, _)| *value == code)
                            .map_or(Cell::Null, |(_, named)| Cell::Text(named.clone())),
                        value => value,
                    }));
                }
                Described::NamedByAddress { column } if column == field => return Ok(Some(Cell::Text(name.into()))),
                Described::Computed { column, parts } if column == field => return computed(parts, cells).map(Some),
                _ => {}
            }
        }
        Ok(None)
    }
}

/// The text `parts` make, from the fields before them in `cells`: absent when any part is.
fn computed(parts: &[Part], cells: &BTreeMap<String, Cell>) -> Result<Cell, String> {
    let field = |field: &str| cells.get(field).ok_or_else(|| format!("earlier field {field} of a read field"));
    let mut text = String::new();
    for part in parts {
        let piece = match *part {
            Part::Text(piece) => Some(piece.to_owned()),
            Part::Present(present) => (*field(present)? != Cell::Null).then(String::new),
            Part::Absent(absent) => (*field(absent)? == Cell::Null).then(String::new),
            Part::Unless { field: from, parts } => match field(from)? {
                Cell::Null => textual(&computed(parts, cells)?),
                _ => Some(String::new()),
            },
            Part::Otherwise { field: from, parts } => match textual(field(from)?) {
                Some(piece) => Some(piece),
                None => textual(&computed(parts, cells)?),
            },
            Part::Reference(from) => textual(field(from)?).map(|address| reference(&address)),
            Part::Case { field: from, cases } => {
                textual(field(from)?).and_then(|value| cases.iter().find(|(case, _)| *case == value).map(|(_, piece)| (*piece).to_owned()))
            }
            Part::Seat { project, convoy, role } => {
                let parts = (textual(field(project)?), textual(field(convoy)?), textual(field(role)?));
                let (Some(project), Some(convoy), Some(role)) = parts else { return Ok(Cell::Null) };
                let seat = project.parse().ok().and_then(|project| seat_address(&project, &convoy, &role).ok());
                seat.map(|seat| seat.to_string())
            }
            Part::TrimEnd { field: from, suffix } => textual(field(from)?).map(|value| value.trim_end_matches(suffix).to_owned()),
            Part::Field { field: from, after, until } => textual(field(from)?).and_then(|value| {
                let value = value.strip_prefix(after)?;
                Some(until.and_then(|until| value.split_once(until)).map_or(value, |(before, _)| before).to_owned())
            }),
        };
        let Some(piece) = piece else { return Ok(Cell::Null) };
        text.push_str(&piece);
    }
    Ok(Cell::Text(text))
}

/// `cell` as text a computed field joins; none for null.
fn textual(cell: &Cell) -> Option<String> {
    match cell {
        Cell::Null => None,
        Cell::Int(value) => Some(value.to_string()),
        Cell::Text(text) | Cell::Str(text) => Some(text.clone()),
        Cell::Blob(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Cell::Ref(target) => Some(target.name.clone()),
        Cell::Object(_) => None,
    }
}

/// The [`Part::Reference`] of `address`: its forge reference when it names a change request or an
/// issue, else the address itself.
fn reference(address: &str) -> String {
    let forge = address.strip_prefix("forge:").and_then(|_| address.split_once("/repo:")).and_then(|(_, rest)| rest.split_once('/'));
    if let Some((repo, tail)) = forge.filter(|(_, tail)| !tail.contains('/')) {
        let repo = repo.replace("%2F", "/");
        if let Some(number) = tail.strip_prefix("cr:") {
            return format!("{repo}!{number}");
        }
        if let Some(number) = tail.strip_prefix("issue:") {
            return format!("{repo}#{number}");
        }
    }
    address.to_owned()
}

/// `cells` as the rows wire carries them, each column's value by its type in `table`.
fn wire(cells: BTreeMap<String, Cell>, table: &Table) -> Result<Row, String> {
    let columns: BTreeMap<_, _> = table.key.iter().chain(&table.columns).map(|column| (column.name.as_str(), &column.ty)).collect();
    cells
        .into_iter()
        .map(|(name, value)| {
            let value = match value {
                Cell::Null => Value::Null,
                Cell::Int(value) => match columns[name.as_str()] {
                    ColumnType::Bool => json!(value != 0),
                    ColumnType::Timestamp => json!(flotilla_schema::Timestamp(value).to_datetime().map(|time| time.to_rfc3339())),
                    _ => json!(value),
                },
                Cell::Text(value) | Cell::Str(value) => json!(value),
                Cell::Blob(bytes) => match columns[name.as_str()] {
                    ColumnType::Cbor | ColumnType::Frozen => {
                        crate::cbor_json::cbor_to_json(&bytes, &Default::default()).map_err(|error| error.to_string())?
                    }
                    _ => {
                        use base64::Engine;
                        json!(base64::engine::general_purpose::STANDARD.encode(bytes))
                    }
                },
                _ => return Err("unresolved local value".into()),
            };
            Ok((name, value))
        })
        .collect()
}

/// A kind's log, which only the store holds: `query`'s filter and limit applied in SQLite.
fn read_log(service: &Service, name: &str, query: &Query) -> Result<(u64, Vec<Row>), String> {
    let result =
        service.with_reader(|store| store.log_read(name, query.filter.as_ref(), query.limit + 1)).map_err(|error| error.to_string())?;
    let rows = result.rows.into_iter().map(|row| wire(row, &result.descriptor)).collect::<Result<Vec<_>, _>>()?;
    Ok((result.sequence, rows))
}
