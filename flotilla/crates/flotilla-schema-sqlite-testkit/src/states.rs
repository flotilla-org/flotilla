//! The states of the engine: both backends, holding what a store holds.

use std::{collections::BTreeMap, path::PathBuf};

use flotilla_schema::{
    engine::{DocumentSource, EngineState, Entry},
    ChangeHeader, Hash, KindRegistry,
};
use flotilla_schema_sqlite::{MemoryReading, MemoryState, SqliteReading, SqliteState, Store, Write, MAX_PAGE};
use rusqlite::Connection;
use tempfile::TempDir;

use crate::{
    carry,
    later_build::{Cell, LaterBuild},
};

/// Every entry of `home` in `source`, changes and events, in position order.
pub fn entries_of(source: &mut Store, home: &str) -> Vec<Entry> {
    let mut read = source.read().expect("read");
    let mut entries: Vec<Entry> = Vec::new();
    let mut after = 0;
    loop {
        let page = read.changes_since(home, after, 256).expect("events");
        let Some(last) = page.last() else { break };
        after = last.home_seq;
        entries.extend(page.into_iter().map(Entry::Event));
    }
    for seq in read.change_seqs(home, 0, u64::MAX).expect("changes") {
        entries.push(Entry::Change(read.change(home, seq).expect("change").expect("held")));
    }
    entries.sort_by_key(Entry::position);
    entries
}

/// Every document the entries carry.
#[derive(Default)]
pub struct Documents(pub BTreeMap<Hash, Vec<u8>>);

impl Documents {
    pub fn of(entries: &[Entry]) -> Documents {
        Documents(entries.iter().flat_map(|entry| entry.documents().map(|(hash, bytes)| (*hash, bytes.clone()))).collect())
    }
}

impl DocumentSource for Documents {
    fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, String> {
        Ok(hashes.iter().filter_map(|hash| self.0.get(hash).map(|bytes| (*hash, bytes.clone()))).collect())
    }
}

/// Applies `entries` to `state`, each event with its change.
pub fn apply_all(state: &mut dyn EngineState, entries: &[Entry], changes: &BTreeMap<u64, ChangeHeader>) {
    for entry in entries {
        let change = match entry {
            Entry::Event(event) => changes.get(&event.change),
            Entry::Change(_) => None,
        };
        state.apply(entry, change).unwrap_or_else(|error| panic!("apply {entry:?}: {error}"));
    }
}

pub fn changes_of(entries: &[Entry]) -> BTreeMap<u64, ChangeHeader> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Change(change) => Some((change.seq, change.clone())),
            Entry::Event(_) => None,
        })
        .collect()
}

/// Both backends holding what a store does, its every home's log applied, to be read in place: see
/// [`on_both_states`](crate::on_both_states).
pub struct BothStates {
    memory: MemoryState,
    sqlite: SqliteState,
    documents: Documents,
}

impl BothStates {
    pub fn of(source: &mut Store, kinds: &KindRegistry) -> BothStates {
        let mut states = BothStates::empty(kinds);
        for home in source.held_homes() {
            states.take(source, &home);
        }
        states
    }

    pub fn empty(kinds: &KindRegistry) -> BothStates {
        let connection = Connection::open_in_memory().expect("memory database");
        let sqlite = SqliteState::open(connection, kinds.clone()).expect("sqlite state");
        BothStates { memory: MemoryState::new(kinds), sqlite, documents: Documents::default() }
    }

    /// Applies `home`'s log, which `source` holds from its first entry.
    pub fn take(&mut self, source: &mut Store, home: &str) {
        let entries = entries_of(source, home);
        let changes = changes_of(&entries);
        self.documents.0.extend(Documents::of(&entries).0);
        apply_all(&mut self.memory, &entries, &changes);
        apply_all(&mut self.sqlite, &entries, &changes);
    }

    pub fn memory(&self) -> MemoryReading<'_> {
        self.memory.reading(&self.documents)
    }

    pub fn sqlite(&mut self) -> SqliteReading<'_> {
        self.sqlite.reading().expect("reading")
    }
}

/// What the home `here` holds: its own records and those `there` wrote, some as a later build wrote
/// them.
pub struct TwoHomes {
    dir: TempDir,
    kinds: KindRegistry,
}

impl TwoHomes {
    pub const HERE: &'static str = "here";
    pub const THERE: &'static str = "there";

    /// The records `write` writes at each home it is given.
    pub fn of(kinds: KindRegistry, mut write: impl FnMut(&str, &mut Write<'_>)) -> TwoHomes {
        let held = TwoHomes { dir: tempfile::tempdir().expect("a directory"), kinds };
        let mut here = held.store();
        let mut there = Store::in_memory(Self::THERE, held.kinds.clone()).expect("a store");
        for (home, store) in [(Self::HERE, &mut here), (Self::THERE, &mut there)] {
            let mut writing = store.write().expect("write");
            write(home, &mut writing);
            writing.commit().expect("commit");
        }
        let events = there.read().expect("read").changes_since(Self::THERE, 0, MAX_PAGE).expect("events");
        let mut writing = here.write().expect("write");
        for event in &events {
            carry(&mut there, &mut writing, event).expect("applied");
        }
        writing.commit().expect("commit");
        held
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("engine")
    }

    fn store(&self) -> Store {
        Store::open(&self.file(), Self::HERE, self.kinds.clone()).expect("the store")
    }

    /// `name`'s `column` as a later build wrote it, which this one cannot read.
    pub fn later(self, table: &str, name: &str, column: &str, cell: Cell<'_>) -> TwoHomes {
        let mut build = LaterBuild::over(&self.file(), self.kinds.clone());
        let record = build.record(table, name);
        build.write(table, &record, &[(column, cell)]);
        self
    }

    pub fn states(&self) -> BothStates {
        BothStates::of(&mut self.store(), &self.kinds)
    }
}

/// Runs one body over each of `$states` ([`BothStates`]) in turn, `$backend` its name and `$read` a
/// reference to its [`EngineRead`](flotilla_schema::read::EngineRead): the body compiles for each,
/// as a reader does.
#[macro_export]
macro_rules! on_both_states {
    ($states:expr, |$backend:ident, $read:ident| $body:expr) => {{
        let states: &mut $crate::states::BothStates = $states;
        {
            let ($backend, $read) = ("memory", &states.memory());
            $body
        }
        {
            let ($backend, $read) = ("sqlite", &states.sqlite());
            $body
        }
    }};
}
