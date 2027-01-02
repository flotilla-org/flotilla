//! Reads of a kind's log as a table, and of its observed transitions: what the views, which hold
//! each record as it is, do not. Enum columns read as their readable names ([`Table::readable`]):
//! short codes stay in storage, and filters compare names.
//!
//! A filter is a checked condition in the `rigging-condition` language (#4108), evaluated on each
//! row by the path the table's [`Filterable`] gives each column.

use std::{
    borrow::Cow,
    cmp::Reverse,
    collections::{hash_map::Entry as Slot, BTreeMap, BinaryHeap, HashMap},
    ops::Range,
};

use flotilla_schema::{
    engine::{History, PageLimit, What},
    Cause, Code, Filterable, KindRegistry, LentEvent, Table, TableSet, Timestamp,
};
use rigging_condition::{Checked, Condition, Lookup, Path, Row, Timestamp as Instant, Type, Value as Cell};

use crate::{
    entry_log::Lent,
    log_rows::{Column, LogRows, Packed, Word, Writing},
    store::View,
    StoreError,
};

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
    /// Each row's values in the order of the descriptor's key and then its columns.
    pub rows: LogRows,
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
        rows: LogRows,
        /// The entries that went with their archived record, which have a home and a sequence alone.
        gone: LogRows,
        /// How far this read, and whether there is more to read.
        positions: Positions,
        more: bool,
    },
}

/// One row of the read, by its filterable columns' paths.
struct Cells<'a> {
    row: &'a Packed,
    rows: &'a Writing,
    projection: &'a Projection<'a>,
}

impl Row for Cells<'_> {
    fn get(&self, path: &Path) -> Lookup<'_> {
        let fields = &self.projection.fields;
        let Some((column, field)) = fields.column(path).zip(fields.schema().field(path)) else { return Lookup::Absent };
        let int = |value: i64| match field.ty {
            Type::Timestamp => Instant::from_unix_micros(value).map(Cell::Timestamp),
            _ => Some(Cell::Int(value)),
        };
        let cell = match Column::named(column) {
            Column::Sequence => int(i64::try_from(self.row.sequence).unwrap_or(i64::MAX)).map(Cow::Owned),
            Column::At => self.row.at.and_then(|at| int(at.micros())).map(Cow::Owned),
            column => self.rows.operand(self.row, column).map(Cow::Borrowed),
        };
        cell.map_or(Lookup::Absent, Lookup::Present)
    }
}

/// The names of a kind's edges and of its root state's labels, which its log's entries hold as
/// codes, each by its place. A code a later build wrote has none here.
struct Names<'k> {
    set: &'k TableSet,
    labels: &'k [(String, String)],
}

impl<'k> Names<'k> {
    fn of(set: &'k TableSet) -> Self {
        let labels = set.edge_state().map_or(&[][..], |(field, _)| &set.tables[0].columns[field.columns.start].categories);
        Self { set, labels }
    }

    fn edge(&self, code: Code) -> Option<usize> {
        self.set.edges.iter().position(|edge| *edge == code)
    }

    fn label(&self, code: Code) -> Option<usize> {
        self.labels.iter().position(|(label, _)| label == code.as_str())
    }
}

/// An event of a page being read, without what it changed.
#[derive(Clone, Copy)]
struct Brief {
    position: u64,
    change: u64,
    cause: Cause,
}

impl Brief {
    fn of(event: &LentEvent<'_>) -> Self {
        Self { position: event.home_seq, change: event.change, cause: event.cause }
    }
}

/// An event of a page of a kind's log, its texts among the page's.
struct Scanned {
    brief: Brief,
    name: Range<usize>,
    started_by: Option<Range<usize>>,
}

/// A page of a kind's entries in one home's log. Each is read whole before any is looked at: a record
/// is looked up in the log too.
#[derive(Default)]
struct Scan {
    text: String,
    events: Vec<Scanned>,
}

impl Scan {
    /// Reads the page from `from` on, in place of the one before it: its last position.
    fn read(&mut self, view: &View<'_>, home: &str, kind: &str, from: u64) -> Result<Option<u64>, StoreError> {
        let Self { text, events } = self;
        text.clear();
        events.clear();
        let mut last = None;
        view.core.log.lend_of_kind(home, kind, from, PAGE, |lent| {
            last = Some(lent.position());
            let Lent::Event(event) = lent else { return };
            let mut keep = |of: &str| {
                let start = text.len();
                text.push_str(of);
                start..text.len()
            };
            let (name, started_by) = (keep(event.name), event.started_by.map(&mut keep));
            events.push(Scanned { brief: Brief::of(&event), name, started_by });
        })?;
        Ok(last)
    }
}

/// Where the name was last expunged in `home`'s log: 0 for never, or for longer ago than is kept.
fn last_expunged(view: &View<'_>, kind: &str, home: &str, name: &str) -> Result<u64, StoreError> {
    let last = History::of(home, kind, name, 1).only(What::Expunge).newest_first();
    Ok(view.core.log.first_of(last)?.map_or(0, |(position, _)| position))
}

/// Which events in one home's log are of archived records, or their expunges: those entries stay
/// until the kept snapshots are past the expunge, and are read no more. The record's name may be in
/// use again.
struct Archived<'v> {
    view: &'v View<'v>,
    set: &'v TableSet,
    home: &'v str,
    /// The records met, by their ids.
    records: HashMap<i64, Met>,
}

/// A record whose name is still in use.
struct Met {
    /// Where its name was last expunged; 0 for never.
    expunged: u64,
    /// Its name among the texts of the rows, once one has it.
    name: Word,
}

impl<'v> Archived<'v> {
    fn of(view: &'v View<'v>, set: &'v TableSet, home: &'v str) -> Self {
        Self { view, set, home, records: HashMap::new() }
    }

    /// The record the event `brief`, of `name`, is read as one of: none where it is archived.
    fn record(&mut self, brief: &Brief, name: &str) -> Result<Option<&mut Met>, StoreError> {
        let Self { view, set, home, records } = self;
        let id = match brief.cause {
            Cause::Expunge => None,
            _ => view.state.find_at(home, set.code, name).id(),
        };
        let Some(id) = id else { return Ok(None) };
        let met = match records.entry(id.0) {
            Slot::Occupied(met) => met.into_mut(),
            Slot::Vacant(slot) => {
                slot.insert(Met { expunged: last_expunged(view, set.code.as_str(), home, name)?, name: Word::default() })
            }
        };
        Ok((brief.position >= met.expunged).then_some(met))
    }
}

/// Hands `each` every event of `set`'s kind in `home`'s log from position `from` on, in order, with
/// its name, its record and who an earlier build says started it, a page at a time, until it says it
/// has enough. Those of archived records are left out.
fn events(
    view: &View<'_>,
    set: &TableSet,
    home: &str,
    mut from: u64,
    mut each: impl FnMut(&Brief, &str, &mut Met, Option<&str>) -> Result<bool, StoreError>,
) -> Result<(), StoreError> {
    let through = view.last_sequence(home);
    let mut archived = Archived::of(view, set, home);
    let mut scan = Scan::default();
    while let Some(last) = scan.read(view, home, set.code.as_str(), from)? {
        for Scanned { brief, name, started_by } in scan.events.iter().filter(|event| event.brief.position <= through) {
            let name = &scan.text[name.clone()];
            let Some(record) = archived.record(brief, name)? else { continue };
            if !each(brief, name, record, started_by.clone().map(|by| &scan.text[by]))? {
                return Ok(());
            }
        }
        if last >= through {
            return Ok(());
        }
        from = last + 1;
    }
    Ok(())
}

/// What a row says of the change that wrote it.
#[derive(Clone, Copy)]
struct Told {
    at: Timestamp,
    by: Word,
}

/// The changes of one home's log, as its rows tell them.
struct Changes<'v> {
    view: &'v View<'v>,
    home: &'v str,
    /// The last one read: the entries of one change follow each other.
    last: Option<(u64, Told)>,
}

impl<'v> Changes<'v> {
    fn of(view: &'v View<'v>, home: &'v str) -> Self {
        Self { view, home, last: None }
    }

    /// What change `seq` says, who asked for it among the texts of `rows`.
    fn told(&mut self, seq: u64, rows: &mut Rows<'_>) -> Result<Told, StoreError> {
        if let Some((_, told)) = self.last.filter(|(last, _)| *last == seq) {
            return Ok(told);
        }
        let told = match self.view.state.recent_change(self.home, seq) {
            Some(change) => Some(Told { at: change.at, by: rows.who(change.by.shown()) }),
            None => {
                let mut told = None;
                self.view.core.log.lend_entry(self.home, seq, |lent| {
                    if let Lent::Change(change) = lent {
                        told = Some(Told { at: change.at, by: rows.who(change.by) });
                    }
                })?;
                told
            }
        };
        let told = told.ok_or_else(|| StoreError::MissingChange { home: self.home.to_owned(), seq })?;
        self.last = Some((seq, told));
        Ok(told)
    }
}

/// One record's entries, being read back from its last.
struct Thread<'v> {
    name: &'v str,
    /// The name among the texts of the rows, once one has it.
    word: Word,
    /// Which of the pages holds its next events, and where in it they are.
    page: usize,
    left: Range<usize>,
    /// Whether its first entry has been read.
    whole: bool,
    /// Whether it has entries after the read's start, which may say that what comes before them is of
    /// an archived record that had the name.
    later: bool,
}

/// The pages of the records being read, each used again once its record is done with it.
#[derive(Default)]
struct Pages {
    events: Vec<[Option<Brief>; RECORD_PAGE as usize]>,
    free: Vec<usize>,
}

impl Pages {
    fn take(&mut self) -> usize {
        self.free.pop().unwrap_or_else(|| {
            self.events.push([None; RECORD_PAGE as usize]);
            self.events.len() - 1
        })
    }
}

/// The events of one kind in one home's log, from the last back. Each record's last position is held
/// in memory and its entries are read by its name, so no other kind's entries are passed over, and no
/// more of this one's than the records on the page have.
struct Back<'v> {
    view: &'v View<'v>,
    kind: &'v str,
    home: &'v str,
    changes: Changes<'v>,
    /// The records with entries left, each by the highest position its next may have.
    next: BinaryHeap<(u64, usize)>,
    threads: Vec<Thread<'v>>,
    pages: Pages,
}

/// The next event of a home's log, the record it is of, and what its change says.
struct Head {
    brief: Brief,
    thread: usize,
    told: Told,
}

impl<'v> Back<'v> {
    /// The events at or before position `from`.
    fn of(view: &'v View<'v>, set: &'v TableSet, home: &'v str, from: u64) -> Self {
        let records = view.state.last_entries(home, set.code);
        let thread =
            |name, last| Thread { name, word: Word::default(), page: 0, left: 0..0, whole: false, later: last > from };
        let (next, threads) =
            records.enumerate().map(|(at, (name, last))| ((last.min(from), at), thread(name, last))).unzip();
        Self { view, kind: set.code.as_str(), home, changes: Changes::of(view, home), next, threads, pages: Pages::default() }
    }

    fn next(&mut self, rows: &mut Rows<'_>) -> Result<Option<Head>, StoreError> {
        while let Some((at, number)) = self.next.pop() {
            let thread = &mut self.threads[number];
            if std::mem::take(&mut thread.later) && last_expunged(self.view, self.kind, self.home, thread.name)? > at {
                continue;
            }
            if thread.left.is_empty() {
                let page = self.pages.take();
                let (events, mut read) = (&mut self.pages.events[page], 0);
                let history = History::of(self.home, self.kind, thread.name, RECORD_PAGE).newest_first().from(at);
                let entries = self.view.core.log.lend_history(history, |lent| {
                    if let Lent::Event(event) = lent {
                        events[read] = Some(Brief::of(&event));
                        read += 1;
                    }
                })?;
                (thread.page, thread.left, thread.whole) = (page, 0..read, entries < RECORD_PAGE as usize);
            }
            let page = &self.pages.events[thread.page];
            let first = |left: &Range<usize>| page[left.clone()].first().copied().flatten();
            let Some(brief) = first(&thread.left) else {
                self.pages.free.push(thread.page);
                continue;
            };
            if brief.position < at {
                self.next.push((brief.position, number));
                continue;
            }
            thread.left.start += 1;
            // What comes before it is of an archived record that had the name.
            if brief.cause == Cause::Expunge {
                thread.left = 0..0;
                self.pages.free.push(thread.page);
                continue;
            }
            match first(&thread.left) {
                Some(before) => self.next.push((before.position, number)),
                None => {
                    self.pages.free.push(thread.page);
                    if !thread.whole && brief.position > 1 {
                        self.next.push((brief.position - 1, number));
                    }
                }
            }
            return Ok(Some(Head { brief, thread: number, told: self.changes.told(brief.change, rows)? }));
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
    columns: Vec<Column>,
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
        let columns = descriptor.key.iter().chain(&descriptor.columns).map(|column| Column::named(&column.name)).collect();
        Ok(Self { set, names: Names::of(set), causes, columns, fields: descriptor.filterable(), descriptor })
    }
}

/// Rows of a log table being read, and where among their texts the names its description gives are.
struct Rows<'r> {
    projection: &'r Projection<'r>,
    filter: Option<&'r Checked<Condition>>,
    written: Writing,
    /// Each cause met, by its name in the log.
    causes: Vec<(&'static str, Word)>,
    edges: Vec<Word>,
    labels: Vec<Word>,
    /// Who asked for the changes met.
    asked: HashMap<Box<str>, Word>,
}

/// An entry as its row is made.
struct Entry<'e> {
    home: Word,
    brief: &'e Brief,
    name: &'e str,
    /// `name` among the rows' texts, once one of them has it.
    word: &'e mut Word,
    told: Told,
    /// Who an earlier build says started the record, where the change does not say who asked.
    started_by: Option<&'e str>,
}

impl<'r> Rows<'r> {
    fn new(projection: &'r Projection<'r>, filter: Option<&'r Checked<Condition>>) -> Self {
        let mut written = Writing::default();
        let edges = projection.set.edge_names.iter().map(|name| written.words.add(name)).collect();
        let labels = projection.names.labels.iter().map(|(_, name)| written.words.add(name)).collect();
        Self { projection, filter, written, causes: Vec::new(), edges, labels, asked: HashMap::new() }
    }

    fn who(&mut self, by: Option<&str>) -> Word {
        let Some(by) = by else { return Word::default() };
        if let Some(word) = self.asked.get(by) {
            return *word;
        }
        let word = self.written.words.add(by);
        self.asked.insert(by.into(), word);
        word
    }

    fn cause(&mut self, cause: &'static str) -> Word {
        if let Some((_, word)) = self.causes.iter().find(|(met, _)| *met == cause) {
            return *word;
        }
        let word = self.projection.causes.get(cause).map_or(Word::default(), |name| self.written.words.add(name));
        self.causes.push((cause, word));
        word
    }

    /// The row of `entry`, where the filter keeps it.
    fn row(&mut self, entry: Entry<'_>) -> Option<Packed> {
        let Entry { home, brief, name, word, told, started_by } = entry;
        let named = |words: &[Word], at: Option<usize>| at.map_or(Word::default(), |at| words[at]);
        let (edge, from, to) = match brief.cause {
            Cause::Edge { edge, from, to } => {
                let names = &self.projection.names;
                (named(&self.edges, names.edge(edge)), named(&self.labels, names.label(from)), named(&self.labels, names.label(to)))
            }
            _ => Default::default(),
        };
        if word.is_none() {
            *word = self.written.words.add(name);
        }
        let by = if told.by.is_none() { self.who(started_by) } else { told.by };
        let cause = self.cause(brief.cause.name());
        let row = Packed { sequence: brief.position, at: Some(told.at), home, name: *word, cause, edge, from, to, by };
        let Some(filter) = self.filter else { return Some(row) };
        self.written.compared();
        filter.evaluate(&Cells { row: &row, rows: &self.written, projection: self.projection }).is_true().then_some(row)
    }

    fn finish(self) -> LogRows {
        self.written.finish(&self.projection.columns)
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
    let mut counted: BTreeMap<(usize, usize), u64> = BTreeMap::new();
    for log in view.state.log_names().filter(|log| home.is_none_or(|home| home == &***log)) {
        events(view, set, log, 1, |event, of, _, _| {
            let Cause::Edge { from, to, .. } = event.cause else { return Ok(true) };
            if name.is_none_or(|name| name == of) {
                if let Some(labels) = names.label(from).zip(names.label(to)) {
                    *counted.entry(labels).or_default() += 1;
                }
            }
            Ok(true)
        })?;
    }
    // In the order of their names.
    let mut named: BTreeMap<(&str, &str), u64> = BTreeMap::new();
    for ((from, to), count) in counted {
        *named.entry((&names.labels[from].1, &names.labels[to].1)).or_default() += count;
    }
    Ok(named.into_iter().map(|((from, to), count)| (from.to_owned(), to.to_owned(), count)).collect())
}

/// A page being read: its rows, and where the next one starts.
struct Page<'r> {
    limit: usize,
    rows: Rows<'r>,
    /// The next position to read in each home's log that has one.
    next: Positions,
    more: bool,
}

impl Page<'_> {
    /// Takes `entry` of `home`'s log, which goes on after it at `next`. False once the page is full and
    /// another row is known to follow it.
    fn take(&mut self, home: &str, entry: Entry<'_>, next: u64) -> bool {
        if let Some(row) = self.rows.row(entry) {
            if self.rows.written.rows.len() == self.limit {
                self.more = true;
                return false;
            }
            self.rows.written.rows.push(row);
        }
        *self.next.get_mut(home).expect("a home being read") = next;
        true
    }
}

/// The last position of every home's log.
pub(crate) fn positions(view: &View<'_>) -> Positions {
    view.state.log_names().map(|log| (log.to_string(), view.last_sequence(log))).collect()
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
    let positions = positions(view);
    let first = |(home, through): (&String, &u64)| {
        let start = match order {
            LogOrder::Oldest => 1,
            LogOrder::Newest => *through,
        };
        let at = from.map_or(Some(start), |from| from.get(home).copied())?;
        (at > 0).then(|| (home.clone(), at))
    };
    let next = positions.iter().filter_map(first).collect();
    let mut page = Page { limit, rows: Rows::new(&projection, filter), next, more: false };
    match order {
        LogOrder::Oldest => {
            for (home, from) in page.next.clone() {
                let word = page.rows.written.words.add(&home);
                let mut changes = Changes::of(view, &home);
                events(view, projection.set, &home, from, |brief, name, record, started_by| {
                    let told = changes.told(brief.change, &mut page.rows)?;
                    let entry = Entry { home: word, brief, name, word: &mut record.name, told, started_by };
                    Ok(page.take(&home, entry, brief.position + 1))
                })?;
                if page.more {
                    break;
                }
                page.next.remove(&home);
            }
        }
        LogOrder::Newest => {
            let starts = page.next.clone();
            let homes: Vec<Word> = starts.keys().map(|home| page.rows.written.words.add(home)).collect();
            let mut backs: Vec<_> = starts.iter().map(|(home, from)| Back::of(view, projection.set, home, *from)).collect();
            let mut heads = backs.iter_mut().map(|back| back.next(&mut page.rows)).collect::<Result<Vec<_>, _>>()?;
            // The newest of the homes' next events, and of two as old the first home's.
            let newest = |heads: &[Option<Head>]| {
                let when = heads.iter().enumerate().filter_map(|(at, head)| Some((head.as_ref()?.told.at, Reverse(at))));
                when.max().map(|(_, Reverse(at))| at)
            };
            while let Some(at) = newest(&heads) {
                let Head { brief, thread, told } = heads[at].take().expect("the home's next event");
                let home = backs[at].home;
                let Thread { name, word, .. } = &mut backs[at].threads[thread];
                // Who an earlier build says started the record is told only from the oldest on.
                let entry = Entry { home: homes[at], brief: &brief, name, word, told, started_by: None };
                if !page.take(home, entry, brief.position - 1) {
                    break;
                }
                heads[at] = backs[at].next(&mut page.rows)?;
            }
        }
    }
    let Page { rows, next, more, .. } = page;
    Ok(TableRead { rows: rows.finish(), positions, next: more.then_some(next), descriptor: projection.descriptor })
}

/// The positions of the entries of the record `name`, which its entry at `expunged` archived.
fn entries_before(view: &View<'_>, kind: &str, home: &str, name: &str, expunged: u64) -> Result<Vec<u64>, StoreError> {
    let mut positions = Vec::new();
    let (mut before, mut ended) = (expunged, false);
    loop {
        let page = History::of(home, kind, name, PAGE.entries).newest_first().from(before - 1);
        let read = view.core.log.lend_history(page, |lent| {
            ended |= lent.what() == What::Expunge;
            if !ended {
                before = lent.position();
                positions.push(before);
            }
        })?;
        if ended || read < PAGE.entries as usize || before == 1 {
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
    let (mut rows, mut gone) = (Rows::new(&projection, filter), Writing::default());
    let mut scan = Scan::default();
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
        let last = scan.read(view, home, kind, since + 1)?;
        // Asked after the entries: some may have been removed between the two reads.
        if !view.reaches(home, since)? {
            return expired(home, &format!("no longer reaches back to position {since}"));
        }
        let (mut archived, mut changes) = (Archived::of(view, projection.set, home), Changes::of(view, home));
        let (word, went) = (rows.written.words.add(home), gone.words.add(home));
        for Scanned { brief, name, started_by } in scan.events.iter().filter(|event| event.brief.position <= through) {
            let name = &scan.text[name.clone()];
            if let Some(record) = archived.record(brief, name)? {
                let (told, started_by) = (changes.told(brief.change, &mut rows)?, started_by.clone().map(|by| &scan.text[by]));
                let row = rows.row(Entry { home: word, brief, name, word: &mut record.name, told, started_by });
                rows.written.rows.extend(row);
            } else if brief.cause == Cause::Expunge {
                let entries = entries_before(view, kind, home, name, brief.position)?;
                if entries.is_empty() {
                    return expired(home, &format!("no longer holds the entries of {name}, archived since"));
                }
                gone.rows.extend(entries.into_iter().map(|sequence| Packed { sequence, home: went, ..Packed::default() }));
            }
        }
        let last = last.unwrap_or(through).min(through);
        positions.insert(home.to_string(), last);
        if last < through {
            return Ok(LogSince::Changed { rows: rows.finish(), gone: gone.finish(&projection.columns), positions, more: true });
        }
    }
    Ok(LogSince::Changed { rows: rows.finish(), gone: gone.finish(&projection.columns), positions, more: false })
}
