//! A stored record this build cannot decode costs that record alone (#5339): it is known to be
//! there and unreadable, everything else is served, and it reads as soon as it can. Each record is
//! one convoy started by a session whose address is of a form no build has, written to a stopped
//! home's store and log as the later build that has the form would have written it.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_daemon_testkit::daemon::{StoppedDaemon, TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction};
use flotilla_resources::{labels::LAUNCH_OF_LABEL, unreadable::unreadable_reason, Convoy, ConvoyPhase, ResourceObject};
use flotilla_schema::{Change, Effect, Value};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::{
    host_direct_kind,
    standing_rolls::{Standing, TERMINAL},
};

/// An address of a form no build has.
const LATER_FORM: &str = "berth:later/session:s1";
/// One every build has.
const KNOWN_FORM: &str = "project:fleet/convoy:elder/role:coder/session:s1";
const COLUMNS: [&str; 3] = ["started_by_harness", "started_by_thread", "started_by_session"];

/// Starts convoy `name`, its crew's vessel placed on `kind`: its record's name.
async fn started_on(daemon: &TestDaemon, name: &str, kind: &str) -> String {
    let started = daemon.execute(catalog::dispatch(name, CrewMix::Coder.workflow_name(), kind)).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
    daemon.wait("the convoy admitted", |convoy: &ResourceObject<Convoy>| convoy.spec.role == name).await.metadata.name
}

async fn started(daemon: &TestDaemon, name: &str) -> String {
    started_on(daemon, name, DUMMY_FULFILMENT_KIND).await
}

/// What the later build at a home writes about a record.
enum Later<'a> {
    /// The convoy was started by the session at this address.
    StartedBy(&'a str),
    Deleted,
}

/// `home` stopped, and convoy `name` as the later build there then writes it, its rows and its log
/// entry alike.
async fn written(home: TestDaemon, name: &str, later: Later<'_>) -> StoppedDaemon {
    let dir = home.config_dir();
    let home = home.stop().await;
    write(&dir, name, later);
    home
}

fn write(dir: &std::path::Path, name: &str, later: Later<'_>) {
    fn find(dir: &std::path::Path) -> Option<std::path::PathBuf> {
        std::fs::read_dir(dir).ok()?.flatten().map(|entry| entry.path()).find_map(|path| match path.is_dir() {
            true => find(&path),
            false => (path.file_name()? == "decided.sqlite").then_some(path),
        })
    }
    fn interned(store: &Transaction<'_>, domain: &str, text: &str) -> i64 {
        store.execute("INSERT OR IGNORE INTO strings (domain, s) VALUES (?1, ?2)", [domain, text]).expect("intern");
        store.query_row("SELECT id FROM strings WHERE domain = ?1 AND s = ?2", [domain, text], |row| row.get(0)).expect("interned")
    }
    let mut store = Connection::open(find(dir).expect("the decided store")).expect("open the decided store");
    // The stopped home's last write may still be under way: this one waits for it.
    let store = store.transaction_with_behavior(TransactionBehavior::Immediate).expect("begin");
    let (record, at, seq): (i64, i64, i64) = store
        .query_row(
            "SELECT i.id, i.home, i.seq FROM resource_identity i JOIN strings n ON n.id = i.name JOIN convoy c ON c.id = i.id
             WHERE n.s = ?1",
            [name],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .expect("read")
        .unwrap_or_else(|| panic!("no convoy {name}"));
    let last: i64 = store.query_row("SELECT last FROM home_sequence WHERE home = ?1", [at], |row| row.get(0)).expect("sequence");
    let (change, entry) = (last + 1, last + 2);
    let writer: i64 = store.query_row("SELECT writer FROM change WHERE home = ?1 LIMIT 1", [at], |row| row.get(0)).expect("a writer");
    store
        .execute("INSERT INTO change (home, seq, writer, at) SELECT ?1, ?2, ?3, max(at) FROM change", params![at, change, writer])
        .expect("change");
    let (cause, effect) = match later {
        Later::Deleted => {
            store.execute("DELETE FROM convoy WHERE id = ?1", [record]).expect("delete the row");
            ("delete", Effect::default())
        }
        Later::StartedBy(session) => {
            store
                .execute(
                    "UPDATE convoy SET started_by_harness = ?1, started_by_thread = 't1', started_by_session = ?2 WHERE id = ?3",
                    [interned(&store, "hn", "claude-code"), interned(&store, "ad", session), record],
                )
                .expect("rewrite the row");
            let values = [Value::Str("claude-code".into()), Value::Text("t1".into()), Value::Str(session.into())];
            let values: BTreeMap<_, _> = COLUMNS.into_iter().map(str::to_owned).zip(values).collect();
            ("edit", Effect { changes: vec![Change::Set { row: Vec::new(), field: "started_by".into(), values }], ..Effect::default() })
        }
    };
    store
        .execute(
            "INSERT INTO log (home, home_seq, change, resource, prev_seq, cause, effect) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![at, entry, change, record, seq, cause, effect.encode().expect("effect")],
        )
        .expect("log");
    store.execute("UPDATE resource_identity SET seq = ?1 WHERE id = ?2", [entry, record]).expect("identity");
    store.execute("UPDATE home_sequence SET last = ?1 WHERE home = ?2", [entry, at]).expect("sequence");
    store.commit().expect("commit");
}

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default()
}

/// The records `daemon` lists as unreadable: each one's kind, name, column and value.
async fn unreadable(daemon: &TestDaemon) -> Vec<[String; 4]> {
    let rows = daemon.rows("unreadable", "").await;
    rows.iter().map(|row| ["kind", "resource.name", "column", "value"].map(|column| text(row, column).to_owned())).collect()
}

/// How `daemon` lists convoy `name`'s one record: `None` where it lists none, else whether it reads.
async fn listed(daemon: &TestDaemon, name: &str) -> Option<bool> {
    let convoys = daemon.every::<Convoy>().await;
    let mut held = convoys.iter().filter(|convoy| convoy.metadata.name == name);
    let read = held.next().map(|convoy| unreadable_reason(convoy).is_none());
    assert!(held.next().is_none(), "one record of {name}");
    read
}

/// `daemon` holds convoy `name`'s record unreadable, beside `other`, which it serves, and starts
/// a convoy of its own called `next`.
async fn costs_that_record_alone(daemon: &TestDaemon, name: &str, other: &str, next: &str) {
    let entry = ["Convoy", name, "started_by_session", LATER_FORM].map(str::to_owned);
    assert_eq!(unreadable(daemon).await, [entry], "the record is listed, with what does not read");
    assert_eq!(listed(daemon, name).await, Some(false), "it is there and unreadable, never absent");
    assert_eq!(listed(daemon, other).await, Some(true), "the other records are served");
    let next = started(daemon, next).await;
    assert_eq!(listed(daemon, &next).await, Some(true), "the host admits its own convoys");
}

/// Two hosts, each following the other's log.
async fn trusted_pair() -> (TestDaemon, TestDaemon) {
    let here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    let there = TestDaemon::builder().agent("stall_rate = 1.0").settings("host_name = \"there\"\n").tender(true).start().await;
    TestDaemon::trust(&here, &there).await;
    (here, there)
}

/// `there` started again, once `here` has read everything written there.
async fn followed(here: &TestDaemon, there: StoppedDaemon, next: &str) -> TestDaemon {
    let there = there.start().await;
    started(&there, next).await;
    here.at_least(&there.written()).await;
    there
}

// Behaviour (#5339 test 1): a record in its own home's store that the build cannot decode costs
// that record: the daemon starts, serves the others, lists it, and starts a new convoy.
#[tokio::test(start_paused = true)]
async fn a_home_starts_over_a_record_of_its_own_it_cannot_read() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let (elder, other) = (started(&daemon, "elder").await, started(&daemon, "other").await);
    let stopped = written(daemon, &elder, Later::StartedBy(LATER_FORM)).await;
    let daemon = stopped.start().await;
    costs_that_record_alone(&daemon, &elder, &other, "next").await;
}

// Behaviour (#5339): what waits on a record that does not read waits for its next entry, not for
// time: ten minutes on, no controller has tried it again and failed.
#[tokio::test(start_paused = true)]
async fn no_controller_tries_an_unreadable_record_again_on_time() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _captured = tracing::dispatcher::set_default(&dispatch);
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let elder = started(&daemon, "elder").await;
    let stopped = written(daemon, &elder, Later::StartedBy(LATER_FORM)).await;
    let daemon = stopped.start().await;
    assert_eq!(listed(&daemon, &elder).await, Some(false));
    // Each change at the start is judged once; from then on only time passes.
    tokio::time::sleep(std::time::Duration::from_secs(300)).await;
    let before = logs.lines().len();
    tokio::time::sleep(std::time::Duration::from_secs(600)).await;
    let of = elder.split('#').next().expect("the convoy's name");
    let tried: Vec<_> = logs.lines().into_iter().skip(before).filter(|line| line.contains(of)).collect();
    assert!(tried.is_empty(), "{tried:#?}");
}

// Behaviour (#5339 tests 2 and 3): the same record arriving from another home costs that record,
// as it arrives and after a restart; a later entry there that this build can read, or that deletes
// it, clears it here without a restart.
#[tokio::test(start_paused = true)]
async fn a_record_from_another_home_is_unreadable_until_an_entry_there_makes_it_read() {
    let (here, there) = trusted_pair().await;
    let (elder, other) = (started(&there, "elder").await, started(&there, "other").await);
    here.at_least(&there.written()).await;
    assert_eq!(listed(&here, &elder).await, Some(true));

    let stopped = written(there, &elder, Later::StartedBy(LATER_FORM)).await;
    let there = followed(&here, stopped, "after").await;
    costs_that_record_alone(&here, &elder, &other, "running").await;

    let here = here.restart().await;
    costs_that_record_alone(&here, &elder, &other, "restarted").await;

    let stopped = written(there, &elder, Later::StartedBy(KNOWN_FORM)).await;
    let there = followed(&here, stopped, "rewritten").await;
    assert_eq!(unreadable(&here).await, [] as [[String; 4]; 0], "an entry it can read clears it");
    assert_eq!(listed(&here, &elder).await, Some(true));
    let rows = here.rows("convoy", "").await;
    let read = rows.iter().filter(|row| text(row, "resource.name") == elder).map(|row| text(row, "started_by_session"));
    assert_eq!(read.collect::<Vec<_>>(), [KNOWN_FORM], "it reads as last written");

    let stopped = written(there, &elder, Later::StartedBy(LATER_FORM)).await;
    let there = followed(&here, stopped, "again").await;
    assert_eq!(listed(&here, &elder).await, Some(false));
    let stopped = written(there, &elder, Later::Deleted).await;
    let _there = followed(&here, stopped, "deleted").await;
    assert_eq!(unreadable(&here).await, [] as [[String; 4]; 0], "its deletion clears it");
    assert_eq!(listed(&here, &elder).await, None);
}

// Behaviour (#5339 test 4): a reader that acts on absence does not act on an unreadable record. A
// standing role with no open convoy is admitted one; a role whose one convoy does not read has
// one, so none is admitted beside it, and an operator who asks is told which record and why.
#[tokio::test(start_paused = true)]
async fn a_standing_role_whose_convoy_does_not_read_is_admitted_no_second() {
    let fleet = TestDaemon::builder().host_direct(true).start().await;
    let kind = host_direct_kind(&fleet).await;
    let standing = Standing::over(fleet, kind.clone()).await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    let held = standing.active_convoy().await;
    let Standing { fleet, .. } = standing;

    let stopped = written(fleet, &held, Later::StartedBy(LATER_FORM)).await;
    let fleet = stopped.start().await;
    let refused = fleet.execute(CommandAction::ConvoyEnsureRoll { namespace: NAMESPACE.into(), name: "standing-coder".into() }).await;
    assert!(matches!(&refused, CommandValue::Error { message } if message.contains(&held) && message.contains(LATER_FORM)), "{refused:?}");

    // The ensure pass runs at the start and at every change of a convoy: another one's admission.
    started_on(&fleet, "lived", &kind).await;
    fleet
        .wait("another convoy under way", |convoy: &ResourceObject<Convoy>| {
            convoy.spec.role == "lived" && convoy.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Active)
        })
        .await;
    let role = |convoy: &ResourceObject<Convoy>| convoy.metadata.labels.get(LAUNCH_OF_LABEL).cloned();
    let convoys = fleet.every::<Convoy>().await;
    let launch_of = convoys.iter().find(|convoy| convoy.metadata.name == held).and_then(role).expect("the role's convoy is listed");
    let launches: Vec<_> =
        convoys.iter().filter(|convoy| role(convoy).as_ref() == Some(&launch_of)).map(|c| c.metadata.name.as_str()).collect();
    assert_eq!(launches, [held.as_str()], "the role keeps its one convoy");
}

// Behaviour (#5339): a message that does not read leaves its own seat's inbox unknown, naming it, so
// a reader that acts on what a seat does not hold waits for that seat; another seat's messages read.
#[tokio::test(start_paused = true)]
async fn an_unreadable_message_costs_its_own_seat() {
    use flotilla_engine_messages_testkit::{designate_fleet, intent, EngineMessagesHome};
    use flotilla_provisioning::engine::decided::open_ports;
    use flotilla_schema_sqlite::stream::Service;
    let dir = tempfile::tempdir().expect("tempdir");
    let open = || {
        let kinds = flotilla_provisioning::stored::decided_registry().expect("kinds");
        let service = Arc::new(Service::open(&dir.path().join("decided.sqlite"), "home", kinds).expect("store"));
        let reads = flotilla_read_surface::ResourceReads::new();
        reads.serve_in(NAMESPACE);
        let ports = open_ports(&service, "home", Arc::new(flotilla_store_testkit::PausedClock::start())).expect("ports");
        ports.records.iter().for_each(|records| flotilla_provisioning_testkit::serve(&reads, Arc::clone(records)));
        (EngineMessagesHome::over(service, NAMESPACE, &reads), reads)
    };
    let [broken, whole] = ["broken", "whole"].map(|convoy| format!("fleet/{convoy}/work/coder"));
    let (home, reads) = open();
    designate_fleet(&reads, NAMESPACE).await;
    for (name, seat) in [("one", &broken), ("two", &whole)] {
        let inbox = flotilla_resources::convoy::engine::role_inbox(seat).expect("the seat's inbox");
        let sent = intent("project:fleet/role:turn-rules", inbox.as_str(), flotilla_resources::MessageRelation::System, name);
        home.primitives().admit(name, &sent).await.expect("admitted");
    }
    drop((home, reads));
    let store = Connection::open(dir.path().join("decided.sqlite")).expect("open the store");
    let changed = store.execute(
        "UPDATE message SET admitted_seq = -1 WHERE id IN (SELECT i.id FROM resource_identity i JOIN strings n ON n.id = i.name
         WHERE n.s LIKE '%broken%')",
        [],
    );
    assert_eq!(changed.expect("rewrite"), 1);

    let (home, _reads) = open();
    let seats = [broken.clone(), whole.clone()];
    let unread = home.primitives().unread_seats(NAMESPACE, &seats).await.expect("read");
    assert_eq!(unread.keys().collect::<Vec<_>>(), [&broken]);
    assert!(unread[&broken].contains("broken"), "{unread:?}");
    let held = home.messages().seat_standings(NAMESPACE, &seats, &[]).await.expect("the other seat reads");
    assert_eq!(held.iter().map(|message| message.seat.as_str()).collect::<Vec<_>>(), [whole.as_str()]);
}
