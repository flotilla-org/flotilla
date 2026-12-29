//! #5730: a watch of the store's records holds no rows, so what its client holds is checked after
//! every step against a fresh read: rows entering and leaving a filter, records deleted and made
//! again, a joined record's changes, a child table's rows, another home's writes, and the counts and
//! distinct values through all of them.
use super::{
    decided,
    summary_tests::{check_mirror, clauses, params, rows, summarised, Clause, Field, Mirror},
    testing::{self, next_past, synced},
    Message, Row, Shape, TableSource,
};
use flotilla_engine_store::stream::Service;
use flotilla_provisioning_testkit::{replicate_home, replicate_home_tail};
use flotilla_schema::{Described, KindRegistry, NewChange, Timestamp};
use futures::{stream::BoxStream, FutureExt, StreamExt};
use hegel::generators as gs;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

#[derive(flotilla_schema::Stored, Clone)]
#[store(kind = "WatchedOwner", code = "wo")]
struct WatchedOwner {
    label: String,
    other: i64,
}

#[derive(flotilla_schema::Stored, Clone)]
#[store(kind = "WatchedItem", code = "wi", index(name = "by_owner", eq(owner)))]
struct WatchedItem {
    owner: String,
    group: String,
    #[store(child)]
    tags: Vec<WatchedTag>,
}

#[derive(flotilla_schema::Stored, Clone)]
struct WatchedTag {
    text: String,
}

const ITEM: &[Described] = &[Described::Joined { table: "watched_owner", on: Some("owner"), columns: &[("owner_label", "label")] }];

fn kinds() -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<WatchedOwner>().expect("owner");
    kinds.register::<WatchedItem>().expect("item");
    kinds.describe(<WatchedItem as flotilla_schema::Kind>::CODE, "watched_item", ITEM);
    kinds
}

const HERE: &str = "here";
const THERE: &str = "there";

/// This home's store, and that of a home it follows.
struct Homes {
    _directory: tempfile::TempDir,
    here: Arc<Service>,
    there: Arc<Service>,
}

impl Homes {
    fn open() -> Self {
        let directory = tempfile::tempdir().expect("directory");
        let open = |home: &str| Arc::new(Service::open(&directory.path().join(home), home, kinds()).expect("open the store"));
        Self { here: open(HERE), there: open(THERE), _directory: directory }
    }

    fn table(&self, name: &str) -> TableSource {
        TableSource::Decided { service: Arc::clone(&self.here), name: name.into(), subject: None }
    }

    /// Writes, at the followed home or here.
    fn write(&self, away: bool, writes: &[Write]) {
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
enum Write {
    Item { name: String, owner: String, group: String, tags: Vec<String> },
    Owner { name: String, label: String },
    NoItem(String),
    NoOwner(String),
}

/// `value` as the record `name`, or no record of that name.
fn put<K: flotilla_schema::Kind + Clone>(service: &Service, name: &str, value: Option<&K>) {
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
    fn make(&self, service: &Service) {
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

    fn drawn(tc: &hegel::TestCase) -> Self {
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
struct Watching {
    stream: BoxStream<'static, Message>,
    keys: Vec<String>,
    rows: BTreeMap<String, Row>,
    summary: Mirror,
    seen: u64,
    resyncs: Vec<String>,
}

impl Watching {
    async fn open(source: &TableSource, params: &[(String, String)]) -> Self {
        let params: Vec<_> = params.iter().cloned().chain([("watch".to_owned(), "true".to_owned())]).collect();
        let mut stream = testing::messages(source, &params).await;
        let (answer, seen) = synced(&mut stream).await;
        let mut watching = Self { stream, keys: Vec::new(), rows: BTreeMap::new(), summary: Mirror::default(), seen, resyncs: Vec::new() };
        answer.into_iter().for_each(|message| watching.apply(message));
        watching
    }

    fn apply(&mut self, message: Message) {
        self.summary.apply(&message);
        match message {
            Message::Table { schema, sequence, .. } => {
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
                self.rows.insert(json!(key).to_string(), row);
                self.seen = sequence;
            }
            Message::Delete { key, sequence } => {
                self.rows.remove(&json!(key).to_string());
                self.seen = sequence;
            }
            Message::Resync { reason } => self.resyncs.push(reason),
            Message::Synced { sequence } | Message::Progress { sequence } => self.seen = sequence,
            Message::Count { .. } | Message::Values { .. } => {}
        }
    }

    /// Applies what the watch sends until it is where `fresh`, a read just made, is; then checks that
    /// its client holds the same.
    async fn settle(&mut self, fresh: &[Message]) {
        let at = fresh.iter().find_map(|message| if let Message::Synced { sequence } = message { Some(*sequence) } else { None });
        let at = at.expect("a whole read");
        let mut synced = true;
        while self.seen < at || !synced {
            let message = next_past(&mut self.stream, self.seen).await;
            synced = match &message {
                Message::Resync { .. } => false,
                Message::Synced { .. } => true,
                _ => synced,
            };
            self.apply(message);
        }
        while let Some(Some(message)) = self.stream.next().now_or_never() {
            self.apply(message);
        }
        let expected: BTreeMap<String, Row> = rows(fresh).into_iter().map(|row| (json!(key(&row, &self.keys)).to_string(), row)).collect();
        assert_eq!(self.rows, expected, "the watch's rows are a fresh read's");
        check_mirror(&self.summary, fresh);
    }
}

async fn read(source: &TableSource, params: &[(String, String)]) -> Vec<Message> {
    testing::messages(source, params).await.collect().await
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime")
}

const ITEM_FIELDS: &[Field] = &[
    Field { column: "group", spelling: "group", literals: &[r#""a""#, r#""b""#, r#""""#], has: true },
    Field { column: "owner_label", spelling: "owner_label", literals: &[r#""L""#, r#""M""#], has: true },
    Field { column: "owner", spelling: "owner", literals: &[r#""o0""#, r#""none""#], has: true },
];
const TAG_FIELDS: &[Field] = &[Field { column: "text", spelling: "text", literals: &[r#""x""#, r#""y""#], has: true }];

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

fn item(name: &str, owner: &str, group: &str) -> Write {
    Write::Item { name: name.into(), owner: owner.into(), group: group.into(), tags: Vec::new() }
}

fn owner(name: &str, label: &str) -> Write {
    Write::Owner { name: name.into(), label: label.into() }
}

// A home first written while a watch is open, with nothing the watch's rows are read from, moves the
// watch's position: one that stayed behind would start again once the log dropped what it is past.
#[test]
fn a_home_that_writes_nothing_of_the_table_moves_the_watchs_position() {
    for away in [false, true] {
        let before = if away { vec![item("i0", "o0", "a")] } else { Vec::new() };
        follows("watched_item_tags", &before, &[(away, vec![owner("o0", "L")]), (away, vec![item("i1", "o0", "a")])], &[]);
    }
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
// rows are still told one by one where nothing else was held of them, and its counts are read again.
#[test]
fn a_watch_behind_what_is_kept_of_replaced_records_ends_right() {
    for (summary, again) in [(false, 0), (true, 1)] {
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
            assert_eq!(watching.resyncs.len(), again, "{:?}", watching.resyncs);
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
