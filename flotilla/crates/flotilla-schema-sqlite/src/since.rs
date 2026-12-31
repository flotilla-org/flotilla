//! What a reader that holds only its position in a log asks of it (#5913): whether the log still says
//! all that was written since, which fields a record's entries since then set, and what the record was
//! at that position, built again from the entries before it.
//!
//! Each reads one record's own entries, a page at a time, and keeps no entry of them.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

use flotilla_schema::{
    engine::{Entry, EntryLog, History, Logged, StateRecord, What, Written},
    By, Cause, ColumnDef, ColumnType, Event, KindCode, RecordName, Value,
};

use crate::{
    effect::Op,
    engine_state::{Held, MemoryHeld, Placed, RecordExtras},
    error::StoreError,
    memory::{descendants, Lowered},
    sql::KindSql,
    store::{Read, View},
};

/// A record's entries read at once.
const PAGE: u32 = 256;

/// A row by its table and its key without the record's.
type RowKey = (usize, Vec<Value>);

/// What the entries of one record after a position set.
#[derive(Debug, Default)]
pub struct Touched {
    /// How many entries were read: fewer than were written where some have been removed since.
    pub entries: u64,
    /// Whether a column was set that can hold what this build does not decode, so a record not read
    /// before may be read now.
    pub fallible: bool,
    /// Each row's data columns that were set; none for a row written whole.
    rows: BTreeMap<RowKey, Option<BTreeSet<usize>>>,
    /// The tables rows were taken from.
    removed: BTreeSet<usize>,
}

impl Touched {
    /// Whether data column `column` of the row `key` of `table` was set, or the row written whole.
    pub fn column(&self, table: usize, key: Vec<Value>, column: usize) -> bool {
        self.rows.get(&(table, key)).is_some_and(|columns| columns.as_ref().is_none_or(|columns| columns.contains(&column)))
    }

    /// Whether the row `key` of `table` was written whole.
    pub fn row(&self, table: usize, key: Vec<Value>) -> bool {
        self.rows.get(&(table, key)).is_some_and(Option::is_none)
    }

    /// Whether rows of `table` were removed.
    pub fn removed(&self, table: usize) -> bool {
        self.removed.contains(&table)
    }

    /// The keys of `table`'s rows written whole, those removed again among them.
    pub fn written(&self, table: usize) -> impl Iterator<Item = &[Value]> {
        self.rows.iter().filter(move |((of, _), columns)| *of == table && columns.is_none()).map(|((_, key), _)| key.as_slice())
    }

    /// About what it holds.
    pub fn bytes(&self) -> usize {
        self.rows.iter().map(|((_, key), columns)| 64 + 48 * key.len() + columns.as_ref().map_or(0, |columns| 16 * columns.len())).sum()
    }

    fn whole(&mut self, sql: &KindSql, table: usize, key: Vec<Value>) {
        self.fallible |= sql.tables[table].data().iter().any(fallible);
        self.rows.insert((table, key), None);
    }

    fn set(&mut self, sql: &KindSql, table: usize, key: Vec<Value>, columns: Range<usize>) {
        self.fallible |= sql.tables[table].data()[columns.clone()].iter().any(fallible);
        if let Some(set) = self.rows.entry((table, key)).or_insert_with(|| Some(BTreeSet::new())) {
            set.extend(columns);
        }
    }

    fn take(&mut self, sql: &KindSql, event: &Event) -> Result<(), StoreError> {
        self.entries += 1;
        let create = matches!(event.cause, Cause::Create);
        if let Cause::Delete | Cause::Expunge = event.cause {
            self.removed.extend(0..sql.tables.len());
            return Ok(());
        }
        for op in sql.lower(&event.effect, i64::try_from(event.home_seq).unwrap_or(i64::MAX), create, false)? {
            match op {
                Op::Root { .. } => self.whole(sql, 0, Vec::new()),
                Op::Insert { table, key, .. } | Op::Put { table, key, .. } => self.whole(sql, table, key),
                Op::Set { table, key, field, .. } => self.set(sql, table, key, sql.tables[table].fields[field].columns.clone()),
                Op::State { table, key, group, .. } => {
                    for &field in &sql.tables[table].groups[group].fields {
                        self.set(sql, table, key.clone(), sql.tables[table].fields[field].columns.clone());
                    }
                }
                Op::Delete { table, .. } => {
                    self.removed.insert(table);
                    self.removed.extend(descendants(sql, table));
                }
                Op::DeleteResource => self.removed.extend(0..sql.tables.len()),
                // It marks the record unread from here on.
                Op::Unread => self.fallible = true,
            }
        }
        Ok(())
    }
}

/// Whether `column` can hold what this build does not decode.
fn fallible(column: &ColumnDef) -> bool {
    !matches!(column.ty, ColumnType::Integer | ColumnType::Number | ColumnType::Bool | ColumnType::Text | ColumnType::Timestamp)
}

/// A record as it was at an earlier position of its log.
pub struct Rebuilt {
    kind: KindCode,
    name: String,
    home: String,
    /// None where it was not held.
    placed: Option<Arc<Placed>>,
}

impl Rebuilt {
    /// The record, for as long as this holds it; none where it was not held.
    pub fn held(&self) -> Option<MemoryHeld<'_>> {
        let name = RecordName { kind: self.kind, name: &self.name, home: &self.home };
        self.placed.as_ref().map(|placed| MemoryHeld::of(name, placed))
    }

    /// The bytes of its rows.
    pub fn bytes(&self) -> usize {
        self.placed.as_ref().map_or(0, |placed| placed.flat.bytes())
    }
}

impl View<'_> {
    /// Whether `home`'s log says all that was written after `position`: by its entries, or by an
    /// expunge, whose record's earlier entries may be gone.
    ///
    /// Not so once the log was taken from another host as a full copy past the position: the entries
    /// up to where the copy was made are not in it. The floor alone does not say so, as an archived
    /// record's removed entries raise it too. This host's own log is written here and never copied.
    pub(crate) fn reaches(&self, home: &str, position: u64) -> Result<bool, StoreError> {
        let own = home == self.home();
        Ok(own || position >= self.resume_floor(home)? || self.entries().written_before_copies(home, position)?)
    }
}

impl Read<'_> {
    /// Whether `home`'s log says all that was written after `position`: see [`View::reaches`].
    pub fn reaches(&self, home: &str, position: u64) -> Result<bool, StoreError> {
        self.view().reaches(home, position)
    }

    /// What `home` wrote about its records of `kinds` after `after`, through `through`, in its order:
    /// every entry, as [`Read::written`] is not.
    pub fn entries_of(&self, home: &str, kinds: &[KindCode], after: u64, through: u64) -> Result<Vec<Written>, StoreError> {
        Ok(self.view().entries().written(home, kinds, after, through)?)
    }

    /// Hands `each` the entries of `record` from `from` through `through`.
    fn entries_between(
        &self,
        record: RecordName<'_>,
        from: u64,
        through: u64,
        mut each: impl FnMut(Event) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let mut from = from;
        loop {
            let page = History::of(record.home, record.kind.as_str(), record.name, PAGE).from(from);
            let page = self.view().entries().history(page)?;
            let last = page.last().map(Logged::position).filter(|last| page.len() == PAGE as usize && *last < through);
            for logged in page {
                match logged.entry {
                    Entry::Event(event) if event.home_seq <= through => each(event)?,
                    _ => {}
                }
            }
            let Some(last) = last else { return Ok(()) };
            from = last + 1;
        }
    }

    /// What the entries of `record` after `after` set, as far as this read holds its home.
    pub fn touched(&self, record: RecordName<'_>, after: u64) -> Result<Touched, StoreError> {
        let sql = self.view().sql(record.kind)?;
        let mut touched = Touched::default();
        self.entries_between(record, after + 1, self.view().last_sequence(record.home), |event| touched.take(sql, &event))?;
        Ok(touched)
    }

    /// `record` as it was at `position`, from its entries up to there: none where they do not say, as
    /// where the log began from a copy after the record was made, or the record is archived.
    pub fn rebuilt(&self, record: RecordName<'_>, position: u64) -> Result<Option<Rebuilt>, StoreError> {
        let log = self.view().entries();
        let named = History::of(record.home, record.kind.as_str(), record.name, 1);
        let newest = |history: History<'_>| -> Result<Option<(u64, What)>, StoreError> {
            Ok(log.history(history)?.first().map(|logged| (logged.position(), logged.entry.what())))
        };
        let up_to = |what| newest(History { from: position, ..named.newest_first().only(what) });
        let rebuilt = |placed: Option<Placed>| {
            let (kind, name, home) = (record.kind, record.name.to_owned(), record.home.to_owned());
            Ok(Some(Rebuilt { kind, name, home, placed: placed.map(Arc::new) }))
        };
        let created = up_to(What::Create)?.map(|(at, _)| at);
        let ended = up_to(What::Delete)?.max(up_to(What::Expunge)?.map(|(at, _)| (at, What::Delete))).map(|(at, _)| at);
        let Some(created) = created.filter(|created| ended.is_none_or(|ended| ended < *created)) else {
            if ended.is_some() {
                return rebuilt(None);
            }
            // Entries that do not begin with a create are what a copy carried.
            if newest(History { from: position, ..named.newest_first() })?.is_some() {
                return Ok(None);
            }
            return match newest(named.from(position + 1))? {
                Some((_, What::Create)) => rebuilt(None),
                _ => Ok(None),
            };
        };
        let state = &self.view().state;
        let (mut held, mut at, mut marked, mut made_by) = (None, created, false, By::Nobody);
        let mut lost = false;
        self.entries_between(record, created, position, |event| {
            if lost {
                return Ok(());
            }
            at = event.home_seq;
            if at == created {
                let missing = || StoreError::MissingChange { home: event.home.clone(), seq: event.change };
                made_by = event.made_by(&*self.view().change(&event.home, event.change)?.ok_or_else(missing)?);
            }
            match state.schema.lowering.move_rows(held.take(), &event) {
                Ok(lowered) => {
                    held = lowered.map(|Lowered { rows, unread }| {
                        marked |= unread;
                        rows
                    })
                }
                // Entries that do not follow each other are not all of the record's.
                Err(_) => lost = true,
            }
            Ok(())
        })?;
        let Some(mut rows) = held.filter(|_| !lost) else { return Ok(None) };
        rows.sort();
        let (kind, name) = (record.kind, record.name.to_owned());
        let record = StateRecord { kind, name, position: at, created: None, made_by, why: None, rows, unread: false };
        rebuilt(Some(state.schema.pack(Held { record, marked, extras: RecordExtras::default() })))
    }
}
