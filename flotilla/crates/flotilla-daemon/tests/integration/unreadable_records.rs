//! A stored record this build cannot decode costs that record alone (#5339): it is known to be
//! there and unreadable, everything else is served, and it reads as soon as it can. Each record is
//! one convoy started by a session whose address is of a form no build has, written to a stopped
//! home's log as the later build that has the form would have written it.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_daemon_testkit::daemon::{StoppedDaemon, TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction, QueryId, ResultSet};
use flotilla_resources::{convoy_reads::ConvoyRead, ConvoyPhase, Project};
use flotilla_schema::Value;

use crate::{
    host_direct_kind,
    later_build::{later_build, stored, Cell, LaterBuild},
    message_delivery::{delivery_passes, operator_message},
    standing_rolls::{Standing, TERMINAL},
};

/// An address of a form no build has.
const LATER_FORM: &str = "berth:later/session:s1";
/// One every build has.
const KNOWN_FORM: &str = "project:fleet/convoy:elder/role:coder/session:s1";

/// Starts convoy `name`, its crew's vessel placed on `kind`: its record's name.
async fn started_on(daemon: &TestDaemon, name: &str, kind: &str) -> String {
    started_in(daemon, "fleet", name, kind).await
}

/// [`started_on`], in `project`, whose home the convoy is homed at.
async fn started_in(daemon: &TestDaemon, project: &str, name: &str, kind: &str) -> String {
    let mut start = catalog::dispatch(name, CrewMix::Coder.workflow_name(), kind);
    if let CommandAction::ConvoyStart { intent } = &mut start {
        intent.project_ref = project.to_owned();
    }
    let started = daemon.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
    daemon.wait_convoy("the convoy admitted", |convoy| convoy.role() == name).await.launch.name
}

async fn started(daemon: &TestDaemon, name: &str) -> String {
    started_on(daemon, name, DUMMY_FULFILMENT_KIND).await
}

/// What the later build at a home writes about a record.
enum Later<'a> {
    /// The convoy was started by the session at this address.
    StartedBy(&'a str),
    /// The convoy's vessel has a priority below 0, which no build writes.
    VesselPriority,
    Deleted,
}

/// `home` stopped, and convoy `name` as the later build there then writes it.
async fn written(home: TestDaemon, name: &str, later: Later<'_>) -> StoppedDaemon {
    let dir = home.config_dir();
    let home = home.stop().await;
    write(&dir, name, later);
    home
}

/// What launch `name` (`<what it is a launch of>#<n>`) is a launch of.
fn launch_of(name: &str) -> &str {
    name.split('#').next().expect("the convoy's name")
}

/// Each convoy the board shows once `shown` holds of them: whether it is unreadable, and how many
/// vessels it has there.
async fn board(daemon: &TestDaemon, shown: impl Fn(&BTreeMap<String, (bool, usize)>) -> bool) -> BTreeMap<String, (bool, usize)> {
    let read = |set: &ResultSet| -> BTreeMap<String, (bool, usize)> {
        let rows = set.rows.as_convoys().unwrap_or_default();
        rows.iter().map(|row| (row.resource.name.clone(), (row.unreadable.is_some(), row.vessels.len()))).collect()
    };
    read(&daemon.wait_query(QueryId::Convoys { scope: None }, |set| shown(&read(set))).await)
}

/// Appends what the later build under `dir` writes to its log.
fn write(dir: &std::path::Path, name: &str, later: Later<'_>) {
    let mut build = later_build(dir);
    match later {
        Later::VesselPriority => {
            let vessel = build.records("vessel").into_iter().find(|vessel| vessel.name.contains(launch_of(name)));
            build.write("vessel", &vessel.expect("the convoy's vessel"), &[("priority", Cell::Int(-1))]);
        }
        Later::StartedBy(session) => {
            let convoy = build.record("convoy", name);
            let started_by = [
                ("started_by_harness", Cell::Text("claude-code")),
                ("started_by_thread", Cell::Text("t1")),
                ("started_by_session", Cell::Text(session)),
            ];
            build.write("convoy", &convoy, &started_by);
        }
        Later::Deleted => {
            let convoy = build.record("convoy", name);
            build.delete(&convoy);
        }
    }
}

/// Writes `state` as the state of session `name` in the store of the stopped daemon under `dir`: the
/// one it had. No build reads `zz`.
pub(crate) fn session_state(dir: &std::path::Path, name: &str, state: &str) -> String {
    let mut build = later_build(dir);
    let session = build.record("agent_session", name);
    let Value::Text(was) = build.column("agent_session", &session, "state") else { panic!("a session's state is a code") };
    build.write("agent_session", &session, &[("state", Cell::Text(state))]);
    was
}

/// Writes that terminal launch `name` ran Claude Code, whose transcripts the dummy crew writes, in the
/// store of the stopped daemon under `dir`: flotilla then reads there what the crew takes up, as it
/// does not of a dummy.
pub(crate) fn ran_claude_code(dir: &std::path::Path, name: &str) {
    ran(dir, name, "claude-code", "2.1.354");
}

/// Writes that terminal launch `name` ran `harness`'s `version`, in the store of the stopped daemon
/// under `dir`.
fn ran(dir: &std::path::Path, name: &str, harness: &str, version: &str) {
    let mut build = later_build(dir);
    let facts = build.record("terminal_launch_facts", name);
    let ran = [("agent_version", Cell::Text(version)), ("agent_adapter", Cell::Text(harness))];
    build.write("terminal_launch_facts", &facts, &ran);
}

/// Writes that the crew of session `name`, whose terminal launch has that name too, ran Codex, in the
/// store of the stopped daemon under `dir`.
pub(crate) fn ran_codex(dir: &std::path::Path, name: &str) {
    ran(dir, name, "codex", "0.179.0");
    let mut build = later_build(dir);
    let session = build.record("agent_session", name);
    build.write("agent_session", &session, &[("harness", Cell::Text("codex"))]);
}

/// Writes that the process of terminal launch `name` was seen to end, in the store of the stopped
/// daemon under `dir`, after everything else it wrote.
pub(crate) fn terminal_ended(dir: &std::path::Path, name: &str) {
    let mut build = later_build(dir);
    let terminal = build.record("terminal_session", name);
    assert_eq!(build.column("terminal_session", &terminal, "state"), Value::Text("rl".into()), "it ran");
    let ended = [("state", Cell::Text("go")), ("ending", Cell::Text("lo")), ("identity", Cell::Null), ("state_since", Cell::LastWrite)];
    build.write("terminal_session", &terminal, &ended);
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
    let convoys = daemon.rows("convoys", "").await;
    let mut held = convoys.iter().filter(|convoy| text(convoy, "metadata.name") == name);
    let read = held.next().map(|convoy| text(convoy, "unreadable").is_empty());
    assert!(held.next().is_none(), "one record of {name}");
    read
}

/// `daemon` holds convoy `name`'s record unreadable, beside `other`, which it serves, and starts
/// a convoy of its own called `next`, in `project`, which is homed there.
async fn costs_that_record_alone(daemon: &TestDaemon, name: &str, other: &str, project: &str, next: &str) {
    let entry = ["Convoy", name, "started_by_session", LATER_FORM].map(str::to_owned);
    assert_eq!(unreadable(daemon).await, [entry], "the record is listed, with what does not read");
    assert_eq!(listed(daemon, name).await, Some(false), "it is there and unreadable, never absent");
    assert_eq!(listed(daemon, other).await, Some(true), "the other records are served");
    let next = started_in(daemon, project, next, DUMMY_FULFILMENT_KIND).await;
    assert_eq!(home_of(daemon, &next), daemon.home(), "it is this host's own");
    assert_eq!(listed(daemon, &next).await, Some(true), "the host admits its own convoys");
}

/// The home holding convoy `name`'s record, as `daemon`'s store has it.
fn home_of(daemon: &TestDaemon, name: &str) -> String {
    stored(&daemon.config_dir()).record("convoy", name).home
}

/// The project homed at `here` of the pair below.
pub(crate) const OWN: &str = "own";

/// Two hosts, each following the other's log. Both declare project `fleet`, whose home is the
/// first to have made it, `there`; [`OWN`] is `here`'s alone.
pub(crate) async fn trusted_pair() -> (TestDaemon, TestDaemon) {
    let there = TestDaemon::builder().agent("stall_rate = 1.0").settings("host_name = \"there\"\n").tender(true).start().await;
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    let here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;
    let fleet = here.get::<Project>("fleet").await.expect("the fleet's project");
    here.apply::<Project>(OWN, fleet.spec).await;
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
    costs_that_record_alone(&daemon, &elder, &other, "fleet", "next").await;
}

/// The warnings naming `convoy` in ten minutes in which only time passes, once `daemon`, just
/// started, has judged everything.
async fn tried_on_time(logs: &flotilla_log_testkit::Logs, convoy: &str) -> Vec<String> {
    tokio::time::sleep(std::time::Duration::from_secs(300)).await;
    let before = logs.lines().len();
    tokio::time::sleep(std::time::Duration::from_secs(600)).await;
    let of = convoy.split('#').next().expect("the convoy's name");
    logs.lines().into_iter().skip(before).filter(|line| line.contains(of)).collect()
}

// Behaviour (#5339): what waits on a record that does not read waits for its next entry, not for
// time: ten minutes on, no controller has tried it again and failed. The record is a convoy.
#[tokio::test(start_paused = true)]
async fn no_controller_tries_an_unreadable_convoy_again_on_time() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _captured = tracing::dispatcher::set_default(&dispatch);
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let elder = started(&daemon, "elder").await;
    let daemon = written(daemon, &elder, Later::StartedBy(LATER_FORM)).await.start().await;
    assert_eq!(listed(&daemon, &elder).await, Some(false));
    assert_eq!(tried_on_time(&logs, &elder).await, [] as [String; 0]);
}

// Behaviour (#5339): the same of a convoy that reads and whose vessel does not: the passes over
// the convoy read its vessels, so they are refused, and wait for the vessel's next entry.
#[tokio::test(start_paused = true)]
async fn no_controller_tries_a_convoy_of_an_unreadable_vessel_again_on_time() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _captured = tracing::dispatcher::set_default(&dispatch);
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let elder = started(&daemon, "elder").await;
    daemon.wait_convoy("the convoy under way", |convoy: &ConvoyRead| convoy.name() == elder && convoy.phase == ConvoyPhase::Active).await;
    let dir = daemon.config_dir();
    let stopped = daemon.stop().await;
    let mut build = later_build(&dir);
    let vessels = build.records("vessel");
    let [vessel] = &vessels[..] else { panic!("one vessel: {vessels:?}") };
    // No build writes a priority below 0.
    build.write("vessel", vessel, &[("priority", Cell::Int(-1))]);
    drop(build);
    let daemon = stopped.start().await;
    let kinds: Vec<_> = unreadable(&daemon).await.into_iter().map(|[kind, _, column, _]| (kind, column)).collect();
    assert_eq!(kinds, [("Vessel".to_owned(), "priority".to_owned())]);
    assert_eq!(tried_on_time(&logs, &elder).await, [] as [String; 0]);
}

// Behaviour: a convoy whose vessel does not read has no rows in `crew` and is unreadable on the
// board, and the others keep theirs.
#[tokio::test(start_paused = true)]
async fn an_unreadable_vessel_costs_the_crew_table_its_own_convoy_alone() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let (elder, other) = (started(&daemon, "elder").await, started(&daemon, "other").await);
    for name in [&elder, &other] {
        daemon
            .wait_convoy("the convoy under way", |convoy: &ConvoyRead| convoy.name() == name && convoy.phase == ConvoyPhase::Active)
            .await;
    }
    assert_eq!(daemon.rows("crew", "").await.len(), 2);
    let dir = daemon.config_dir();
    let stopped = daemon.stop().await;
    write(&dir, &elder, Later::VesselPriority);
    let daemon = stopped.start().await;
    let rows = daemon.rows("crew", "").await;
    assert!(rows.len() == 1 && text(&rows[0], "convoy").contains(launch_of(&other)), "{rows:?}");
    let board = board(&daemon, |rows| rows.len() == 2).await;
    assert_eq!(board, BTreeMap::from([(elder, (true, 0)), (other, (false, 1))]));
}

// Behaviour: the board shows a convoy of another home as unreadable as soon as an entry there
// leaves it, or its vessel, unreadable, without its last read crew, and the others as they are.
#[tokio::test(start_paused = true)]
async fn a_convoy_of_another_home_that_stops_reading_is_marked_on_the_board() {
    let (here, there) = trusted_pair().await;
    let (elder, second, other) = (started(&there, "elder").await, started(&there, "second").await, started(&there, "other").await);
    let whole = |rows: &BTreeMap<String, (bool, usize)>, name: &str| rows.get(name) == Some(&(false, 1));
    board(&here, |rows| [&elder, &second, &other].iter().all(|name| whole(rows, name))).await;

    let dir = there.config_dir();
    let stopped = written(there, &elder, Later::VesselPriority).await;
    write(&dir, &second, Later::StartedBy(LATER_FORM));
    let _there = followed(&here, stopped, "after").await;
    let marked = |rows: &BTreeMap<String, (bool, usize)>, name: &str| rows.get(name) == Some(&(true, 0));
    let rows = board(&here, |rows| marked(rows, &elder) && marked(rows, &second)).await;
    assert!(whole(&rows, &other), "{rows:?}");
}

// Behaviour (#5339 tests 2 and 3): the same record arriving from another home costs that record,
// as it arrives and after a restart; a later entry there that this build can read, or that deletes
// it, clears it here without a restart.
#[tokio::test(start_paused = true)]
async fn a_record_from_another_home_is_unreadable_until_an_entry_there_makes_it_read() {
    let (here, there) = trusted_pair().await;
    let (elder, other) = (started(&there, "elder").await, started(&there, "other").await);
    assert_eq!(home_of(&there, &elder), there.home(), "its home is the one whose log is rewritten");
    here.at_least(&there.written()).await;
    assert_eq!(listed(&here, &elder).await, Some(true));

    let stopped = written(there, &elder, Later::StartedBy(LATER_FORM)).await;
    let there = followed(&here, stopped, "after").await;
    costs_that_record_alone(&here, &elder, &other, OWN, "running").await;

    let here = here.restart().await;
    costs_that_record_alone(&here, &elder, &other, OWN, "restarted").await;

    let stopped = written(there, &elder, Later::StartedBy(KNOWN_FORM)).await;
    let there = followed(&here, stopped, "rewritten").await;
    assert_eq!(unreadable(&here).await, [] as [[String; 4]; 0], "an entry it can read clears it");
    assert_eq!(listed(&here, &elder).await, Some(true));
    // By name: its home may have ended and retired it since, which a table does not list.
    let read = here.convoy(&elder).expect("the convoy").launch.started_by.expect("who started it");
    assert_eq!(read.session, KNOWN_FORM, "it reads as last written");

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
        .wait_convoy("another convoy under way", |convoy: &ConvoyRead| convoy.role() == "lived" && convoy.phase == ConvoyPhase::Active)
        .await;
    let convoys = fleet.rows("convoys", "").await;
    let names = convoys.iter().map(|convoy| text(convoy, "metadata.name"));
    let launches: Vec<_> = names.filter(|name| launch_of(name) == launch_of(&held)).collect();
    assert_eq!(launches, [held.as_str()], "the role keeps its one convoy");
}

// Behaviour (#5339): a message that does not read leaves its own seat's inbox unknown, naming it, so
// a reader that acts on what a seat does not hold waits for that seat; another seat's messages read.
#[tokio::test(start_paused = true)]
async fn an_unreadable_message_costs_its_own_seat() {
    use flotilla_engine_messages_testkit::{designate_fleet, intent, EngineMessagesHome};
    use flotilla_engine_store::stream::Service;
    use flotilla_provisioning::engine::decided::open_ports;
    let dir = tempfile::tempdir().expect("tempdir");
    let open = || {
        let kinds = flotilla_provisioning::stored::decided_registry().expect("kinds");
        let service = Arc::new(Service::open(&dir.path().join("engine.sqlite"), "home", kinds).expect("store"));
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
    let mut build = LaterBuild::over(&dir.path().join("engine.sqlite"), flotilla_provisioning::stored::decided_registry().expect("kinds"));
    let message = build.records("message").into_iter().find(|message| message.name.contains("broken")).expect("the message");
    build.write("message", &message, &[("admitted_seq", Cell::Int(-1))]);
    drop(build);

    let (home, _reads) = open();
    let seats = [broken.clone(), whole.clone()];
    let unread = home.primitives().unread_seats(NAMESPACE, &seats).await.expect("read");
    assert_eq!(unread.keys().collect::<Vec<_>>(), [&broken]);
    assert!(unread[&broken].contains("broken"), "{unread:?}");
    let held = home.messages().seat_standings(NAMESPACE, &seats, &[]).await.expect("the other seat reads");
    assert_eq!(held.iter().map(|message| message.seat.as_str()).collect::<Vec<_>>(), [whole.as_str()]);
}

/// A table whose first record is broken by a value no build writes in one of its columns (a code no
/// build has, a number out of its field's range, or another kind's document), and whether the tasks
/// that need the record say so again on their own tick.
type Broken = (&'static str, &'static str, Cell<'static>, bool);

const TICKS: bool = true;
const QUIET: bool = false;
const LATER_CODE: Cell<'static> = Cell::Text("zz");
const NEGATIVE: Cell<'static> = Cell::Int(-1);
/// Stands for the document of a convoy's kinds, which is no other kind's.
const DOCUMENT: Cell<'static> = Cell::Null;

/// Each kind a home with a crew at work holds and that has such a value.
const BROKEN: [Broken; 16] = [
    ("agent_session", "state", LATER_CODE, QUIET),
    // Its retention stops until it reads, tried ten times.
    ("artifact", "size", NEGATIVE, TICKS),
    ("checkout", "state", LATER_CODE, QUIET),
    ("clone", "state", LATER_CODE, QUIET),
    ("convoy", "priority", NEGATIVE, QUIET),
    ("environment", "state", LATER_CODE, QUIET),
    ("environment_launch_facts", "configured_limits_cpus", NEGATIVE, QUIET),
    ("forge", "forge_kind", LATER_CODE, QUIET),
    ("fulfilment_kind", "cost_class", LATER_CODE, QUIET),
    ("host", "max_vessels", NEGATIVE, QUIET),
    ("person", "state", LATER_CODE, QUIET),
    // A stall is told to the project's people at each check, once they are known.
    ("project", "definition", DOCUMENT, TICKS),
    ("repository", "spec", DOCUMENT, QUIET),
    ("service", "state", LATER_CODE, QUIET),
    ("terminal_session", "state", LATER_CODE, QUIET),
    ("vessel", "priority", NEGATIVE, QUIET),
];

/// A home with convoy `elder`'s crew at work stopped, the first record of `table` with `cell` in `column`,
/// and the home started again. What it lists, serves and starts, and what it says as only time
/// passes, is as the record alone being unreadable allows.
async fn one_broken((table, column, cell, ticks): Broken) {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _captured = tracing::dispatcher::set_default(&dispatch);
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let elder = started(&daemon, "elder").await;
    tokio::time::timeout(std::time::Duration::from_secs(600), async {
        while daemon.rows("agent_session", "").await.is_empty() {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    })
    .await
    .expect("the crew's session");
    let dir = daemon.config_dir();
    let stopped = daemon.stop().await;
    let mut build = later_build(&dir);
    let cell = match cell {
        Cell::Null => {
            let convoy = build.record("convoy", &elder);
            let Value::Object(kinds) = build.column("convoy", &convoy, "kinds") else { panic!("a convoy's kinds are a document") };
            Cell::Document(kinds)
        }
        cell => cell,
    };
    let record = build.records(table).into_iter().next().unwrap_or_else(|| panic!("a {table} is stored"));
    build.write(table, &record, &[(column, cell)]);
    drop(build);
    // The daemon starts from a snapshot holding it, and its own next one, which its end is checked
    // from, holds it as it was.
    later_build(&dir).snapshot();
    let name = record.name;

    let daemon = stopped.start().await;
    let listed_now: Vec<_> = unreadable(&daemon).await.into_iter().map(|[_, name, ..]| name).collect();
    assert_eq!(listed_now, [name.as_str()], "{table}: the record alone is listed");
    assert!(listed(&daemon, &elder).await.is_some(), "{table}: the convoy is there");
    let next = daemon.execute(catalog::dispatch("next", CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)).await;
    match &next {
        CommandValue::ConvoyStarted { .. } => {}
        CommandValue::Error { message } => {
            assert!(message.contains(&name) && message.contains("cannot read it"), "{table}: a refusal names the record and why: {message}")
        }
        other => panic!("{table}: {other:?}"),
    }
    // Each change at the start is judged once; from then on only time passes.
    tokio::time::sleep(std::time::Duration::from_secs(300)).await;
    let before = logs.lines().len();
    tokio::time::sleep(std::time::Duration::from_secs(600)).await;
    let said: Vec<_> = logs.lines().into_iter().skip(before).filter(|line| line.contains("cannot read it")).collect();
    assert!(said.is_empty() || ticks && said.len() <= 20, "{table}: {} lines, the last {:?}", said.len(), said.last());
}

/// Every fourth of [`BROKEN`] from `part`, each failure told.
async fn each_broken(part: usize) {
    use futures::FutureExt;
    let mut failed = Vec::new();
    for broken in BROKEN.into_iter().skip(part).step_by(4) {
        if let Err(why) = std::panic::AssertUnwindSafe(one_broken(broken)).catch_unwind().await {
            let why = why.downcast_ref::<String>().cloned().unwrap_or_default();
            failed.push(format!("{}: {why}", broken.0));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

// Behaviour (#5339): whichever kind the record is of, the daemon starts, lists it, serves the rest
// and starts a convoy, or refuses it by naming the record and why; and nothing tries it again on
// time but the named periodic tasks. In four parts, run side by side.
#[tokio::test(start_paused = true)]
async fn a_record_of_any_kind_costs_itself_alone_first() {
    each_broken(0).await;
}

#[tokio::test(start_paused = true)]
async fn a_record_of_any_kind_costs_itself_alone_second() {
    each_broken(1).await;
}

#[tokio::test(start_paused = true)]
async fn a_record_of_any_kind_costs_itself_alone_third() {
    each_broken(2).await;
}

#[tokio::test(start_paused = true)]
async fn a_record_of_any_kind_costs_itself_alone_fourth() {
    each_broken(3).await;
}

/// Sends message `name` from the operator to convoy `convoy`'s coder.
async fn sent(daemon: &TestDaemon, name: &str, convoy: &str) {
    let project = flotilla_address::Address::project("fleet").expect("the project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, convoy, "coder").expect("the coder's seat");
    let document = operator_message(name, inbox.as_str());
    let applied = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "{name} is admitted: {applied:?}");
}

/// Waits until message `name` is settled, received by a session.
async fn received(daemon: &TestDaemon, name: &str) {
    let of = format!("/message:{name}");
    daemon
        .wait_row(name, "message", "", |row| {
            text(row, "resource.name").ends_with(&of) && text(row, "state") == "Settled" && !text(row, "receiver_id").is_empty()
        })
        .await;
}

/// Where message `name` stands.
async fn message_state(daemon: &TestDaemon, name: &str) -> String {
    let rows = daemon.rows("message", "").await;
    let row = rows.iter().find(|row| text(row, "resource.name").ends_with(&format!("/message:{name}")));
    text(row.expect("the message is held"), "state").to_owned()
}

/// Convoy `convoy`'s crew session once its agent is identified: its record's name.
async fn identified(daemon: &TestDaemon, convoy: &str) -> String {
    let ours = |row: &Row| text(row, "convoy") == convoy && !text(row, "thread_id").is_empty();
    text(&daemon.wait_row("an identified crew", "agent_session", "", ours).await, "resource.name").to_owned()
}

/// The states of the sessions of the coder's seat in `convoy`, as stored under `dir`.
fn stored_sessions(dir: &std::path::Path, convoy: &str) -> Vec<String> {
    let mut build = stored(dir);
    let mut sessions = build.records("agent_session");
    sessions.retain(|session| matches!(build.column("agent_session", session, "convoy"), Value::Ref(of) if of.name == convoy));
    let state = |session| match build.column("agent_session", session, "state") {
        Value::Text(state) => state,
        other => panic!("a session's state: {other:?}"),
    };
    sessions.iter().map(state).collect()
}

/// A host whose convoys `broken` and `whole` each have a crew at work, started again over a store in
/// which `broken`'s session does not read.
struct OneUnread {
    daemon: TestDaemon,
    broken: String,
    whole: String,
    session: String,
    /// The state the session had.
    was: String,
}

impl OneUnread {
    async fn start() -> Self {
        // No resync comes due: what is given is given on a change.
        let resync = std::time::Duration::from_secs(7 * 24 * 3600);
        let daemon = TestDaemon::builder().agent("stall_rate = 1.0").resync(resync).start().await;
        let (broken, whole) = (started(&daemon, "broken").await, started(&daemon, "whole").await);
        let session = identified(&daemon, &broken).await;
        identified(&daemon, &whole).await;
        let dir = daemon.config_dir();
        let stopped = daemon.stop().await;
        let was = session_state(&dir, &session, "zz");
        Self { daemon: stopped.start().await, broken, whole, session, was }
    }

    /// The broken crew's session is listed as unreadable, and is the one session it has.
    async fn is_kept(&self) {
        let entry = ["AgentSession", &self.session, "state", "zz"].map(str::to_owned);
        assert_eq!(unreadable(&self.daemon).await, [entry], "the record is listed, with what does not read");
        assert_eq!(stored_sessions(&self.daemon.config_dir(), &self.broken), ["zz"], "it is kept, and no second one is made");
    }
}

// Behaviour (#5457): a running crew whose own host cannot read its session costs that crew's
// messages alone. Every other crew there is given its messages, one launched since among them. The
// crew's own wait, longer than a message to nobody would.
#[tokio::test(start_paused = true)]
async fn a_crew_whose_session_does_not_read_holds_back_its_own_messages_alone() {
    let (logs, passes) = delivery_passes();
    let _captured = tracing::dispatcher::set_default(&logs);
    let host = OneUnread::start().await;
    let daemon = &host.daemon;
    let turns = daemon.counts().turns_received;
    sent(daemon, "to-broken", &host.broken).await;
    sent(daemon, "to-whole", &host.whole).await;
    received(daemon, "to-whole").await;
    let later = started(daemon, "later").await;
    sent(daemon, "to-later", &later).await;
    received(daemon, "to-later").await;
    assert_eq!(message_state(daemon, "to-broken").await, "Pending");
    host.is_kept().await;

    // Nothing passes over the record on time.
    tokio::time::sleep(std::time::Duration::from_secs(600)).await;
    let before = passes();
    tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    let passed = passes() - before;
    assert!(passed <= 2, "{passed} delivery passes in an idle hour");

    // Past the day after which a message to an inbox nobody holds is dropped.
    tokio::time::advance(std::time::Duration::from_secs(25 * 3600)).await;
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    assert_eq!(message_state(daemon, "to-broken").await, "Pending");
    host.is_kept().await;
    assert_eq!(daemon.counts().turns_received, turns + 2, "nothing is typed to the broken crew");
}

// Behaviour (#5457): the same crew's messages after a restart over the repaired record, as a build
// that reads it makes: each is given once, in the session the crew had, which this host then ends as
// any other's. Only the home's own process writes its log, so nothing repairs a running one's.
#[tokio::test(start_paused = true)]
async fn messages_that_waited_for_an_unreadable_session_are_given_once_after_a_restart_that_reads_it() {
    let host = OneUnread::start().await;
    let turns = host.daemon.counts().turns_received;
    sent(&host.daemon, "to-broken", &host.broken).await;
    sent(&host.daemon, "to-whole", &host.whole).await;
    received(&host.daemon, "to-whole").await;
    assert_eq!(message_state(&host.daemon, "to-broken").await, "Pending");
    let dir = host.daemon.config_dir();
    let stopped = host.daemon.stop().await;
    session_state(&dir, &host.session, &host.was);
    let daemon = stopped.start().await;
    received(&daemon, "to-broken").await;
    tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    assert_eq!(daemon.counts().turns_received, turns + 2, "each message is typed once");
    assert_eq!(unreadable(&daemon).await, [] as [[String; 4]; 0]);
    daemon.wait_logged("agent_session", &host.session, "Ended").await;
    assert_eq!(stored_sessions(&daemon.config_dir(), &host.broken).len(), 1, "no second session was made");
}
