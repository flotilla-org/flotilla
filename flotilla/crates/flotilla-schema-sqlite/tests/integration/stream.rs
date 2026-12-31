use flotilla_schema::{engine::EntryLog, Code, Kind, KindRegistry, Timestamp};
use flotilla_schema_sqlite::{
    stream::{self, Follower, Frame, Received, Watermark},
    Store, StoreError, StoreHandle, StoreOptions,
};
use hegel::generators as gs;

use crate::engine_state::{earlier, earlier_kinds, later, later_kinds};
use crate::fixtures::{addr, convoy, message, origin, registry, Message, Resource};

fn store(home: &str) -> Store {
    Store::in_memory(home, registry()).expect("store")
}
fn insert(store: &mut Store, name: &str) -> flotilla_schema_sqlite::Stamp {
    let mut write = store.write().expect("write");
    let stamp = write.insert(name, &message::sample_in(addr("inbox")), &origin()).expect("insert");
    write.commit().expect("commit");
    stamp
}
fn sync(source: &mut Store, target: &mut Store, after: Option<u64>, time: i64) -> Result<Received, StoreError> {
    let home = source.home().to_owned();
    Follower::new(target).receive(&home, |sink| stream::serve(source, after, Timestamp(time), sink).map(|_| ()))
}
fn mark(store: &mut Store, home: &str) -> Watermark {
    store.read().expect("read").watermark(home).expect("mark")
}
fn present(store: &mut Store, home: &str, name: &str) -> bool {
    let mut read = store.read().expect("read");
    let id = read.resolve(Resource::<Message>::CODE, name, home).expect("identity");
    id.is_some_and(|id| read.load_snapshot(id).expect("snapshot").is_some())
}

// Every host holds every home's resource after a snapshot and resumed tail. A three-store
// full mesh proves copied events are not re-originated under the receiving home's sequence.
#[test]
fn snapshot_tail_resume_and_three_stores() {
    let mut a = store("a");
    let mut b = store("b");
    let mut c = store("c");
    insert(&mut a, "a1");
    insert(&mut b, "b1");
    insert(&mut c, "c1");
    sync(&mut a, &mut b, None, 1).expect("snapshot");
    sync(&mut a, &mut c, None, 1).expect("snapshot");
    sync(&mut b, &mut a, None, 1).expect("snapshot");
    sync(&mut b, &mut c, None, 1).expect("snapshot");
    sync(&mut c, &mut a, None, 1).expect("snapshot");
    sync(&mut c, &mut b, None, 1).expect("snapshot");
    for host in [&mut a, &mut b, &mut c] {
        for home in ["a", "b", "c"] {
            assert!(present(host, home, &format!("{home}1")));
        }
        // A home's sequence numbers its insert's change and then the insert (#4024).
        assert_eq!(host.read().expect("read").last_sequence("a").expect("last"), 2);
    }
    insert(&mut a, "a2");
    sync(&mut a, &mut b, Some(2), 2).expect("tail");
    assert!(present(&mut b, "a", "a2"));
    let before = mark(&mut b, "a");
    sync(&mut a, &mut b, Some(4), 3).expect("resume idle");
    assert_eq!(mark(&mut b, "a").home_seq, before.home_seq);
    assert_eq!(mark(&mut b, "a").applied_through, Timestamp(3));
}

// A round reports what it installed: a snapshot, then each log entry past the cursor once.
// Entries a round re-sends at or behind the cursor are skipped and not counted.
#[test]
fn a_round_reports_its_snapshot_and_the_entries_it_applied() {
    let mut a = store("a");
    let mut b = store("b");
    insert(&mut a, "a1");
    assert_eq!(sync(&mut a, &mut b, None, 1).expect("snapshot"), Received { snapshot: true, applied: 0 });
    insert(&mut a, "a2");
    assert_eq!(sync(&mut a, &mut b, Some(2), 2).expect("tail"), Received { snapshot: false, applied: 1 });
    assert_eq!(sync(&mut a, &mut b, Some(2), 3).expect("again"), Received { snapshot: false, applied: 0 });
}

// The floor rises, and an expunged record's entries go, once every snapshot kept is past the
// expunge; an expunge rolled back moves neither. A cursor below the committed floor receives a fresh snapshot, clearing stale bodies.
#[test]
fn expunge_floor_rollback_and_fresh_snapshot() {
    let mut a = store("a");
    let mut b = store("b");
    let old = insert(&mut a, "old");
    sync(&mut a, &mut b, None, 100).expect("snapshot");
    let mut write = a.write().expect("write");
    write.delete::<Resource<Message>>(old, &origin()).expect("delete");
    write.commit().expect("commit");
    {
        let mut write = a.write().expect("write");
        write.expunge::<Resource<Message>>(old.id, &origin()).expect("expunge");
    }
    assert_eq!(a.read().expect("read").resume_floor("a").expect("floor"), 0);
    assert_eq!(a.read().expect("read").changes_since("a", 0, 10).expect("log").len(), 2);
    let mut write = a.write().expect("write");
    write.expunge::<Resource<Message>>(old.id, &origin()).expect("expunge");
    write.commit().expect("commit");
    insert(&mut a, "first");
    a.snapshot_now().expect("snapshot");
    let new = insert(&mut a, "new");
    a.snapshot_now().expect("snapshot");
    assert_eq!(a.read().expect("read").resume_floor("a").expect("floor"), 5, "just before the expunge");
    sync(&mut a, &mut b, Some(1), 4).expect("resnapshot");
    assert_eq!(mark(&mut b, "a").applied_through, Timestamp(100), "resnapshot cannot regress applied time");
    assert!(b.read().expect("read").resolve(Resource::<Message>::CODE, "old", "a").expect("identity").is_none());
    assert!(!present(&mut b, "a", "old"));
    assert!(present(&mut b, "a", "new"));
    sync(&mut a, &mut b, Some(new.version), 5).expect("tail from fresh cut");
}

// Disconnecting in a snapshot or before a round commits preserves the old rows and watermark.
// Keepalives cannot acknowledge unseen rows; decreasing watermark time is refused atomically.
#[test]
fn stalled_stream_and_invalid_watermarks_do_not_advance() {
    let mut a = store("a");
    let mut b = store("b");
    insert(&mut a, "m");
    assert_eq!(mark(&mut b, "unknown"), Watermark::ZERO);
    assert_eq!(b.read().expect("read").resume_floor("unknown").expect("floor"), 0);
    let failed = Follower::new(&mut b).receive("a", |sink| {
        stream::serve(&mut a, None, Timestamp(10), |bytes| {
            if matches!(Frame::decode(bytes)?, Frame::End { .. }) {
                return Err(StoreError::Stream("disconnected".into()));
            }
            sink(bytes)
        })
        .map(|_| ())
    });
    assert!(failed.is_err());
    assert_eq!(mark(&mut b, "a"), Watermark::ZERO);
    assert!(!present(&mut b, "a", "m"));
    sync(&mut a, &mut b, None, 10).expect("snapshot");
    let before = mark(&mut b, "a");
    let mut write = b.write().expect("write");
    assert!(write.advance_watermark("a", Watermark { home_seq: 1, applied_through: Timestamp(9) }).is_err());
    assert!(write.advance_watermark("a", Watermark { home_seq: 3, applied_through: Timestamp(11) }).is_err());
    write.commit().expect("commit refusals");
    assert_eq!(mark(&mut b, "a"), before);
    sync(&mut a, &mut b, Some(2), 12).expect("keepalive");
    assert_eq!(mark(&mut b, "a").applied_through, Timestamp(12));
    {
        let mut write = b.write().expect("write");
        write.advance_watermark("a", Watermark { home_seq: 2, applied_through: Timestamp(20) }).expect("pending mark");
    }
    assert_eq!(b.applied_watermark("a").applied_through, Timestamp(12), "rolled-back marks never reach resident gate inputs");
    let b = b.restarted("b", registry(), StoreOptions::default()).expect("restart");
    // A keepalive alone is heard in memory only: a restart reads the heard time of the last
    // round that wrote, the snapshot's.
    assert_eq!(b.applied_watermark("a").applied_through, Timestamp(10), "startup rebuilds committed resident inputs");
}

// A round that only hears from a home (a keepalive moving no sequence) writes and commits
// nothing: the heard time moves in memory, and the heard listeners are told once it moves.
#[test]
fn a_keepalive_alone_is_heard_without_a_commit() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let mut a = store("a");
    let mut b = store("b");
    insert(&mut a, "m");
    sync(&mut a, &mut b, None, 10).expect("snapshot");
    let commits = Arc::new(AtomicUsize::new(0));
    let heard = Arc::new(AtomicUsize::new(0));
    let committed: Arc<stream::CommitListener> = {
        let commits = Arc::clone(&commits);
        Arc::new(move |_: &stream::Committed<'_>| {
            commits.fetch_add(1, Ordering::SeqCst);
        })
    };
    let hearing: Arc<stream::HeardListener> = {
        let heard = Arc::clone(&heard);
        Arc::new(move |home: &str| {
            assert_eq!(home, "a");
            heard.fetch_add(1, Ordering::SeqCst);
        })
    };
    b.on_commit(Arc::downgrade(&committed));
    b.on_heard(Arc::downgrade(&hearing));
    sync(&mut a, &mut b, Some(2), 12).expect("keepalive");
    assert_eq!(b.applied_watermark("a").applied_through, Timestamp(12));
    assert_eq!((commits.load(Ordering::SeqCst), heard.load(Ordering::SeqCst)), (0, 1), "heard, not committed");
    sync(&mut a, &mut b, Some(2), 12).expect("the same keepalive");
    assert_eq!((commits.load(Ordering::SeqCst), heard.load(Ordering::SeqCst)), (0, 1), "nothing new heard");
    insert(&mut a, "n");
    sync(&mut a, &mut b, Some(2), 13).expect("tail");
    assert_eq!(b.applied_watermark("a").applied_through, Timestamp(13));
    assert_eq!((commits.load(Ordering::SeqCst), heard.load(Ordering::SeqCst)), (1, 1), "a round that writes commits its heard time");
    let b = b.restarted("b", registry(), StoreOptions::default()).expect("restart");
    assert_eq!(b.applied_watermark("a"), Watermark { home_seq: 4, applied_through: Timestamp(13) }, "a written round persists both");
}

// The reserved code is supplied explicitly for writes and preserved on apply and CBOR replay.
#[test]
fn topic_round_trip() {
    let mut a = store("a");
    let mut b = store("b");
    insert(&mut a, "m");
    let mut event = a.read().expect("read").changes_since("a", 0, 1).expect("event").remove(0);
    event.topic = Code::new("project");
    let mut write = b.write().expect("write");
    crate::fixtures::carry_changes(&mut a, &mut write, std::slice::from_ref(&event));
    write.apply(&event).expect("apply");
    write.commit().expect("commit");
    assert_eq!(b.read().expect("read").changes_since("a", 0, 1).expect("event")[0], event);
}

// Generated two-store interleavings: writes during partitions hold the follower's watermark;
// reconnecting from its committed prefix converges without resnapshotting or re-running machines.
#[hegel::test]
fn generated_partition_resume(tc: hegel::TestCase) {
    let mut a = store("a");
    let mut b = store("b");
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    let mut seen = 0;
    for step in 1..=steps {
        insert(&mut a, &format!("m{step}"));
        if tc.draw(gs::booleans()) {
            sync(&mut a, &mut b, Some(seen), step as i64).expect("resume");
            // Each insert takes its change's sequence and its own (#4024).
            seen = 2 * step as u64;
        }
        assert_eq!(mark(&mut b, "a").home_seq, seen);
        for version in 1..=step {
            assert_eq!(present(&mut b, "a", &format!("m{version}")), 2 * version as u64 <= seen);
        }
    }
    sync(&mut a, &mut b, Some(seen), steps as i64 + 1).expect("heal");
    assert_eq!(mark(&mut b, "a").home_seq, 2 * steps as u64);
}

// Every kind's rows, nested records, frozen objects and identity references survive the same
// per-resource protocol. The generator selects among all fixture kinds and their full shapes.
#[hegel::test]
fn snapshot_frames_preserve_all_kind_shapes(tc: hegel::TestCase) {
    use crate::fixtures::{
        AgentSession, AwaitingReply, Convoy, Dossier, Fixture, Person, Pick, Promise, Referral, Service, TerminalSession, Ticket, Vessel,
    };
    fn check<K: Fixture>(tc: &hegel::TestCase) {
        let mut a = store("a");
        let mut b = store("b");
        let value = K::generate(tc, Pick::Draw);
        let mut write = a.write().expect("write");
        let stamp = write.insert("m", &value, &origin()).expect("insert");
        write.commit().expect("commit");
        let expected = a.read().expect("read").load_snapshot(stamp.id).expect("load");
        let mut count = 0;
        Follower::new(&mut b)
            .receive("a", |sink| {
                stream::serve(&mut a, None, Timestamp(3), |bytes| {
                    if matches!(Frame::decode(bytes)?, Frame::Resource(_)) {
                        count += 1;
                    }
                    sink(bytes)
                })
                .map(|_| ())
            })
            .expect("resource snapshot");
        assert_eq!(count, 1, "one complete resource per frame");
        let mut read = b.read().expect("read");
        let id = read.resolve(K::CODE, "m", "a").expect("identity").expect("id");
        assert_eq!(read.load_snapshot(id).expect("snapshot"), expected);
    }
    match tc.draw(gs::integers::<u8>().max_value(11)) {
        0 => check::<Resource<Message>>(&tc),
        1 => check::<Resource<Convoy>>(&tc),
        2 => check::<Resource<Vessel>>(&tc),
        3 => check::<Resource<AgentSession>>(&tc),
        4 => check::<TerminalSession>(&tc),
        5 => check::<Ticket>(&tc),
        6 => check::<Dossier>(&tc),
        7 => check::<Resource<AwaitingReply>>(&tc),
        8 => check::<Resource<Person>>(&tc),
        9 => check::<Resource<Service>>(&tc),
        10 => check::<Resource<Promise>>(&tc),
        _ => check::<Referral>(&tc),
    }
}

// A home's log is taken in order: an entry past the next is refused, so what is held is always a
// complete prefix, and the watermark moves only as far as that.
#[test]
fn a_hole_in_a_homes_log_is_refused() {
    let mut a = store("a");
    let mut b = store("b");
    insert(&mut a, "one");
    insert(&mut a, "two");
    let events = a.read().expect("read").changes_since("a", 0, 10).expect("events");
    let mut write = b.write().expect("write");
    let skipped = crate::fixtures::carry(&mut a, &mut write, &events[1]);
    assert!(matches!(skipped, Err(StoreError::Stream(_))), "{skipped:?}");
    crate::fixtures::carry(&mut a, &mut write, &events[0]).expect("in order");
    let mark = |home_seq| Watermark { home_seq, applied_through: Timestamp(1) };
    assert!(write.advance_watermark("a", mark(events[0].home_seq)).is_err(), "each position in turn");
    assert!(write.advance_watermark("a", mark(1)).is_ok());
    assert!(write.advance_watermark("a", mark(events[0].home_seq)).is_ok());
    assert!(write.advance_watermark("a", mark(events[0].home_seq + 1)).is_err(), "past what is held");
}

// A snapshot larger than an identity page/cache journal still installs atomically and can
// be read after restart. Clearing optional lookup overlays must not lose uncommitted IDs.
#[test]
fn large_snapshot_crosses_identity_pages_and_cache_bounds() {
    let mut a = store("a");
    let mut b = store("b");
    let value = message::sample_in(addr("inbox"));
    let mut write = a.write().expect("write");
    for index in 0..3000 {
        write.insert(&format!("m{index}"), &value, &origin()).expect("insert");
    }
    write.commit().expect("commit");
    sync(&mut a, &mut b, None, 10).expect("large snapshot");
    let mut b = b.restarted("b", registry(), StoreOptions::default()).expect("restart");
    assert_eq!(b.applied_watermark("a").home_seq, 6000, "each insert's change and entry");
    for index in [0, 1023, 1024, 2048, 2999] {
        assert!(present(&mut b, "a", &format!("m{index}")));
    }
}

// The production service reads WAL snapshots on a separate read-only connection. A writer
// during an emitted frame cannot deadlock the snapshot reader or leak into its earlier cut.
#[test]
fn wal_snapshot_does_not_hold_the_writer_mutex() {
    use flotilla_schema_sqlite::stream::Service;
    use std::{
        sync::{mpsc, Arc},
        time::Duration,
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let service = Arc::new(Service::open(&dir.path().join("store.sqlite"), "home", registry()).expect("file service"));
    service
        .with_store(|store| {
            insert(store, "committed");
            Ok(())
        })
        .expect("seed");
    let (tx, rx) = mpsc::channel();
    let source = Arc::clone(&service);
    let task = std::thread::spawn(move || {
        let mut names = Vec::new();
        let result = source
            .serve(None, Timestamp(3), |bytes| {
                match Frame::decode(bytes)? {
                    Frame::Begin { .. } => source.with_store(|store| {
                        let mut write = store.write()?;
                        write.insert(
                            "later",
                            &message::sample_in(addr("inbox")),
                            &flotilla_schema::NewChange::new("writer", Timestamp(4)),
                        )?;
                        write.commit()
                    })?,
                    Frame::Resource(value) => names.push(value.name),
                    _ => {}
                }
                Ok(())
            })
            .map(|_| names);
        tx.send(result).expect("result");
    });
    let names = rx.recv_timeout(Duration::from_secs(5)).expect("reader must not wait on writer lock").expect("snapshot");
    task.join().expect("worker");
    assert!(names.iter().any(|name| name == "committed"));
    assert!(!names.iter().any(|name| name == "later"));
}

// A recreated home may have a lower sequence than its followers. Replace the stale copy
// with a snapshot rather than retrying the impossible cursor forever, then resume normally.
#[test]
fn cursor_ahead_of_reset_home_gets_fresh_snapshot() {
    let mut a = store("a");
    let mut b = store("b");
    insert(&mut a, "old1");
    insert(&mut a, "old2");
    sync(&mut a, &mut b, None, 10).expect("old snapshot");
    let mut replacement = store("a");
    insert(&mut replacement, "replacement");
    sync(&mut replacement, &mut b, Some(4), 11).expect("reset snapshot");
    assert!(!present(&mut b, "a", "old1"));
    assert!(!present(&mut b, "a", "old2"));
    assert!(present(&mut b, "a", "replacement"));
    assert_eq!(mark(&mut b, "a"), Watermark { home_seq: 2, applied_through: Timestamp(11) });
    insert(&mut replacement, "tail");
    sync(&mut replacement, &mut b, Some(2), 12).expect("resumed tail");
    assert!(present(&mut b, "a", "tail"));
}

// Gates retain access to committed progress while a writer holds the store lock. They see
// the old safe prefix during an install, and the new prefix only after the apply commits.
#[test]
fn watermark_is_independent_of_the_store_lock() {
    use flotilla_schema_sqlite::stream::Service;
    use std::{
        sync::{mpsc, Arc},
        time::Duration,
    };
    let dir = tempfile::tempdir().expect("dir");
    let service = Arc::new(Service::open(&dir.path().join("store.sqlite"), "b", registry()).expect("service"));
    let (entered, ready) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let writer = Arc::clone(&service);
    let task = std::thread::spawn(move || {
        writer.with_store(|replica| {
            entered.send(()).expect("entered");
            wait.recv().expect("release");
            let mut a = store("a");
            sync(&mut a, replica, None, 17)
        })
    });
    ready.recv_timeout(Duration::from_secs(2)).expect("writer acquired lock");
    let (tx, rx) = mpsc::channel();
    let gate = Arc::clone(&service);
    let read = std::thread::spawn(move || tx.send(gate.watermark("a")).expect("gate result"));
    let before = rx.recv_timeout(Duration::from_secs(2));
    release.send(()).expect("release writer");
    task.join().expect("writer task").expect("apply");
    read.join().expect("gate task");
    assert_eq!(before.expect("gate must not wait for store").expect("watermark"), Watermark::ZERO);
    assert_eq!(service.watermark("a").expect("published").applied_through, Timestamp(17));
}

// WORKLOAD.md ceiling: 10,000 running convoys, 100 KiB upper-width convoy bodies.
// This measures the whole-resource frame and restores every resource through Follower.
#[test]
#[ignore = "in-process ceiling measurement"]
fn workload_ceiling_resource_frames() {
    use crate::fixtures::{convoy, Convoy};
    use flotilla_schema::Frozen;
    use flotilla_state_machines::machines::convoy::{PromiseKind, PromiseKinds};
    let mut a = store("a");
    let mut b = store("b");
    let base = convoy::sample();
    let mut spec = base.spec().clone();
    // Frozen charter document dominates a convoy at the upper workload width.
    spec.kinds = Some(Frozen::new(PromiseKinds { kinds: [("k".repeat(100 * 1024), PromiseKind::default())].into() }).unwrap());
    let value = base.with_spec(spec);
    let mut write = a.write().unwrap();
    for index in 0..10_000 {
        write.insert(&format!("convoy-{index}"), &value, &origin()).unwrap();
    }
    write.commit().unwrap();
    let mut frames = 0;
    let mut resources = 0;
    let mut largest = 0;
    Follower::new(&mut b)
        .receive("a", |sink| {
            stream::serve(&mut a, None, Timestamp(10), |bytes| {
                frames += 1;
                if matches!(Frame::decode(bytes)?, Frame::Resource(_)) {
                    resources += 1;
                    largest = largest.max(bytes.len());
                }
                sink(bytes)
            })
            .map(|_| ())
        })
        .unwrap();
    assert_eq!(resources, 10_000);
    assert_eq!(frames, resources + 3);
    assert!(largest < stream::FRAMING.limits.max_message);
    let mut ar = a.read().unwrap();
    let mut br = b.read().unwrap();
    for index in 0..10_000 {
        let name = format!("convoy-{index}");
        let aid = ar.resolve(Resource::<Convoy>::CODE, &name, "a").unwrap().unwrap();
        let bid = br.resolve(Resource::<Convoy>::CODE, &name, "a").unwrap().unwrap();
        assert_eq!(ar.load_snapshot(aid).unwrap(), br.load_snapshot(bid).unwrap());
    }
    eprintln!("ceiling: resources={resources} frames={frames} largest_frame_bytes={largest}");
}

#[derive(Clone, flotilla_schema::Stored)]
#[store(kind = "GrowingSnapshot", code = "gs")]
struct GrowingSnapshot {
    #[store(child)]
    entries: std::collections::BTreeMap<u32, String>,
}

// Individual writes fit the log, but accumulated children can exceed a snapshot frame.
// Only that resource is chunked; the follower assembles it and uses the same restore().
#[test]
fn oversized_resource_uses_chunks_and_restores_atomically() {
    let mut kinds = flotilla_schema::KindRegistry::new();
    kinds.register::<GrowingSnapshot>().unwrap();
    let mut a = Store::in_memory("a", kinds.clone()).unwrap();
    let mut b = Store::in_memory("b", kinds).unwrap();
    let mut write = a.write().unwrap();
    let stamp = write.insert("large", &GrowingSnapshot { entries: Default::default() }, &origin()).unwrap();
    write.commit().unwrap();
    for batch in 0..32 {
        let current = a.read().unwrap().load::<GrowingSnapshot>(stamp.id).unwrap().unwrap();
        let mut next = current.value.clone();
        for index in 0..32 {
            next.entries.insert(batch * 32 + index, "x".repeat(17 * 1024));
        }
        let mut write = a.write().unwrap();
        write.update(&current, &next, &origin()).unwrap();
        write.commit().unwrap();
    }
    let expected = a.read().unwrap().load_snapshot(stamp.id).unwrap().unwrap();
    assert!(Frame::Resource(expected.clone()).encode().is_err(), "measured resource exceeds one frame");
    let failed = Follower::new(&mut b).receive("a", |sink| {
        stream::serve(&mut a, None, Timestamp(9), |bytes| {
            if matches!(Frame::decode(bytes)?, Frame::ResourceChunk { last: true, .. }) {
                return Err(StoreError::Stream("disconnected".into()));
            }
            sink(bytes)
        })
        .map(|_| ())
    });
    assert!(failed.is_err());
    assert_eq!(mark(&mut b, "a"), Watermark::ZERO);
    assert!(b.read().unwrap().resolve(GrowingSnapshot::CODE, "large", "a").unwrap().is_none());
    let mut chunks = 0;
    let mut largest = 0;
    Follower::new(&mut b)
        .receive("a", |sink| {
            stream::serve(&mut a, None, Timestamp(10), |bytes| {
                largest = largest.max(bytes.len());
                if matches!(Frame::decode(bytes)?, Frame::ResourceChunk { .. }) {
                    chunks += 1;
                }
                sink(bytes)
            })
            .map(|_| ())
        })
        .unwrap();
    let mut read = b.read().unwrap();
    let id = read.resolve(GrowingSnapshot::CODE, "large", "a").unwrap().unwrap();
    assert_eq!(read.load_snapshot(id).unwrap(), Some(expected));
    assert_eq!(chunks, 1025);
    eprintln!("oversized: child_payload_bytes={} chunks={chunks} largest_frame_bytes={largest}", 1024 * 17 * 1024);
}

// Behaviour (#4024): a round that resumes inside a change, whose earlier entry the follower
// already holds, sends that change again ahead of the entry naming it; recording it again is the
// same change, so the follower applies the entry and reaches the home's prefix.
#[test]
fn a_round_resuming_inside_a_change_sends_the_change_again() {
    let mut a = store("a");
    let mut b = store("b");
    let mut write = a.write().expect("write");
    let change = write.open_change(&origin()).expect("change");
    write.insert("first", &message::sample_in(addr("inbox")), change).expect("first");
    write.commit().expect("commit");
    sync(&mut a, &mut b, None, 1).expect("snapshot");
    let resumed = mark(&mut b, "a").home_seq;
    let mut write = a.write().expect("write");
    write.insert("second", &message::sample_in(addr("inbox")), change).expect("second, under the same change");
    write.commit().expect("commit");
    let mut frames = Vec::new();
    Follower::new(&mut b)
        .receive("a", |sink| {
            stream::serve(&mut a, Some(resumed), Timestamp(2), |bytes| {
                frames.push(Frame::decode(bytes)?);
                sink(bytes)
            })
            .map(|_| ())
        })
        .expect("resumed tail");
    assert!(matches!(&frames[0], Frame::Reason(sent) if sent.seq == change.0 && change.0 < resumed), "{frames:?}");
    assert!(present(&mut b, "a", "second"));
    assert_eq!(mark(&mut b, "a").home_seq, a.read().expect("read").last_sequence("a").expect("last"));
}

// Behaviour (#4024): a change that skips part of the home's prefix is refused before it is
// recorded, and the round commits nothing.
#[test]
fn a_change_past_the_next_sequence_is_refused() {
    let mut a = store("a");
    let mut b = store("b");
    insert(&mut a, "m");
    sync(&mut a, &mut b, None, 1).expect("snapshot");
    let at = mark(&mut b, "a");
    let ahead = flotilla_schema::ChangeHeader {
        home: "a".into(),
        seq: at.home_seq + 2,
        writer: "w".into(),
        at: Timestamp(3),
        items: vec![],
        by: flotilla_schema::By::Nobody,
    };
    let refused = Follower::new(&mut b).receive("a", |sink| sink(&Frame::Reason(Box::new(ahead.clone())).encode()?));
    assert!(matches!(refused, Err(StoreError::Stream(_))), "{refused:?}");
    assert_eq!(mark(&mut b, "a"), at);
    assert_eq!(b.read().expect("read").change("a", ahead.seq).expect("read"), None, "nothing was recorded");
}

// Behaviour (#4024): a change recorded again must be the same change; another writer, time or
// items under a held sequence is the sender's error, refused and recording nothing.
#[test]
fn a_change_recorded_again_with_other_content_is_refused() {
    let mut a = store("a");
    let mut b = store("b");
    insert(&mut a, "m");
    let event = a.read().expect("read").changes_since("a", 0, 1).expect("event").remove(0);
    let held = a.read().expect("read").change("a", event.change).expect("read").expect("its change");
    let mut write = b.write().expect("write");
    write.record_change(&held).expect("record");
    write.record_change(&held).expect("the same change again");
    let other = flotilla_schema::ChangeHeader { writer: "someone else".into(), ..held.clone() };
    let refused = write.record_change(&other);
    assert!(matches!(refused, Err(StoreError::MalformedEvent(flotilla_schema_sqlite::Malformed::ChangeMismatch { .. }))), "{refused:?}");
    write.commit().expect("commit");
    assert_eq!(b.read().expect("read").change("a", held.seq).expect("read"), Some(held));
}

// Behaviour (#4708): a home forgotten leaves nothing: no record, entry, position or time heard, at
// once and after a restart, also one from snapshots taken before it went, while the other homes
// keep theirs. The host's own home is not forgotten. Followed again, it begins with a full copy.
#[test]
fn a_forgotten_home_leaves_nothing_and_can_be_followed_again() {
    let (mut a, mut b, mut here) = (store("a"), store("b"), store("here"));
    insert(&mut a, "a1");
    insert(&mut b, "b1");
    insert(&mut here, "own");
    sync(&mut a, &mut here, None, 1).expect("a's snapshot");
    sync(&mut b, &mut here, None, 1).expect("b's snapshot");
    insert(&mut a, "a2");
    sync(&mut a, &mut here, Some(2), 2).expect("a's tail");
    here.snapshot_now().expect("snapshots");
    let mut write = here.write().expect("write");
    assert!(matches!(write.forget("here"), Err(StoreError::OwnHome { .. })));
    write.forget("a").expect("forget");
    write.commit().expect("commit");
    for restarted in [false, true] {
        if restarted {
            here = here.restarted("here", registry(), StoreOptions::default()).expect("restart");
        }
        assert!(!present(&mut here, "a", "a1") && !present(&mut here, "a", "a2"), "restarted: {restarted}");
        assert_eq!(mark(&mut here, "a"), Watermark::ZERO, "restarted: {restarted}");
        let mut read = here.read().expect("read");
        assert_eq!(read.last_sequence("a").expect("position"), 0, "restarted: {restarted}");
        assert_eq!(read.changes_since("a", 0, 10).expect("entries"), [], "restarted: {restarted}");
        assert!(present(&mut here, "b", "b1") && present(&mut here, "here", "own"), "restarted: {restarted}");
    }
    assert_eq!(sync(&mut a, &mut here, None, 3).expect("a full copy"), Received { snapshot: true, applied: 0 });
    assert!(present(&mut here, "a", "a1") && present(&mut here, "a", "a2"));
}

// Behaviour (#5081): a host that meets a kind it does not know in a home's log keeps that log's last
// snapshot, which it can start from, and takes no new one, also once restarted; its own log's go on.
// The build that knows the kind then reads what came meanwhile, and takes one.
#[test]
fn a_home_sending_an_unknown_kind_keeps_its_last_snapshot() {
    let mut a = Store::in_memory("a", later_kinds()).expect("a later build");
    let mut here = Store::in_memory("here", earlier_kinds()).expect("an earlier build");
    let pass = |gate: Option<&str>| later::Pass { holder: "bo".into(), gate: gate.map(str::to_owned) };
    let put = |store: &mut Store, name: &str, note: bool| {
        let mut write = store.write().expect("write");
        match note {
            true => write.insert(name, &later::Note { body: "a note".into() }, &origin()),
            false => write.insert(name, &pass(None), &origin()),
        }
        .expect("insert");
        write.commit().expect("commit");
    };
    put(&mut a, "p1", false);
    sync(&mut a, &mut here, None, 1).expect("a full copy");
    put(&mut a, "n1", true);
    put(&mut a, "p2", false);
    sync(&mut a, &mut here, Some(2), 2).expect("its tail");
    for restarted in [false, true] {
        if restarted {
            here = here.restarted("here", earlier_kinds(), StoreOptions::default()).expect("restart");
            let started = here.started().iter().find(|log| log.log == "a").expect("a's log");
            assert_eq!(started.snapshot, Some(2), "it starts from the copy");
        }
        let mut write = here.write().expect("write");
        write.insert(if restarted { "own-2" } else { "own-1" }, &earlier::Pass { holder: "cy".into() }, &origin()).expect("insert");
        write.commit().expect("commit");
        let taken: Vec<_> = here.snapshot_now().expect("snapshots").into_iter().map(|saved| saved.info.log).collect();
        assert_eq!(taken, ["here"], "restarted: {restarted}");
        assert_eq!(here.read().expect("read").last_sequence("a").expect("position"), 6, "it follows on past the note");
    }
    let mut here = here.restarted("here", later_kinds(), StoreOptions::default()).expect("the later build");
    let mut read = here.read().expect("read");
    let id = read.resolve(later::Note::CODE, "n1", "a").expect("resolve").expect("the note");
    assert_eq!(read.load::<later::Note>(id).expect("load").expect("held").value.body, "a note");
    assert!(here.snapshot_now().expect("snapshots").iter().any(|saved| saved.info.log == "a"));
}

// Behaviour: a document collection that begins while a full copy waits for the disk leaves the
// documents the copy names, though nothing else does: the copy's records read once it is there.
// What no record names goes with the next collection.
#[test]
fn a_collection_leaves_what_a_waiting_full_copy_names() {
    let mut a = store("a");
    insert(&mut a, "a1");
    let handle = StoreHandle::new(store("here"));
    let copy = |a: &mut Store| sync(a, &mut handle.lock().expect("lock"), None, 1).expect("a full copy");
    copy(&mut a);
    let forget = || {
        let mut here = handle.lock().expect("lock");
        let mut write = here.write().expect("write");
        write.forget("a").expect("forget");
        write.commit().expect("commit");
    };
    forget();
    let unlinked = || handle.reader().expect("reader").log().unlinked_documents().expect("documents").len();
    assert!(unlinked() > 0, "the forgotten home's documents are still there, named by nothing");
    std::thread::scope(|scope| {
        let (began, begun) = std::sync::mpsc::channel();
        let (handle, a) = (&handle, &mut a);
        handle.reader().expect("reader").between_commits(|| {
            scope.spawn(move || {
                let mut here = handle.lock().expect("lock");
                began.send(()).expect("begun");
                sync(a, &mut here, None, 2).expect("a full copy");
            });
            begun.recv().expect("the copy begins");
            // Its turn is free again once it is queued.
            drop(handle.lock().expect("lock"));
            scope.spawn(move || handle.reader().expect("reader").snapshot_now().expect("a collection"));
            // Time for the collection to decide what goes.
            std::thread::sleep(std::time::Duration::from_millis(200));
        });
    });
    let mut here = handle.reader().expect("reader");
    assert!(present(&mut here, "a", "a1"), "the copy's record reads");
    drop(here);
    forget();
    handle.reader().expect("reader").snapshot_now().expect("a collection");
    assert_eq!(unlinked(), 0, "what nothing names is collected");
}

/// Notes retired beside what `registry` holds.
fn without_notes() -> KindRegistry {
    let mut kinds = registry();
    kinds.retire_kind(later::Note::CODE).expect("retired");
    kinds
}

fn with_notes() -> KindRegistry {
    let mut kinds = registry();
    kinds.register::<later::Note>().expect("note");
    kinds
}

fn note(store: &mut Store, name: &str) -> flotilla_schema_sqlite::Stamp {
    let mut write = store.write().expect("write");
    let stamp = write.insert(name, &later::Note { body: "a note".into() }, &origin()).expect("note");
    write.commit().expect("commit");
    stamp
}

/// The kinds `log`'s newest snapshot in `store` holds parts of.
fn snapshot_kinds(store: &mut Store, log: &str) -> Vec<String> {
    let read = store.log();
    let newest = read.snapshots(log).expect("snapshots").into_iter().map(|info| info.position).max().expect("a snapshot");
    read.load_snapshot(log, newest).expect("load").parts.into_iter().map(|part| part.kind).collect()
}

// Behaviour (#5633): a kind a build retires is gone from its store after the next snapshot, however
// the store held it: a record or a deleted one, in the last snapshot or only in entries since. It
// holds up neither snapshots nor the removal of documents nothing names, as a kind this build
// merely does not know does.
#[test]
fn a_retired_kind_is_dropped_from_the_store() {
    for (deleted, in_snapshot) in [(false, true), (true, true), (false, false), (true, false)] {
        let way = format!("deleted: {deleted}, in a snapshot: {in_snapshot}");
        let mut here = Store::in_memory("here", with_notes()).expect("store");
        insert(&mut here, "kept");
        let stamp = note(&mut here, "n1");
        if deleted {
            let mut write = here.write().expect("write");
            write.delete::<later::Note>(stamp, &origin()).expect("delete");
            write.commit().expect("commit");
        }
        if in_snapshot {
            here.snapshot_now().expect("snapshot");
            assert!(snapshot_kinds(&mut here, "here").contains(&later::Note::CODE.to_string()), "{way}");
        }
        let mut here = here.restarted("here", without_notes(), StoreOptions::default()).expect("the kind retired");
        assert!(present(&mut here, "here", "kept"), "{way}");
        // A forgotten home leaves documents nothing names.
        let mut a = store("a");
        let mut write = a.write().expect("write");
        write.insert("a1", &convoy::sample(), &origin()).expect("a convoy");
        write.commit().expect("commit");
        sync(&mut a, &mut here, None, 1).expect("a full copy");
        let mut write = here.write().expect("write");
        write.forget("a").expect("forget");
        write.commit().expect("commit");
        assert!(!here.log().unlinked_documents().expect("documents").is_empty(), "{way}");
        for n in 0..4 {
            insert(&mut here, &format!("own-{n}"));
            let taken: Vec<_> = here.snapshot_now().expect("snapshots").into_iter().map(|saved| saved.info.log).collect();
            assert_eq!(taken, ["here"], "{way}");
            assert!(!snapshot_kinds(&mut here, "here").contains(&later::Note::CODE.to_string()), "{way}");
        }
        assert_eq!(here.log().unlinked_documents().expect("documents"), [], "{way}");
        assert!(here.check().expect("check").iter().all(|log| log.problems.is_empty()), "{way}");
        assert!(here.replayed().expect("replayed").iter().all(|log| log.differ.is_empty()), "{way}");
    }
}

// Behaviour (#5633): a host that has retired a kind follows one that has not, by a full copy and by
// entries, holding everything but that kind; and the other follows it, losing the records of the
// kind it had from it.
#[test]
fn a_host_that_retired_a_kind_and_one_that_has_not_follow_each_other() {
    let kind = later::Note::CODE.to_string();
    let mut a = Store::in_memory("a", with_notes()).expect("the earlier build");
    let mut b = Store::in_memory("b", with_notes()).expect("the earlier build");
    note(&mut b, "b-note");
    insert(&mut b, "b1");
    b.snapshot_now().expect("snapshot");
    let mut b = b.restarted("b", without_notes(), StoreOptions::default()).expect("the kind retired");

    note(&mut a, "a-note");
    insert(&mut a, "a1");
    sync(&mut a, &mut b, None, 1).expect("a full copy");
    let through = mark(&mut b, "a").home_seq;
    note(&mut a, "a-later-note");
    insert(&mut a, "a2");
    sync(&mut a, &mut b, Some(through), 2).expect("its tail");
    assert!(present(&mut b, "a", "a1") && present(&mut b, "a", "a2"));
    insert(&mut b, "b2");
    b.snapshot_now().expect("snapshots");
    for log in ["a", "b"] {
        assert!(!snapshot_kinds(&mut b, log).contains(&kind), "{log}");
    }

    sync(&mut b, &mut a, None, 3).expect("a full copy without the kind");
    assert!(present(&mut a, "b", "b1") && present(&mut a, "b", "b2"));
    let mut read = a.read().expect("read");
    let gone = read.resolve(later::Note::CODE, "b-note", "b").expect("resolve");
    assert!(gone.is_none_or(|id| read.load_snapshot(id).expect("snapshot").is_none()), "held no longer");
}
