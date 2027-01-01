//! #5913: a follower that stopped carries on from its position, and hears every change since.
use super::{
    summary_tests::{
        params,
        sources::{delete_delivery, resource_source, write_delivery, Sample},
        summarised,
    },
    testing::{carrier, decoded, synced},
    watch_tests::{at, item, newest, owner, read, runtime, Homes, WatchedItem, Watching, Write, HERE, ITEM_AFTER, ITEM_BEFORE, THERE},
    Message, Query, Resume, TableSource,
};
use flotilla_engine_store::stream::Service;
use flotilla_provisioning_testkit::replicate_home;
use flotilla_schema::{Kind, NewChange, Timestamp};
use hegel::generators as gs;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// Every message of a watch of `source` that comes back with `resume`, through its `synced`.
async fn back(source: &TableSource, wanted: &[(String, String)], resume: Resume) -> Vec<Message> {
    let wanted: Vec<_> = wanted.iter().cloned().chain([("watch".to_owned(), "true".to_owned())]).collect();
    let description = source.describe().await.expect("described");
    let query = Query::parse(&wanted, &description.shape).expect("a query");
    let mut stream = decoded(source.clone().messages(description, query, Some(resume), carrier()).await.expect("a watch"));
    synced(&mut stream).await.0
}

/// Gives item `name` each of `groups` in turn, in one commit.
fn edit(service: &Service, name: &str, groups: impl IntoIterator<Item = String>) {
    service
        .with_store(|store| {
            let home = store.home().to_owned();
            let mut write = store.write()?;
            let id = write.resolve(WatchedItem::CODE, name, &home)?.expect("the item");
            for group in groups {
                let current = write.load::<WatchedItem>(id)?.expect("the item");
                write.update(&current, &WatchedItem { group, ..current.value.clone() }, &NewChange::new("test", Timestamp(1)))?;
            }
            write.commit()
        })
        .expect("write");
}

/// Archives each deleted item of `names` that is there.
fn expunge(service: &Service, names: &[&str]) {
    service
        .with_store(|store| {
            let home = store.home().to_owned();
            let mut write = store.write()?;
            for name in names {
                if let Some(id) = write.resolve(WatchedItem::CODE, name, &home)? {
                    if write.load::<WatchedItem>(id)?.is_none() {
                        write.expunge::<WatchedItem>(id, &NewChange::new("test", Timestamp(1)))?;
                    }
                }
            }
            write.commit()
        })
        .expect("archive");
}

/// Takes the snapshots after which an archived record's entries go.
fn sweep(service: &Service) {
    for _ in 0..2 {
        Write::Owner { name: "swept".into(), label: format!("{}", service.last_sequence(service.home()).expect("a position")) }
            .make(service);
        service.with_store(|store| store.snapshot_now().map(drop)).expect("snapshot");
    }
}

fn floor(service: &Service, home: &str) -> u64 {
    service.with_reader(|store| store.read()?.resume_floor(home)).expect("the floor")
}

fn key(home: &str, name: &str) -> String {
    format!(r#"["{home}","{name}"]"#)
}

/// How a follower and what it follows are left while it is away.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Meanwhile {
    Nothing,
    Restarted,
    /// More was written than the store holds of what records were.
    Much,
}

// The follower hears of the row that changed, of one that changed back, of those that no longer match
// or are gone, and of the rows that join a changed record; not of one whose change it did not ask for.
#[test]
fn one_that_comes_back_hears_each_change_since() {
    for meanwhile in [Meanwhile::Nothing, Meanwhile::Restarted, Meanwhile::Much] {
        for summary in [false, true] {
            runtime().block_on(async {
                let mut homes = Homes::open();
                let names = ["changed", "back", "left", "went", "again", "other", "still"];
                let owners = [owner("o0", "L"), owner("o1", "L")];
                let items = names.map(|name| item(name, if name == "other" { "o1" } else { "o0" }, "a"));
                homes.write(false, &[&owners[..], &items[..]].concat());
                let mut wanted = params(&[("where".into(), r#"group in ["a", "b"]"#.into())], &[], &[]);
                wanted.push(("columns".into(), "group,owner_label".into()));
                if summary {
                    wanted = summarised(&wanted, &["group"]);
                }
                let mut watching = Watching::open(&homes.table("watched_item"), &wanted).await;
                watching.stop();

                edit(&homes.here, "changed", ["b".into()]);
                edit(&homes.here, "back", ["b".into(), "a".into()]);
                edit(&homes.here, "left", ["c".into()]);
                homes.write(false, &[Write::NoItem("went".into()), Write::NoItem("again".into()), item("again", "o0", "a")]);
                homes.write(false, &[owner("o1", "M"), item("new", "none", "a"), Write::NoItem("never".into())]);
                // A child table's row is no column of this one.
                homes.write(false, &[Write::Item { name: "still".into(), owner: "o0".into(), group: "a".into(), tags: vec!["x".into()] }]);
                match meanwhile {
                    Meanwhile::Nothing => {}
                    Meanwhile::Restarted => homes.restart(),
                    Meanwhile::Much => {
                        homes.write(false, &[item("busy", "none", "c")]);
                        edit(&homes.here, "busy", (0..1100).map(|index| format!("g{index}")));
                    }
                }

                let source = homes.table("watched_item");
                watching.back(&source).await;
                let told: BTreeSet<_> = watching.told.iter().cloned().collect();
                watching.settle(&read(&source, &wanted).await).await;
                assert_eq!(watching.resyncs, Vec::<String>::new(), "{meanwhile:?}");
                for name in ["changed", "back", "left", "went", "again", "other", "new"] {
                    assert!(told.contains(&key(HERE, name)), "{meanwhile:?}: {name} is told: {told:?}");
                }
                assert!(!told.contains(&key(HERE, "still")), "{meanwhile:?}: a change not asked for is not told");
                // It follows on from there.
                homes.write(false, &[item("changed", "o1", "a")]);
                watching.settle(&read(&source, &wanted).await).await;
                assert_eq!(watching.resyncs, Vec::<String>::new());
            });
        }
    }
}

// A watch that is there hears of a row that changed and changed back between two of its reads.
#[test]
fn a_change_and_back_is_told_to_one_that_never_left() {
    runtime().block_on(async {
        let homes = Homes::open();
        homes.write(false, &[item("i0", "o0", "a")]);
        let (source, wanted) = (homes.table("watched_item"), params(&[], &[], &[]));
        let mut watching = Watching::open(&source, &wanted).await;
        edit(&homes.here, "i0", ["b".into(), "a".into()]);
        homes.write(false, &[item("i1", "o0", "a")]);
        watching.settle(&read(&source, &wanted).await).await;
        assert!(watching.told.contains(&key(HERE, "i0")), "{:?}", watching.told);
    });
}

// A record archived, and its entries gone, while its follower was away or behind is told gone; the
// follower carries on.
#[test]
fn a_record_archived_behind_its_follower_is_told_gone() {
    for (away, restarted, table) in
        [(false, false, "watched_item"), (true, false, "watched_item"), (false, true, "watched_item"), (false, false, "watched_item_tags")]
    {
        for stopped in [true, false] {
            runtime().block_on(async {
                let mut homes = Homes::open();
                let tagged = |name: &str| Write::Item { name: name.into(), owner: "o0".into(), group: "a".into(), tags: vec!["x".into()] };
                homes.write(away, &[tagged("i0"), tagged("i1")]);
                let wanted = params(&[], &[], &[]);
                let source = homes.table(table);
                let mut watching = Watching::open(&source, &wanted).await;
                if stopped || restarted {
                    watching.stop();
                }
                let service = if away { &homes.there } else { &homes.here };
                Write::NoItem("i0".into()).make(service);
                expunge(service, &["i0"]);
                homes.write(away, &[item("i2", "o0", "a")]);
                sweep(&homes.here);
                let home = if away { THERE } else { HERE };
                let deleted = 3;
                assert!(floor(&homes.here, home) > deleted, "its entries went");
                drop(source);
                if restarted {
                    homes.restart();
                }
                let source = homes.table(table);
                if stopped || restarted {
                    watching.back(&source).await;
                }
                watching.settle(&read(&source, &wanted).await).await;
                match table {
                    "watched_item" => {
                        assert_eq!(watching.resyncs, Vec::<String>::new());
                        assert!(watching.told.contains(&key(home, "i0")), "{:?}", watching.told);
                    }
                    // Which rows it had is not known: the client holds what a fresh read gives all the same.
                    _ => assert_eq!(watching.resyncs.len(), 1, "{:?}", watching.resyncs),
                }
            });
        }
    }
}

// What followed another host's log, and lost it to a full copy made past its position, does not know
// what the copy left out: its follower is sent the rows again. A copy it had read to is no gap.
#[test]
fn a_copy_past_the_position_sends_the_rows_again() {
    runtime().block_on(async {
        let homes = Homes::open();
        homes.write(true, &[item("i0", "o0", "a"), item("i1", "o0", "a")]);
        replicate_home(&homes.there, THERE, &homes.here);
        let (source, wanted) = (homes.table("watched_item"), params(&[], &[], &[]));
        let mut watching = Watching::open(&source, &wanted).await;
        watching.stop();
        homes.write(true, &[item("i1", "o0", "b")]);
        watching.back(&source).await;
        assert_eq!((watching.resyncs.len(), &watching.told), (0, &vec![key(THERE, "i1")]));
        watching.settle(&read(&source, &wanted).await).await;
        watching.stop();
        Write::NoItem("i0".into()).make(&homes.there);
        expunge(&homes.there, &["i0"]);
        sweep(&homes.there);
        replicate_home(&homes.there, THERE, &homes.here);
        watching.back(&source).await;
        assert_eq!(watching.resyncs.len(), 1, "{:?}", watching.resyncs);
        watching.settle(&read(&source, &wanted).await).await;
    });
}

// The position each record was last written at is its own home's in a copy of the log.
#[test]
fn a_copy_keeps_the_position_of_each_records_last_write() {
    runtime().block_on(async {
        let homes = Homes::open();
        homes.write(true, &[item("i0", "o0", "a"), item("i1", "o0", "a"), item("i0", "o0", "b"), Write::NoItem("i1".into())]);
        let positions = |service: &Service| {
            let moment = service.store().moment();
            ["i0", "i1"].map(|name| moment.written(WatchedItem::CODE, name, THERE).map(|(_, position)| position))
        };
        let held = positions(&homes.there);
        let other = Homes::open();
        replicate_home(&homes.there, THERE, &other.here);
        assert_eq!(positions(&other.here), held);
    });
}

// A client from before positions resumes only where nothing moved, and one that gives a position this
// build cannot read, or of another query, is sent the rows again.
#[test]
fn a_cursor_without_a_position_it_can_read_resumes_as_before() {
    runtime().block_on(async {
        let homes = Homes::open();
        homes.write(false, &[item("i0", "o0", "a")]);
        let (source, wanted) = (homes.table("watched_item"), params(&[], &[], &[]));
        let watching = Watching::open(&source, &wanted).await;
        let left = watching.left();
        assert!(left.position.is_some());
        let resume = |position: Option<String>| Resume { position, ..left.clone() };
        assert!(matches!(back(&source, &wanted, resume(None)).await[..], [Message::Synced { .. }]));
        for unread in ["", "?", "e30"] {
            let said = back(&source, &wanted, resume(Some(unread.into()))).await;
            assert!(matches!(said[0], Message::Resync { .. }), "{said:?}");
        }
        let other = params(&[("where".into(), r#"group == "a""#.into())], &[], &[]);
        assert!(matches!(back(&source, &other, left.clone()).await[0], Message::Resync { .. }));
        homes.write(false, &[item("i1", "o0", "a")]);
        assert!(matches!(back(&source, &wanted, resume(None)).await[0], Message::Resync { .. }));
    });
}

// A kind's log is carried on from as well, further than one read of it, and over an archived record
// of another kind.
#[test]
fn a_log_is_carried_on_from() {
    runtime().block_on(async {
        let mut homes = Homes::open();
        homes.write(false, &[owner("o0", "L")]);
        at(&homes, false, 1, "i0", Some("a"));
        let source = homes.table("watched_item.log");
        let mut watching = Watching::open(&source, &newest(10_000)).await;
        watching.stop();
        edit(&homes.here, "i0", (0..1100).map(|index| format!("g{index}")));
        drop(source);
        homes.restart();
        let source = homes.table("watched_item.log");
        watching.back(&source).await;
        assert_eq!((watching.resyncs.len(), watching.told.len(), watching.rows.len()), (0, 1100, 1101));
        watching.settle(&read(&source, &newest(10_000)).await).await;
    });
}

// Behaviour (#6004): a client whose watch names a renamed column keeps its table when the daemon comes
// back as the build that renamed it: the column is under the name it asked for, by which it filters
// and counts too, and the table says what the column is called now.
#[test]
fn a_watch_naming_a_renamed_column_keeps_its_table_across_a_restart() {
    runtime().block_on(async {
        let mut homes = Homes::described(ITEM_BEFORE);
        homes.write(false, &[item("i0", "o0", "a"), item("i1", "o0", "b")]);
        let wanted = [("columns", "team"), ("where", r#"team != "b""#), ("values", "team")];
        let wanted = wanted.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let mut watching = Watching::open(&homes.table("watched_item"), &wanted).await;
        let before = watching.rows.clone();
        assert_eq!(before.values().map(|row| row["team"].clone()).collect::<Vec<_>>(), ["a"]);
        watching.stop();
        homes.update(ITEM_AFTER);
        let source = homes.table("watched_item");
        watching.back(&source).await;
        assert_eq!(watching.rows, before);
        let fresh = read(&source, &wanted).await;
        assert_eq!(told(&fresh), json!([{"name": "team", "now": "group"}]));
        homes.write(false, &[item("i1", "o0", "c")]);
        watching.settle(&read(&source, &wanted).await).await;
        assert_eq!(watching.rows.values().map(|row| row["team"].clone()).collect::<Vec<_>>(), ["a", "c"]);

        let listed = source.describe().await.expect("described").schema.to_string();
        assert!(!listed.contains("team"), "no description lists the old name: {listed}");
    });
}

// Behaviour (#6004): a client whose watch names a removed column keeps the rest of its table, and is
// told which column is gone; a condition on it is left out.
#[test]
fn a_watch_naming_a_removed_column_keeps_the_rest_of_its_table_across_a_restart() {
    runtime().block_on(async {
        let mut homes = Homes::described(ITEM_BEFORE);
        homes.write(false, &[item("i0", "o0", "a"), item("i1", "o0", "b")]);
        let wanted = [("columns", "group,colour"), ("where", r#"colour == "red" && group != "b""#), ("values", "colour,group")];
        let wanted = wanted.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let mut watching = Watching::open(&homes.table("watched_item"), &wanted).await;
        assert_eq!(watching.rows.values().map(|row| row["colour"].clone()).collect::<Vec<_>>(), ["red"]);
        watching.stop();
        homes.update(ITEM_AFTER);
        let source = homes.table("watched_item");
        watching.back(&source).await;
        let rows: Vec<_> = watching.rows.values().map(|row| (row["group"].clone(), row.contains_key("colour"))).collect();
        assert_eq!(rows, [(json!("a"), false)]);
        assert_eq!(told(&read(&source, &wanted).await), json!([{"name": "colour"}]));
        homes.write(false, &[item("i1", "o0", "c")]);
        watching.settle(&read(&source, &wanted).await).await;
        assert_eq!(watching.rows.len(), 2);
    });
}

// Behaviour (#6004): a reader pages on across a restart that renamed a column it filters and sorts
// by. One whose condition named a removed column starts again from the first page, for rows before its
// place may match now.
#[test]
fn a_page_cursor_outlives_a_rename_and_starts_again_after_a_removal() {
    runtime().block_on(async {
        for (condition, kept) in [(r#"team != "z""#, true), (r#"colour == "red" && team != "z""#, false), (r#"colour == "red""#, false)] {
            let mut homes = Homes::described(ITEM_BEFORE);
            homes.write(false, &[item("i0", "o0", "a"), item("i1", "o0", "b")]);
            let wanted = [("columns", "team"), ("where", condition), ("sort", "team"), ("limit", "1")];
            let mut wanted: Vec<_> = wanted.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
            let page = |answer: &[Message]| {
                let resync = answer.iter().any(|message| matches!(message, Message::Resync { .. }));
                let (rows, cursor) = answer
                    .iter()
                    .find_map(|message| match message {
                        Message::Rows { rows, cursor, .. } => Some((rows.clone(), cursor.clone())),
                        _ => None,
                    })
                    .expect("a page");
                (resync, rows.iter().map(|row| row["team"].clone()).collect::<Vec<_>>(), cursor)
            };
            let (_, first, cursor) = page(&read(&homes.table("watched_item"), &wanted).await);
            assert_eq!(first, ["a"]);
            homes.update(ITEM_AFTER);
            wanted.push(("cursor".into(), cursor.expect("another page")));
            let (resync, next, _) = page(&read(&homes.table("watched_item"), &wanted).await);
            assert_eq!((resync, next), if kept { (false, vec![json!("b")]) } else { (true, vec![json!("a")]) }, "{condition}");
        }
    });
}

/// The old names a read's answer says it was asked for.
fn told(answer: &[Message]) -> Value {
    let Some(Message::Table { schema, .. }) = answer.first() else { panic!("a table first: {answer:?}") };
    schema["oldNames"].clone()
}

// A resource kind's table is carried on from as well, by a daemon started again over the store.
#[test]
fn a_resource_table_is_carried_on_from_after_a_restart() {
    runtime().block_on(async {
        let directory = tempfile::tempdir().expect("directory");
        let wanted = [("namespace".to_owned(), "test".to_owned())];
        let sample = |number| Sample { phase: 0, group: 1, number };
        let (reads, source) = resource_source(&directory);
        for name in ["changed", "went", "still"] {
            write_delivery(&reads, name, sample(1)).await;
        }
        let mut watching = Watching::open(&source, &wanted).await;
        watching.stop();
        write_delivery(&reads, "changed", sample(2)).await;
        write_delivery(&reads, "changed", sample(1)).await;
        delete_delivery(&reads, "went").await;
        drop((reads, source));
        let (reads, source) = resource_source(&directory);
        write_delivery(&reads, "new", sample(1)).await;
        watching.back(&source).await;
        watching.told.sort();
        assert_eq!(
            (watching.resyncs.clone(), watching.told.clone()),
            (vec![], ["changed", "new", "went"].map(|name| format!(r#"["{name}"]"#)).to_vec())
        );
        watching.settle(&read(&source, &wanted).await).await;
    });
}

// Behaviour: through any run of writes at two homes, stops wherever the client had read to, restarts,
// archiving and copies, a client that comes back holds what a fresh read gives, and was told of each
// row there that any write since changed, or sent all of them.
#[hegel::test(test_cases = 60)]
fn a_follower_is_never_left_without_what_it_should_have_heard(tc: hegel::TestCase) {
    let draw = |most: usize| tc.draw(gs::integers::<usize>().max_value(most));
    let table = ["watched_item", "watched_item", "watched_item_tags"][draw(2)];
    let filtered = tc.draw(gs::booleans());
    let summary = tc.draw(gs::booleans());
    let first: Vec<Write> = (0..draw(6)).map(|_| Write::drawn(&tc)).collect();
    runtime().block_on(async {
        let mut homes = Homes::open();
        homes.write(false, &first);
        let column = if table == "watched_item" { "group" } else { "text" };
        let mut wanted = params(&[], &[], &[]);
        if filtered {
            wanted.push(("where".into(), if table == "watched_item" { r#"owner_label != "M""# } else { r#"text == "x""# }.into()));
        }
        if summary {
            wanted = summarised(&wanted, &[column]);
        }
        let mut watching = Watching::open(&homes.table(table), &wanted).await;
        for _ in 0..1 + draw(3) {
            // It reads some of what is written before it goes.
            for _ in 0..draw(2) {
                let writes: Vec<Write> = (0..1 + draw(2)).map(|_| Write::drawn(&tc)).collect();
                homes.write(tc.draw(gs::booleans()), &writes);
                watching.some(draw(4)).await;
            }
            watching.stop();
            let mut changed = BTreeSet::new();
            let mut was = watching.keyed(&read(&homes.table(table), &wanted).await);
            for _ in 0..1 + draw(4) {
                let away = tc.draw(gs::booleans());
                let service = if away { &homes.there } else { &homes.here };
                match draw(9) {
                    0..=4 => {
                        // What each write changed, whatever later ones make of it.
                        for _ in 0..1 + draw(3) {
                            homes.write(away, &[Write::drawn(&tc)]);
                            let now = watching.keyed(&read(&homes.table(table), &wanted).await);
                            changed.extend(now.iter().filter(|(key, row)| was.get(*key) != Some(row)).map(|(key, _)| key.clone()));
                            changed.extend(was.into_keys().filter(|key| !now.contains_key(key)));
                            was = now;
                        }
                    }
                    5 => expunge(service, &["i0", "i1", "i2", "i3"]),
                    6 | 7 => sweep(service),
                    8 => replicate_home(&homes.there, THERE, &homes.here),
                    _ => homes.restart(),
                }
                homes.write(true, &[]);
            }
            let source = homes.table(table);
            let resyncs = watching.resyncs.len();
            watching.back(&source).await;
            let told: BTreeSet<_> = watching.told.iter().cloned().collect();
            let fresh = read(&source, &wanted).await;
            if watching.resyncs.len() == resyncs {
                for row in changed.iter().filter(|key| watching.rows.contains_key(*key)) {
                    assert!(told.contains(row), "{row} changed and was not told: {told:?}");
                }
            }
            watching.settle(&fresh).await;
        }
    });
}
