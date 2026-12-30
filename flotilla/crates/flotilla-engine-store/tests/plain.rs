//! The plain-kind contract (#3824 layer 0): one suite, run against every plain kind the stack
//! moves. Each layer that moves a plain kind adds one `#[hegel::test]` calling [`contract`] with
//! a generator of its specs.

use std::{collections::BTreeMap, fmt::Debug, sync::Arc};

use flotilla_engine_store::plain::{register_plain, PendingChange, Plain, PlainError, PlainLog};
use flotilla_schema::{Kind, KindRegistry, NewChange, Stored, Timestamp};
use flotilla_schema_sqlite::{Store, StoreHandle};
use hegel::{generators as gs, TestCase};

const HOME: &str = "alpha";
const REPLICA: &str = "beta";

fn open(home: &str, kinds: &KindRegistry) -> Arc<StoreHandle> {
    Arc::new(StoreHandle::new(Store::in_memory(home, kinds.clone()).expect("store")))
}

/// Applies every entry the home logged after `after` at the replica, each after its change, as the
/// change stream does, and returns the last sequence applied.
fn follow(home: &Arc<StoreHandle>, replica: &Arc<StoreHandle>, after: u64) -> u64 {
    let mut home = home.lock().expect("home");
    let events = home.read().expect("read").changes_since(HOME, after, 256).expect("changes");
    let mut replica = replica.lock().expect("replica");
    let mut write = replica.write().expect("write");
    let mut last = after;
    for event in &events {
        flotilla_schema_sqlite_testkit::carry(&mut home, &mut write, event).expect("replica applies the home's entry");
        last = event.home_seq;
    }
    write.commit().expect("commit");
    last
}

/// A change of its own by "writer" at `micros`.
fn change(micros: i64) -> PendingChange {
    PendingChange::new(NewChange::new("writer", Timestamp::from_micros(micros)))
}

/// One drawn operation; versions are the model's, or one behind it for a stale writer.
#[derive(Debug)]
enum Op<K> {
    Create(usize, K),
    Edit { name: usize, spec: K, stale: bool },
    Delete { name: usize, stale: bool },
}

/// The contract every plain kind keeps, as a stateful property over a drawn sequence of creates,
/// edits and deletes on a few names, against a model map:
/// - a create of a live name is refused, of an absent or deleted one stored at a new version;
/// - an edit or delete at the version read applies, at any other version is a `Conflict` that
///   changes nothing, and of an absent name is `Missing`;
/// - an edit that changes nothing keeps the version;
/// - after every step the home reads exactly the model, and a replica that applies the home's log
///   reads the same resources at the same versions.
pub fn contract<K>(tc: &TestCase, kinds: KindRegistry, spec: impl Fn(&TestCase) -> K)
where
    K: Kind + Clone + PartialEq + Debug,
{
    let home = open(HOME, &kinds);
    let replica = open(REPLICA, &kinds);
    let log = PlainLog::new(Arc::clone(&home));
    let mirror = PlainLog::new(Arc::clone(&replica));
    // Three names, so creates collide with live and deleted names and edits hit absent ones.
    let names = ["one", "two", "three"];
    let mut model: BTreeMap<&str, (u64, K)> = BTreeMap::new();
    let mut applied = 0;
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));
    for step in 0..steps {
        let at = Timestamp::from_micros(step as i64 + 1);
        let change = || PendingChange::new(NewChange::new("writer", at));
        let name = tc.draw(gs::integers::<usize>().min_value(0).max_value(names.len() - 1));
        let op = match tc.draw(gs::integers::<u8>().min_value(0).max_value(2)) {
            0 => Op::Create(name, spec(tc)),
            1 => Op::Edit {
                name,
                spec: if tc.draw(gs::booleans()) { spec(tc) } else { model.get(names[name]).map_or_else(|| spec(tc), |(_, s)| s.clone()) },
                stale: tc.draw(gs::booleans()),
            },
            _ => Op::Delete { name, stale: tc.draw(gs::booleans()) },
        };
        match op {
            Op::Create(name, spec) => {
                let name = names[name];
                let result = log.create(name, &spec, &change());
                if model.contains_key(name) {
                    assert!(matches!(result, Err(PlainError::Exists { .. })), "a live name is refused: {result:?}");
                } else {
                    let version = result.expect("an absent name is created");
                    assert!(model.values().all(|(other, _)| *other < version), "a write takes the next home sequence");
                    model.insert(name, (version, spec));
                }
            }
            Op::Edit { name, spec, stale } => {
                let name = names[name];
                let Some((version, current)) = model.get(name).cloned() else {
                    assert!(matches!(log.edit(name, 1, &spec, &change()), Err(PlainError::Missing { .. })));
                    continue;
                };
                if stale {
                    let result = log.edit(name, version - 1, &spec, &change());
                    assert!(matches!(result, Err(PlainError::Conflict { stored, .. }) if stored == version), "{result:?}");
                } else {
                    let next = log.edit(name, version, &spec, &change()).expect("an edit at the version read applies");
                    if spec == current {
                        assert_eq!(next, version, "an edit that changes nothing keeps the version");
                    } else {
                        assert!(next > version);
                    }
                    model.insert(name, (next, spec));
                }
            }
            Op::Delete { name, stale } => {
                let name = names[name];
                let Some((version, _)) = model.get(name).cloned() else {
                    assert!(matches!(log.delete::<K>(name, 1, &change()), Err(PlainError::Missing { .. })));
                    continue;
                };
                if stale {
                    let result = log.delete::<K>(name, version - 1, &change());
                    assert!(matches!(result, Err(PlainError::Conflict { .. })), "{result:?}");
                } else {
                    log.delete::<K>(name, version, &change()).expect("a delete at the version read applies");
                    model.remove(name);
                }
            }
        }
        applied = follow(&home, &replica, applied);
        let expected: Vec<Plain<K>> = model
            .iter()
            .map(|(name, (version, spec))| Plain { name: (*name).to_owned(), home: HOME.to_owned(), version: *version, spec: spec.clone() })
            .collect();
        let mut at_home = log.list::<K>(HOME).and_then(|listed| listed.whole()).expect("list");
        at_home.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(at_home, expected, "the home reads the model");
        let mut at_replica = mirror.list::<K>(HOME).and_then(|listed| listed.whole()).expect("replica list");
        at_replica.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(at_replica, expected, "the replica reads what the home wrote");
        for name in names {
            assert_eq!(log.get::<K>(name, HOME).expect("get"), expected.iter().find(|plain| plain.name == name).cloned());
        }
    }
}

/// A plain kind with every spec shape a moved kind uses: plain columns, an optional flattened
/// part, an interned string and a child collection.
#[derive(Debug, Clone, PartialEq, Eq, Stored)]
#[store(kind = "Sample", code = "zz")]
struct Sample {
    title: String,
    #[store(intern = "zo")]
    owner: String,
    #[store(flatten)]
    limit: Option<Limit>,
    #[store(child)]
    tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Stored)]
struct Limit {
    count: i64,
}

// Specs drawn from small pools, so edits often change nothing, one field, or the collection only.
fn sample(tc: &TestCase) -> Sample {
    let word = |tc: &TestCase| ["a", "b"][tc.draw(gs::integers::<usize>().min_value(0).max_value(1))].to_owned();
    let tags = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
    Sample {
        title: word(tc),
        owner: word(tc),
        limit: tc.draw(gs::booleans()).then(|| Limit { count: tc.draw(gs::integers::<i64>().min_value(-1).max_value(1)) }),
        tags: (0..tags).map(|index| format!("{}{index}", word(tc))).collect(),
    }
}

#[hegel::test]
fn sample_keeps_the_plain_contract(tc: TestCase) {
    let mut kinds = KindRegistry::new();
    register_plain::<Sample>(&mut kinds).expect("register");
    contract(&tc, kinds, sample);
}

// Behaviour (ADR 0064, #3392 G9): a delete keeps the identity as a tombstone, and a create of the
// same name afterwards reuses it at a new version, which a replica applies after the delete.
#[test]
fn a_deleted_name_is_created_again_at_a_new_version() {
    let mut kinds = KindRegistry::new();
    register_plain::<Sample>(&mut kinds).expect("register");
    let (home, replica) = (open(HOME, &kinds), open(REPLICA, &kinds));
    let log = PlainLog::new(Arc::clone(&home));
    let spec = Sample { title: "a".into(), owner: "b".into(), limit: None, tags: Vec::new() };
    let first = log.create("one", &spec, &change(1)).expect("create");
    log.delete::<Sample>("one", first, &change(2)).expect("delete");
    let second = log.create("one", &spec, &change(3)).expect("create again");
    assert!(second > first);
    follow(&home, &replica, 0);
    let again = PlainLog::new(replica).get::<Sample>("one", HOME).expect("replica get");
    assert_eq!(again, Some(Plain { name: "one".into(), home: HOME.into(), version: second, spec }));
}

// Behaviour (#3824 layer 1, following the log): what was written since a position names each
// resource of the kinds an applied entry wrote; a home whose sequence moved by a snapshot restore
// (which logs nothing) expires the position.
#[test]
fn since_names_written_resources_and_expires_after_a_snapshot() {
    use flotilla_engine_store::follow::{since, Resumed};
    use flotilla_schema::Identity;
    let mut kinds = KindRegistry::new();
    register_plain::<Sample>(&mut kinds).expect("register");
    let (home, replica) = (open(HOME, &kinds), open(REPLICA, &kinds));
    let log = PlainLog::new(Arc::clone(&home));
    let spec = Sample { title: "a".into(), owner: "b".into(), limit: None, tags: Vec::new() };
    let homes = [HOME.to_owned()];
    let resumed = |at: &BTreeMap<String, u64>| {
        since(&mut replica.lock().expect("replica").read().expect("read"), [<Sample as Kind>::CODE], &homes, at).expect("since")
    };
    let Resumed::Followed { changed, through } = resumed(&BTreeMap::new()) else { panic!("an empty log is followed") };
    assert_eq!(changed, Vec::new(), "nothing written, nothing named");
    log.create("one", &spec, &change(1)).expect("create");
    let applied = follow(&home, &replica, 0);
    let one = Identity { kind: <Sample as Kind>::CODE, name: "one".into(), home: HOME.into() };
    let Resumed::Followed { changed, through } = resumed(&through) else { panic!("the log continues") };
    assert_eq!(changed, vec![one]);
    let Resumed::Followed { changed, through } = resumed(&through) else { panic!("the log continues") };
    assert_eq!(changed, Vec::new(), "nothing new, nothing named");
    // A second resource reaches the replica as a snapshot, as a follower's catch-up delivers it.
    let version = log.create("two", &spec, &change(2)).expect("create");
    let snapshot = {
        let mut store = home.lock().expect("home");
        let mut read = store.read().expect("read");
        let id = read.resolve(<Sample as Kind>::CODE, "two", HOME).expect("resolve").expect("stored");
        read.load_snapshot(id).expect("snapshot").expect("present")
    };
    {
        let mut store = replica.lock().expect("replica");
        let mut write = store.write().expect("write");
        write.reset_replica(HOME).expect("a full copy");
        write.restore(&snapshot).expect("restore");
        write.finish_snapshot(HOME, version).expect("cut");
        write.commit().expect("commit");
    }
    assert!(applied < version);
    assert!(matches!(resumed(&through), Resumed::Expired(_)), "a snapshot leaves no entries to read");
}

// Behaviour: following the store's own home passes over an empty change (a reserved launch number,
// which moves the home's sequence and logs nothing) without expiring, whether it is read before or
// after the next write.
#[test]
fn since_on_its_own_home_passes_over_an_empty_change() {
    use flotilla_engine_store::follow::{since, Resumed};
    use flotilla_schema::Identity;
    let mut kinds = KindRegistry::new();
    register_plain::<Sample>(&mut kinds).expect("register");
    let home = open(HOME, &kinds);
    let log = PlainLog::new(Arc::clone(&home));
    let spec = Sample { title: "a".into(), owner: "b".into(), limit: None, tags: Vec::new() };
    let homes = [HOME.to_owned()];
    let resumed = |at: &BTreeMap<String, u64>| {
        since(&mut home.lock().expect("home").read().expect("read"), [<Sample as Kind>::CODE], &homes, at).expect("since")
    };
    let reserve = || {
        let mut store = home.lock().expect("home");
        let mut write = store.write().expect("write");
        write.open_change(&NewChange::new("writer", Timestamp::from_micros(1))).expect("empty change");
        write.commit().expect("commit");
    };
    let named = |name: &str| Identity { kind: <Sample as Kind>::CODE, name: name.into(), home: HOME.into() };
    log.create("one", &spec, &change(1)).expect("create");
    let Resumed::Followed { changed, through } = resumed(&BTreeMap::new()) else { panic!("the log is followed") };
    assert_eq!(changed, vec![named("one")]);
    reserve();
    let Resumed::Followed { changed, through } = resumed(&through) else { panic!("an empty change continues the log") };
    assert_eq!(changed, Vec::new(), "the empty change at the end of the log names nothing");
    reserve();
    log.create("two", &spec, &change(2)).expect("create");
    let Resumed::Followed { changed, .. } = resumed(&through) else { panic!("an empty change continues the log") };
    assert_eq!(changed, vec![named("two")], "an empty change before a write names only the write");
}

// Behaviour (#4024): a joining change is one change for every write of one reason; another writer's
// change naming the same record in between starts a new one; an unchanged record declared again
// is written under the new change by `touch`, and `last_change` names it.
#[test]
fn joining_touch_and_last_change() {
    use flotilla_schema::{ChangeItem, Identity};
    let mut kinds = KindRegistry::new();
    register_plain::<Sample>(&mut kinds).expect("register");
    let home = open(HOME, &kinds);
    let log = PlainLog::new(Arc::clone(&home));
    let spec = Sample { title: "a".into(), owner: "b".into(), limit: None, tags: Vec::new() };
    let root = Identity { kind: <Sample as Kind>::CODE, name: "root".into(), home: HOME.into() };
    let reason = |writer: &str, at: i64| {
        PendingChange::joining(
            NewChange::new(writer, Timestamp::from_micros(at))
                .with_items([ChangeItem { record: root.clone(), revision: Some("r1".into()) }]),
        )
    };
    log.create("one", &spec, &reason("manifest", 1)).expect("one");
    log.create("two", &spec, &reason("manifest", 2)).expect("two");
    let first = log.last_change::<Sample>("one", HOME).expect("read").expect("changed");
    assert_eq!(log.last_change::<Sample>("two", HOME).expect("read").expect("changed").seq, first.seq, "one reason, one change");
    assert_eq!(first.at, Timestamp::from_micros(1), "a joined change keeps its first write's time");

    log.create("other", &spec, &reason("someone else", 3)).expect("another writer naming the root");
    log.create("three", &spec, &reason("manifest", 4)).expect("three");
    let third = log.last_change::<Sample>("three", HOME).expect("read").expect("changed");
    assert_ne!(third.seq, first.seq, "the newest change naming the root is another writer's: a new change");

    let version = log.get::<Sample>("one", HOME).expect("get").expect("held").version;
    let touched = log.touch::<Sample>("one", version, &reason("manifest", 5)).expect("touch");
    assert!(touched > version);
    assert_eq!(log.get::<Sample>("one", HOME).expect("get").expect("held").spec, spec, "a touch changes no field");
    assert_eq!(log.last_change::<Sample>("one", HOME).expect("read").expect("changed").seq, third.seq, "joined the newest");
    assert_eq!(log.last_change::<Sample>("absent", HOME).expect("read"), None);

    // One reason two people gave is two changes (#5696): each says who asked for it.
    let ada = flotilla_schema::By::person("ada");
    let asked = flotilla_schema::by::asked(ada.clone(), || reason("manifest", 6));
    log.create("four", &spec, &asked).expect("four");
    let fourth = log.last_change::<Sample>("four", HOME).expect("read").expect("changed");
    assert_eq!((fourth.by, fourth.seq > touched), (ada, true), "a change of its own");
}

// Behaviour (#3108): a create that joins an earlier change is created at its own time, not the
// joined change's, and its create entry carries that time, so a replica reads the same.
#[test]
fn a_create_joining_an_earlier_change_is_created_at_its_own_time() {
    use flotilla_schema::{ChangeItem, CreatedAt, Identity};
    let mut kinds = KindRegistry::new();
    register_plain::<Sample>(&mut kinds).expect("register");
    let (home, replica) = (open(HOME, &kinds), open(REPLICA, &kinds));
    let log = PlainLog::new(Arc::clone(&home));
    let spec = Sample { title: "a".into(), owner: "b".into(), limit: None, tags: Vec::new() };
    let root = Identity { kind: <Sample as Kind>::CODE, name: "root".into(), home: HOME.into() };
    let reason = |at: i64| {
        PendingChange::joining(
            NewChange::new("manifest", Timestamp::from_micros(at))
                .with_items([ChangeItem { record: root.clone(), revision: Some("r1".into()) }]),
        )
    };
    log.create("one", &spec, &reason(1)).expect("one");
    log.create("two", &spec, &reason(2)).expect("two");
    let joined = log.last_change::<Sample>("two", HOME).expect("read").expect("changed");
    assert_eq!(joined.seq, log.last_change::<Sample>("one", HOME).expect("read").expect("changed").seq, "one change");
    assert_eq!(log.created::<Sample>("one", HOME).expect("one"), CreatedAt::from(Timestamp::from_micros(1)));
    assert_eq!(log.created::<Sample>("two", HOME).expect("two"), CreatedAt::from(Timestamp::from_micros(2)), "its own time");

    follow(&home, &replica, 0);
    let mirror = PlainLog::new(replica);
    assert_eq!(mirror.created::<Sample>("one", HOME).expect("one"), CreatedAt::from(Timestamp::from_micros(1)));
    assert_eq!(mirror.created::<Sample>("two", HOME).expect("two"), CreatedAt::from(Timestamp::from_micros(2)), "as the home");
}

// Behaviour (#5840): a store started from a snapshot, which does not say which change last wrote a
// record, joins changes as it did before: a reason still the newest naming its item is joined, and
// one another writer's change came after, however late its own last write, is not.
#[test]
fn a_store_started_from_a_snapshot_joins_the_change_it_would_have() {
    use flotilla_schema::{ChangeItem, Identity};
    use flotilla_schema_sqlite::StoreOptions;
    let mut kinds = KindRegistry::new();
    register_plain::<Sample>(&mut kinds).expect("register");
    let home = open(HOME, &kinds);
    let log = PlainLog::new(Arc::clone(&home));
    let spec = Sample { title: "a".into(), owner: "b".into(), limit: None, tags: Vec::new() };
    let reason = |writer: &str, item: &str| {
        let record = Identity { kind: <Sample as Kind>::CODE, name: item.into(), home: HOME.into() };
        let items = [ChangeItem { record, revision: Some("r1".into()) }];
        PendingChange::joining(NewChange::new(writer, Timestamp::from_micros(1)).with_items(items))
    };
    let seq = |log: &PlainLog, name: &str| log.last_change::<Sample>(name, HOME).expect("read").expect("changed").seq;
    log.create("one", &spec, &reason("manifest", "root")).expect("one");
    let overtaken = reason("manifest", "contested");
    log.create("two", &spec, &overtaken).expect("two");
    log.create("three", &spec, &reason("someone else", "contested")).expect("three");
    log.create("four", &spec, &overtaken).expect("four, after the other writer's");
    let before = ["one", "two", "three", "four"].map(|name| seq(&log, name));
    assert!(before[3] == before[1] && before[1] < before[2]);

    drop(log);
    let store = Arc::try_unwrap(home).unwrap_or_else(|_| panic!("store still held")).into_inner();
    store.snapshot_now().expect("snapshot");
    let store = store.restarted(HOME, kinds, StoreOptions::default()).expect("starts again");
    let log = PlainLog::new(Arc::new(StoreHandle::new(store)));
    log.create("five", &spec, &reason("manifest", "root")).expect("five");
    assert_eq!(seq(&log, "five"), before[0], "joined");
    log.create("six", &spec, &reason("manifest", "contested")).expect("six");
    assert!(seq(&log, "six") > seq(&log, "five"), "a new change");
    assert_eq!(["one", "two", "three", "four"].map(|name| seq(&log, name)), before);
}

// Behaviour: what a call writes is asked for by its caller wherever the call's work runs: across
// awaits, on a blocking thread it is carried to, and not in a task it only spawns.
#[tokio::test]
async fn a_calls_work_is_asked_for_where_it_runs() {
    use flotilla_schema::{
        by::{asked, asking},
        reads::carry,
        By,
    };
    let ada = By::person("ada");
    let here = || NewChange::new("test", Timestamp(1)).by;
    asking(ada.clone(), async {
        assert_eq!(here(), ada);
        tokio::task::yield_now().await;
        assert_eq!(here(), ada, "after an await");
        assert_eq!(tokio::task::spawn_blocking(carry(here)).await.expect("ran"), ada, "on a blocking thread");
        assert_eq!(
            tokio::spawn(async { NewChange::new("test", Timestamp(1)).by }).await.expect("ran"),
            By::Nobody,
            "a loop it starts does its own work"
        );
        assert_eq!(asked(By::Nobody, here), By::Nobody);
        assert_eq!(here(), ada, "put back");
    })
    .await;
    assert_eq!(here(), By::Nobody);
}
