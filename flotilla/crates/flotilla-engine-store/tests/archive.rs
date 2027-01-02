//! Archiving ended resources (#3939): selection from the home's log, the bundle and its replay,
//! and removal in two writes that followers tail without a fresh snapshot.

use std::sync::Arc;

use flotilla_engine_store::{
    archive::{archived, bundle_key, ArchiveKinds, Archiver, Bundle, Due, Prepared, Stage, ARCHIVE_AFTER_MICROS, ARCHIVE_WRITER},
    registry, MessageLog,
};
use flotilla_schema::{Address, Cause, Identity, Kind, NewChange, Timestamp};
use flotilla_schema_sqlite::{
    stream::{self, Follower, Frame},
    Store, StoreHandle,
};
use flotilla_state_machines::{
    machines::{
        agent_session::AgentSession,
        message::{DropMessage, DropReason, Expectation, InboxBinding, MemoryMessageWorld, Message, MessageBody, MessageSpec, Relation},
    },
    Home, Ref, Resource,
};

const HOME: &str = "alpha";
const DROPPED_AT: Timestamp = Timestamp(50);
const GRACE: i64 = 10 * 60 * 1_000_000;

fn store(home: &str) -> Store {
    Store::in_memory(home, registry().expect("registry")).expect("store")
}

fn inbox() -> Address {
    "project:fleet/role:infra".parse().expect("inbox")
}

fn name(id: &str) -> String {
    Address::message(&inbox(), id).expect("message address").as_str().to_owned()
}

fn spec() -> MessageSpec {
    MessageSpec {
        expectation: Expectation::Nothing,
        unbound_after: 10,
        ..MessageSpec::new(
            "project:fleet/role:turn-rules".parse().expect("sender"),
            inbox(),
            Relation::System,
            MessageBody::text("a standing-inbox notice").expect("small body"),
        )
    }
}

fn kinds() -> ArchiveKinds {
    ArchiveKinds::new().with::<Message>().with::<AgentSession>()
}

fn identity(name: &str) -> Identity {
    Identity { kind: Resource::<Message>::CODE, name: name.to_owned(), home: HOME.to_owned() }
}

/// Follows `source`'s home from `after` into `target`; whether the round sent a fresh snapshot.
fn follow(source: &mut Store, target: &mut Store, after: Option<u64>) -> bool {
    let mut snapshot = false;
    Follower::new(target)
        .receive(HOME, |sink| {
            stream::serve(source, after, Timestamp(1), |bytes| {
                snapshot |= matches!(Frame::decode(bytes)?, Frame::Begin { .. });
                sink(bytes)
            })
            .map(|_| ())
        })
        .expect("follow");
    snapshot
}

// Behaviour (#3939, done-when): a standing inbox's message that dropped is shipped a week after
// the drop, not before. Its bundle holds its end state and every entry, and replaying the entries
// into another home's store rebuilds that state. Once shipped it is deleted, then expunged a pass
// later, so a follower that applied the delete tails the expunge without a fresh snapshot, and
// only the expunge entry, naming the bundle, stays. An open message beside it is untouched, and a
// restart between the two writes resumes at the expunge. From the delete on, the message reads as
// archived at its home and at the follower; one never written there does not.
#[tokio::test]
async fn a_dropped_message_ships_a_week_later_and_leaves_in_two_writes() {
    let shared = Arc::new(StoreHandle::new(store(HOME)));
    let messages = Home::<Message, MessageLog>::with_log(HOME, MessageLog::new(shared.clone())).expect("message home");
    let mut world = MemoryMessageWorld::default();
    world.binding.put(&Ref::new(inbox().as_str()), InboxBinding::Unbound { since: Timestamp(0) });
    let (dropped, open) = (name("dropped"), name("open"));
    messages.create(&dropped, spec(), &world, Timestamp(1)).expect("create");
    messages.create(&open, spec(), &world, Timestamp(2)).expect("create");
    messages.apply(&dropped, DropMessage { reason: DropReason::Undeliverable }, &world, DROPPED_AT).expect("drop");

    let mut follower = store("beta");
    let mut store = shared.lock().expect("store");
    assert!(follow(&mut store, &mut follower, None), "the first round is a snapshot");
    let mut cursor = follower.read().expect("read").watermark(HOME).expect("watermark").home_seq;

    let mut archiver = Archiver::new(HOME, kinds());
    archiver.refresh(&mut store).expect("refresh");
    let candidates: Vec<_> = archiver.candidates().collect();
    assert_eq!(candidates.len(), 1, "only the dropped message: {candidates:?}");
    assert_eq!((candidates[0].identity.clone(), candidates[0].ended_at), (identity(&dropped), DROPPED_AT));
    let due = DROPPED_AT.saturating_add(ARCHIVE_AFTER_MICROS);
    assert!(archiver.due(Timestamp(due.0 - 1), GRACE).is_empty(), "not before a week");
    assert_eq!(archiver.due(due, GRACE), [Due::Ship(identity(&dropped))]);

    let Prepared::Ready { bundle, version, .. } = archiver.prepare(&mut store, &identity(&dropped)).expect("prepare") else {
        panic!("an ended message is ready")
    };
    let stored = {
        let mut read = store.read().expect("read");
        let id = read.resolve(Resource::<Message>::CODE, &dropped, HOME).expect("resolve").expect("stored");
        read.load_snapshot(id).expect("snapshot").expect("body")
    };
    assert_eq!((bundle.snapshot.clone(), bundle.identity(), version), (stored.clone(), identity(&dropped), stored.version));
    assert_eq!(bundle.entries.iter().map(|entry| entry.cause.name()).collect::<Vec<_>>(), ["create", "edge"]);
    let bytes = bundle.encode().expect("encode");
    assert_eq!(Bundle::decode(&bytes).expect("decode"), *bundle);
    let mut elsewhere = self::store("gamma");
    assert_eq!(bundle.replay(&mut elsewhere).expect("replay"), Some(stored), "the entries rebuild the end state");

    let is_archived = |host: &mut Store, name: &str| archived(&mut host.read().expect("read"), &identity(name)).expect("archived");
    assert!(!is_archived(&mut store, &dropped), "an ended message still stored is not archived");
    let deleted_at = due.saturating_add(1);
    archiver.delete(&mut store, &identity(&dropped), version, deleted_at).expect("delete");
    assert!(is_archived(&mut store, &dropped), "deleted by the archive");
    assert!(matches!(archiver.prepare(&mut store, &identity(&dropped)).expect("prepare"), Prepared::Gone));
    assert_eq!(archiver.candidates().count(), 0, "a candidate no longer stored at its end is dropped");
    archiver.refresh(&mut store).expect("refresh");
    assert_eq!(archiver.candidates().next().map(|candidate| candidate.stage), Some(Stage::Deleted { at: deleted_at }));
    assert!(archiver.due(Timestamp(deleted_at.0 + GRACE - 1), GRACE).is_empty(), "the expunge waits a pass");
    assert!(!follow(&mut store, &mut follower, Some(cursor)), "the delete is tailed");
    assert!(is_archived(&mut follower, &dropped), "the follower reads the archive's delete");
    cursor = follower.read().expect("read").watermark(HOME).expect("watermark").home_seq;

    let mut restarted = Archiver::new(HOME, kinds());
    restarted.refresh(&mut store).expect("startup scan");
    let expunge_at = deleted_at.saturating_add(GRACE);
    assert_eq!(restarted.due(expunge_at, GRACE), [Due::Expunge(identity(&dropped))], "a restart resumes at the expunge");
    assert!(restarted.expunge(&mut store, &identity(&dropped), expunge_at).expect("expunge"));
    restarted.refresh(&mut store).expect("refresh");
    assert_eq!(restarted.candidates().count(), 0);

    let floor = store.read().expect("read").resume_floor(HOME).expect("floor");
    assert!(floor <= cursor, "the follower's cursor is servable: floor {floor}, cursor {cursor}");
    assert!(!follow(&mut store, &mut follower, Some(cursor)), "the expunge is tailed");
    // Its history goes once every snapshot kept is past its expunge: the second is a later one.
    cursor = follower.read().expect("read").watermark(HOME).expect("watermark").home_seq;
    [&mut *store, &mut follower].into_iter().for_each(|host| drop(host.snapshot_now().expect("a snapshot")));
    let mut write = store.write().expect("write");
    write.open_change(&NewChange::new("test", expunge_at)).expect("a later write");
    write.commit().expect("commit");
    assert!(!follow(&mut store, &mut follower, Some(cursor)), "the later write is tailed");
    [&mut *store, &mut follower].into_iter().for_each(|host| drop(host.snapshot_now().expect("a snapshot")));
    for host in [&mut *store, &mut follower] {
        let mut read = host.read().expect("read");
        assert!(read.resolve(Resource::<Message>::CODE, &dropped, HOME).expect("resolve").is_none(), "expunged");
        assert!(read.resolve(Resource::<Message>::CODE, &open, HOME).expect("resolve").is_some(), "the open message stays");
        let entries = read.changes_since(HOME, 0, 64).expect("log");
        let tombstone = entries.iter().find(|entry| entry.cause == Cause::Expunge).expect("expunge entry");
        assert_eq!(tombstone.effect.expunged, Some(identity(&dropped)));
        // The archiver's change says who expunged it; the bundle's key is the identity's.
        let change = read.change(HOME, tombstone.change).expect("read").expect("its change");
        assert_eq!((change.writer.as_str(), change.at), (ARCHIVE_WRITER, expunge_at));
        assert!(!entries.iter().any(|entry| entry.name == dropped && entry.cause != Cause::Expunge), "its history went with it");
        drop(read);
        assert!(is_archived(host, &dropped), "its tombstone says it was archived");
        assert!(!is_archived(host, &open), "an open message was not");
        assert!(!is_archived(host, &name("never")), "nor one never written");
    }
}

// What is due comes in the order it ended, whatever the names say, at the startup scan and as the log
// is followed; the archiver says when to look next, and what it has been too long over.
#[tokio::test]
async fn what_is_due_comes_in_the_order_it_ended() {
    const LATE: i64 = 1_000;
    let shared = Arc::new(StoreHandle::new(store(HOME)));
    let messages = Home::<Message, MessageLog>::with_log(HOME, MessageLog::new(shared.clone())).expect("message home");
    let mut world = MemoryMessageWorld::default();
    world.binding.put(&Ref::new(inbox().as_str()), InboxBinding::Unbound { since: Timestamp(0) });
    let mut followed = Archiver::new(HOME, kinds());
    followed.refresh(&mut shared.lock().expect("store")).expect("refresh");
    assert_eq!(followed.next_due(Timestamp(0), GRACE, LATE), None, "nothing has ended");

    let ended = [(name("a"), Timestamp(300)), (name("b"), Timestamp(100)), (name("c"), Timestamp(200))];
    for (name, at) in &ended {
        messages.create(name, spec(), &world, Timestamp(1)).expect("create");
        messages.apply(name, DropMessage { reason: DropReason::Undeliverable }, &world, *at).expect("drop");
    }
    let mut store = shared.lock().expect("store");
    followed.refresh(&mut store).expect("refresh");
    let mut scanned = Archiver::new(HOME, kinds());
    scanned.refresh(&mut store).expect("startup scan");
    let [a, b, c] = ended.map(|(name, _)| identity(&name));
    let due = |ended_at: i64| Timestamp(ended_at).saturating_add(ARCHIVE_AFTER_MICROS);
    let late = |archiver: &Archiver, now| archiver.overdue(now, LATE).into_iter().map(|late| late.identity).collect::<Vec<_>>();
    for archiver in [&mut followed, &mut scanned] {
        assert_eq!(archiver.due(due(200), GRACE), [Due::Ship(b.clone()), Due::Ship(c.clone())]);
        assert_eq!(archiver.next_due(Timestamp(0), GRACE, LATE), Some(due(100)), "the first to ship");
        assert_eq!(archiver.next_due(due(200), GRACE, LATE), Some(due(300)), "the next to ship");
        assert_eq!(archiver.next_due(due(300), GRACE, LATE), Some(due(100 + LATE)), "the first to be late");
        assert_eq!(late(archiver, due(99 + LATE)), []);
        assert_eq!(late(archiver, due(300 + LATE)), [b.clone(), c.clone(), a.clone()]);
    }

    let deleted_at = due(400);
    let Prepared::Ready { version, .. } = followed.prepare(&mut store, &b).expect("prepare") else { panic!("an ended message is ready") };
    followed.delete(&mut store, &b, version, deleted_at).expect("delete");
    for archiver in [&mut followed, &mut scanned] {
        archiver.refresh(&mut store).expect("refresh");
        assert_eq!(late(archiver, due(300 + LATE)), [c.clone(), a.clone()], "one that has shipped is not late");
        assert_eq!(archiver.next_due(due(300 + LATE), GRACE, LATE), Some(deleted_at.saturating_add(GRACE)), "and is next expunged");
    }
}

// Bundle keys name the identity, escaping everything outside the URI-unreserved characters so
// any name maps to one key and back.
#[test]
fn bundle_keys_are_derived_from_the_identity() {
    let message = identity(&name("dropped"));
    assert_eq!(bundle_key(&message), format!("archive/alpha/ms/{}", name("dropped").replace(':', "%3A").replace('/', "%2F")));
    let other = Identity { home: "alpha/beta".into(), ..message.clone() };
    assert_ne!(bundle_key(&other), bundle_key(&message));
    assert!(bundle_key(&other).starts_with("archive/alpha%2Fbeta/"));
}
