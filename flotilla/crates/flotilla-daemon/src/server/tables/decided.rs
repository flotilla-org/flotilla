//! The engine's tables, read in place from the packed records the store holds: a row's columns are
//! taken from its record as they are asked for, and nothing of it is kept. Every store operation
//! runs on blocking workers.
use super::{
    row::{Cells, Field, Place, Shape, SortValue},
    Retired, SubjectTable, Table,
};
use flotilla_engine_store::{
    store::{Earlier, Kept, MemoryHeld, MemoryReading, MemoryRow, Store, StoreError},
    stream::Service,
    views::{Subscription, ViewRead, Views},
};
use flotilla_provisioning::engine::reads::unreadable_of;
use flotilla_resources::{convoy::engine::seat_address, unreadable::UnreadableRecord};
use flotilla_schema::{
    held_code,
    read::{EngineRead, RowCells},
    reads::{self, caller, within, ReadShape},
    Cell, ColumnDef, ColumnType, Described, EqCells, KindCode, KindRegistry, Layout, Part, RecordName, TableSet, Value as Stored,
};
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    cell::Cell as Flag,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// The caller the table routes' reads count for.
const TABLE_ROUTES: &str = "table routes";

/// `op`, its reads counted for the table routes.
pub(super) fn within_routes<T>(op: impl FnOnce() -> T) -> T {
    within(&caller(TABLE_ROUTES), op)
}

/// `op` on a blocking worker, its reads counted for the table routes.
pub(super) async fn off_runtime<T: Send + 'static>(op: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(move || within_routes(op)).await.map_err(|error| error.to_string())
}

/// `op` over the store, for what only the log holds.
pub(super) async fn blocking<T: Send + 'static>(
    service: &Arc<Service>,
    op: impl FnOnce(&mut Store) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, String> {
    let service = Arc::clone(service);
    off_runtime(move || service.with_reader(op)).await?.map_err(|error| error.to_string())
}

fn views(service: &Service) -> Result<Views, String> {
    Views::of(&service.store()).map_err(|error| error.to_string())
}

/// `op` over the views of `service`'s log.
async fn viewed<T: Send + 'static>(
    service: &Arc<Service>,
    op: impl FnOnce(&Views) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let service = Arc::clone(service);
    off_runtime(move || op(&views(&service)?)).await?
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

/// The [`UNREADABLE`] rows, and the position they are read at. Blocking.
pub(super) fn read_unreadable(service: &Service) -> Result<(Vec<UnreadableRecord>, u64), String> {
    let views = views(service)?;
    let read = views.read().map_err(|error| error.to_string())?;
    let kinds: Vec<_> = views.kinds().iter().map(|set| set.code).collect();
    Ok((unreadable_of(&read, &kinds), read.watermarks().values().sum()))
}

/// One [`UNREADABLE`] row.
pub(super) struct Unread<'a> {
    pub record: &'a UnreadableRecord,
    pub shape: &'a Shape,
}

impl Cells for Unread<'_> {
    fn field(&self, at: usize) -> Result<Field<'_>, String> {
        let UnreadableRecord { kind, name, home, column, value, reason, created_at, .. } = self.record;
        let text = |text: &str| Field::Text(Cow::Owned(text.to_owned()));
        Ok(match self.shape.name(at) {
            "resource.home" => Field::Text(home.into()),
            "resource.name" => Field::Text(name.into()),
            "kind" => Field::Text(kind.into()),
            "column" => column.as_deref().map_or(Field::Null, text),
            "value" => value.as_deref().map_or(Field::Null, text),
            "reason" => Field::Text(reason.into()),
            "created_at" => created_at.map_or(Field::Null, |at| Field::Time(at.timestamp_micros())),
            other => return Err(format!("unknown column {other}")),
        })
    }
}

/// The kind whose tables, or log, include table `name`. Blocking.
pub(super) fn kind_of(service: &Service, name: &str) -> Result<Option<TableSet>, String> {
    if name == UNREADABLE {
        return Ok(Some(unreadable_description()));
    }
    Ok(owner(views(service)?.kinds(), name).cloned())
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

/// Wakes once the views have taken a write of a kind the table of `plan` reads, or, with none, of
/// any kind. Blocking.
pub(super) fn subscribe(service: &Service, plan: Option<&Plan>) -> Result<Subscription, String> {
    let views = views(service)?;
    Ok(match plan {
        Some(plan) => views.subscribe(plan.kinds()),
        None => views.subscribe(views.kinds().iter().map(|set| set.code)),
    })
}

/// How a stored column's cell is read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum As {
    /// As it is: text, or a whole number, or a code's own text.
    Is,
    Bool,
    Time,
    /// The readable name of the code it holds.
    Named(Vec<(String, String)>),
    Document,
    /// The document its hash names.
    Frozen,
    Blob,
}

impl As {
    fn of(column: &ColumnDef) -> Self {
        match &column.ty {
            ColumnType::Bool => Self::Bool,
            ColumnType::Timestamp => Self::Time,
            ColumnType::Code(_) if !column.categories.is_empty() => Self::Named(column.categories.clone()),
            ColumnType::Cbor => Self::Document,
            ColumnType::Frozen => Self::Frozen,
            ColumnType::Blob => Self::Blob,
            _ => Self::Is,
        }
    }

    fn read<'a>(&self, cell: Cell<'a>, documents: &MemoryReading<'_>) -> Result<Field<'a>, String> {
        let owned = |text: &str| Field::Text(Cow::Owned(text.to_owned()));
        let named = |names: &[(String, String)], code: &str| {
            names.iter().find(|(stored, _)| stored == code).map_or(Field::Null, |(_, name)| owned(name))
        };
        Ok(match (self, cell) {
            (_, Cell::Null) => Field::Null,
            (Self::Bool, Cell::Int(value)) => Field::Bool(value != 0),
            (Self::Time, Cell::Int(value)) => Field::Time(value),
            (_, Cell::Int(value)) => Field::Int(value),
            (Self::Named(names), Cell::Code(tag)) => named(names, held_code(tag).as_str()),
            (Self::Named(names), Cell::Text(code)) => named(names, code),
            (_, Cell::Code(tag)) => owned(held_code(tag).as_str()),
            (_, Cell::Text(text) | Cell::Str(text)) => Field::Text(text.into()),
            (_, Cell::Ref(target)) => Field::Text(target.name.into()),
            (Self::Document | Self::Frozen, Cell::Blob(bytes)) => Field::Document(bytes.into()),
            (_, Cell::Blob(bytes)) => Field::Blob(bytes.into()),
            (_, Cell::Object(hash)) => {
                let document = documents.document(hash).map_err(|error| error.to_string())?;
                document.map_or(Field::Null, |bytes| Field::Document(bytes.into()))
            }
        })
    }
}

/// Which cell of a stored row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Key(usize),
    Value(usize),
}

impl At {
    fn cell<'a>(self, row: MemoryRow<'a>) -> Cell<'a> {
        match self {
            At::Key(at) => RowCells::key(&row, at),
            At::Value(at) => RowCells::value(&row, at),
        }
        .unwrap_or(Cell::Null)
    }
}

/// Where a served column comes from.
#[derive(Debug, Clone, PartialEq)]
enum Column {
    Home,
    Name,
    Stored(At, As),
    /// The home, or the kind, of the record a reference names.
    TargetHome(At),
    TargetKind(At),
    /// Column `.1` of the record join `.0` finds.
    Joined(usize, usize, As),
    Computed(&'static [Part]),
    /// The address of the subject the row is about.
    Address,
    /// One that cannot be read, and why.
    Refused(String),
}

/// A record whose columns a row shows as its own ([`Described::Joined`]).
#[derive(Debug, Clone, PartialEq)]
struct Join {
    kind: KindCode,
    /// The column holding the joined record's name; none where it is named and homed as the row's.
    on: Option<usize>,
    /// How a changed record's rows are found.
    finder: Finder,
}

/// How the records that join a changed one are found, without passing over the table.
#[derive(Debug, Clone, PartialEq)]
enum Finder {
    /// The one named and homed as it.
    Same,
    /// Those `index` holds under its name after `after`, as `cell` holds it.
    Index { index: String, after: &'static str, cell: Indexed },
    /// Those whose own name begins with its name between `after` and `until`.
    Name { after: &'static str, until: char },
    /// No index or key finds them: the column joined on.
    None(String),
}

/// How an indexed column holds a joined record's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Indexed {
    /// In a reference to a record of this kind.
    Reference(KindCode),
    Interned,
    Text,
}

/// How a table of the engine's store is read from its kind's records.
#[derive(Debug, Clone)]
pub(super) struct Plan {
    kind: KindCode,
    kind_name: String,
    /// Which of the kind's tables it is; the root is 0.
    table: usize,
    columns: Vec<Column>,
    joins: Vec<Join>,
    /// The boolean columns that say a row is withdrawn.
    withdrawn: Vec<usize>,
    /// The root's state column, and the code its retired records hold there.
    retired: Option<(usize, String)>,
    subject: Option<SubjectTable>,
}

impl PartialEq for Plan {
    fn eq(&self, other: &Self) -> bool {
        let subject = |plan: &Self| plan.subject.map(|subject| (subject.kind, subject.table, subject.address as usize));
        (self.kind, &self.kind_name, self.table, &self.columns) == (other.kind, &other.kind_name, other.table, &other.columns)
            && (&self.joins, &self.withdrawn, &self.retired) == (&other.joins, &other.withdrawn, &other.retired)
            && subject(self) == subject(other)
    }
}

/// How `served`, a table of the engine's store as it is described, is read from the store; none for
/// one that is not read from one kind's records. Blocking.
pub(super) fn plan(service: &Service, served: &Table, subject: Option<SubjectTable>) -> Result<Option<Plan>, String> {
    let views = views(service)?;
    let kinds = views.kinds();
    let Some((set, at)) = kinds.iter().find_map(|set| Some((set, set.tables.iter().position(|table| table.name == served.name)?))) else {
        return Ok(None);
    };
    Plan::of(kinds, set, at, served, subject).map(Some)
}

impl Plan {
    fn of(kinds: &KindRegistry, set: &TableSet, table: usize, served: &Table, subject: Option<SubjectTable>) -> Result<Self, String> {
        let source = &set.tables[table];
        let names: Vec<&str> = served.key.iter().chain(&served.columns).map(|column| column.name.as_str()).collect();
        let place = |name: &str| names.iter().position(|column| *column == name);
        let mut joins = Vec::new();
        let mut columns = vec![Column::Home, Column::Name];
        for name in names.iter().skip(2) {
            let column = match stored(source, name) {
                Some((at, column)) => Column::Stored(at, As::of(column)),
                None => match marked(kinds, set, source, name, &place, &mut joins) {
                    Some(column) => column,
                    None if *name == super::ADDRESS && subject.is_some() => Column::Address,
                    None => {
                        let target = |suffix: &str| stored(source, name.strip_suffix(suffix)?).map(|(at, _)| at);
                        match (target(".home"), target(".kind")) {
                            (Some(at), _) => Column::TargetHome(at),
                            (_, Some(at)) => Column::TargetKind(at),
                            _ => Column::Refused(format!("unknown reference component {name}")),
                        }
                    }
                },
            };
            columns.push(column);
        }
        let plan = Self {
            kind: set.code,
            kind_name: set.kind.clone(),
            table,
            columns,
            joins,
            withdrawn: withdrawn(source)?,
            retired: retired(set)?,
            subject,
        };
        Ok(plan)
    }

    /// The kinds whose records its rows are read from.
    pub(super) fn kinds(&self) -> BTreeSet<KindCode> {
        std::iter::once(self.kind).chain(self.joins.iter().map(|join| join.kind)).collect()
    }

    /// Whether each record is one row, keyed by its home and name.
    pub(super) fn is_root(&self) -> bool {
        self.table == 0
    }

    /// Refused where a joined record's change finds no row, naming the column no index serves.
    pub(super) fn followed(&self) -> Result<(), String> {
        let unfound = self.joins.iter().find_map(|join| match &join.finder {
            Finder::None(on) => Some(on),
            _ => None,
        });
        unfound.map_or(Ok(()), |on| Err(format!("a watch needs an index of {} by {on}, which its rows join on", self.kind_name)))
    }
}

/// The stored column `name` of `source`, and where its cell is.
fn stored<'t>(source: &'t Table, name: &str) -> Option<(At, &'t ColumnDef)> {
    let key = source.key.iter().position(|column| column.name == name).map(|at| (At::Key(at), &source.key[at]));
    key.or_else(|| source.columns.iter().position(|column| column.name == name).map(|at| (At::Value(at), &source.columns[at])))
}

/// The column a [`Described::NamedByAddress`], [`Described::Joined`] or [`Described::Computed`] mark
/// of `source` adds as `name`.
fn marked(
    kinds: &KindRegistry,
    set: &TableSet,
    source: &Table,
    name: &str,
    place: &dyn Fn(&str) -> Option<usize>,
    joins: &mut Vec<Join>,
) -> Option<Column> {
    source.described.iter().find_map(|mark| match *mark {
        Described::NamedByAddress { column } if column == name => Some(Column::Name),
        Described::Computed { column, parts } if column == name => Some(Column::Computed(parts)),
        Described::Joined { table, on, columns } => {
            let (_, column) = columns.iter().find(|(joined, _)| *joined == name)?;
            let refused = |what: &str| Some(Column::Refused(format!("{what} of read field {name}")));
            let joined = kinds.iter().find_map(|set| {
                let table = set.tables.iter().find(|candidate| candidate.name == table && candidate.parent.is_none())?;
                let at = table.columns.iter().position(|stored| stored.name == *column)?;
                Some((set.code, at, &table.columns[at]))
            });
            let Some((kind, at, stored)) = joined else { return refused("joined column") };
            if !matches!(stored.ty, ColumnType::Text | ColumnType::Interned(_) | ColumnType::Ref | ColumnType::Code(_)) {
                return refused("joined text, reference or enum column");
            }
            let on = match on.map(|on| (on, place(on))) {
                None => None,
                Some((on, Some(at))) => Some((on, at)),
                Some((_, None)) => return refused("earlier field"),
            };
            let finder = on.map_or(Finder::Same, |(on, _)| finder(set, source, on, kind));
            let join = Join { kind, on: on.map(|(_, at)| at), finder };
            let held = joins.iter().position(|held| *held == join).unwrap_or_else(|| {
                joins.push(join);
                joins.len() - 1
            });
            Some(Column::Joined(held, at, As::of(stored)))
        }
        _ => None,
    })
}

/// How the rows of `source`, a table of `set`, that join a record of `joined` by their column `on` are
/// found.
fn finder(set: &TableSet, source: &Table, on: &str, joined: KindCode) -> Finder {
    let none = || Finder::None(on.to_owned());
    if source.parent.is_some() {
        return none();
    }
    // What `on` holds, as the stored column or the name it is read from, and what surrounds it there.
    let computed = source.described.iter().find_map(|mark| match *mark {
        Described::Computed { column, parts: [Part::Field { field, after, until }] } if column == on => Some((*field, *after, *until)),
        _ => None,
    });
    let (column, after, until) = computed.unwrap_or((on, "", None));
    let by_name = source.described.iter().any(|mark| matches!(*mark, Described::NamedByAddress { column: named } if named == column));
    if by_name {
        return until.map_or_else(none, |until| Finder::Name { after, until });
    }
    let Some((At::Value(_), held)) = stored(source, column) else { return none() };
    // An index that leaves out only the rows whose column is absent holds every row that joins.
    let index = set.indexes.iter().find(|index| {
        let whole =
            index.predicate.iter().all(|term| matches!(term, flotilla_schema::Condition::NotNull { column: held } if held == column));
        index.table == source.name && whole && index.eq.first().is_some_and(|first| first == column)
    });
    match index {
        Some(index) if until.is_none() => {
            let cell = match held.ty {
                ColumnType::Ref => Indexed::Reference(joined),
                ColumnType::Interned(_) => Indexed::Interned,
                _ => Indexed::Text,
            };
            Finder::Index { index: index.name.clone(), after, cell }
        }
        _ => none(),
    }
}

/// Whether a record whose state column holds `value` is listed, its kind's retired state `code`:
/// one whose state is null is not listed either.
fn listed(value: Cell<'_>, code: &str) -> bool {
    match value {
        Cell::Null => false,
        Cell::Code(tag) => held_code(tag).as_str() != code,
        Cell::Text(text) => text != code,
        _ => true,
    }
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

/// The store as of one moment, for the rows of one table.
pub(super) struct State {
    kept: Kept,
    /// What this build cannot decode of it: no older than `kept`.
    views: ViewRead,
    kinds: Views,
    here: String,
}

/// Where a record's first change after a watch's position was written: 0 for one of a home it had not
/// read.
#[derive(Default)]
pub(super) struct Changed(BTreeMap<KindCode, BTreeMap<String, BTreeMap<String, u64>>>);

impl Changed {
    fn note(&mut self, kind: KindCode, home: &str, name: &str, position: u64) {
        let homes = self.0.entry(kind).or_default();
        if !homes.contains_key(home) {
            homes.insert(home.to_owned(), BTreeMap::new());
        }
        homes.get_mut(home).expect("its home").entry(name.to_owned()).or_insert(position);
    }

    fn position(&self, record: RecordName<'_>) -> Option<u64> {
        self.0.get(&record.kind)?.get(record.home)?.get(record.name).copied()
    }
}

/// A moment the records are read as of: the state's own, or a watch's earlier position.
#[derive(Clone, Copy)]
struct Moment<'a> {
    changed: Option<&'a Changed>,
    /// Set once a record's earlier contents are asked for and are no longer kept.
    lost: &'a Flag<bool>,
}

/// What a name finds at one home.
enum Found<'a> {
    Held(MemoryHeld<'a>),
    /// Held, and this build cannot decode it.
    Unreadable,
    Absent,
}

/// What a watch's position leaves to read.
pub(super) enum Since {
    /// Nothing changed that its rows are read from.
    Same,
    /// The records whose rows may have changed, by home and name, and what changed.
    Changed(BTreeSet<(String, String)>, Changed),
    /// The log no longer reaches back to the position, and why.
    Expired(String),
}

impl State {
    /// The store now. Blocking.
    pub(super) fn now(service: &Service) -> Result<Self, String> {
        let views = views(service)?;
        let kept = service.store().keep();
        // Read after the state is taken, so each record is either as this read holds it or written
        // since, which the write's own wake tells.
        let read = views.read().map_err(|error| error.to_string())?;
        Ok(Self { kept, views: read, kinds: views, here: service.home().to_owned() })
    }

    /// Each home's position.
    pub(super) fn positions(&self) -> BTreeMap<String, u64> {
        self.kept.positions().map(|(home, position)| (home.to_string(), position)).collect()
    }

    fn find<'a>(&'a self, moment: Moment<'_>, record: RecordName<'_>) -> Result<Found<'a>, String> {
        let reading = self.kept.in_place();
        let Some(position) = moment.changed.and_then(|changed| changed.position(record)) else {
            let Some(held) = reading.lookup(record) else { return Ok(Found::Absent) };
            return Ok(if self.decodes(&reading, &held) { Found::Held(held) } else { Found::Unreadable });
        };
        if position == 0 {
            return Ok(Found::Absent);
        }
        match reading.before(record.kind, record.home, position) {
            Earlier::Unknown => {
                moment.lost.set(true);
                Ok(Found::Absent)
            }
            Earlier::Absent => Ok(Found::Absent),
            // The views hold a record as it is, so whether it was readable is found by decoding it.
            Earlier::Held(held) => {
                let readable = !reading.unread(&held) && {
                    let rows = reading.rows_of(&held).map_err(|error| error.to_string())?;
                    let typed = self.kinds.kinds().typed(record.kind);
                    typed.is_none_or(|typed| (typed.decode)(rows, record.name, held.position()).is_ok())
                };
                Ok(if readable { Found::Held(held) } else { Found::Unreadable })
            }
        }
    }

    /// Whether this build decodes `held`, as the state holds it.
    fn decodes(&self, reading: &MemoryReading<'_>, held: &MemoryHeld<'_>) -> bool {
        let RecordName { kind, name, home } = held.named();
        !reading.unread(held) && self.views.unreadable(kind, name, home).is_none_or(|unread| unread.version != held.position())
    }

    /// The rows `held` has in `shape`'s table, in the order of their keys, each with its place there.
    fn rows_of<'a>(
        &'a self,
        shape: &'a Shape,
        moment: Moment<'a>,
        held: MemoryHeld<'a>,
        retired: Retired,
    ) -> Result<Vec<HeldRow<'a>>, String> {
        let plan = shape.plan.as_ref().expect("a table of the store's records");
        if let (Retired::Skip, Some((column, code))) = (retired, &plan.retired) {
            if held.rows(0).next().is_none_or(|root| !listed(At::Value(*column).cell(root), code)) {
                return Ok(Vec::new());
            }
        }
        let kept = |row: &MemoryRow<'_>| plan.withdrawn.iter().all(|column| At::Value(*column).cell(*row) == Cell::Int(0));
        let rows = held.rows(plan.table).filter(kept).map(|row| HeldRow { state: self, shape, plan, moment, held, row });
        let mut rows: Vec<HeldRow<'a>> = rows.collect();
        if rows.len() > 1 {
            let mut keyed = Vec::with_capacity(rows.len());
            for row in rows {
                let key = shape.keys().skip(2).map(|at| super::row::sort_value(shape, &row, at)).collect::<Result<Vec<_>, _>>()?;
                keyed.push((key, row));
            }
            let order = |a: &[SortValue], b: &[SortValue]| {
                a.iter().zip(b).map(|(a, b)| a.compare(b)).find(|order| order.is_ne()).unwrap_or(std::cmp::Ordering::Equal)
            };
            keyed.sort_by(|(a, _), (b, _)| order(a, b));
            rows = keyed.into_iter().map(|(_, row)| row).collect();
        }
        Ok(rows)
    }

    /// Hands `each` the table's rows in the order of their key, with where each is, until it says it
    /// has enough: from the first record on, from the one `from` is a row of, or from the home and name
    /// `from` begins with.
    pub(super) fn visit(
        &self,
        shape: &Shape,
        retired: Retired,
        from: From<'_>,
        each: &mut dyn FnMut(Place, &dyn Cells) -> Result<bool, String>,
    ) -> Result<(), String> {
        let plan = shape.plan.as_ref().expect("a table of the store's records");
        let reading = self.kept.in_place();
        let lost = Flag::new(false);
        let moment = Moment { changed: None, lost: &lost };
        let start = match from {
            From::Start => None,
            From::After([SortValue::Text(home), SortValue::Text(name), ..]) => Some((&**home, &**name)),
            From::After(_) => None,
            From::Place(place) => reading.by_id(place.record).map(|held| (held.named().home, held.named().name)),
        };
        if let From::Start | From::After(_) = from {
            reads::read(&plan.kind_name, ReadShape::WholeKind);
        }
        let mut records = 0;
        for held in reading.every(plan.kind, start) {
            if !self.decodes(&reading, &held) {
                continue;
            }
            records += 1;
            for (row, cells) in self.rows_of(shape, moment, held, retired)?.iter().enumerate() {
                let place = Place { record: held.id(), row: row as u32 };
                if !each(place, cells)? {
                    reads::rows(&plan.kind_name, records);
                    return Ok(());
                }
            }
        }
        reads::rows(&plan.kind_name, records);
        Ok(())
    }

    /// Hands `each` the row at `place`.
    pub(super) fn at(
        &self,
        shape: &Shape,
        retired: Retired,
        place: Place,
        each: &mut dyn FnMut(&dyn Cells) -> Result<(), String>,
    ) -> Result<(), String> {
        let lost = Flag::new(false);
        let held = self.kept.in_place().by_id(place.record).ok_or("a record left the state it is read from")?;
        let rows = self.rows_of(shape, Moment { changed: None, lost: &lost }, held, retired)?;
        each(rows.get(place.row as usize).ok_or("a row left the state it is read from")?)
    }

    /// The rows record `name` of `home` has in the table: as the state holds it, or as it was before
    /// `changed`. False where its earlier contents, or those of a record it joins, are no longer kept.
    pub(super) fn record(
        &self,
        shape: &Shape,
        retired: Retired,
        (home, name): (&str, &str),
        changed: Option<&Changed>,
        each: &mut dyn FnMut(&dyn Cells) -> Result<(), String>,
    ) -> Result<bool, String> {
        let plan = shape.plan.as_ref().expect("a table of the store's records");
        let lost = Flag::new(false);
        let moment = Moment { changed, lost: &lost };
        reads::read(&plan.kind_name, ReadShape::Keyed);
        if let Found::Held(held) = self.find(moment, RecordName { kind: plan.kind, name, home })? {
            reads::rows(&plan.kind_name, 1);
            for row in &self.rows_of(shape, moment, held, retired)? {
                each(row)?;
            }
        }
        Ok(!lost.get())
    }

    /// The homes whose records are held, this one first.
    pub(super) fn homes(&self) -> Vec<&str> {
        let mut homes: Vec<&str> = self.kept.in_place().homes().collect();
        homes.sort_by_key(|home| *home != self.here);
        homes
    }

    /// What the logs say happened since the positions `at` to the records `shape`'s rows are read from.
    pub(super) fn since(&self, shape: &Shape, at: &BTreeMap<String, u64>) -> Result<Since, String> {
        let plan = shape.plan.as_ref().expect("a table of the store's records");
        let kinds: Vec<KindCode> = plan.kinds().into_iter().collect();
        let (read, reading) = (self.kept.read(), self.kept.in_place());
        if let Some(home) = at.keys().find(|home| !self.kept.positions().any(|(held, _)| **held == ***home)) {
            return Ok(Since::Expired(format!("{home}'s log is no longer held")));
        }
        let mut changed = Changed::default();
        for (home, through) in self.kept.positions() {
            let Some(since) = at.get(&**home).copied() else {
                // A home followed since: each of its records is new.
                for kind in &kinds {
                    for held in reading.every(*kind, Some((home, ""))).take_while(|held| held.named().home == &**home) {
                        changed.note(*kind, home, held.named().name, 0);
                    }
                }
                continue;
            };
            if since > through {
                return Ok(Since::Expired(format!("{home}'s log was reset behind position {since}")));
            }
            if since == through {
                continue;
            }
            let written = read.written(home, &kinds, since, through).map_err(|error| error.to_string())?;
            // Read after the entries: those removed between the two reads raised it.
            let floor = read.resume_floor(home).map_err(|error| error.to_string())?;
            if since < floor {
                return Ok(Since::Expired(format!("{home}'s log no longer reaches back to position {since}")));
            }
            for entry in written {
                changed.note(entry.kind, home, &entry.name, entry.position);
            }
        }
        if changed.0.is_empty() {
            return Ok(Since::Same);
        }
        let mut records = BTreeSet::new();
        for (kind, homes) in &changed.0 {
            for (home, name) in homes.iter().flat_map(|(home, names)| names.keys().map(move |name| (home, name))) {
                if *kind == plan.kind {
                    records.insert((home.clone(), name.clone()));
                }
                for join in plan.joins.iter().filter(|join| join.kind == *kind) {
                    self.joining(plan, &join.finder, home, name, &mut records)?;
                }
            }
        }
        Ok(Since::Changed(records, changed))
    }

    /// Adds to `into` the records whose rows show record `name` of `home`, found by `finder`.
    fn joining(&self, plan: &Plan, finder: &Finder, home: &str, name: &str, into: &mut BTreeSet<(String, String)>) -> Result<(), String> {
        let reading = self.kept.in_place();
        let mut add = |held: MemoryHeld<'_>| {
            let named = held.named();
            into.insert((named.home.to_owned(), named.name.to_owned()));
        };
        match finder {
            Finder::Same => reading.lookup(RecordName { kind: plan.kind, name, home }).into_iter().for_each(add),
            Finder::Index { index, after, cell: Indexed::Reference(target) } => {
                // A reference is indexed with the home it names, and a row joins by the name alone.
                debug_assert!(after.is_empty(), "a reference holds a whole name");
                for home in reading.homes() {
                    let eq = EqCells::from([Cell::Ref(RecordName { kind: *target, name, home })]);
                    for held in reading.indexed(plan.kind, index, eq).map_err(|error| error.to_string())? {
                        add(held.map_err(|error| error.to_string())?);
                    }
                }
            }
            Finder::Index { index, after, cell } => {
                let text = format!("{after}{name}");
                let cell = if *cell == Indexed::Interned { Cell::Str(&text) } else { Cell::Text(&text) };
                for held in reading.indexed(plan.kind, index, EqCells::from([cell])).map_err(|error| error.to_string())? {
                    add(held.map_err(|error| error.to_string())?);
                }
            }
            Finder::Name { after, until } => {
                let prefix = format!("{after}{name}{until}");
                reading.prefixed(plan.kind, &prefix).for_each(&mut add);
                // A name that ends where the joined name does holds nothing after it.
                let whole = &prefix[..prefix.len() - until.len_utf8()];
                for home in reading.homes() {
                    reading.lookup(RecordName { kind: plan.kind, name: whole, home }).into_iter().for_each(&mut add);
                }
            }
            Finder::None(on) => return Err(format!("no index finds the rows that join on {on}")),
        }
        Ok(())
    }

    /// Whether nothing the views name of `shape`'s kinds was written since the positions `at`, and the
    /// positions they are read through.
    pub(super) fn unmoved(service: &Service, shape: &Shape, at: &BTreeMap<String, u64>) -> Result<Option<BTreeMap<String, u64>>, String> {
        let plan = shape.plan.as_ref().expect("a table of the store's records");
        let read = views(service)?.read().map_err(|error| error.to_string())?;
        let kinds: Vec<KindCode> = plan.kinds().into_iter().collect();
        let mut at = at.clone();
        let fresh: Vec<&str> = read.homes().filter(|home| !at.contains_key(*home)).collect();
        if !fresh.is_empty() {
            // A home first written or followed since, whose log may not reach back to its start: what
            // it holds says whether it has anything to tell. Read after the views, so it holds as much.
            let state = Self::now(service)?;
            let reading = state.kept.in_place();
            for home in fresh {
                let holds = |kind: &KindCode| reading.every(*kind, Some((home, ""))).next().is_some_and(|held| held.named().home == home);
                if kinds.iter().any(holds) {
                    return Ok(None);
                }
                at.insert(home.to_owned(), read.watermarks().get(home).copied().unwrap_or(0));
            }
        }
        Ok(read.changed_since(&kinds, &at).ok().filter(|since| since.changed.is_empty()).map(|since| since.through))
    }
}

/// Where a visit starts.
#[derive(Clone, Copy)]
pub(super) enum From<'a> {
    Start,
    /// At the record whose home and name these sort values of the default order begin with.
    After(&'a [SortValue]),
    /// At the record this row is of.
    Place(Place),
}

/// One row of a held record, read in place.
struct HeldRow<'a> {
    state: &'a State,
    shape: &'a Shape,
    plan: &'a Plan,
    moment: Moment<'a>,
    held: MemoryHeld<'a>,
    row: MemoryRow<'a>,
}

impl Cells for HeldRow<'_> {
    fn field(&self, at: usize) -> Result<Field<'_>, String> {
        let RecordName { name, home, .. } = self.held.named();
        Ok(match &self.plan.columns[at] {
            Column::Home => Field::Text(home.into()),
            Column::Name => Field::Text(name.into()),
            Column::Stored(at, how) => how.read(at.cell(self.row), &self.state.kept.in_place())?,
            Column::TargetHome(at) => match at.cell(self.row) {
                Cell::Ref(target) => Field::Text(target.home.into()),
                _ => Field::Null,
            },
            Column::TargetKind(at) => match at.cell(self.row) {
                Cell::Ref(target) => Field::Text(target.kind.as_str().to_owned().into()),
                _ => Field::Null,
            },
            Column::Joined(join, column, how) => {
                let root = self.joined(&self.plan.joins[*join])?.and_then(|held| held.rows(0).next());
                match root {
                    Some(root) => how.read(At::Value(*column).cell(root), &self.state.kept.in_place())?,
                    None => Field::Null,
                }
            }
            Column::Computed(parts) => self.computed(parts)?.map_or(Field::Null, |text| Field::Text(text.into())),
            Column::Address => {
                let subject = self.plan.subject.expect("a subject's table");
                let address = (subject.address)(&|field: &str| self.text(field).ok().flatten());
                address.map_or(Field::Null, |address| Field::Text(address.as_str().to_owned().into()))
            }
            Column::Refused(reason) => return Err(reason.clone()),
        })
    }
}

impl<'a> HeldRow<'a> {
    /// The text of the row's field `name`; none for null.
    fn text(&self, name: &str) -> Result<Option<String>, String> {
        let at = self.shape.place(name).ok_or_else(|| format!("earlier field {name} of a read field"))?;
        Ok(self.field(at)?.text().map(Cow::into_owned))
    }

    /// The record `join` finds: none where it does not read, which [`UNREADABLE`] lists.
    fn joined(&self, join: &Join) -> Result<Option<MemoryHeld<'a>>, String> {
        let find = |name: &str, home: &str| self.state.find(self.moment, RecordName { kind: join.kind, name, home });
        let held = |found: Found<'a>| match found {
            Found::Held(held) => Some(held),
            _ => None,
        };
        let Some(on) = join.on else {
            let RecordName { name, home, .. } = self.held.named();
            return Ok(held(find(name, home)?));
        };
        let on = self.field(on)?;
        let Field::Text(name) = &on else { return Ok(None) };
        match find(name, &self.state.here)? {
            Found::Held(own) => return Ok(Some(own)),
            Found::Unreadable => return Ok(None),
            Found::Absent => {}
        }
        // A fact of a record the row names is absent while several other homes hold one.
        let mut one = None;
        for home in self.state.kept.in_place().homes().filter(|home| *home != self.state.here) {
            if let Some(other) = held(find(name, home)?) {
                if one.replace(other).is_some() {
                    return Ok(None);
                }
            }
        }
        Ok(one)
    }

    /// The text `parts` make, from the row's other fields: absent when any part is.
    fn computed(&self, parts: &[Part]) -> Result<Option<String>, String> {
        let mut text = String::new();
        for part in parts {
            let piece = match *part {
                Part::Text(piece) => Some(piece.to_owned()),
                Part::Present(present) => self.text(present)?.map(|_| String::new()),
                Part::Absent(absent) => self.text(absent)?.is_none().then(String::new),
                Part::Unless { field, parts } => match self.text(field)? {
                    None => self.computed(parts)?,
                    Some(_) => Some(String::new()),
                },
                Part::Otherwise { field, parts } => match self.text(field)? {
                    Some(piece) => Some(piece),
                    None => self.computed(parts)?,
                },
                Part::Reference(field) => self.text(field)?.map(|address| reference(&address)),
                Part::Case { field, cases } => {
                    self.text(field)?.and_then(|value| cases.iter().find(|(case, _)| *case == value).map(|(_, piece)| (*piece).to_owned()))
                }
                Part::Seat { project, convoy, role } => {
                    let (Some(project), Some(convoy), Some(role)) = (self.text(project)?, self.text(convoy)?, self.text(role)?) else {
                        return Ok(None);
                    };
                    let seat = project.parse().ok().and_then(|project| seat_address(&project, &convoy, &role).ok());
                    seat.map(|seat| seat.to_string())
                }
                Part::TrimEnd { field, suffix } => self.text(field)?.map(|value| value.trim_end_matches(suffix).to_owned()),
                Part::Field { field, after, until } => self.text(field)?.and_then(|value| {
                    let value = value.strip_prefix(after)?;
                    Some(until.and_then(|until| value.split_once(until)).map_or(value, |(before, _)| before).to_owned())
                }),
            };
            let Some(piece) = piece else { return Ok(None) };
            text.push_str(&piece);
        }
        Ok(Some(text))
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

/// One row of a kind's log, its values in the order of the table's columns.
pub(super) struct Logged<'a> {
    pub row: &'a [Stored],
    pub shape: &'a Shape,
}

impl Cells for Logged<'_> {
    fn field(&self, at: usize) -> Result<Field<'_>, String> {
        Ok(match (&self.row[at], &self.shape.column(at).ty) {
            (Stored::Null, _) => Field::Null,
            (Stored::Int(value), ColumnType::Timestamp) => Field::Time(*value),
            (Stored::Int(value), _) => Field::Int(*value),
            (Stored::Text(text) | Stored::Str(text), _) => Field::Text(text.into()),
            _ => return Err("unresolved local value".into()),
        })
    }
}
