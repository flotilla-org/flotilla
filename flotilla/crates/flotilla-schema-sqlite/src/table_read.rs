//! Reads of a kind's log as a table, and of its observed transitions: what the views, which hold
//! each record as it is, do not. Enum columns read as their readable names ([`Table::readable`]):
//! short codes stay in storage, and filters compare names.
//!
//! A filter is a checked condition in the `rigging-condition` language (#4108), evaluated on each
//! row by the path the table's [`Filterable`] gives each column.

use std::{
    borrow::Cow,
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, VecDeque},
    sync::Arc,
};

use flotilla_schema::{
    engine::{Entry, EntryLog, History, Logged, PageLimit, What},
    Cause, ChangeHeader, Code, Effect, Event, Filterable, KindRegistry, Table, TableSet, Value,
};
use rigging_condition::{Checked, Condition, Lookup, Path, Row, Timestamp as Instant, Type, Value as Cell};

use crate::{store::View, StoreError};

/// How much of a log one page of a read takes.
const PAGE: PageLimit = PageLimit { entries: 1024, bytes: 8 * 1024 * 1024 };
/// The most rows one read of a log returns.
const MOST_ROWS: usize = 10_000;
/// How many of one record's entries a read from the newest takes at once.
const RECORD_PAGE: u32 = 8;

/// A position in each home's log.
pub type Positions = BTreeMap<String, u64>;

/// Which entries of a kind's logs a read returns first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogOrder {
    /// The homes one after another, each from its first entry on.
    Oldest,
    /// Each home's from its last entry back, the homes' merged by when each entry was written.
    Newest,
}

pub struct TableRead {
    pub descriptor: Table,
    /// Each row's values, in the order of the descriptor's key and then its columns.
    pub rows: Vec<Vec<Value>>,
    /// The last position of every home's log as it was read.
    pub positions: Positions,
    /// Where the next page starts, when there are more rows: a home not named has none left.
    pub next: Option<Positions>,
}

/// What a kind's logs say happened since a position in each.
pub enum LogSince {
    /// It can no longer be told, and why.
    Expired(String),
    Changed {
        /// The entries written, as a [`TableRead`]'s rows.
        rows: Vec<Vec<Value>>,
        /// The keys of the entries that went with their archived record: home and sequence.
        gone: Vec<Vec<Value>>,
        /// How far this read, and whether there is more to read.
        positions: Positions,
        more: bool,
    },
}

/// One row of the read, by its filterable columns' paths.
struct Cells<'a> {
    row: &'a [Value],
    names: &'a [String],
    fields: &'a Filterable,
}

impl Row for Cells<'_> {
    fn get(&self, path: &Path) -> Lookup<'_> {
        let field = self.fields.column(path).zip(self.fields.schema().field(path));
        let cell = field.and_then(|(column, field)| match (&field.ty, &self.row[self.names.iter().position(|name| *name == column)?]) {
            (Type::Timestamp, Value::Int(micros)) => Some(Cell::Timestamp(Instant::from_unix_micros(*micros)?)),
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

/// Where the name was last expunged in `home`'s log: 0 for never, or for longer ago than is kept.
fn last_expunged(view: &View<'_>, kind: &str, home: &str, name: &str) -> Result<u64, StoreError> {
    let last = History::of(home, kind, name, 1).only(What::Expunge).newest_first();
    Ok(view.core.log.history(last)?.first().map_or(0, Logged::position))
}

/// Which events in one home's log are of archived records, or their expunges: those entries stay
/// until the kept snapshots are past the expunge, and are read no more. The record's name may be in
/// use again.
struct Archived<'v> {
    view: &'v View<'v>,
    kind: &'v str,
    home: &'v str,
    /// Where each name still in use was last expunged; 0 for never.
    expunged: BTreeMap<String, u64>,
}

impl<'v> Archived<'v> {
    fn of(view: &'v View<'v>, set: &'v TableSet, home: &'v str) -> Self {
        Self { view, kind: set.code.as_str(), home, expunged: BTreeMap::new() }
    }

    fn holds(&mut self, event: &Event) -> Result<bool, StoreError> {
        if event.cause == Cause::Expunge || self.view.state.find(&event.identity()).id().is_none() {
            return Ok(true);
        }
        if let Some(expunged) = self.expunged.get(&event.name) {
            return Ok(event.home_seq < *expunged);
        }
        let expunged = last_expunged(self.view, self.kind, self.home, &event.name)?;
        self.expunged.insert(event.name.clone(), expunged);
        Ok(event.home_seq < expunged)
    }
}

/// Hands `each` every event of `set`'s kind in `home`'s log from position `from` on, in order, a page
/// at a time, until it says it has enough. Those of archived records are left out.
fn events(
    view: &View<'_>,
    set: &TableSet,
    home: &str,
    mut from: u64,
    mut each: impl FnMut(&Event) -> Result<bool, StoreError>,
) -> Result<(), StoreError> {
    let through = view.last_sequence(home);
    let mut archived = Archived::of(view, set, home);
    loop {
        let page = view.core.log.of_kind(home, set.code.as_str(), from, PAGE)?;
        let Some(last) = page.last().map(Logged::position) else { return Ok(()) };
        for logged in page.iter().filter(|logged| logged.position() <= through) {
            let Entry::Event(event) = &logged.entry else { continue };
            if !archived.holds(event)? && !each(event)? {
                return Ok(());
            }
        }
        if last >= through {
            return Ok(());
        }
        from = last + 1;
    }
}

/// One record's entries, being read back from its last.
struct Thread<'v> {
    name: &'v str,
    /// Its next events, without what each changed.
    read: VecDeque<Event>,
    /// Whether its first entry has been read.
    whole: bool,
    /// Whether it has entries after the read's start, which may say that what comes before them is of
    /// an archived record that had the name.
    later: bool,
}

/// The events of one kind in one home's log, from the last back. Each record's last position is held
/// in memory and its entries are read by its name, so no other kind's entries are passed over, and no
/// more of this one's than the records on the page have.
struct Back<'v> {
    view: &'v View<'v>,
    kind: &'v str,
    home: &'v str,
    /// The records with entries left, each by the highest position its next may have.
    next: BinaryHeap<(u64, usize)>,
    threads: Vec<Thread<'v>>,
}

impl<'v> Back<'v> {
    /// The events at or before position `from`.
    fn of(view: &'v View<'v>, set: &'v TableSet, home: &'v str, from: u64) -> Self {
        let records = view.state.last_entries(home, set.code);
        let (next, threads) = records
            .enumerate()
            .map(|(at, (name, last))| ((last.min(from), at), Thread { name, read: VecDeque::new(), whole: false, later: last > from }))
            .unzip();
        Self { view, kind: set.code.as_str(), home, next, threads }
    }

    /// The next event, and the change that wrote it.
    fn next(&mut self) -> Result<Option<(Arc<ChangeHeader>, Event)>, StoreError> {
        while let Some((at, thread)) = self.next.pop() {
            let Thread { name, read, whole, later } = &mut self.threads[thread];
            if std::mem::take(later) && last_expunged(self.view, self.kind, self.home, name)? > at {
                continue;
            }
            if read.is_empty() {
                let page = History::of(self.home, self.kind, name, RECORD_PAGE).newest_first().from(at);
                let page = self.view.core.log.history(page)?;
                *whole = page.len() < RECORD_PAGE as usize;
                let events = page.into_iter().filter_map(|logged| match logged.entry {
                    Entry::Event(event) => Some(Event { arguments: None, effect: Effect::default(), ..event }),
                    _ => None,
                });
                *read = events.collect();
            }
            let Some(position) = read.front().map(|event| event.home_seq) else { continue };
            if position < at {
                self.next.push((position, thread));
                continue;
            }
            let event = read.pop_front().expect("the record's next event");
            // What comes before it is of an archived record that had the name.
            if event.cause == Cause::Expunge {
                *read = VecDeque::new();
                continue;
            }
            match read.front().map(|event| event.home_seq) {
                Some(before) => self.next.push((before, thread)),
                None => {
                    *read = VecDeque::new();
                    if !*whole && position > 1 {
                        self.next.push((position - 1, thread));
                    }
                }
            }
            return Ok(Some((change_of(self.view, &event)?, event)));
        }
        Ok(None)
    }
}

/// How a kind's events are read as its log table's rows.
struct Projection<'k> {
    set: &'k TableSet,
    names: Names<'k>,
    causes: BTreeMap<String, String>,
    descriptor: Table,
    columns: Vec<String>,
    fields: Filterable,
}

impl<'k> Projection<'k> {
    /// That of the log table `name`.
    fn of(kinds: &'k KindRegistry, name: &str) -> Result<Self, StoreError> {
        let root = name.strip_suffix(".log").ok_or_else(|| StoreError::Stream("unknown log table".into()))?;
        let set = kinds.iter().find(|set| set.tables[0].name == root).ok_or_else(|| StoreError::Stream("unknown log kind".into()))?;
        let stored = set.log_projection();
        let causes = stored.columns.iter().filter(|column| column.name == "cause").flat_map(|column| column.categories.clone()).collect();
        let descriptor = stored.readable();
        let columns = descriptor.key.iter().chain(&descriptor.columns).map(|column| column.name.clone()).collect();
        Ok(Self { set, names: Names::of(set), causes, columns, fields: descriptor.filterable(), descriptor })
    }

    /// The row of the entry at `sequence` of `home`'s log, its other columns as `value` gives them.
    fn cells(&self, home: &str, sequence: u64, value: impl Fn(&str) -> Value) -> Vec<Value> {
        let cell = |column: &String| match column.as_str() {
            "home" => Value::Text(home.to_owned()),
            "sequence" => Value::Int(i64::try_from(sequence).unwrap_or(i64::MAX)),
            other => value(other),
        };
        self.columns.iter().map(cell).collect()
    }

    /// `event`, which `change` wrote, as a row.
    fn row(&self, event: &Event, change: &ChangeHeader) -> Vec<Value> {
        let (edge, from, to) = match event.cause {
            Cause::Edge { edge, from, to } => (self.names.edge(edge), self.names.label(from), self.names.label(to)),
            _ => (None, None, None),
        };
        let text = |value: Option<&str>| value.map_or(Value::Null, |value| Value::Text(value.to_owned()));
        self.cells(&event.home, event.home_seq, |column| match column {
            "name" => text(Some(&event.name)),
            "cause" => text(self.causes.get(event.cause.name()).map(String::as_str)),
            "edge" => text(edge),
            "from" => text(from),
            "to" => text(to),
            "at" => Value::Int(change.at.micros()),
            "by" => text(event.made_by(change).shown()),
            _ => Value::Null,
        })
    }

    fn keeps(&self, filter: Option<&Checked<Condition>>, row: &[Value]) -> bool {
        filter.is_none_or(|filter| filter.evaluate(&Cells { row, names: &self.columns, fields: &self.fields }).is_true())
    }
}

/// The change that wrote `event`.
fn change_of(view: &View<'_>, event: &Event) -> Result<Arc<ChangeHeader>, StoreError> {
    let missing = || StoreError::MissingChange { home: event.home.clone(), seq: event.change };
    view.change(&event.home, event.change)?.ok_or_else(missing)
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
        events(view, set, log, 1, |event| {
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

/// A page being read: its rows, and where the next one starts.
struct Page<'r> {
    projection: &'r Projection<'r>,
    filter: Option<&'r Checked<Condition>>,
    limit: usize,
    rows: Vec<Vec<Value>>,
    /// The next position to read in each home's log that has one.
    next: Positions,
    more: bool,
}

impl Page<'_> {
    /// Takes `event`, after which its home's log goes on at `next`. False once the page is full and
    /// another row is known to follow it.
    fn take(&mut self, event: &Event, change: &ChangeHeader, next: u64) -> bool {
        let row = self.projection.row(event, change);
        if self.projection.keeps(self.filter, &row) {
            if self.rows.len() == self.limit {
                self.more = true;
                return false;
            }
            self.rows.push(row);
        }
        self.next.insert(event.home.clone(), next);
        true
    }
}

/// A page of the log table `name`, from its start or from `from`, an earlier page's
/// [`TableRead::next`].
pub(crate) fn read_log(
    view: &View<'_>,
    kinds: &KindRegistry,
    name: &str,
    order: LogOrder,
    from: Option<&Positions>,
    filter: Option<&Checked<Condition>>,
    limit: usize,
) -> Result<TableRead, StoreError> {
    if !(1..=MOST_ROWS).contains(&limit) {
        return Err(StoreError::Stream("log read requires a bounded limit".into()));
    }
    let projection = Projection::of(kinds, name)?;
    let positions: Positions = view.state.log_names().map(|log| (log.to_string(), view.last_sequence(log))).collect();
    let first = |(home, through): (&String, &u64)| {
        let start = match order {
            LogOrder::Oldest => 1,
            LogOrder::Newest => *through,
        };
        let at = from.map_or(Some(start), |from| from.get(home).copied())?;
        (at > 0).then(|| (home.clone(), at))
    };
    let next = positions.iter().filter_map(first).collect();
    let mut page = Page { projection: &projection, filter, limit, rows: Vec::new(), next, more: false };
    match order {
        LogOrder::Oldest => {
            for (home, from) in page.next.clone() {
                events(view, projection.set, &home, from, |event| Ok(page.take(event, &*change_of(view, event)?, event.home_seq + 1)))?;
                if page.more {
                    break;
                }
                page.next.remove(&home);
            }
        }
        LogOrder::Newest => {
            let starts = page.next.clone();
            let mut backs: Vec<_> = starts.iter().map(|(home, from)| Back::of(view, projection.set, home, *from)).collect();
            let mut heads = backs.iter_mut().map(Back::next).collect::<Result<Vec<_>, _>>()?;
            // The newest of the homes' next events, and of two as old the first home's.
            let newest = |heads: &[Option<(Arc<ChangeHeader>, Event)>]| {
                let when = heads.iter().enumerate().filter_map(|(at, head)| Some((head.as_ref()?.0.at, Reverse(at))));
                when.max().map(|(_, Reverse(at))| at)
            };
            while let Some(at) = newest(&heads) {
                let (change, event) = heads[at].take().expect("the home's next event");
                if !page.take(&event, &change, event.home_seq - 1) {
                    break;
                }
                heads[at] = backs[at].next()?;
            }
        }
    }
    let Page { rows, next, more, .. } = page;
    Ok(TableRead { rows, positions, next: more.then_some(next), descriptor: projection.descriptor })
}

/// The positions of the entries of the record `expunge` archived.
fn entries_before(view: &View<'_>, kind: &str, expunge: &Event) -> Result<Vec<u64>, StoreError> {
    let mut positions = Vec::new();
    let mut before = expunge.home_seq;
    loop {
        let page = History::of(&expunge.home, kind, &expunge.name, PAGE.entries).newest_first().from(before - 1);
        let page = view.core.log.history(page)?;
        for logged in &page {
            before = logged.position();
            if logged.entry.what() == What::Expunge {
                return Ok(positions);
            }
            positions.push(before);
        }
        if page.len() < PAGE.entries as usize || before == 1 {
            return Ok(positions);
        }
    }
}

/// What the log table `name` says happened after the positions `at`: at most a page of one home's
/// entries.
pub(crate) fn log_since(
    view: &View<'_>,
    kinds: &KindRegistry,
    name: &str,
    at: &Positions,
    filter: Option<&Checked<Condition>>,
) -> Result<LogSince, StoreError> {
    let projection = Projection::of(kinds, name)?;
    let kind = projection.set.code.as_str();
    let expired = |home: &str, why: &str| Ok(LogSince::Expired(format!("{home}'s log {why}")));
    if let Some(home) = at.keys().find(|home| !view.state.log_names().any(|held| **held == ***home)) {
        return expired(home, "is no longer held");
    }
    let mut positions = at.clone();
    let (mut rows, mut gone) = (Vec::new(), Vec::new());
    for home in view.state.log_names() {
        // A home followed since: its history belongs among the rows, not after them.
        let Some(since) = at.get(&**home).copied() else { return expired(home, "is newly held") };
        let through = view.last_sequence(home);
        if since > through {
            return expired(home, &format!("was reset behind position {since}"));
        }
        if since == through {
            continue;
        }
        let page = view.core.log.of_kind(home, kind, since + 1, PAGE)?;
        // Asked after the entries: some may have been removed between the two reads.
        if !view.reaches(home, since)? {
            return expired(home, &format!("no longer reaches back to position {since}"));
        }
        let mut archived = Archived::of(view, projection.set, home);
        for logged in page.iter().filter(|logged| logged.position() <= through) {
            let Entry::Event(event) = &logged.entry else { continue };
            if !archived.holds(event)? {
                let row = projection.row(event, &*change_of(view, event)?);
                if projection.keeps(filter, &row) {
                    rows.push(row);
                }
            } else if event.cause == Cause::Expunge {
                let entries = entries_before(view, kind, event)?;
                if entries.is_empty() {
                    return expired(home, &format!("no longer holds the entries of {}, archived since", event.name));
                }
                gone.extend(entries.into_iter().map(|position| projection.cells(home, position, |_| Value::Null)));
            }
        }
        let last = page.last().map_or(through, Logged::position).min(through);
        positions.insert(home.to_string(), last);
        if last < through {
            return Ok(LogSince::Changed { rows, gone, positions, more: true });
        }
    }
    Ok(LogSince::Changed { rows, gone, positions, more: false })
}
