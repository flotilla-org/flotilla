//! Fixture kinds and helpers, for the store's tests and the table reads' (dev-only).
//!
//! The stored kinds are the engine's machine declarations (#3319, #3373 ruling 4): Message,
//! AgentSession, Person, Convoy, Vessel, Promise and AwaitingReply from
//! `flotilla_state_machines::machines`, registered through the engine's production registry, and
//! `TerminalSession`, a lifecycle kind whose request is declared here (`terminal`); each is stored
//! as the engine's `Resource`, declared by its spec (#3392 ruling D5). Their edges are real transitions: each fixture's [`Fixture::edge`] builds a
//! home holding the stored resource, a world that makes a drawn edge pass its gate, applies the
//! edge through the engine, and turns the result into the stored edge ([`engine::drive`]). Every
//! stored transition is one the engine's rules allow. The resources' specs, states and history are
//! generated freely: history is never read to decide, and a stored resource need not be one the
//! engine could have reached. A generated resource has an empty name and version 0; a load gives
//! it the store's (`Kind::with_identity`), so tests compare loads with models identified the same
//! way.
//!
//! The synthetic kinds cover the derive features no engine kind uses yet: the label-plus-data
//! `Ticket` (`ticket`), and `Referral` and `Dossier` (`synthetic`, whose module doc lists each
//! feature with its expected first real user).
//!
//! Each fixture generates values in two modes ([`Pick`]): drawn by Hegel, or fixed by a covering
//! index, so that a fixture's covering indexes `0..COVERING` reach every enum variant, nested ones
//! included, every label, and both empty and non-empty collections. [`Fixture::evolve`] generates
//! a spec edit: spec fields and child tables change freely, while states and `records` and
//! `history` rows stay as they are. [`Fixture::edge`] generates an edge, the only write that moves
//! those. Generated rows carry arbitrary version stamps; [`Fixture::stamped`] gives the stamps the
//! store writes instead.

pub mod agent_session;
pub mod awaiting_reply;
pub mod convoy;
pub mod engine;
pub mod later_build;
pub mod message;
pub mod person;
pub mod promise;
pub mod service;
pub mod states;
pub mod steps;
pub mod synthetic;
pub mod terminal;
pub mod ticket;
pub mod vessel;

use std::{
    fmt::Debug,
    sync::atomic::{AtomicU64, Ordering},
};

use chrono::{DateTime, Utc};
use flotilla_schema::{
    engine::{start_logs, EntryLog, PageLimit},
    Address, Edge, EdgeEvent, Event, Identity, Kind, KindCode, KindRegistry, NewChange, Position, Records, Ref, Timestamp,
};
use flotilla_schema_sqlite::{stream, Applied, SqliteState, Store, StoreError, StoreOptions, Write};
pub use flotilla_state_machines::{
    machines::{
        agent_session::AgentSession, awaiting_reply::AwaitingReply, convoy::Convoy, message::Message, person::Person, promise::Promise,
        service::Service, vessel::Vessel,
    },
    Resource,
};
use hegel::{generators as gs, TestCase};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

pub use self::{
    synthetic::{Dossier, Referral},
    terminal::TerminalSession,
    ticket::Ticket,
};

pub const LOCAL: &str = "local";

/// A synthetic kind's edge document: the edge's arguments and the resources its gate read, never
/// expanded into columns or tables. (The engine kinds' documents are `EdgePayload`.)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payload<A> {
    pub args: A,
    pub reads: Vec<GateRead>,
}

/// A resource a gate read, at the version it read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateRead {
    pub observed: Identity,
    pub version: u64,
}

/// `args` with up to two drawn gate reads.
pub fn payload<A>(tc: &TestCase, pick: Pick, args: A) -> Payload<A> {
    Payload { args, reads: list(tc, pick, 2, |_| GateRead { observed: identity(tc), version: seq(tc) }) }
}

/// A store homed at `home`.
pub fn store_at(home: &str) -> Store {
    Store::in_memory(home, registry()).expect("store")
}

/// Streams `source`'s home to `target`: a snapshot when `after` is none, else the entries after it.
pub fn sync(source: &mut Store, target: &mut Store, after: Option<u64>) {
    let home = source.home().to_owned();
    stream::Follower::new(target).receive(&home, |sink| stream::serve(source, after, Timestamp(9_999), sink).map(|_| ())).expect("sync");
}

/// The writer and time of the fixtures' creates, spec edits, deletes and expunges.
pub fn origin() -> NewChange {
    NewChange::new("fixture", Timestamp(1))
}

/// Records in `write` the changes of `events` as `source` holds them, as a stream sends each
/// entry's change before it (#4024): an entry applies only after its change.
pub fn carry_changes(source: &mut Store, write: &mut Write<'_>, events: &[Event]) {
    for change in source.read().expect("read").changes_of(events).expect("changes") {
        write.record_change(&change).expect("record change");
    }
}

/// Applies `event` in `write`, its change ahead of it, as a stream sends them: entries arrive in the
/// order of their home's log.
pub fn carry(source: &mut Store, write: &mut Write<'_>, event: &Event) -> Result<Applied, StoreError> {
    for change in source.read()?.changes_of(std::slice::from_ref(event))? {
        write.record_change(&change)?;
    }
    write.apply(event)
}

/// An edge event from `from` to `to`, with a drawn writer and time.
pub fn event<L, E, A>(tc: &TestCase, edge: E, from: L, to: L, payload: Payload<A>) -> EdgeEvent<L, E, Payload<A>> {
    EdgeEvent { edge, from, to, at: timestamp(tc), arguments: payload }
}

/// A generated fixture kind.
pub trait Fixture: Kind + Clone + PartialEq + Debug {
    /// Covering indexes `0..COVERING` reach every variant, every label and both empty and
    /// non-empty collections.
    const COVERING: usize;
    fn generate(tc: &TestCase, pick: Pick) -> Self;
    /// A spec edit of `self`: spec fields drawn afresh by `pick`, states and records kept.
    fn evolve(&self, tc: &TestCase, pick: Pick) -> Self;
    /// An edge on `self` drawn by `pick`, and the value it leads to (appended rows with arbitrary
    /// stamps; see [`Fixture::stamped`]). `None` when no edge applies: an engine kind in an end
    /// state, or one whose stored data no gate accepts.
    fn edge(&self, tc: &TestCase, pick: Pick) -> Option<(Edge<Self>, Self)>;
    /// The value a load returns: times floored to microseconds.
    fn stored(&self) -> Self {
        self.clone()
    }
    /// `self` as written at `version`: every records and history row that `before` (the value the
    /// write replaced; `None` for an insert) lacks is stamped with `version`.
    fn stamped(&self, before: Option<&Self>, version: u64) -> Self;
}

/// The production registry plus the test kinds, which therefore cannot take a production code.
pub fn registry() -> KindRegistry {
    let mut registry = flotilla_state_machines::kinds().expect("production kinds register");
    registry.register::<TerminalSession>().expect("fixture kinds register");
    registry.register::<Ticket>().expect("fixture kinds register");
    registry.register::<Referral>().expect("fixture kinds register");
    registry.register::<Dossier>().expect("fixture kinds register");
    registry
}

/// `store` closed and opened again by this build.
pub fn restarted(store: Store) -> Store {
    let home = store.home().to_owned();
    store.restarted(&home, registry(), StoreOptions::default()).expect("the store opens again")
}

/// The kind tables a host's store was before the engine log, holding what `store` does.
pub fn kind_tables(store: &Store) -> Connection {
    static TABLES: AtomicU64 = AtomicU64::new(0);
    // A name every connection to one database uses; it is there while any is open.
    let name = format!("file:kind-tables-{}?mode=memory&cache=shared", TABLES.fetch_add(1, Ordering::Relaxed));
    let tables = Connection::open(&name).expect("connection");
    write_kind_tables(store, || Connection::open(&name).expect("connection"));
    tables
}

/// Writes what `store` holds as a host's store was before the engine log: its records in their
/// kind tables and its entries, through the state backend that keeps those, and when each other
/// home was last heard.
pub fn write_kind_tables(store: &Store, open: impl Fn() -> Connection) {
    let mut state = SqliteState::open(open(), KindRegistry::clone(store.kinds())).expect("the state opens");
    start_logs(&**store.log(), &mut state, PageLimit::default()).expect("the log rebuilds");
    drop(state);
    let conn = open();
    for info in store.log().logs().expect("logs") {
        if let Some(at) = info.heard_at {
            conn.execute("INSERT OR IGNORE INTO strings (domain, s) VALUES ('hm', ?1)", [&info.name]).expect("home");
            conn.execute(
                "INSERT INTO stream_watermark (home, home_seq, applied_through) SELECT id, ?2, ?3 FROM strings WHERE domain = 'hm' AND s = ?1",
                params![info.name, info.next - 1, at.0],
            )
            .expect("watermark");
        }
    }
}

pub fn store() -> Store {
    Store::in_memory(LOCAL, registry()).expect("open store")
}

/// How a generator chooses each enum variant, option and collection size: drawn by Hegel, or
/// fixed by a covering index.
#[derive(Debug, Clone, Copy)]
pub enum Pick {
    Draw,
    Cover(usize),
}

/// Structural shapes per round of covering indexes; see each fixture's `COVERING`.
pub const SHAPES: usize = 16;

impl Pick {
    /// The variant index in `0..count`; `cover` maps a structural shape to it.
    pub fn variant(self, tc: &TestCase, count: usize, cover: impl FnOnce(usize) -> usize) -> usize {
        match self {
            Pick::Draw => tc.draw(gs::integers::<usize>().min_value(0).max_value(count - 1)),
            Pick::Cover(index) => cover(index % SHAPES) % count,
        }
    }

    /// A choice in `0..radix`: the covering index's digit at `place` (the product of the radixes
    /// of the digits below it), so independent choices of one value take every combination.
    pub fn digit(self, tc: &TestCase, radix: usize, place: usize) -> usize {
        match self {
            Pick::Draw => tc.draw(gs::integers::<usize>().min_value(0).max_value(radix - 1)),
            Pick::Cover(index) => (index / place) % radix,
        }
    }

    /// Whether an option is present; shapes below `until` are present.
    pub fn some(self, tc: &TestCase, until: usize) -> bool {
        match self {
            Pick::Draw => tc.draw(gs::booleans()),
            Pick::Cover(index) => index % SHAPES < until,
        }
    }

    /// A collection size in `0..=max`: every size in turn when covering.
    pub fn count(self, tc: &TestCase, max: usize) -> usize {
        match self {
            Pick::Draw => tc.draw(gs::integers::<usize>().min_value(0).max_value(max)),
            Pick::Cover(index) => index % (max + 1),
        }
    }

    /// The pick for the `n`th element of a collection: covering shifts the index, so the elements
    /// of one value take different shapes.
    pub fn nth(self, n: usize) -> Pick {
        match self {
            Pick::Draw => Pick::Draw,
            Pick::Cover(index) => Pick::Cover(index + n),
        }
    }
}

/// A list of `pick.count(max)` elements, each with its own shifted pick.
pub fn list<T>(tc: &TestCase, pick: Pick, max: usize, mut element: impl FnMut(Pick) -> T) -> Vec<T> {
    (0..pick.count(tc, max)).map(|n| element(pick.nth(n))).collect()
}

/// A version stamp as a generator leaves it: anywhere in the storable range, since the store
/// replaces it with the appending write's sequence.
pub fn version(tc: &TestCase) -> u64 {
    tc.draw(gs::integers::<u64>().min_value(0).max_value(i64::MAX as u64))
}

/// Records of `pick.count(max)` elements, each with its own shifted pick and a drawn stamp.
pub fn records<T>(tc: &TestCase, pick: Pick, max: usize, element: impl FnMut(Pick) -> T) -> Records<T> {
    let mut records = Records::new();
    for record in list(tc, pick, max, element) {
        records.append(version(tc), record).expect("room");
    }
    records
}

/// `records` with `record` appended, stamped arbitrarily.
pub fn appended<T: Clone>(tc: &TestCase, records: &Records<T>, record: T) -> Records<T> {
    let mut next = records.clone();
    next.append(version(tc), record).expect("room");
    next
}

/// `records` with the row at `position` replaced through `f`, keeping its stamp: how an edge
/// changes a records row.
pub fn replaced<T: Clone>(records: &Records<T>, position: Position, mut f: impl FnMut(&T) -> T) -> Records<T> {
    let mut next = Records::new();
    for row in records {
        next.append(row.version, if row.position == position { f(&row.record) } else { row.record.clone() }).expect("room");
    }
    next
}

/// A position of a non-empty `records`, drawn or covered.
pub fn position<T>(tc: &TestCase, pick: Pick, records: &Records<T>) -> Position {
    let index = pick.variant(tc, records.len(), |index| index);
    Position(u32::try_from(index).expect("small fixture"))
}

/// `records` as written at `version`: rows at positions `before` lacks take `version`; each
/// record passes through `inner` with its counterpart in `before`, for records nested in it.
pub fn stamp<T>(records: &Records<T>, before: Option<&Records<T>>, version: u64, mut inner: impl FnMut(&T, Option<&T>) -> T) -> Records<T> {
    let mut stamped = Records::new();
    for row in records {
        let previous = before.and_then(|before| before.get(row.position));
        stamped
            .append(previous.map_or(version, |_| row.version), inner(&row.record, previous.map(|previous| &previous.record)))
            .expect("room");
    }
    stamped
}

/// `records` as written at `version`, its rows holding no records of their own.
pub fn stamp_flat<T: Clone>(records: &Records<T>, before: Option<&Records<T>>, version: u64) -> Records<T> {
    stamp(records, before, version, |record, _| record.clone())
}

pub fn code_enum<E: Copy>(tc: &TestCase, pick: Pick, all: &[E]) -> E {
    match pick {
        Pick::Draw => all[tc.draw(gs::integers::<usize>().min_value(0).max_value(all.len() - 1))],
        Pick::Cover(index) => all[index % all.len()],
    }
}

pub fn seq(tc: &TestCase) -> u64 {
    tc.draw(gs::integers::<u64>().min_value(0).max_value(i64::MAX as u64))
}

/// Interned values collide often, so equal strings share `strings` rows.
pub fn name(tc: &TestCase) -> String {
    tc.draw(gs::sampled_from(vec!["alice".to_owned(), "bob".to_owned(), String::new(), "ünïcødé".to_owned()]))
}

/// The project-rooted address of `name`, for hand-written rows.
pub fn addr(name: &str) -> Address {
    Address::project(name).expect("valid name")
}

/// Addresses (#3392 G1) from a small set, so equal addresses share one interned string: a
/// project, a role inbox under it (its value escaped), and a change request outside flotilla.
pub fn address(tc: &TestCase) -> Address {
    let text = tc.draw(gs::sampled_from(vec![
        "project:alice",
        "project:bob",
        "project:alice/role:co%20der",
        "forge:github/repo:flotilla-org%2Fflotilla/cr:42",
    ]));
    text.parse().expect("canonical fixture address")
}

/// A condition about one of [`address`]'s addresses.
pub fn condition(tc: &TestCase) -> flotilla_address::Condition {
    let literal = tc.draw(gs::sampled_from(vec!["Done", "passing", "\"two words\""]));
    format!("{} .phase == {literal}", address(tc)).parse().expect("canonical fixture condition")
}

/// Map keys and set values from a small alphabet, so they collide and dedupe.
pub fn key(tc: &TestCase) -> String {
    tc.draw(gs::text().alphabet("ab").max_size(2))
}

pub fn home(tc: &TestCase) -> String {
    tc.draw(gs::sampled_from(vec![LOCAL.to_owned(), "elsewhere".to_owned()]))
}

/// References to targets that mostly do not exist: writing one creates its identity row.
pub fn reference<K>(tc: &TestCase) -> Ref<K> {
    Ref::new(name(tc), home(tc))
}

pub fn identity(tc: &TestCase) -> Identity {
    Identity { kind: KindCode::new(tc.draw(gs::sampled_from(vec!["a", "k1", "zz_9", "abcdefgh"]))), name: name(tc), home: home(tc) }
}

pub fn timestamp(tc: &TestCase) -> Timestamp {
    Timestamp(tc.draw(gs::integers::<i64>()))
}

/// Text that spans the empty string, ASCII, multi-byte characters and SQL quoting characters.
pub fn text(tc: &TestCase) -> String {
    match tc.draw(gs::integers::<u8>().min_value(0).max_value(2)) {
        0 => tc.draw(gs::text().max_size(12)),
        1 => {
            tc.draw(gs::sampled_from(vec![String::new(), "'".to_owned(), "\"; DROP TABLE message; --".to_owned(), "ünïcødé ✓".to_owned()]))
        }
        _ => tc.draw(gs::text().alphabet("ab").max_size(3)),
    }
}

/// A time with sub-microsecond digits, before or after the epoch.
pub fn time(tc: &TestCase) -> DateTime<Utc> {
    let seconds = tc.draw(gs::integers::<i64>().min_value(-2_000_000_000).max_value(4_000_000_000));
    let nanos = tc.draw(gs::integers::<u32>().min_value(0).max_value(999_999_999));
    DateTime::from_timestamp(seconds, nanos).expect("in range")
}

/// What a stored time loads back as: floored to whole microseconds.
pub fn floor(time: DateTime<Utc>) -> DateTime<Utc> {
    Timestamp::from_datetime(&time).to_datetime().expect("in range")
}
