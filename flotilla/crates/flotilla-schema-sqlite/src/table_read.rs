//! Reads of a kind's log as a table, and of its observed transitions: what the views, which hold
//! each record as it is, do not. Enum columns read as their readable names ([`Table::readable`]):
//! short codes stay in storage, and filters compare names.
//!
//! A filter is a checked condition in the `rigging-condition` language (#4108), evaluated on each
//! row by the path the table's [`Filterable`] gives each column.

use std::{borrow::Cow, collections::BTreeMap};

use flotilla_schema::{
    engine::{Entry, EntryLog, Logged, PageLimit},
    Cause, Code, Event, Filterable, KindRegistry, Table, TableSet, Value,
};
use rigging_condition::{Checked, Condition, Lookup, Path, Row, Timestamp, Type, Value as Cell};

use crate::{store::View, StoreError};

/// How much of a log one page of a read takes.
const PAGE: PageLimit = PageLimit { entries: 1024, bytes: 8 * 1024 * 1024 };

pub struct TableRead {
    pub descriptor: Table,
    /// Each row's values, in the order of the descriptor's key and then its columns.
    pub rows: Vec<Vec<Value>>,
    pub sequence: u64,
}

/// One row of the read, by its filterable columns' paths.
struct Cells<'a> {
    row: &'a [Value],
    names: &'a [&'a str],
    fields: &'a Filterable,
}

impl Row for Cells<'_> {
    fn get(&self, path: &Path) -> Lookup<'_> {
        let field = self.fields.column(path).zip(self.fields.schema().field(path));
        let cell = field.and_then(|(column, field)| match (&field.ty, &self.row[self.names.iter().position(|name| *name == column)?]) {
            (Type::Timestamp, Value::Int(micros)) => Some(Cell::Timestamp(Timestamp::from_unix_micros(*micros)?)),
            (_, Value::Int(value)) => Some(Cell::Int(*value)),
            (_, Value::Text(value)) => Some(Cell::String(value.clone())),
            _ => None,
        });
        cell.map_or(Lookup::Absent, |cell| Lookup::Present(Cow::Owned(cell)))
    }
}

/// The names of a kind's edges and of its root state's labels, which its log's entries hold as
/// codes. A code a later build wrote has none here.
struct Names<'k> {
    set: &'k TableSet,
    labels: &'k [(String, String)],
}

impl<'k> Names<'k> {
    fn of(set: &'k TableSet) -> Self {
        let labels = set.edge_state().map_or(&[][..], |(field, _)| &set.tables[0].columns[field.columns.start].categories);
        Self { set, labels }
    }

    fn edge(&self, code: Code) -> Option<&'k str> {
        self.set.edges.iter().position(|edge| *edge == code).map(|at| self.set.edge_names[at].as_str())
    }

    fn label(&self, code: Code) -> Option<&'k str> {
        self.labels.iter().find(|(label, _)| label == code.as_str()).map(|(_, name)| name.as_str())
    }
}

/// Hands `each` every event of `set`'s kind in `home`'s log, in order, a page at a time, until it
/// says it has enough. The expunge of an archived record is not one: it is about none that is left.
fn events(view: &View<'_>, set: &TableSet, home: &str, mut each: impl FnMut(&Event) -> Result<bool, StoreError>) -> Result<(), StoreError> {
    let through = view.last_sequence(home);
    let mut from = 1;
    loop {
        let page = view.core.log.of_kind(home, set.code.as_str(), from, PAGE)?;
        let Some(last) = page.last().map(Logged::position) else { return Ok(()) };
        for logged in page.iter().filter(|logged| logged.position() <= through) {
            let Entry::Event(event) = &logged.entry else { continue };
            // An archived record's entries stay until the kept snapshots are past its expunge, and are
            // read no more.
            let archived = event.cause == Cause::Expunge || view.state.find(&event.identity()).id().is_none();
            if !archived && !each(event)? {
                return Ok(());
            }
        }
        if last >= through {
            return Ok(());
        }
        from = last + 1;
    }
}

pub(crate) fn observed(
    view: &View<'_>,
    kinds: &KindRegistry,
    kind: &str,
    home: Option<&str>,
    name: Option<&str>,
) -> Result<Vec<(String, String, u64)>, StoreError> {
    let Some(set) = kinds.iter().find(|set| set.code.as_str() == kind) else { return Ok(Vec::new()) };
    let names = Names::of(set);
    let mut counted: BTreeMap<(String, String), u64> = BTreeMap::new();
    for log in view.state.log_names().filter(|log| home.is_none_or(|home| home == &***log)) {
        events(view, set, log, |event| {
            let Cause::Edge { from, to, .. } = event.cause else { return Ok(true) };
            if name.is_none_or(|name| name == event.name) {
                if let Some((from, to)) = names.label(from).zip(names.label(to)) {
                    *counted.entry((from.to_owned(), to.to_owned())).or_default() += 1;
                }
            }
            Ok(true)
        })?;
    }
    Ok(counted.into_iter().map(|((from, to), count)| (from, to, count)).collect())
}

pub(crate) fn read_log(
    view: &View<'_>,
    kinds: &KindRegistry,
    name: &str,
    filter: Option<&Checked<Condition>>,
    limit: usize,
) -> Result<TableRead, StoreError> {
    if !(1..=10_001).contains(&limit) {
        return Err(StoreError::Stream("log read requires a bounded limit".into()));
    }
    let root = name.strip_suffix(".log").ok_or_else(|| StoreError::Stream("unknown log table".into()))?;
    let set = kinds.iter().find(|set| set.tables[0].name == root).ok_or_else(|| StoreError::Stream("unknown log kind".into()))?;
    let stored = set.log_projection();
    let causes: BTreeMap<&str, &str> = {
        let cause = stored.columns.iter().find(|column| column.name == "cause");
        cause.into_iter().flat_map(|column| &column.categories).map(|(code, name)| (code.as_str(), name.as_str())).collect()
    };
    let descriptor = stored.readable();
    let fields = descriptor.filterable();
    let columns: Vec<&str> = descriptor.key.iter().chain(&descriptor.columns).map(|column| column.name.as_str()).collect();
    let names = Names::of(set);
    let text = |value: Option<&str>| value.map_or(Value::Null, |value| Value::Text(value.to_owned()));
    // Every home's last sequence summed: it moves with each entry any home's log adds here.
    let sequence = view.state.log_names().map(|log| view.last_sequence(log)).sum();
    let mut rows = Vec::new();
    for home in view.state.log_names() {
        events(view, set, home, |event| {
            let missing = || StoreError::MissingChange { home: event.home.clone(), seq: event.change };
            let at = view.change(&event.home, event.change)?.ok_or_else(missing)?.at;
            let (edge, from, to) = match event.cause {
                Cause::Edge { edge, from, to } => (names.edge(edge), names.label(from), names.label(to)),
                _ => (None, None, None),
            };
            let cells = [
                ("home", text(Some(&event.home))),
                ("sequence", Value::Int(i64::try_from(event.home_seq).unwrap_or(i64::MAX))),
                ("name", text(Some(&event.name))),
                ("cause", text(causes.get(event.cause.name()).copied())),
                ("edge", text(edge)),
                ("from", text(from)),
                ("to", text(to)),
                ("at", Value::Int(at.micros())),
            ];
            let value = |column: &&str| cells.iter().find(|(name, _)| name == column).map_or(Value::Null, |(_, value)| value.clone());
            let row: Vec<Value> = columns.iter().map(value).collect();
            if filter.is_none_or(|filter| filter.evaluate(&Cells { row: &row, names: &columns, fields: &fields }).is_true()) {
                rows.push(row);
            }
            Ok(rows.len() < limit)
        })?;
        if rows.len() >= limit {
            break;
        }
    }
    drop(columns);
    Ok(TableRead { descriptor, rows, sequence })
}
