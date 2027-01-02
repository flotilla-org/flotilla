//! Index pages and the startup scan against a model computed from the written values.

use std::collections::BTreeMap;

use flotilla_schema::{Address, Cell, IndexQuery, Kind, Labelled, RecordName, Ref, State, Timestamp};
use flotilla_schema_sqlite::{Cursor, Page, ResourceId, Store, StoreError, MAX_PAGE};
use flotilla_state_machines::{
    machines::{
        awaiting_reply::{AwaitingReplySpec, AwaitingReplyState},
        convoy::{ConvoySpec, ConvoyState, Priority, VesselClass},
        lifecycle::LifecycleState,
        message::{MessageLabel, MessageSpec, MessageState},
        vessel::VesselSpec,
    },
    placement::Host,
};
use hegel::{generators as gs, TestCase};

use crate::fixtures::{
    awaiting_reply, convoy, engine, message, origin, registry, restarted, store, terminal, terminal::TerminalRequest, AgentSession,
    AwaitingReply, Convoy, Fixture, Message, Pick, Referral, Resource, TerminalSession, Vessel, LOCAL,
};

/// Every id of `query`, page by page with `limit`. Each page holds at most `limit` ids, a page
/// with a successor is full, and paging ends: a cursor that does not advance fails here.
fn collect<K>(store: &mut Store, query: &IndexQuery<K>, limit: u32) -> Vec<ResourceId> {
    let mut read = store.read().expect("read");
    let mut ids = Vec::new();
    let mut after: Option<Cursor> = None;
    for _ in 0..1_000 {
        let page = read.page(query, after.as_ref(), limit).expect("page");
        assert!(page.ids.len() <= limit as usize);
        if page.next.is_some() {
            assert_eq!(page.ids.len(), limit as usize, "only a full page has a successor");
        }
        ids.extend(page.ids);
        match page.next {
            Some(cursor) => after = Some(cursor),
            None => return ids,
        }
    }
    panic!("paging {} did not end", query.index());
}

/// `collect` matches `want`.
fn pages_match<K>(store: &mut Store, query: &IndexQuery<K>, limit: u32, want: Vec<ResourceId>, what: &str) {
    assert_eq!(collect(store, query, limit), want, "{what}");
}

/// Every id the startup scan returns for `home`, page by page.
fn scan_all<K: Kind>(store: &mut Store, home: &str, limit: u32) -> Vec<ResourceId> {
    let mut read = store.read().expect("read");
    let mut ids = Vec::new();
    let mut after = None;
    for _ in 0..1_000 {
        let Page { ids: page, next } = read.scan::<K>(home, after, limit).expect("scan");
        assert!(page.len() <= limit as usize);
        ids.extend(page);
        match next {
            Some(id) => after = Some(id),
            None => return ids,
        }
    }
    panic!("scan did not end");
}

/// Ids of the model's values that `keep` selects, ordered by `key` then id: the index's contract.
fn expected<V, O: Ord>(model: &BTreeMap<ResourceId, V>, keep: impl Fn(&V) -> bool, key: impl Fn(&V) -> O) -> Vec<ResourceId> {
    let mut rows: Vec<(O, ResourceId)> = model.iter().filter(|(_, value)| keep(value)).map(|(id, value)| (key(value), *id)).collect();
    rows.sort();
    rows.into_iter().map(|(_, id)| id).collect()
}

fn small_time(tc: &TestCase) -> Timestamp {
    Timestamp(tc.draw(gs::integers::<i64>().min_value(-2).max_value(2)))
}

/// A drawn message whose indexed fields come from small domains, so equal order values (ties
/// broken by id) and shared inboxes occur, in every label.
fn drawn_message(tc: &TestCase) -> Resource<Message> {
    drawn_spec(tc, message::generate(tc, Pick::Draw).with_state(State::new(message::state_value(tc, Pick::Draw), small_time(tc))))
}

/// `message` with a drawn inbox and deadline from the small domains.
fn drawn_spec(tc: &TestCase, message: Resource<Message>) -> Resource<Message> {
    let spec = MessageSpec {
        inbox: project(&tc.draw(gs::sampled_from(vec!["i0".to_owned(), "i1".to_owned()]))),
        deadline: tc.draw(gs::booleans()).then(|| small_time(tc)),
        admitted_seq: tc.draw(gs::integers::<u64>().max_value(110)),
        ..message::spec(tc, Pick::Draw)
    };
    message.with_spec(spec)
}

fn open(message: &Resource<Message>) -> bool {
    matches!(message.state(), MessageState::Pending | MessageState::Awaiting { .. })
}

/// Checks every Message query and the scan against the model, with a drawn page size.
fn check_messages(tc: &TestCase, store: &mut Store, model: &BTreeMap<ResourceId, Resource<Message>>) {
    let limit = tc.draw(gs::integers::<u32>().min_value(1).max_value(4));
    for inbox in ["i0", "i1"] {
        let inbox = project(inbox);
        for label in [MessageLabel::Pending, MessageLabel::Awaiting, MessageLabel::Settled] {
            let want = expected(model, |m| *m.state().label() == label && m.spec().inbox == inbox, |m| m.spec().admitted_seq);
            pages_match(store, &MessageSpec::by_inbox(&inbox, &label), limit, want, &format!("by_inbox {inbox} {label:?}"));
        }
        let want = expected(
            model,
            |m| m.state().delivered_at().is_some() && m.spec().inbox == inbox,
            |m| m.state().delivered_at().map(Timestamp::micros),
        );
        pages_match(store, &MessageSpec::delivered_by_inbox(&inbox), limit, want, &format!("delivered_by_inbox {inbox}"));
        let settled = |m: &Resource<Message>| matches!(m.state(), MessageState::Settled { .. });
        let want = expected(model, |m| settled(m) && m.spec().inbox == inbox, |m| m.since().micros());
        pages_match(store, &MessageSpec::settled_by_inbox(&inbox), limit, want, &format!("settled_by_inbox {inbox}"));
    }
    let want = expected(model, |m| open(m) && m.spec().deadline.is_some(), |m| m.spec().deadline.map(Timestamp::micros));
    pages_match(store, &MessageSpec::deadline(), limit, want, "deadline");
    let all: Vec<ResourceId> = model.keys().copied().collect();
    assert_eq!(scan_all::<Resource<Message>>(store, LOCAL, limit), all, "scan");
    assert_eq!(scan_all::<Resource<Message>>(store, "elsewhere", limit), Vec::<ResourceId>::new());
}

// Behaviour: Pending order is the numeric, home-assigned admission
// sequence carried by the row, even when replicas assign different local ids and other homes
// share the inbox. Paging must preserve each home's order across 9/10 and 99/100 local ids.
#[hegel::test(test_cases = 12)]
fn pending_admission_order_survives_replica_local_ids(tc: TestCase) {
    // Generate page boundaries and a rotation of snapshot arrival order. Both replicas always
    // cross a decimal id boundary, and the sources always cross the 9/10 admission boundary.
    let limit = tc.draw(gs::integers::<u32>().min_value(1).max_value(5));
    let rotation = tc.draw(gs::integers::<usize>().max_value(23));
    let mut snapshots = Vec::new();
    for home in ["sender-a", "sender-b"] {
        let mut source = Store::in_memory(home, registry()).expect("source");
        let mut write = source.write().expect("write");
        for admitted_seq in 1..=12 {
            let value = message::sample().with_spec(MessageSpec { admitted_seq, ..message::sample_spec() });
            let stamp = write.insert(&format!("message-{admitted_seq}"), &value, &origin()).expect("insert");
            // Each fixture insert consumes two home sequences, its change's and its own (#4024);
            // this checks the source allocation assumption before testing replication/order.
            assert_eq!(stamp.version, 2 * admitted_seq, "fixture uses the create's home sequence");
            snapshots.push(write.load_snapshot(stamp.id).expect("snapshot").expect("present"));
        }
        write.commit().expect("commit");
    }
    snapshots.rotate_left(rotation);

    let mut assigned_ids = Vec::new();
    for padding in [0, 90] {
        let mut replica = store();
        // These unrelated local rows change surrogate ids, never the replicated order column.
        insert_messages(&mut replica, padding, |_| message::sample_in(project("unrelated")));
        let mut write = replica.write().expect("write");
        let mut identities = BTreeMap::new();
        for home in ["sender-a", "sender-b"] {
            write.reset_replica(home).expect("copy");
            let of_home: Vec<_> = snapshots.iter().filter(|snapshot| snapshot.home == home).collect();
            of_home.iter().for_each(|snapshot| write.restore(snapshot).expect("restore"));
            let last = of_home.iter().map(|snapshot| snapshot.version).max().expect("snapshots");
            write.finish_snapshot(home, last).expect("copied");
        }
        for snapshot in &snapshots {
            let id = write.resolve(snapshot.kind, &snapshot.name, &snapshot.home).expect("resolve").expect("restored");
            identities.insert((snapshot.home.clone(), snapshot.name.clone()), id);
        }
        write.commit().expect("commit");
        let boundary = if padding == 0 { 10 } else { 100 };
        assert!(identities.values().any(|id| id.0 == boundary - 1));
        assert!(identities.values().any(|id| id.0 == boundary));
        assigned_ids.push(identities);

        let ids = collect(&mut replica, &MessageSpec::by_inbox(&project("inbox"), &MessageLabel::Pending), limit);
        let mut read = replica.read().expect("read");
        let rows: Vec<_> = ids
            .iter()
            .map(|id| {
                let snapshot = read.load_snapshot(*id).expect("snapshot").expect("present");
                let value = snapshot.decode::<Resource<Message>>().expect("decode");
                assert_eq!(2 * value.spec().admitted_seq, snapshot.version, "replication preserved admission");
                (value.spec().admitted_seq, snapshot.home, snapshot.name)
            })
            .collect();
        let want_sequences: Vec<u64> = (1..=12).flat_map(|seq| [seq, seq]).collect();
        assert_eq!(rows.iter().map(|(seq, _, _)| *seq).collect::<Vec<_>>(), want_sequences);
        for home in ["sender-a", "sender-b"] {
            let names: Vec<_> = rows.iter().filter(|(_, row_home, _)| row_home == home).map(|(_, _, name)| name.clone()).collect();
            assert_eq!(names, (1..=12).map(|seq| format!("message-{seq}")).collect::<Vec<_>>());
        }
        // The key-only lower-bound route returns the same home order without bodies,
        // excluding tied admissions at other homes before applying each page limit.
        for home in ["sender-a", "sender-b"] {
            let to = project("inbox");
            let query = MessageSpec::by_inbox(&to, &MessageLabel::Pending);
            let mut after = 0;
            let mut keys = Vec::new();
            loop {
                let page = read.integer_index_keys(&query, home, after, limit).expect("integer keys");
                assert!(page.len() <= limit as usize);
                if page.is_empty() {
                    break;
                }
                after = page.last().unwrap().1;
                for (id, seq) in page {
                    let (identity, _) = read.identity(id).unwrap().unwrap();
                    assert_eq!(identity.home, home);
                    keys.push((seq, identity.name));
                }
            }
            assert_eq!(keys, (1..=12).map(|seq| (seq, format!("message-{seq}"))).collect::<Vec<_>>());
            assert!(read.integer_index_keys(&query, home, 12, 1).unwrap().is_empty());
            assert!(read.integer_index_keys(&query, home, i64::MAX, 1).unwrap().is_empty());
            assert_eq!(read.integer_index_keys(&query, home, i64::MIN, 1).unwrap()[0].1, 1);
            assert!(matches!(
                read.integer_index_keys(&ConvoySpec::open_by_project(&project("inbox")), home, 0, 1),
                Err(StoreError::IntegerIndex { .. })
            ));
            assert!(read.integer_index_keys(&query, "missing", 0, limit).unwrap().is_empty());
            assert!(matches!(read.integer_index_keys(&query, home, 0, 0), Err(StoreError::ZeroLimit)));
        }
        snapshots.reverse();
    }
    assert!(assigned_ids[0].iter().all(|(identity, id)| assigned_ids[1][identity] != *id));
}

// Behaviour (DESIGN queries, #3320): after any sequence of inserts, spec edits, edges and deletes, paging a
// declared index returns exactly the live resources its predicate and arguments select, ordered by
// its order columns then id, each once, whatever the page size; the startup scan returns exactly
// the kind's live resources at the home, in id order. The edges are the engine's, moving messages
// out of the labels the open indexes select.
#[hegel::test(test_cases = 60)]
fn index_pages_and_scans_match_the_model(tc: TestCase) {
    let mut store = store();
    let mut model: BTreeMap<ResourceId, Resource<Message>> = BTreeMap::new();
    let mut names = 0;
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(16));
    for _ in 0..steps {
        let ids: Vec<ResourceId> = model.keys().copied().collect();
        let mut write = store.write().expect("write");
        match tc.draw(gs::integers::<u8>().max_value(4)) {
            0 | 1 => {
                let value = drawn_message(&tc);
                let stamp = write.insert(&format!("m{names}"), &value, &origin()).expect("insert");
                names += 1;
                model.insert(stamp.id, value);
            }
            op if !ids.is_empty() => {
                let id = ids[tc.draw(gs::integers::<usize>().max_value(ids.len() - 1))];
                let current = write.load::<Resource<Message>>(id).expect("load").expect("present");
                if op == 2 {
                    let next = drawn_spec(&tc, current.value.clone());
                    write.update(&current, &next, &origin()).expect("update");
                    model.insert(id, next);
                } else if op == 3 {
                    // An edge moves the state, and with it membership of the state-filtered indexes.
                    if let Some((edge, next)) = current.value.edge(&tc, Pick::Draw) {
                        write.apply_edge(current.stamp(), edge.clone(), &flotilla_schema::NewChange::new("test", edge.at())).expect("edge");
                        model.insert(id, next);
                    }
                } else {
                    write.delete::<Resource<Message>>(current.stamp(), &origin()).expect("delete");
                    model.remove(&id);
                }
            }
            _ => {}
        }
        write.commit().expect("commit");
        check_messages(&tc, &mut store, &model);
    }
}

/// A drawn referral whose indexed fields come from small domains: shared sessions, equal
/// sequence numbers, and replies to referrals that exist, were deleted or never existed.
fn drawn_referral(tc: &TestCase) -> Referral {
    Referral {
        session: Ref::new(tc.draw(gs::sampled_from(vec!["s0".to_owned(), "s1".to_owned()])), LOCAL),
        seq: tc.draw(gs::integers::<u64>().min_value(0).max_value(3)),
        in_reply_to: tc.draw(gs::booleans()).then(|| Ref::new(format!("m{}", tc.draw(gs::integers::<u8>().max_value(5))), LOCAL)),
        ..Referral::generate(tc, Pick::Draw)
    }
}

// Behaviour (DESIGN queries): a reference `eq` ordered by a spec column, and a reference `eq` under
// an `is_some` predicate, select and order as declared through inserts, spec edits and deletes;
// the scan skips identities that references created and deleted resources left behind.
#[hegel::test(test_cases = 40)]
fn reference_indexes_match_the_model(tc: TestCase) {
    let mut store = store();
    let mut model: BTreeMap<ResourceId, Referral> = BTreeMap::new();
    for n in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(10)) {
        let ids: Vec<ResourceId> = model.keys().copied().collect();
        let mut write = store.write().expect("write");
        match tc.draw(gs::integers::<u8>().max_value(3)) {
            op if op < 2 || ids.is_empty() => {
                let value = drawn_referral(&tc);
                model.insert(write.insert(&format!("m{n}"), &value, &origin()).expect("insert").id, value.stored());
            }
            2 => {
                let id = ids[tc.draw(gs::integers::<usize>().max_value(ids.len() - 1))];
                let current = write.load::<Referral>(id).expect("load").expect("present");
                let next = Referral { phase: current.value.phase, ..drawn_referral(&tc) };
                write.update(&current, &next, &origin()).expect("update");
                model.insert(id, next.stored());
            }
            _ => {
                let id = ids[tc.draw(gs::integers::<usize>().max_value(ids.len() - 1))];
                let current = write.load::<Referral>(id).expect("load").expect("present");
                write.delete::<Referral>(current.stamp(), &origin()).expect("delete");
                model.remove(&id);
            }
        }
        write.commit().expect("commit");
    }
    let limit = tc.draw(gs::integers::<u32>().min_value(1).max_value(4));
    for session in ["s0", "s1", "s2"] {
        let want = expected(&model, |r: &Referral| r.session.name == session, |r| r.seq);
        assert_eq!(
            collect(&mut store, &Referral::by_session(&Ref::<Resource<AgentSession>>::new(session, LOCAL)), limit),
            want,
            "{session}"
        );
    }
    for n in 0..6 {
        let target = format!("m{n}");
        let want = expected(&model, |r: &Referral| r.in_reply_to.as_ref().is_some_and(|reply| reply.name == target), |_| ());
        assert_eq!(collect(&mut store, &Referral::by_reply(&Ref::new(target.as_str(), LOCAL)), limit), want, "by_reply {target}");
    }
    let all: Vec<ResourceId> = model.keys().copied().collect();
    assert_eq!(scan_all::<Referral>(&mut store, LOCAL, limit), all, "scan skips identities without a row");
}

fn project(name: &str) -> Address {
    Address::project(name).expect("project address")
}

// Behaviour (DESIGN queries): the other engine kinds' indexes, an interned `eq` under a label
// predicate (Convoy's open convoys of a project, a terminal session pool's live sessions), a
// reference `eq` ordered by a spec column (a vessel's sessions), an interned address `eq` under a
// label predicate (an AwaitingReply's open records of a sender) and a bare reference `eq` (an
// AwaitingReply's message), select and order as declared.
#[hegel::test(test_cases = 40)]
fn other_fixture_indexes_match_the_model(tc: TestCase) {
    let mut store = store();
    let (mut convoys, mut sessions, mut records) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    let pick = |names: &[&str]| tc.draw(gs::sampled_from(names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>()));
    let mut write = store.write().expect("write");
    for n in 0..tc.draw(gs::integers::<usize>().max_value(8)) {
        let convoy = convoy::generate(&tc, Pick::Draw);
        let convoy = convoy.clone().with_spec(ConvoySpec { project: project(&pick(&["p0", "p1"])), ..convoy.spec().clone() });
        convoys.insert(write.insert(&format!("c{n}"), &convoy, &origin()).expect("insert").id, convoy);
    }
    for n in 0..tc.draw(gs::integers::<usize>().max_value(8)) {
        let session = terminal::generate(&tc, Pick::Draw);
        let request = TerminalRequest {
            vessel: Ref::new(pick(&["v0", "v1"]), LOCAL),
            ordinal: tc.draw(gs::integers::<u16>().max_value(2)),
            pool: pick(&["blue", "green"]),
            ..session.spec().clone()
        };
        let session = session.with_spec(request);
        sessions.insert(write.insert(&format!("t{n}"), &session, &origin()).expect("insert").id, session);
    }
    for n in 0..tc.draw(gs::integers::<usize>().max_value(6)) {
        let record = awaiting_reply::generate(&tc, Pick::Draw);
        let spec = AwaitingReplySpec {
            sender: project(&pick(&["s0", "s1"])),
            message: Ref::new(pick(&["m0", "m1"]), LOCAL),
            ..record.spec().clone()
        };
        let record = record.clone().with_spec(spec);
        records.insert(write.insert(&format!("a{n}"), &record, &origin()).expect("insert").id, record);
    }
    write.commit().expect("commit");
    let limit = tc.draw(gs::integers::<u32>().min_value(1).max_value(3));
    for project in ["p0", "p1", "p2"] {
        let project = self::project(project);
        let want =
            expected(&convoys, |c: &Resource<Convoy>| matches!(c.state(), ConvoyState::Open { .. }) && c.spec().project == project, |_| ());
        assert_eq!(collect(&mut store, &ConvoySpec::open_by_project(&project), limit), want);
    }
    for vessel in ["v0", "v1", "v2"] {
        let want = expected(&sessions, |s: &TerminalSession| s.spec().vessel.name == vessel, |s| s.spec().ordinal);
        assert_eq!(collect(&mut store, &TerminalRequest::by_vessel(&Ref::<Resource<Vessel>>::new(vessel, LOCAL)), limit), want);
    }
    for pool in ["blue", "green", "red"] {
        let live = |s: &TerminalSession| matches!(s.state(), LifecycleState::Requested { .. } | LifecycleState::Realised { .. });
        let want = expected(&sessions, |s: &TerminalSession| live(s) && s.spec().pool == pool, |_| ());
        assert_eq!(collect(&mut store, &TerminalRequest::live_by_pool(&pool.to_owned()), limit), want);
    }
    for sender in ["s0", "s1", "s2"] {
        let sender = project(sender);
        let open = |a: &Resource<AwaitingReply>| matches!(a.state(), AwaitingReplyState::Open);
        let want = expected(&records, |a: &Resource<AwaitingReply>| open(a) && a.spec().sender == sender, |_| ());
        assert_eq!(collect(&mut store, &AwaitingReplySpec::open_by_sender(&sender), limit), want);
    }
    for message in ["m0", "m1", "m2"] {
        let want = expected(&records, |a: &Resource<AwaitingReply>| a.spec().message.name == message, |_| ());
        assert_eq!(collect(&mut store, &AwaitingReplySpec::by_message(&Ref::new(message, LOCAL)), limit), want);
    }
}

// Behaviour (DESIGN queries): an index read by a leading part of its `eq` columns (a project's
// launches, every state, through `by_launch`) and an unordered index on a nested table (the
// convoys linking a subject, through `convoy_subjects`' `by_subject`) select as declared; the
// nested one names each owning convoy once, however many of its rows match.
#[hegel::test(test_cases = 40)]
fn index_prefixes_and_nested_indexes_select_their_resources(tc: TestCase) {
    use flotilla_schema::Records;
    use flotilla_state_machines::machines::convoy::{LinkSource, SubjectLink};
    let mut store = store();
    let mut convoys = BTreeMap::new();
    let pick = |names: &[&str]| tc.draw(gs::sampled_from(names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>()));
    let mut write = store.write().expect("write");
    for n in 0..tc.draw(gs::integers::<usize>().max_value(8)) {
        let convoy = convoy::generate(&tc, Pick::Draw);
        let mut subjects = Records::new();
        for version in 0..tc.draw(gs::integers::<u64>().max_value(3)) {
            let link = SubjectLink { subject: project(&pick(&["s0", "s1"])), source: LinkSource::Relay, unlinked: tc.draw(gs::booleans()) };
            subjects.append(version, link).expect("room");
        }
        let spec =
            ConvoySpec { project: project(&pick(&["p0", "p1"])), launch_of: pick(&["a", "b"]).into(), subjects, ..convoy.spec().clone() };
        let convoy = convoy.clone().with_spec(spec);
        convoys.insert(write.insert(&format!("c{n}"), &convoy, &origin()).expect("insert").id, convoy);
    }
    write.commit().expect("commit");
    let limit = tc.draw(gs::integers::<u32>().min_value(1).max_value(3));
    let sorted = |mut ids: Vec<ResourceId>| {
        ids.sort();
        ids
    };
    for project in ["p0", "p1", "p2"] {
        let project = self::project(project);
        let want = expected(&convoys, |c: &Resource<Convoy>| c.spec().project == project, |_| ());
        let read = collect(&mut store, &ConvoySpec::of_project(&project), limit);
        assert_eq!(sorted(read.clone()), want, "a project's launches, every state");
        // Ordered as the index orders them, by name launched first (an interned name by its local
        // id, not its text): each name's launches together.
        let names: Vec<&str> = read.iter().map(|id| convoys[id].spec().launch_of.as_str()).collect();
        let mut runs = names.clone();
        runs.dedup();
        assert_eq!(runs.len(), runs.iter().collect::<std::collections::BTreeSet<_>>().len(), "each name's launches together");
    }
    for subject in ["s0", "s1", "s2"] {
        let subject = project(subject);
        let want = expected(&convoys, |c: &Resource<Convoy>| c.spec().subjects.iter().any(|row| row.record.subject == subject), |_| ());
        let read = collect(&mut store, &ConvoySpec::linked_to(&subject), limit);
        assert_eq!(read, want, "each convoy linking the subject once, by id");
    }
}

fn insert_messages(store: &mut Store, count: usize, value: impl Fn(usize) -> Resource<Message>) {
    let mut write = store.write().expect("write");
    for n in 0..count {
        write.insert(&format!("m{n}"), &value(n), &origin()).expect("insert");
    }
    write.commit().expect("commit");
}

// Behaviour: rows tied on a Timestamp order (messages delivered in the same microsecond) continue by
// id across a page boundary both ways: every row once, none skipped at the tie, ascending from the
// bottom and descending from the top.
#[test]
fn rows_tied_on_delivered_at_page_across_the_boundary_pages_match() {
    let mut store = store();
    let at = |n: usize| Timestamp(if (1..=4).contains(&n) { 50 } else { n as i64 * 10 });
    insert_messages(&mut store, 6, |n| {
        message::sample().with_state(State::new(
            MessageState::Awaiting { receiver: message::agent(&format!("s{n}"), LOCAL), delivered_at: at(n) },
            at(n),
        ))
    });
    let mut read = store.read().expect("read");
    let ids: Vec<ResourceId> =
        (0..6).map(|n| read.resolve(Resource::<Message>::CODE, &format!("m{n}"), LOCAL).expect("resolve").expect("present")).collect();
    drop(read);
    // m0 at 0, m1..m4 tied at 50, m5 at 50 too (5 * 10): five rows tied, ordered by id.
    let want = ids.clone();
    for limit in [1, 2, 3] {
        pages_match(&mut store, &MessageSpec::delivered_by_inbox(&project("inbox")), limit, want.clone(), &format!("tied, limit {limit}"));
    }
}

// Behaviour (DESIGN queries): an index read by its first `eq` column alone gives its rows in the order
// of the values after it, whatever those hold: text orders by its bytes, a text before any that
// continues it, a zero byte included; and `eq` selects its own rows, not those of a longer value
// that begins with it. Pages of every size continue one another.
#[test]
fn text_orders_by_its_bytes_and_eq_matches_whole_values() {
    let mut store = store();
    let names = ["b", "a\0b", "ab", "", "a", "\0", "a\0", "a\u{1}", "é", "a\0\0", "a\u{ff}"];
    let (mut model, mut n) = (BTreeMap::new(), 0);
    let mut write = store.write().expect("write");
    for convoy in ["c", "c\0", "c\0c", ""] {
        for launch_of in names {
            for launch in [300, 2] {
                let spec = VesselSpec {
                    launch_of: launch_of.into(),
                    launch,
                    convoy: Ref::new(convoy, LOCAL),
                    class: VesselClass::new("crew"),
                    units: BTreeMap::new(),
                    priority: Priority(0),
                    host: Host::new("h"),
                    realisation: None,
                    hibernated: false,
                };
                let vessel = engine::resource(spec, State::new(LifecycleState::requested(), Timestamp(0)));
                let id = write.insert::<Resource<Vessel>>(&format!("v{n}"), &vessel, &origin()).expect("insert").id;
                model.insert(id, (convoy, launch_of, launch));
                n += 1;
            }
        }
    }
    write.commit().expect("commit");
    let mut store = restarted(store);
    let stored: BTreeMap<ResourceId, _> = {
        // A restart numbers the records again.
        let mut read = store.read().expect("read");
        let ids = read.scan::<Resource<Vessel>>(LOCAL, None, MAX_PAGE).expect("scan").ids;
        ids.into_iter().zip(model.into_values()).collect()
    };
    for convoy in ["c", "c\0", "c\0c", "", "c\0\0"] {
        let want = expected(&stored, |(of, ..)| *of == convoy, |(_, launch_of, launch)| (*launch_of, *launch));
        let reference = Cell::Ref(RecordName { kind: <Resource<Convoy> as Kind>::CODE, name: convoy, home: LOCAL });
        let query = IndexQuery::<VesselSpec>::new(<Resource<Vessel> as Kind>::CODE, "by_launch", Ok([reference].into()));
        for limit in [1, 2, 7, 100] {
            pages_match(&mut store, &query, limit, want.clone(), &format!("by_launch of {convoy:?} by {limit}"));
        }
    }
}

// Behaviour (DESIGN queries): an `eq` argument this store has never seen (an unknown inbox, an
// unknown session reference, an unknown pool) matches nothing, and running the query creates no
// identity or string.
#[test]
fn unknown_arguments_give_an_empty_page_and_create_nothing() {
    let mut store = store();
    insert_messages(&mut store, 2, |_| message::sample());
    let mut read = store.read().expect("read");
    let page = read.page(&MessageSpec::by_inbox(&project("never"), &MessageLabel::Pending), None, 10).expect("page");
    assert_eq!(page, Page { ids: vec![], next: None });
    let page = read.page(&Referral::by_session(&Ref::new("never", LOCAL)), None, 10).expect("page");
    assert!(page.ids.is_empty());
    assert_eq!(read.resolve(Resource::<AgentSession>::CODE, "never", LOCAL).expect("resolve"), None, "the query created no identity");
    let page = read.page(&TerminalRequest::live_by_pool(&"unseen-pool".to_owned()), None, 10).expect("page");
    assert!(page.ids.is_empty());
    assert_eq!(read.page(&Referral::by_session(&Ref::new("session", "nowhere")), None, 10).expect("page").ids, vec![]);
    assert_eq!(read.scan::<Resource<Message>>("nowhere", None, 10).expect("scan"), Page { ids: vec![], next: None });
}

// Behaviour (DESIGN queries): a cursor continues only the query that made it; one from another
// index, other arguments or another kind is refused.
#[test]
fn cursors_are_bound_to_their_query() {
    let mut store = store();
    insert_messages(&mut store, 3, |n| {
        message::sample().with_spec(MessageSpec { deadline: Some(Timestamp(n as i64)), ..message::sample_spec() })
    });
    let mut write = store.write().expect("write");
    write.insert("c", &convoy::sample(), &origin()).expect("insert");
    write.insert("c2", &convoy::sample(), &origin()).expect("insert");
    write.commit().expect("commit");

    let mut read = store.read().expect("read");
    let to = project("inbox");
    let inbox = MessageSpec::by_inbox(&to, &MessageLabel::Pending);
    let cursor = read.page(&inbox, None, 1).expect("page").next.expect("more follow");
    assert_eq!(read.page(&inbox, Some(&cursor), 5).expect("continue").ids.len(), 2);
    let other = project("other");
    let other_inbox = MessageSpec::by_inbox(&other, &MessageLabel::Pending);
    assert!(matches!(read.page(&other_inbox, Some(&cursor), 5), Err(StoreError::CursorMismatch { .. })));
    let deadline = MessageSpec::deadline();
    assert!(matches!(read.page(&deadline, Some(&cursor), 5), Err(StoreError::CursorMismatch { .. })));
    let convoy_cursor = read.page(&ConvoySpec::open_by_project(&project("p")), None, 1).expect("page").next.expect("more");
    assert!(matches!(read.page(&inbox, Some(&convoy_cursor), 5), Err(StoreError::CursorMismatch { .. })));
}

// Behaviour (DESIGN queries): every listing takes a limit; 0 is refused and a limit above
// `MAX_PAGE` returns at most `MAX_PAGE` ids and a cursor to the rest.
#[test]
fn limits_are_required_and_capped() {
    let mut store = store();
    insert_messages(&mut store, MAX_PAGE as usize + 1, |_| message::sample());
    let mut read = store.read().expect("read");
    let to = project("inbox");
    let inbox = MessageSpec::by_inbox(&to, &MessageLabel::Pending);
    assert!(matches!(read.page(&inbox, None, 0), Err(StoreError::ZeroLimit)));
    assert!(matches!(read.scan::<Resource<Message>>(LOCAL, None, 0), Err(StoreError::ZeroLimit)));
    let page = read.page(&inbox, None, u32::MAX).expect("page");
    assert_eq!(page.ids.len(), MAX_PAGE as usize);
    assert_eq!(read.page(&inbox, page.next.as_ref(), u32::MAX).expect("rest").ids.len(), 1);
    let scan = read.scan::<Resource<Message>>(LOCAL, None, u32::MAX).expect("scan");
    assert_eq!(scan.ids.len(), MAX_PAGE as usize);
    assert_eq!(read.scan::<Resource<Message>>(LOCAL, scan.next, u32::MAX).expect("rest").ids.len(), 1);
}

// Behaviour (DESIGN queries): rows sharing one order value are ordered by id, and a page boundary
// inside such a run neither repeats nor skips a row: the cursor resumes after `(order, id)`.
#[test]
fn page_boundaries_inside_a_run_of_equal_order_values() {
    let mut store = store();
    // seq: 1, then six rows at 5, then 9; inserted out of order so ids and order values do not agree.
    let seqs = [5, 9, 5, 1, 5, 5, 5, 5];
    let mut ids = Vec::new();
    let mut write = store.write().expect("write");
    for (n, seq) in seqs.iter().enumerate() {
        ids.push((*seq, write.insert(&format!("m{n}"), &Referral { seq: *seq, ..Referral::sample() }, &origin()).expect("insert").id));
    }
    write.commit().expect("commit");
    ids.sort();
    let want: Vec<ResourceId> = ids.into_iter().map(|(_, id)| id).collect();
    let session = Ref::new("session", LOCAL);
    let query = Referral::by_session(&session);
    for limit in 1..=4 {
        let mut read = store.read().expect("read");
        let first = read.page(&query, None, limit).expect("page");
        let mut got = first.ids;
        let mut after = first.next;
        let mut boundaries = Vec::new();
        while let Some(cursor) = after {
            assert!(got.len() <= want.len(), "limit {limit}: paging repeats rows");
            boundaries.push(got.len());
            let page = read.page(&query, Some(&cursor), limit).expect("page");
            got.extend(page.ids);
            after = page.next;
        }
        assert_eq!(got, want, "limit {limit}");
        // With limits 1..=4 some boundary always falls between two rows at seq 5 (positions 1..=6).
        assert!(boundaries.iter().any(|at| (2..=6).contains(at)), "limit {limit} splits the run");
    }
}
