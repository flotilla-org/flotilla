//! #5730: a watch of the store's records holds no rows, so what its client holds is checked after
//! every step against a fresh read: rows entering and leaving a filter, records deleted and made
//! again, a joined record's changes, a child table's rows, another home's writes, and the counts and
//! distinct values through all of them.
use super::{
    decided,
    summary_tests::{check_mirror, clauses, params, rows, summarised, Clause, Field, Mirror},
    testing::{self, next_past, synced},
    Message, Query, Resume, Row, Shape, TableSource,
};
use flotilla_engine_store::stream::Service;
use flotilla_provisioning_testkit::{replicate_home, replicate_home_tail};
use flotilla_schema::{shape::Was, Described, KindRegistry, NewChange, Part, Timestamp};
use futures::{stream::BoxStream, FutureExt, StreamExt};
use hegel::generators as gs;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

#[derive(flotilla_schema::Stored, Clone)]
#[store(kind = "WatchedOwner", code = "wo")]
pub(super) struct WatchedOwner {
    pub(super) label: String,
    pub(super) other: i64,
}

#[derive(flotilla_schema::Stored, Clone)]
#[store(kind = "WatchedItem", code = "wi", index(name = "by_owner", eq(owner)))]
pub(super) struct WatchedItem {
    pub(super) owner: String,
    pub(super) group: String,
    #[store(child)]
    pub(super) tags: Vec<WatchedTag>,
}

#[derive(flotilla_schema::Stored, Clone)]
pub(super) struct WatchedTag {
    pub(super) text: String,
}

const ITEM: &[Described] = &[Described::Joined { table: "watched_owner", on: Some("owner"), columns: &[("owner_label", "label")] }];

/// [`ITEM`] as a build has it that calls `group` `team`, and has a column `colour`.
pub(super) const ITEM_BEFORE: &[Described] = &[
    ITEM[0],
    Described::Computed { column: "team", parts: &[Part::Field { field: "group", after: "", until: None }] },
    Described::Computed { column: "colour", parts: &[Part::Text("red")] },
];
/// [`ITEM`] in the build after that one.
pub(super) const ITEM_AFTER: &[Described] = &[
    ITEM[0],
    Described::Renamed { column: "group", was: Was { name: "team", since: &[("client", 2)] } },
    Described::Removed(Was { name: "colour", since: &[("client", 2)] }),
];

fn kinds(item: &'static [Described]) -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<WatchedOwner>().expect("owner");
    kinds.register::<WatchedItem>().expect("item");
    kinds.describe(<WatchedItem as flotilla_schema::Kind>::CODE, "watched_item", item);
    kinds
}

pub(super) const HERE: &str = "here";
pub(super) const THERE: &str = "there";

/// This home's store, and that of a home it follows.
pub(super) struct Homes {
    directory: tempfile::TempDir,
    pub(super) here: Arc<Service>,
    pub(super) there: Arc<Service>,
    item: &'static [Described],
}

impl Homes {
    pub(super) fn open() -> Self {
        Self::described(ITEM)
    }

    /// Its items' table marked as `item` says.
    pub(super) fn described(item: &'static [Described]) -> Self {
        let directory = tempfile::tempdir().expect("directory");
        Self { here: Self::store(&directory, HERE, item), there: Self::store(&directory, THERE, item), directory, item }
    }

    fn store(directory: &tempfile::TempDir, home: &str, item: &'static [Described]) -> Arc<Service> {
        Arc::new(Service::open(&directory.path().join(home), home, kinds(item)).expect("open the store"))
    }

    /// This home's daemon started again over its store, which nothing else may still hold.
    pub(super) fn restart(&mut self) {
        let mut held = Arc::clone(&self.there);
        std::mem::swap(&mut held, &mut self.here);
        assert_eq!(Arc::strong_count(&held), 1, "the store is let go");
        drop(held);
        self.here = Self::store(&self.directory, HERE, self.item);
    }

    /// [`Self::restart`] as a build that marks its items' table as `item` says.
    pub(super) fn update(&mut self, item: &'static [Described]) {
        self.item = item;
        self.restart();
    }

    pub(super) fn table(&self, name: &str) -> TableSource {
        TableSource::Decided {
            service: Arc::clone(&self.here),
            people: Arc::new(flotilla_muster::People::in_memory()),
            name: name.into(),
            subject: None,
        }
    }

    /// Writes, at the followed home or here.
    pub(super) fn write(&self, away: bool, writes: &[Write]) {
        let service = if away { &self.there } else { &self.here };
        for write in writes {
            write.make(service);
        }
        if away {
            replicate_home_tail(&self.there, THERE, &self.here);
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Write {
    Item { name: String, owner: String, group: String, tags: Vec<String> },
    Owner { name: String, label: String },
    NoItem(String),
    NoOwner(String),
}

/// `value` as the record `name`, or no record of that name.
pub(super) fn put<K: flotilla_schema::Kind + Clone>(service: &Service, name: &str, value: Option<&K>) {
    let change = NewChange::new("test", Timestamp(1));
    service
        .with_store(|store| {
            let home = store.home().to_owned();
            let mut write = store.write()?;
            let current = match write.resolve(K::CODE, name, &home)? {
                Some(id) => write.load::<K>(id)?,
                None => None,
            };
            match (current, value) {
                (Some(current), Some(value)) => drop(write.update(&current, value, &change)?),
                (Some(current), None) => write.delete::<K>(current.stamp(), &change)?,
                (None, Some(value)) => drop(write.insert(name, value, &change)?),
                (None, None) => return Ok(()),
            }
            write.commit()
        })
        .expect("write");
}

impl Write {
    pub(super) fn make(&self, service: &Service) {
        match self {
            Self::Item { name, owner, group, tags } => {
                let tags = tags.iter().map(|text| WatchedTag { text: text.clone() }).collect();
                put(service, name, Some(&WatchedItem { owner: owner.clone(), group: group.clone(), tags }));
            }
            Self::Owner { name, label } => put(service, name, Some(&WatchedOwner { label: label.clone(), other: 0 })),
            Self::NoItem(name) => put::<WatchedItem>(service, name, None),
            Self::NoOwner(name) => put::<WatchedOwner>(service, name, None),
        }
    }

    pub(super) fn drawn(tc: &hegel::TestCase) -> Self {
        let one = |of: &[&str]| of[tc.draw(gs::integers::<usize>().max_value(of.len() - 1))].to_owned();
        match tc.draw(gs::integers::<u8>().max_value(6)) {
            0..=2 => Self::Item {
                name: one(&["i0", "i1", "i2", "i3"]),
                owner: one(&["o0", "o1", "none"]),
                group: one(&["a", "b", ""]),
                tags: (0..tc.draw(gs::integers::<usize>().max_value(3))).map(|_| one(&["x", "y"])).collect(),
            },
            3 | 4 => Self::Owner { name: one(&["o0", "o1"]), label: one(&["L", "M"]) },
            5 => Self::NoItem(one(&["i0", "i1", "i2", "i3"])),
            _ => Self::NoOwner(one(&["o0", "o1"])),
        }
    }
}

/// A row's key as its table names it.
fn key(row: &Row, keys: &[String]) -> Vec<Value> {
    keys.iter().map(|name| row[name].clone()).collect()
}

/// A watch, and what its client holds.
pub(super) struct Watching {
    stream: BoxStream<'static, Message>,
    keys: Vec<String>,
    pub(super) rows: BTreeMap<String, Row>,
    summary: Mirror,
    seen: u64,
    pub(super) resyncs: Vec<String>,
    /// The key of each row told by itself.
    pub(super) told: Vec<String>,
    pub(super) incarnation: String,
    /// The last position given.
    pub(super) position: Option<String>,
    wanted: Vec<(String, String)>,
}

impl Watching {
    pub(super) async fn open(source: &TableSource, params: &[(String, String)]) -> Self {
        let wanted: Vec<_> = params.iter().cloned().chain([("watch".to_owned(), "true".to_owned())]).collect();
        let mut stream = testing::messages(source, &wanted).await;
        let (answer, seen) = synced(&mut stream).await;
        let mut watching = Self {
            stream,
            keys: Vec::new(),
            rows: BTreeMap::new(),
            summary: Mirror::default(),
            seen,
            resyncs: Vec::new(),
            told: Vec::new(),
            incarnation: String::new(),
            position: None,
            wanted,
        };
        answer.into_iter().for_each(|message| watching.apply(message));
        watching
    }

    /// Stops reading. What the client holds stays.
    pub(super) fn stop(&mut self) {
        self.stream = futures::stream::pending().boxed();
    }

    /// Applies up to `count` of the messages waiting, wherever that leaves it.
    pub(super) async fn some(&mut self, count: usize) {
        for _ in 0..count {
            // The store wakes a watch from a thread of its own.
            let Ok(Some(message)) = tokio::time::timeout(Duration::from_millis(1), self.stream.next()).await else { return };
            self.apply(message);
        }
    }

    /// What it says to come back.
    pub(super) fn left(&self) -> Resume {
        Resume { incarnation: self.incarnation.clone(), sequence: self.seen, position: self.position.clone() }
    }

    /// Comes back to `source` with what it was last given, and applies what it is told through `synced`.
    pub(super) async fn back(&mut self, source: &TableSource) {
        let resume = self.left();
        self.told.clear();
        let description = source.describe().await.expect("described");
        let query = Query::parse(&self.wanted, &description.shape).expect("a query");
        self.stream =
            testing::decoded(source.clone().messages(description, query, Some(resume), testing::carrier()).await.expect("a watch"));
        let (answer, _) = synced(&mut self.stream).await;
        answer.into_iter().for_each(|message| self.apply(message));
    }

    fn apply(&mut self, message: Message) {
        self.summary.apply(&message);
        match message {
            Message::Table { schema, sequence, incarnation, .. } => {
                (self.incarnation, self.position) = (incarnation, None);
                let keys = schema["primaryKey"].as_array().expect("a key");
                self.keys = keys.iter().map(|name| name.as_str().expect("a name").to_owned()).collect();
                (self.rows, self.seen) = (BTreeMap::new(), sequence);
            }
            Message::Rows { rows, .. } => {
                for row in rows {
                    self.rows.insert(json!(key(&row, &self.keys)).to_string(), row);
                }
            }
            Message::Upsert { key, row, sequence } => {
                self.told.push(json!(key).to_string());
                self.rows.insert(json!(key).to_string(), row);
                self.seen = sequence;
            }
            Message::Delete { key, sequence } => {
                self.told.push(json!(key).to_string());
                self.rows.remove(&json!(key).to_string());
                self.seen = sequence;
            }
            Message::Resync { reason } => self.resyncs.push(reason),
            Message::Synced { sequence, position } | Message::Progress { sequence, position } => {
                self.seen = sequence;
                self.position = position.or(self.position.take());
            }
            Message::Count { .. } | Message::Values { .. } => {}
        }
    }

    /// The rows of `fresh`, a read of its table, by their keys as it holds them.
    pub(super) fn keyed(&self, fresh: &[Message]) -> BTreeMap<String, Row> {
        rows(fresh).into_iter().map(|row| (json!(key(&row, &self.keys)).to_string(), row)).collect()
    }

    /// Applies what the watch sends until its client holds what `fresh`, a read just made, returned. A
    /// watch says nothing of a write its rows are not read from.
    pub(super) async fn settle(&mut self, fresh: &[Message]) {
        let expected = self.keyed(fresh);
        let summary = Mirror::of(fresh);
        while self.rows != expected || self.summary != summary {
            let message = next_past(&mut self.stream, self.seen).await;
            self.apply(message);
        }
        while let Some(Some(message)) = self.stream.next().now_or_never() {
            self.apply(message);
        }
        assert_eq!(self.rows, expected, "the watch's rows are a fresh read's");
        check_mirror(&self.summary, fresh);
    }
}

pub(super) async fn read(source: &TableSource, params: &[(String, String)]) -> Vec<Message> {
    testing::messages(source, params).await.collect().await
}

pub(super) fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime")
}

pub(super) const ITEM_FIELDS: &[Field] = &[
    Field { column: "group", spelling: "group", literals: &[r#""a""#, r#""b""#, r#""""#], has: true },
    Field { column: "owner_label", spelling: "owner_label", literals: &[r#""L""#, r#""M""#], has: true },
    Field { column: "owner", spelling: "owner", literals: &[r#""o0""#, r#""none""#], has: true },
];
pub(super) const TAG_FIELDS: &[Field] = &[Field { column: "text", spelling: "text", literals: &[r#""x""#, r#""y""#], has: true }];

/// One watch of `table` through `steps`, each some writes at one home.
fn follows(table: &str, before: &[Write], steps: &[(bool, Vec<Write>)], params: &[(String, String)]) {
    runtime().block_on(async {
        let homes = Homes::open();
        homes.write(false, before);
        let source = homes.table(table);
        let mut watching = Watching::open(&source, params).await;
        watching.settle(&read(&source, params).await).await;
        for (away, writes) in steps {
            homes.write(*away, writes);
            watching.settle(&read(&source, params).await).await;
        }
        assert_eq!(watching.resyncs, Vec::<String>::new(), "each change was told by itself");
    });
}

#[hegel::test(test_cases = 200)]
fn a_watch_holds_what_a_fresh_read_returns(tc: hegel::TestCase) {
    let writes = |most: usize| -> Vec<Write> {
        (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(most))).map(|_| Write::drawn(&tc)).collect()
    };
    let before = writes(8);
    let steps: Vec<_> =
        (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(5))).map(|_| (tc.draw(gs::booleans()), writes(4))).collect();
    let (table, fields) = match tc.draw(gs::booleans()) {
        true => ("watched_item", ITEM_FIELDS),
        false => ("watched_item_tags", TAG_FIELDS),
    };
    let (scope, wheres): (Vec<Clause>, Vec<Clause>) = (clauses(&tc, fields, 1), clauses(&tc, fields, 2));
    let mut params = params(&[], &scope, &wheres);
    if tc.draw(gs::booleans()) {
        params = summarised(&params, &fields.iter().map(|field| field.column).collect::<Vec<_>>());
    }
    follows(table, &before, &steps, &params);
}

pub(super) fn item(name: &str, owner: &str, group: &str) -> Write {
    Write::Item { name: name.into(), owner: owner.into(), group: group.into(), tags: Vec::new() }
}

pub(super) fn owner(name: &str, label: &str) -> Write {
    Write::Owner { name: name.into(), label: label.into() }
}

// A record deleted and made again under one name between two wakes is one change to a client: the
// key it holds, with the new row.
#[test]
fn a_record_deleted_and_made_again_is_told_as_the_row_it_is() {
    let params = summarised(&params(&[], &[], &[]), &["group", "owner_label"]);
    let again = vec![Write::NoItem("i0".into()), item("i0", "o1", "b")];
    let before = [owner("o0", "L"), owner("o1", "M"), item("i0", "o0", "a")];
    follows("watched_item", &before, &[(false, again), (false, vec![Write::NoItem("i0".into())])], &params);
}

// The rows a joined record's change concerns are found by the index of the column they join on, and
// no other is told of.
#[test]
fn a_joined_records_change_is_told_as_its_rows() {
    runtime().block_on(async {
        let homes = Homes::open();
        homes.write(false, &[owner("o0", "L"), owner("o1", "L"), item("i0", "o0", "a"), item("i1", "o1", "a"), item("i2", "o0", "a")]);
        let mut stream = testing::messages(&homes.table("watched_item"), &[("watch".into(), "true".into())]).await;
        let (_, at) = synced(&mut stream).await;
        homes.write(false, &[owner("o0", "M")]);
        let mut told = Vec::new();
        while told.len() < 2 {
            match next_past(&mut stream, at).await {
                Message::Upsert { key, row, .. } => told.push((key[1].clone(), row["owner_label"].clone())),
                other => panic!("not a row: {other:?}"),
            }
        }
        assert_eq!(told, [(json!("i0"), json!("M")), (json!("i2"), json!("M"))]);
        assert!(stream.next().now_or_never().flatten().is_none(), "nothing else is told");
    });
}

// Another home's records arriving whole raise what its log reaches back to: a watch that had read
// further back is sent `resync` and the rows again, and follows on from there.
#[test]
fn a_position_the_log_no_longer_reaches_gets_the_rows_again() {
    runtime().block_on(async {
        let homes = Homes::open();
        homes.write(true, &[item("i0", "o0", "a"), item("i1", "o0", "b")]);
        let source = homes.table("watched_item");
        let params = summarised(&params(&[], &[], &[]), &["group"]);
        let mut watching = Watching::open(&source, &params).await;
        for write in [Write::NoItem("i0".into()), item("i2", "o0", "b")] {
            write.make(&homes.there);
        }
        replicate_home(&homes.there, THERE, &homes.here);
        watching.settle(&read(&source, &params).await).await;
        assert_eq!(watching.resyncs.len(), 1, "{:?}", watching.resyncs);
        homes.write(true, &[item("i3", "o0", "a")]);
        watching.settle(&read(&source, &params).await).await;
        assert_eq!(watching.resyncs.len(), 1, "it follows on: {:?}", watching.resyncs);
    });
}

// A client that reads nothing while more is written than the store keeps of what records were: its
// rows and its counts are still told one by one, from the records' own entries.
#[test]
fn a_watch_behind_what_is_kept_of_replaced_records_ends_right() {
    for summary in [false, true] {
        runtime().block_on(async {
            let homes = Homes::open();
            homes.write(false, &[item("i0", "o0", "a"), item("i1", "o0", "a")]);
            let source = homes.table("watched_item");
            let mut params = params(&[], &[], &[]);
            if summary {
                params = summarised(&params, &["group"]);
            }
            let mut watching = Watching::open(&source, &params).await;
            homes
                .here
                .with_store(|store| {
                    let mut write = store.write()?;
                    let id = write.resolve(<WatchedItem as flotilla_schema::Kind>::CODE, "i0", HERE)?.expect("the item");
                    for index in 0..1100 {
                        let current = write.load::<WatchedItem>(id)?.expect("the item");
                        let next = WatchedItem { group: format!("g{}", index % 2), ..current.value.clone() };
                        write.update(&current, &next, &NewChange::new("test", Timestamp(1)))?;
                    }
                    write.commit()
                })
                .expect("write");
            homes.write(false, &[Write::NoItem("i1".into())]);
            watching.settle(&read(&source, &params).await).await;
            assert_eq!(watching.resyncs, Vec::<String>::new());
        });
    }
}

// Every table the daemon registers can be watched: each column it joins on has an index, or a name,
// that finds the rows a joined record's change concerns.
#[tokio::test]
async fn every_registered_tables_joins_find_their_rows() {
    let directory = tempfile::tempdir().expect("directory");
    let registry = crate::runtime::decided_registry().expect("the registry");
    let service = Service::open(&directory.path().join("store"), HERE, registry.clone()).expect("open the store");
    let mut joined = 0;
    for set in registry.iter() {
        for table in &set.tables {
            let served = table.with_natural_references().with_read_fields().readable();
            let Some(plan) = decided::plan(&service, &served, None).expect("a plan") else { panic!("no plan of {}", table.name) };
            joined += usize::from(plan.kinds().len() > 1);
            assert_eq!(plan.followed(), Ok(()), "{}", table.name);
            drop(Shape::of(served, Some(plan)));
        }
    }
    assert!(joined >= 4, "the registered joins were looked at: {joined}");
}

/// Writes item `name` at `home` at time `at`; none deletes it, and then archives it.
pub(super) fn at(homes: &Homes, away: bool, at: i64, name: &str, group: Option<&str>) {
    let service = if away { &homes.there } else { &homes.here };
    let change = NewChange::new("test", Timestamp(at));
    let item = |group: &str| WatchedItem { owner: "o0".into(), group: group.into(), tags: Vec::new() };
    service
        .with_store(|store| {
            let home = store.home().to_owned();
            let mut write = store.write()?;
            let id = write.resolve(<WatchedItem as flotilla_schema::Kind>::CODE, name, &home)?;
            let current = match id {
                Some(id) => write.load::<WatchedItem>(id)?,
                None => None,
            };
            match (current, group) {
                (Some(current), Some(group)) => drop(write.update(&current, &item(group), &change)?),
                (Some(current), None) => write.delete::<WatchedItem>(current.stamp(), &change)?,
                (None, Some(group)) => drop(write.insert(name, &item(group), &change)?),
                (None, None) => drop(write.expunge::<WatchedItem>(id.expect("a deleted item"), &change)?),
            }
            write.commit()
        })
        .expect("write");
    if away {
        replicate_home_tail(&homes.there, THERE, &homes.here);
    }
}

pub(super) fn newest(limit: usize) -> Vec<(String, String)> {
    vec![("sort".into(), "-at".into()), ("limit".into(), limit.to_string())]
}

/// Each row of `answer` by its time and what it says, and the cursor of the next page.
fn entries(answer: &[Message]) -> (Vec<String>, Option<String>) {
    let entry =
        |row: &Row| format!("{} {} {}", row["home"].as_str().unwrap(), row["name"].as_str().unwrap(), row["cause"].as_str().unwrap());
    let cursor = answer.iter().find_map(|message| match message {
        Message::Rows { cursor, .. } => cursor.clone(),
        _ => None,
    });
    (rows(answer).iter().map(entry).collect(), cursor)
}

// Behaviour (#5845): pages of a log, from either end, hold each entry once: from the newest, the
// homes' entries come together in the order they were written.
#[test]
fn a_logs_pages_hold_every_homes_entries_once() {
    runtime().block_on(async {
        let homes = Homes::open();
        // More entries of one record than a read takes of it at once.
        (0..20).for_each(|time| at(&homes, false, 10 * time + 1, "long", Some(if time % 2 == 0 { "a" } else { "b" })));
        put(&homes.here, "o0", Some(&WatchedOwner { label: "L".into(), other: 0 }));
        (0..6).for_each(|time| at(&homes, true, 30 * time + 5, &format!("t{time}"), Some("a")));
        at(&homes, false, 500, "long", None);
        let source = homes.table("watched_item.log");
        for order in ["-at", "home,sequence"] {
            let params = |limit: usize, cursor: Option<String>| -> Vec<(String, String)> {
                let named = [("sort", order.to_owned()), ("limit", limit.to_string())];
                let cursor = cursor.map(|cursor| ("cursor", cursor));
                named.into_iter().chain(cursor).map(|(name, value)| (name.to_owned(), value)).collect()
            };
            let (whole, end) = entries(&read(&source, &params(100, None)).await);
            assert_eq!((whole.len(), end), (27, None), "{whole:?}");
            for limit in [1, 4, 26, 27] {
                let (mut paged, mut cursor) = (Vec::new(), None);
                loop {
                    let (page, next) = entries(&read(&source, &params(limit, cursor)).await);
                    assert!(page.len() <= limit);
                    paged.extend(page);
                    cursor = next;
                    if cursor.is_none() {
                        break;
                    }
                }
                assert_eq!(paged, whole, "{order}, {limit} a page");
            }
            // One entry is told of the end it is read from.
            let first = if order == "-at" { "here long Delete" } else { "here long Create" };
            assert_eq!(whole[0], first);
        }
        let (whole, _) = entries(&read(&source, &newest(100)).await);
        assert_eq!(whole[1..6], ["here long Edit", "here long Edit", "here long Edit", "here long Edit", "there t5 Create"], "{whole:?}");
        // An archived record's entries are on no page once its name is used again, whichever side of
        // its expunge the page starts.
        for (time, name, group) in [(510, "again", Some("a")), (511, "between", Some("a")), (520, "again", None), (530, "again", None)] {
            at(&homes, false, time, name, group);
        }
        (0..3).for_each(|item| at(&homes, false, 540 + item, &format!("after{item}"), Some("a")));
        at(&homes, false, 550, "again", Some("b"));
        for order in ["-at", "home,sequence"] {
            for limit in [1, 2, 3, 4, 5, 100] {
                let (mut again, mut cursor) = (0, None);
                loop {
                    let mut params = vec![("sort".to_owned(), order.to_owned()), ("limit".to_owned(), limit.to_string())];
                    params.extend(cursor.map(|cursor| ("cursor".to_owned(), cursor)));
                    let (page, next) = entries(&read(&source, &params).await);
                    again += page.iter().filter(|entry| entry.contains(" again ")).count();
                    cursor = next;
                    if cursor.is_none() {
                        break;
                    }
                }
                assert_eq!(again, 1, "{order}, {limit} a page");
            }
        }
        // Another read's cursor gets the first page, and is told so.
        let (_, cursor) = entries(&read(&source, &newest(2)).await);
        let other = [("cursor".to_owned(), cursor.expect("more"))];
        assert!(matches!(&read(&source, &other).await[0], Message::Resync { .. }));
    });
}

// Behaviour (#5845): a watch of a log tells each home's entries as they are written, those its filter
// keeps alone, and the entries of a record archived since as gone.
#[hegel::test(test_cases = 40)]
fn a_watch_of_a_log_holds_what_a_fresh_read_returns(tc: hegel::TestCase) {
    let steps = tc.draw(gs::integers::<i64>().min_value(1).max_value(6));
    let filtered = tc.draw(gs::booleans());
    runtime().block_on(async {
        let homes = Homes::open();
        let mut held = BTreeMap::new();
        for away in [false, true] {
            at(&homes, away, 1, "i0", Some("a"));
            held.insert((away, "i0"), 1);
        }
        let source = homes.table("watched_item.log");
        let mut params = newest(1000);
        params.extend(filtered.then(|| ("where".to_owned(), r#"cause != "Edit""#.to_owned())));
        let mut watching = Watching::open(&source, &params).await;
        for time in 2..2 + steps {
            for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(3)) {
                let (away, name) = (tc.draw(gs::booleans()), if tc.draw(gs::booleans()) { "i0" } else { "i1" });
                // 0: none of the name; 1: held; 2: deleted.
                let was = held.get(&(away, name)).copied().unwrap_or(0);
                let live = was == 0 || (was == 1 && tc.draw(gs::booleans()));
                // An edit that changes nothing writes nothing.
                at(&homes, away, time, name, live.then_some(if time % 2 == 0 { "b" } else { "a" }));
                held.insert((away, name), if live { 1 } else { (was + 1) % 3 });
            }
            watching.settle(&read(&source, &params).await).await;
        }
        assert_eq!(watching.resyncs, Vec::<String>::new(), "each entry was told by itself");
    });
}

// Behaviour (#5845): a watch of a log further behind than one read of it tells all of it, and one of a
// home not held when it opened reads the page again.
#[test]
fn a_watch_of_a_log_behind_or_with_a_new_home_ends_right() {
    runtime().block_on(async {
        let homes = Homes::open();
        at(&homes, false, 1, "i0", Some("a"));
        let source = homes.table("watched_item.log");
        let mut watching = Watching::open(&source, &newest(10_000)).await;
        let change = NewChange::new("test", Timestamp(2));
        let items = (0..1100).map(|item| (format!("n{item}"), WatchedItem { owner: "o0".into(), group: "a".into(), tags: Vec::new() }));
        homes
            .here
            .with_store(|store| {
                let mut write = store.write()?;
                for (name, item) in items {
                    write.insert(&name, &item, &change)?;
                }
                write.commit()
            })
            .expect("write");
        watching.settle(&read(&source, &newest(10_000)).await).await;
        assert_eq!((watching.rows.len(), watching.resyncs.len()), (1101, 0));
        at(&homes, true, 2000, "i0", Some("a"));
        watching.settle(&read(&source, &newest(10_000)).await).await;
        assert_eq!((watching.rows.len(), watching.resyncs.len()), (1102, 1), "{:?}", watching.resyncs);
    });
}
