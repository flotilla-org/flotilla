//! The engine's tables, read in place from the packed records the store holds: a row's columns are
//! taken from its record as they are asked for, and nothing of it is kept. Every store operation
//! runs on blocking workers.
use super::{
    row::{Cells, Field, Place, Shape, SortValue},
    Retired, SubjectTable, Table,
};
use flotilla_engine_store::{
    store::{Earlier, Kept, LogCell, LogRow, MemoryHeld, MemoryReading, MemoryRow, Rebuilt, Store, StoreError, Touched},
    stream::Service,
    views::{Subscription, ViewRead, Views},
};
use flotilla_muster::People;
use flotilla_provisioning::{
    engine::{definitions::forges, reads::unreadable_of},
    stored::definition::ForgeDefinition,
};
use flotilla_resources::{
    address::subject_address,
    convoy::{admission::admitted_subjects, engine::seat_address},
    unreadable::UnreadableRecord,
    ForgeSpec,
};
use flotilla_schema::{
    engine::What,
    held_code,
    read::{thaw, EngineRead, HeldRecord, RowCells},
    reads::{self, caller, within, ReadShape},
    Cell, ColumnDef, ColumnType, Described, EqCells, Kind, KindCode, KindRegistry, Layout, Part, RecordName, TableSet, Value as Stored,
};
use flotilla_state_machines::machines::convoy::AdmissionBytes;
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    cell::{Cell as Flag, OnceCell, RefCell},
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
    set.tables[0]
        .described
        .push(Described::Titled { title: "Unreadable records", holds: "The stored records this version cannot read, and why." });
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
    fn held(&self, at: usize) -> Result<Field<'_>, String> {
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
    let log_of = name.strip_suffix(".log");
    kinds.iter().find(|set| set.tables.iter().any(|table| table.name == name) || log_of == Some(&*set.tables[0].name))
}

/// Every kind with its tables. Blocking.
pub(super) fn list(service: &Service) -> Result<Vec<Value>, String> {
    let views = views(service)?;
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
}

pub(super) fn home(namespace: &str, local: &str) -> String {
    if namespace == "default" {
        local.into()
    } else {
        namespace.into()
    }
}

/// Wakes once the views have taken a write of a kind the table of `shape` reads: its plan's, its
/// log's, or any for [`UNREADABLE`]. Blocking.
pub(super) fn subscribe(service: &Service, shape: &Shape) -> Result<Subscription, String> {
    let views = views(service)?;
    Ok(match (&shape.plan, owner(views.kinds(), &shape.table.name)) {
        (Some(plan), _) => views.subscribe(plan.kinds()),
        (None, Some(set)) => views.subscribe([set.code]),
        (None, None) => views.subscribe(views.kinds().iter().map(|set| set.code)),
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
    /// Who made the record.
    MadeBy,
    /// [`Column::MadeBy`], a person by the name they go by.
    MadeByName,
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
    /// Those `then` finds under the records of `kind` that `first` finds: the column joined on is
    /// itself read from a joined record.
    Through { kind: KindCode, first: Box<Finder>, then: Box<Finder> },
    /// No index or key finds them: the column joined on.
    None(String),
}

impl Finder {
    /// The column no index serves, if any step lacks one.
    fn unserved(&self) -> Option<&str> {
        match self {
            Self::None(on) => Some(on),
            Self::Through { first, then, .. } => first.unserved().or_else(|| then.unserved()),
            _ => None,
        }
    }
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
    started: Option<Started>,
    subject: Option<SubjectTable>,
}

/// Where the rows a [`Described::Started`] mark adds are read from, and which cells they have.
#[derive(Debug, Clone, PartialEq)]
struct Started {
    /// The root's columns holding the document and the version.
    document: usize,
    root_version: usize,
    /// The table's own columns.
    subject: usize,
    source: usize,
    version: usize,
    named: &'static str,
    /// The kind whose records say what address a subject has; none where the store holds no such kind.
    forges: Option<KindCode>,
}

impl PartialEq for Plan {
    fn eq(&self, other: &Self) -> bool {
        let subject = |plan: &Self| plan.subject.map(|subject| (subject.kind, subject.table, subject.address as usize));
        (self.kind, &self.kind_name, self.table, &self.columns) == (other.kind, &other.kind_name, other.table, &other.columns)
            && (&self.joins, &self.withdrawn, &self.retired) == (&other.joins, &other.withdrawn, &other.retired)
            && self.started == other.started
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
                None if table == 0 && *name == super::MADE_BY => Column::MadeBy,
                None if table == 0 && *name == super::MADE_BY_NAME => Column::MadeByName,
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
            started: started(kinds, set, source)?,
            subject,
        };
        Ok(plan)
    }

    /// The kinds whose records its rows are read from.
    pub(super) fn kinds(&self) -> BTreeSet<KindCode> {
        let forges = self.started.iter().filter_map(|started| started.forges);
        std::iter::once(self.kind).chain(self.joins.iter().map(|join| join.kind)).chain(forges).collect()
    }

    /// Whether each record is one row, keyed by its home and name.
    pub(super) fn is_root(&self) -> bool {
        self.table == 0
    }

    /// Whether the table lists the rows of `held`, whose kind may leave out its retired records.
    fn lists(&self, held: &MemoryHeld<'_>, retired: Retired) -> bool {
        match (retired, &self.retired) {
            (Retired::Skip, Some((column, code))) => held.rows(0).next().is_some_and(|root| listed(At::Value(*column).cell(root), code)),
            _ => true,
        }
    }

    /// Whether `line` is neither withdrawn nor of a subject that one of `started` already is.
    fn shows(&self, line: &Line<'_>, started: &[StartedOn]) -> bool {
        let Line::Stored(row) = line else { return true };
        let again = |plan: &Started| {
            let (Cell::Str(subject) | Cell::Text(subject)) = At::Value(plan.subject).cell(*row) else { return false };
            started.iter().any(|on| on.subject == subject)
        };
        self.withdrawn.iter().all(|column| At::Value(*column).cell(*row) == Cell::Int(0)) && !self.started.as_ref().is_some_and(again)
    }

    /// What says how a build reads the table's rows from its records: a position another reading of
    /// them gave says nothing of what this one changed.
    pub(super) fn reading(&self) -> String {
        format!("{:?}", (self.kind, self.table, &self.columns, &self.joins, &self.withdrawn, &self.retired, &self.started))
    }

    /// Refused where a joined record's change finds no row, naming the column no index serves.
    pub(super) fn followed(&self) -> Result<(), String> {
        let unfound = self.joins.iter().find_map(|join| join.finder.unserved());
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
            let finder = on.map_or(Finder::Same, |(on, _)| finder(kinds, set, source, on, kind));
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
fn finder(kinds: &KindRegistry, set: &TableSet, source: &Table, on: &str, joined: KindCode) -> Finder {
    let none = || Finder::None(on.to_owned());
    if source.parent.is_some() {
        return none();
    }
    let through = source.described.iter().find_map(|mark| match *mark {
        Described::Joined { table, on: Some(earlier), columns } => {
            let (_, column) = columns.iter().find(|(shown, _)| *shown == on)?;
            let middle = kinds.iter().find(|set| set.tables[0].name == table)?;
            Some(Finder::Through {
                kind: middle.code,
                first: Box::new(finder(kinds, middle, &middle.tables[0], column, joined)),
                then: Box::new(finder(kinds, set, source, earlier, middle.code)),
            })
        }
        _ => None,
    });
    if let Some(through) = through {
        return through;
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

/// What `source`'s [`Described::Started`] mark adds to its rows, when it has one.
fn started(kinds: &KindRegistry, set: &TableSet, source: &Table) -> Result<Option<Started>, String> {
    let Some((document, root_version, subject, origin, named)) = source.described.iter().find_map(|mark| match *mark {
        Described::Started { document, version, subject, source, named } => Some((document, version, subject, source, named)),
        _ => None,
    }) else {
        return Ok(None);
    };
    let at = |table: &Table, name: &str| {
        let found = table.columns.iter().position(|column| column.name == name);
        found.ok_or_else(|| format!("started rows' column {name} of {}", table.name))
    };
    let forges = ForgeDefinition::CODE;
    Ok(Some(Started {
        document: at(&set.tables[0], document)?,
        root_version: at(&set.tables[0], root_version)?,
        subject: at(source, subject)?,
        source: at(source, origin)?,
        version: at(source, "version")?,
        named,
        forges: kinds.iter().any(|set| set.code == forges).then_some(forges),
    }))
}

/// A subject its record was started on, as a row of its links.
#[derive(Debug, Clone)]
struct StartedOn {
    /// Its key: -1 for the document's first subject, -2 for its second.
    place: i64,
    subject: String,
    version: i64,
}

impl StartedOn {
    /// Its cell of the column at `at`.
    fn cell(&self, plan: &Plan, at: At) -> Field<'_> {
        let started = plan.started.as_ref().expect("a table with started rows");
        match at {
            At::Key(_) => Field::Int(self.place),
            At::Value(at) if at == started.subject => Field::Text(self.subject.as_str().into()),
            At::Value(at) if at == started.source => Field::Text(started.named.into()),
            At::Value(at) if at == started.version => Field::Int(self.version),
            At::Value(at) if plan.withdrawn.contains(&at) => Field::Bool(false),
            At::Value(_) => Field::Null,
        }
    }
}

/// Where a row's own cells are.
#[derive(Clone)]
enum Line<'a> {
    Stored(MemoryRow<'a>),
    Started(StartedOn),
}

/// The store as of one moment, for the rows of one table.
pub(super) struct State {
    kept: Kept,
    /// What this build cannot decode of it: no older than `kept`.
    views: ViewRead,
    kinds: Views,
    here: String,
    people: Arc<People>,
    /// The Forges declared, once a row is read by them.
    forges: OnceCell<Vec<ForgeSpec>>,
}

/// A record by its kind, home and name.
pub(super) type Record = (KindCode, String, String);

fn record_of(named: RecordName<'_>) -> Record {
    (named.kind, named.home.to_owned(), named.name.to_owned())
}

/// The positions of a log whose entries are looked through at once.
const LOOKED: u64 = 8192;

/// What a home's log says it wrote about one record after a watch's position.
#[derive(Debug, Clone, Copy)]
struct Wrote {
    /// The first entry's position: 0 for a record of a home the watch had not read.
    first: u64,
    what: What,
    entries: u64,
    /// Whether the record was made or removed among them.
    whole: bool,
}

/// The records written since a watch's position, and the position of each home.
#[derive(Default)]
pub(super) struct Changed {
    at: BTreeMap<String, u64>,
    records: BTreeMap<KindCode, BTreeMap<String, BTreeMap<String, Wrote>>>,
}

impl Changed {
    fn note(&mut self, kind: KindCode, home: &str, name: &str, (position, what): (u64, What)) {
        let homes = self.records.entry(kind).or_default();
        if !homes.contains_key(home) {
            homes.insert(home.to_owned(), BTreeMap::new());
        }
        let names = homes.get_mut(home).expect("its home");
        let whole = matches!(what, What::Create | What::Delete | What::Expunge);
        match names.get_mut(name) {
            Some(wrote) => {
                wrote.entries += 1;
                wrote.whole |= whole;
            }
            None => drop(names.insert(name.to_owned(), Wrote { first: position, what, entries: 1, whole })),
        }
    }

    fn get(&self, record: RecordName<'_>) -> Option<&Wrote> {
        self.records.get(&record.kind)?.get(record.home)?.get(record.name)
    }
}

/// What was read of single records' own entries, kept while the rows they concern are told.
#[derive(Default)]
pub(super) struct Known {
    /// What the entries since the position set.
    touched: BTreeMap<Record, Touched>,
    /// The record as it was at the position; none where its entries do not say.
    rebuilt: BTreeMap<Record, Option<Rebuilt>>,
    bytes: usize,
}

impl Known {
    /// Records kept at once: enough for those one row is read from, and one many rows join.
    const RECORDS: usize = 64;
    const BYTES: usize = 512 * 1024;

    /// Lets go of what is held once it is more than is kept.
    pub(super) fn trim(&mut self) {
        if self.touched.len() + self.rebuilt.len() > Self::RECORDS || self.bytes > Self::BYTES {
            *self = Self::default();
        }
    }

    /// Reads what `wanted` names from the log.
    pub(super) fn read(&mut self, state: &State, changed: &Changed, wanted: BTreeSet<Want>) -> Result<(), String> {
        let read = state.kept.read();
        for want in wanted {
            let (Want::Touched(record) | Want::Rebuilt(record)) = &want;
            let (kind, home, name) = record;
            let named = RecordName { kind: *kind, name, home };
            let at = changed.at.get(home).copied().unwrap_or(0);
            match &want {
                Want::Touched(record) => {
                    let touched = read.touched(named, at).map_err(|error| error.to_string())?;
                    self.bytes += touched.bytes();
                    self.touched.insert(record.clone(), touched);
                }
                Want::Rebuilt(record) => {
                    let rebuilt = read.rebuilt(named, at).map_err(|error| error.to_string())?;
                    self.bytes += rebuilt.as_ref().map_or(0, Rebuilt::bytes);
                    self.rebuilt.insert(record.clone(), rebuilt);
                }
            }
        }
        Ok(())
    }
}

/// What has to be read of a record's entries before a row can be told.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Want {
    Touched(Record),
    Rebuilt(Record),
}

/// A reading of one record's rows against what was written since a watch's position: either as they
/// are, noting whether anything they are read from was set since, or as they were.
///
/// A row is read as it is now, and each cell it is made of is looked for among those set since. Where
/// none was, every reading of it since the position gave the same: each took the same first cell, so
/// the same second, and so on. So this needs no list of what a column is made from.
pub(super) struct Reread<'a> {
    changed: &'a Changed,
    known: &'a Known,
    /// Whether the rows are read as they were.
    was: bool,
    /// Whether the client holds the rows as they were at the position, and no later.
    exact: bool,
    /// Whether a cell read since [`Reread::start`] was set since the position.
    set: Flag<bool>,
    /// The changed records read.
    met: RefCell<BTreeSet<Record>>,
    wanted: RefCell<BTreeSet<Want>>,
    /// Whether what a record was is not known, and cannot be read.
    lost: Flag<bool>,
}

impl<'a> Reread<'a> {
    pub(super) fn new(changed: &'a Changed, known: &'a Known, was: bool, exact: bool) -> Self {
        Self {
            changed,
            known,
            was,
            exact,
            set: Flag::new(false),
            met: RefCell::default(),
            wanted: RefCell::default(),
            lost: Flag::new(false),
        }
    }

    /// Whether a cell the row was read from was set since the position.
    pub(super) fn set(&self) -> bool {
        self.set.get()
    }

    /// Whether what a record was cannot be known.
    pub(super) fn lost(&self) -> bool {
        self.lost.get()
    }

    /// The changed records read, and what is wanted of the log to know the rest.
    pub(super) fn done(self) -> (BTreeSet<Record>, BTreeSet<Want>) {
        (self.met.into_inner(), self.wanted.into_inner())
    }

    fn want(&self, want: Want) {
        self.wanted.borrow_mut().insert(want);
    }

    /// Notes that the row was read from a cell of `record`.
    fn cell(&self, record: RecordName<'_>, table: usize, key: impl FnOnce() -> Vec<Stored>, column: usize) {
        self.note(record, |touched| touched.column(table, key(), column));
    }

    fn note(&self, record: RecordName<'_>, set: impl FnOnce(&Touched) -> bool) {
        if self.was || self.set.get() || self.changed.get(record).is_none() {
            return;
        }
        if self.known.touched.get(&record_of(record)).is_some_and(set) {
            self.set.set(true);
        }
    }
}

impl Changed {
    /// How many entries since the position are about `records`.
    pub(super) fn entries(&self, records: &BTreeSet<Record>) -> u64 {
        records.iter().filter_map(|(kind, home, name)| self.get(RecordName { kind: *kind, name, home })).map(|wrote| wrote.entries).sum()
    }
}

/// What a name finds at one home.
enum Found<'a> {
    Held(MemoryHeld<'a>),
    /// Held, and this build cannot decode it.
    Unreadable(MemoryHeld<'a>),
    Absent,
}

/// What a record was at a watch's position.
enum Was<'a> {
    Found(Found<'a>),
    /// Its entries have to be read first.
    Wanted,
    Unknown,
}

/// What a watch's position leaves to read.
pub(super) enum Since {
    /// Nothing changed that its rows are read from.
    Same,
    /// The records whose rows may have changed, by home and name, and what changed.
    Changed(BTreeSet<(String, String)>, Changed),
    /// The log does not say all that happened since the position, and why.
    Expired(String),
}

/// A row that is no longer there, by its key.
struct Went<'a> {
    state: &'a State,
    plan: &'a Plan,
    home: &'a str,
    name: &'a str,
    key: &'a [Stored],
}

impl Cells for Went<'_> {
    fn held(&self, at: usize) -> Result<Field<'_>, String> {
        let cell = |at: &At| match at {
            At::Key(at) => self.key.get(*at).map_or(Cell::Null, Cell::from),
            At::Value(_) => Cell::Null,
        };
        Ok(match &self.plan.columns[at] {
            Column::Home => Field::Text(self.home.into()),
            Column::Name => Field::Text(self.name.into()),
            Column::Stored(at @ At::Key(_), how) => how.read(cell(at), &self.state.kept.in_place())?,
            Column::TargetHome(at @ At::Key(_)) => target(cell(at), |target| target.home.into()),
            Column::TargetKind(at @ At::Key(_)) => target(cell(at), |target| target.kind.as_str().to_owned().into()),
            _ => return Err("a row that went is known by its key alone".into()),
        })
    }
}

/// A part of the name of the record `cell` refers to.
fn target<'a>(cell: Cell<'a>, part: impl Fn(RecordName<'a>) -> Cow<'a, str>) -> Field<'a> {
    match cell {
        Cell::Ref(target) => Field::Text(part(target)),
        _ => Field::Null,
    }
}

impl State {
    /// The store now. Blocking.
    pub(super) fn now(service: &Service, people: &Arc<People>) -> Result<Self, String> {
        let views = views(service)?;
        let kept = service.store().keep();
        // Read after the state is taken, so each record is either as this read holds it or written
        // since, which the write's own wake tells.
        let read = views.read().map_err(|error| error.to_string())?;
        Ok(Self { kept, views: read, kinds: views, here: service.home().to_owned(), people: Arc::clone(people), forges: OnceCell::new() })
    }

    /// Each home's position.
    pub(super) fn positions(&self) -> BTreeMap<String, u64> {
        self.kept.positions().map(|(home, position)| (home.to_string(), position)).collect()
    }

    /// Record `record` as it is, or for a reading of what was, as it was at the position.
    fn find<'a>(&'a self, moment: Moment<'a>, record: RecordName<'_>) -> Result<Found<'a>, String> {
        let changed = moment.and_then(|moment| Some((moment, moment.changed.get(record)?)));
        let Some((moment, wrote)) = changed else { return Ok(self.now_as(record)) };
        moment.met.borrow_mut().insert(record_of(record));
        if !moment.was {
            let now = self.now_as(record);
            let unreadable = matches!(now, Found::Unreadable(_));
            if wrote.whole || unreadable || self.freshly_read(moment, record, wrote)? {
                moment.set.set(true);
            }
            return Ok(now);
        }
        Ok(match self.was(moment, record, wrote)? {
            Was::Found(found) => found,
            Was::Wanted => Found::Absent,
            Was::Unknown => {
                moment.lost.set(true);
                Found::Absent
            }
        })
    }

    fn now_as<'a>(&'a self, record: RecordName<'_>) -> Found<'a> {
        let reading = self.kept.in_place();
        let Some(held) = reading.lookup(record) else { return Found::Absent };
        if self.decodes(&reading, &held) {
            Found::Held(held)
        } else {
            Found::Unreadable(held)
        }
    }

    /// Whether `record`, edited since the position, may have been one this build did not decode then,
    /// or since, or its entries no longer say what was set.
    fn freshly_read(&self, moment: &Reread<'_>, record: RecordName<'_>, wrote: &Wrote) -> Result<bool, String> {
        let Some(touched) = moment.known.touched.get(&record_of(record)) else {
            moment.want(Want::Touched(record_of(record)));
            return Ok(false);
        };
        if touched.entries != wrote.entries {
            return Ok(true);
        }
        if !touched.fallible || !moment.exact {
            return Ok(touched.fallible);
        }
        let earlier = self.kept.in_place().before(record.kind, record.home, wrote.first);
        Ok(match earlier {
            Earlier::Held(held) => !self.decoded(&held)?,
            _ => true,
        })
    }

    /// `record` as it was at the position, from memory or as rebuilt from its entries.
    fn was<'a>(&'a self, moment: &'a Reread<'a>, record: RecordName<'_>, wrote: &Wrote) -> Result<Was<'a>, String> {
        let absent = Ok(Was::Found(Found::Absent));
        let held = match (wrote.first, wrote.what) {
            (0, _) | (_, What::Create) => return absent,
            // Its delete was after the position, and went with its other entries.
            (_, What::Expunge) => return Ok(Was::Unknown),
            (first, _) => match self.kept.in_place().before(record.kind, record.home, first) {
                Earlier::Absent => return absent,
                Earlier::Held(held) => held,
                Earlier::Unknown => match moment.known.rebuilt.get(&record_of(record)) {
                    None => {
                        moment.want(Want::Rebuilt(record_of(record)));
                        return Ok(Was::Wanted);
                    }
                    Some(None) => return Ok(Was::Unknown),
                    Some(Some(rebuilt)) => match rebuilt.held() {
                        Some(held) => held,
                        None => return absent,
                    },
                },
            },
        };
        Ok(Was::Found(if self.decoded(&held)? { Found::Held(held) } else { Found::Unreadable(held) }))
    }

    /// Whether this build decodes `held`, a record as it was: the views hold each as it is, so it is
    /// decoded to say.
    fn decoded(&self, held: &MemoryHeld<'_>) -> Result<bool, String> {
        let (reading, record) = (self.kept.in_place(), held.named());
        if reading.unread(held) {
            return Ok(false);
        }
        let rows = reading.rows_of(held).map_err(|error| error.to_string())?;
        let typed = self.kinds.kinds().typed(record.kind);
        Ok(typed.is_none_or(|typed| (typed.decode)(rows, record.name, held.position()).is_ok()))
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
        if !plan.lists(&held, retired) {
            return Ok(Vec::new());
        }
        let started = self.started(plan, moment, &held)?;
        let lines = held.rows(plan.table).map(Line::Stored).filter(|line| plan.shows(line, &started));
        let lines: Vec<Line<'a>> = lines.chain(started.iter().cloned().map(Line::Started)).collect();
        let mut rows: Vec<HeldRow<'a>> = lines.into_iter().map(|line| HeldRow { state: self, shape, plan, moment, held, line }).collect();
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

    /// The subjects `held` was started on, each once: what its document declares of those that have an
    /// address. An issue of a tracker no Forge is declared for has none.
    fn started(&self, plan: &Plan, moment: Moment<'_>, held: &MemoryHeld<'_>) -> Result<Vec<StartedOn>, String> {
        let Some((started, root)) = plan.started.as_ref().zip(held.rows(0).next()) else { return Ok(Vec::new()) };
        let Cell::Object(hash) = At::Value(started.document).cell(root) else { return Ok(Vec::new()) };
        let Some(document) = self.kept.in_place().document(hash).map_err(|error| error.to_string())? else {
            // What the record was then is not known without it.
            moment.filter(|moment| moment.was).into_iter().for_each(|moment| moment.lost.set(true));
            return Ok(Vec::new());
        };
        let admitted = thaw::<AdmissionBytes>(&document).ok().and_then(|admission| admitted_subjects(admission.bytes()));
        let admitted = admitted.unwrap_or_default();
        if admitted.is_empty() {
            return Ok(Vec::new());
        }
        let version = match At::Value(started.root_version).cell(root) {
            Cell::Int(version) => version,
            _ => 0,
        };
        let forges = self.forges(started)?;
        let mut subjects: Vec<StartedOn> = Vec::with_capacity(admitted.len());
        for (place, subject) in (1..).zip(&admitted) {
            let Ok(subject) = subject_address(subject, forges) else { continue };
            if !subjects.iter().any(|on| on.subject == subject.as_str()) {
                subjects.push(StartedOn { place: -place, subject: subject.as_str().to_owned(), version });
            }
        }
        Ok(subjects)
    }

    /// The Forges declared, as this home resolves them.
    fn forges(&self, started: &Started) -> Result<&[ForgeSpec], String> {
        if self.forges.get().is_none() {
            let declared = match started.forges {
                Some(_) => forges(&self.views, &self.here)?.into_values().collect(),
                None => Vec::new(),
            };
            let _ = self.forges.set(declared);
        }
        Ok(self.forges.get().expect("the Forges just read"))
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
            for (row, cells) in self.rows_of(shape, None, held, retired)?.iter().enumerate() {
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
        let held = self.kept.in_place().by_id(place.record).ok_or("a record left the state it is read from")?;
        let rows = self.rows_of(shape, None, held, retired)?;
        each(rows.get(place.row as usize).ok_or("a row left the state it is read from")?)
    }

    /// Hands `each` the rows record `name` of `home` has in the table, read as `reread` says, with
    /// whether the table shows each: one it does not show is handed only to be asked what was set.
    ///
    /// As each row is handed, [`Reread::set`] says whether the row itself was written since, and goes on
    /// to say it of each cell read.
    pub(super) fn record(
        &self,
        shape: &Shape,
        retired: Retired,
        (home, name): (&str, &str),
        reread: Option<&Reread<'_>>,
        each: &mut dyn FnMut(&dyn Cells, bool) -> Result<(), String>,
    ) -> Result<(), String> {
        let plan = shape.plan.as_ref().expect("a table of the store's records");
        let record = RecordName { kind: plan.kind, name, home };
        reads::read(&plan.kind_name, ReadShape::Keyed);
        if let Some(reread) = reread {
            reread.set.set(false);
        }
        let Found::Held(held) = self.find(reread, record)? else { return Ok(()) };
        reads::rows(&plan.kind_name, 1);
        let Some(reread) = reread.filter(|reread| !reread.was) else {
            for row in &self.rows_of(shape, reread, held, retired)? {
                each(row, true)?;
            }
            return Ok(());
        };
        let whole = reread.set.get();
        let started = self.started(plan, Some(reread), &held)?;
        for line in held.rows(plan.table).map(Line::Stored).chain(started.iter().cloned().map(Line::Started)) {
            let mut shown = plan.shows(&line, &started);
            let row = HeldRow { state: self, shape, plan, moment: Some(reread), held, line };
            reread.set.set(whole);
            reread.note(record, |touched| touched.row(plan.table, row.key()));
            if let Some(started) = &plan.started {
                reread.cell(record, 0, Vec::new, started.document);
            }
            if let (Retired::Skip, Some((column, _))) = (retired, &plan.retired) {
                reread.cell(record, 0, Vec::new, *column);
                shown &= plan.lists(&held, retired);
            }
            plan.withdrawn.iter().for_each(|column| row.reads(At::Value(*column)));
            each(&row, shown)?;
        }
        Ok(())
    }

    /// Hands `each` the key of every row record `name` of `home` had in the table at the position or
    /// was given since, whether or not it is still there. None where the log cannot say, and otherwise
    /// what has to be read of it first: nothing once `each` was handed them all.
    pub(super) fn passed(
        &self,
        shape: &Shape,
        (home, name): (&str, &str),
        (changed, known): (&Changed, &Known),
        each: &mut dyn FnMut(&dyn Cells) -> Result<(), String>,
    ) -> Result<Option<BTreeSet<Want>>, String> {
        let plan = shape.plan.as_ref().expect("a table of the store's records");
        let record = RecordName { kind: plan.kind, name, home };
        let Some(wrote) = changed.get(record) else { return Ok(Some(BTreeSet::new())) };
        let reread = Reread::new(changed, known, true, false);
        let was = self.was(&reread, record, wrote)?;
        let touched = known.touched.get(&record_of(record));
        if touched.is_none() {
            reread.want(Want::Touched(record_of(record)));
        }
        let (Was::Found(was), Some(touched)) = (was, touched) else {
            let unknown = !reread.wanted.borrow().iter().any(|want| matches!(want, Want::Rebuilt(_))) && touched.is_some();
            return Ok(if unknown { None } else { Some(reread.done().1) });
        };
        if touched.entries != wrote.entries {
            return Ok(None);
        }
        // The documents it had between the two are not held, nor what rows they made.
        let replaced = |started: &Started| touched.column(0, Vec::new(), started.document);
        if matches!(was, Found::Held(_)) && plan.started.as_ref().is_some_and(replaced) {
            return Ok(None);
        }
        let mut keys: BTreeSet<Vec<Stored>> = touched.written(plan.table).map(<[Stored]>::to_vec).collect();
        for found in [was, self.now_as(record)] {
            if let Found::Held(held) | Found::Unreadable(held) = found {
                keys.extend(held.rows(plan.table).map(key_of));
                keys.extend(self.started(plan, Some(&reread), &held)?.iter().map(|on| vec![Stored::Int(on.place)]));
            }
        }
        if reread.lost() {
            return Ok(None);
        }
        for key in &keys {
            each(&Went { state: self, plan, home, name, key })?;
        }
        Ok(Some(BTreeSet::new()))
    }

    /// Whether rows of record `name` of `home` may have gone since the position.
    pub(super) fn rows_went(&self, shape: &Shape, (home, name): (&str, &str), changed: &Changed, known: &Known) -> bool {
        let plan = shape.plan.as_ref().expect("a table of the store's records");
        let record = RecordName { kind: plan.kind, name, home };
        let Some(wrote) = changed.get(record) else { return false };
        let touched = known.touched.get(&record_of(record));
        wrote.whole
            || touched.is_none_or(|touched| {
                let replaced = plan.started.as_ref().is_some_and(|started| touched.column(0, Vec::new(), started.document));
                replaced || touched.removed(plan.table) || touched.entries != wrote.entries
            })
            || !matches!(self.now_as(record), Found::Held(_))
    }

    /// The homes whose records are held, this one first.
    pub(super) fn homes(&self) -> Vec<&str> {
        let mut homes: Vec<&str> = self.kept.in_place().homes().collect();
        homes.sort_by_key(|home| *home != self.here);
        homes
    }

    /// What the logs say happened since the positions `at` to the records `shape`'s rows are read from.
    ///
    /// `exact` says that the client holds what it was told through `at` and nothing later. One that
    /// comes back may have been told some of what followed, a home followed since included.
    pub(super) fn since(&self, shape: &Shape, at: &BTreeMap<String, u64>, exact: bool) -> Result<Since, String> {
        let plan = shape.plan.as_ref().expect("a table of the store's records");
        let kinds: Vec<KindCode> = plan.kinds().into_iter().collect();
        let (read, reading) = (self.kept.read(), self.kept.in_place());
        if let Some(home) = at.keys().find(|home| !self.kept.positions().any(|(held, _)| **held == ***home)) {
            return Ok(Since::Expired(format!("{home}'s log is no longer held")));
        }
        let mut changed = Changed { at: at.clone(), ..Changed::default() };
        for (home, through) in self.kept.positions() {
            // A client that left as its watch told of a home followed since may hold some of its rows.
            let Some(since) = at.get(&**home).copied().or((!exact).then_some(0)) else {
                // A home followed since: each of its records is new.
                for kind in &kinds {
                    for held in reading.every(*kind, Some((home, ""))).take_while(|held| held.named().home == &**home) {
                        changed.note(*kind, home, held.named().name, (0, What::Create));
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
            let mut from = since;
            while from < through {
                let to = through.min(from + LOOKED);
                for entry in read.entries_of(home, &kinds, from, to).map_err(|error| error.to_string())? {
                    changed.note(entry.kind, home, &entry.name, (entry.position, entry.what));
                }
                from = to;
            }
            // Asked after the entries: some may have been removed between the two reads.
            if !read.reaches(home, since).map_err(|error| error.to_string())? {
                return Ok(Since::Expired(format!("{home}'s log was copied from another host past position {since}")));
            }
            // An archived record whose first entry since is its expunge was deleted by the position, and
            // told so, unless its delete was among the entries that went.
            if since >= read.resume_floor(home).map_err(|error| error.to_string())? {
                for homes in changed.records.values_mut() {
                    if let Some(names) = homes.get_mut(&**home) {
                        names.retain(|_, wrote| wrote.what != What::Expunge || wrote.entries > 1);
                    }
                }
            }
        }
        if changed.records.values().flat_map(BTreeMap::values).all(BTreeMap::is_empty) {
            return Ok(Since::Same);
        }
        // No index finds the records a Forge gives an address: any of them may have other rows now.
        let forges = plan.started.as_ref().and_then(|started| changed.records.get(&started.forges?));
        if forges.is_some_and(|homes| !homes.values().all(BTreeMap::is_empty)) {
            return Ok(Since::Expired("a Forge was declared, changed or withdrawn".into()));
        }
        let mut records = BTreeSet::new();
        for (kind, homes) in &changed.records {
            for (home, name) in homes.iter().flat_map(|(home, names)| names.keys().map(move |name| (home, name))) {
                if *kind == plan.kind {
                    records.insert((home.clone(), name.clone()));
                }
                for join in plan.joins.iter().filter(|join| join.kind == *kind) {
                    self.joining(plan.kind, &join.finder, home, name, &mut records)?;
                }
            }
        }
        Ok(Since::Changed(records, changed))
    }

    /// Adds to `into` the records of `kind` that show record `name` of `home`, found by `finder`.
    fn joining(
        &self,
        kind: KindCode,
        finder: &Finder,
        home: &str,
        name: &str,
        into: &mut BTreeSet<(String, String)>,
    ) -> Result<(), String> {
        let reading = self.kept.in_place();
        let mut add = |held: MemoryHeld<'_>| {
            let named = held.named();
            into.insert((named.home.to_owned(), named.name.to_owned()));
        };
        match finder {
            Finder::Same => reading.lookup(RecordName { kind, name, home }).into_iter().for_each(add),
            Finder::Index { index, after, cell: Indexed::Reference(target) } => {
                // A reference is indexed with the home it names, and a row joins by the name alone.
                debug_assert!(after.is_empty(), "a reference holds a whole name");
                for home in reading.homes() {
                    let eq = EqCells::from([Cell::Ref(RecordName { kind: *target, name, home })]);
                    for held in reading.indexed(kind, index, eq, false).map_err(|error| error.to_string())? {
                        add(held.map_err(|error| error.to_string())?);
                    }
                }
            }
            Finder::Index { index, after, cell } => {
                let text = format!("{after}{name}");
                let cell = if *cell == Indexed::Interned { Cell::Str(&text) } else { Cell::Text(&text) };
                for held in reading.indexed(kind, index, EqCells::from([cell]), false).map_err(|error| error.to_string())? {
                    add(held.map_err(|error| error.to_string())?);
                }
            }
            Finder::Name { after, until } => {
                let prefix = format!("{after}{name}{until}");
                reading.prefixed(kind, &prefix).for_each(&mut add);
                // A name that ends where the joined name does holds nothing after it.
                let whole = &prefix[..prefix.len() - until.len_utf8()];
                for home in reading.homes() {
                    reading.lookup(RecordName { kind, name: whole, home }).into_iter().for_each(&mut add);
                }
            }
            Finder::Through { kind: middle, first, then } => {
                let mut found = BTreeSet::new();
                self.joining(*middle, first, home, name, &mut found)?;
                for (home, name) in found {
                    self.joining(kind, then, &home, &name, into)?;
                }
            }
            Finder::None(on) => return Err(format!("no index finds the rows that join on {on}")),
        }
        Ok(())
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
    line: Line<'a>,
}

/// How a row is read: as the state has it, or against what was written since a watch's position.
type Moment<'a> = Option<&'a Reread<'a>>;

fn key_of(row: MemoryRow<'_>) -> Vec<Stored> {
    (0..RowCells::key_len(&row)).filter_map(|at| RowCells::key(&row, at)).map(Stored::from).collect()
}

impl HeldRow<'_> {
    fn key(&self) -> Vec<Stored> {
        match &self.line {
            Line::Stored(row) => key_of(*row),
            Line::Started(on) => vec![Stored::Int(on.place)],
        }
    }

    /// Its own cell `at`, read as `how` says.
    fn own(&self, at: At, how: &As) -> Result<Field<'_>, String> {
        match &self.line {
            Line::Stored(row) => how.read(at.cell(*row), &self.state.kept.in_place()),
            Line::Started(on) => Ok(on.cell(self.plan, at)),
        }
    }

    /// A part of the name of the record its own cell `at` refers to.
    fn target(&self, at: At, part: impl for<'n> Fn(RecordName<'n>) -> Cow<'n, str>) -> Field<'_> {
        match &self.line {
            Line::Stored(row) => target(at.cell(*row), part),
            Line::Started(_) => Field::Null,
        }
    }

    /// Notes that the row is read from its own cell `at`.
    fn reads(&self, at: At) {
        if let (Some(moment), At::Value(column)) = (self.moment, at) {
            moment.cell(self.held.named(), self.plan.table, || self.key(), column);
        }
    }
}

impl Cells for HeldRow<'_> {
    fn held(&self, at: usize) -> Result<Field<'_>, String> {
        let RecordName { name, home, .. } = self.held.named();
        if let Column::Stored(at, _) | Column::TargetHome(at) | Column::TargetKind(at) = &self.plan.columns[at] {
            self.reads(*at);
        }
        Ok(match &self.plan.columns[at] {
            Column::Home => Field::Text(home.into()),
            Column::Name => Field::Text(name.into()),
            Column::Stored(at, how) => self.own(*at, how)?,
            Column::TargetHome(at) => self.target(*at, |target| target.home.into()),
            Column::TargetKind(at) => self.target(*at, |target| target.kind.as_str().to_owned().into()),
            Column::Joined(join, column, how) => {
                let joined = self.joined(&self.plan.joins[*join])?;
                if let (Some(moment), Some(joined)) = (self.moment, &joined) {
                    moment.cell(joined.named(), 0, Vec::new, *column);
                }
                let root = joined.and_then(|held| held.rows(0).next());
                match root {
                    Some(root) => how.read(At::Value(*column).cell(root), &self.state.kept.in_place())?,
                    None => Field::Null,
                }
            }
            Column::MadeBy => {
                let by = self.held.made_by().map_err(|error| error.to_string())?;
                by.shown().map_or(Field::Null, |by| Field::Text(by.to_owned().into()))
            }
            Column::MadeByName => {
                let by = self.held.made_by().map_err(|error| error.to_string())?;
                by.shown().map_or(Field::Null, |by| Field::Text(self.state.people.shown_address(by).into()))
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
        Ok(self.held(at)?.text().map(Cow::into_owned))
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
        let on = self.held(on)?;
        let Field::Text(name) = &on else { return Ok(None) };
        match find(name, &self.state.here)? {
            Found::Held(own) => return Ok(Some(own)),
            Found::Unreadable(_) => return Ok(None),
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
    pub row: LogRow<'a>,
    pub shape: &'a Shape,
}

impl Cells for Logged<'_> {
    fn held(&self, at: usize) -> Result<Field<'_>, String> {
        Ok(match (self.row.cell(at), &self.shape.column(at).ty) {
            (LogCell::Null, _) => Field::Null,
            (LogCell::Int(value), ColumnType::Timestamp) => Field::Time(value),
            (LogCell::Int(value), _) => Field::Int(value),
            (LogCell::Text(text), _) => Field::Text(text.into()),
        })
    }
}
