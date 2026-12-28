//! What a build that reads a standing role's convoy with no crew (#5633), and writes none, does
//! beside one that does: the convoy has a role, its branch and what it wants, and no admission,
//! workflow or kinds until its crew starts.

use std::{collections::BTreeMap, path::Path, sync::Arc, time::Duration};

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_engine_convoys::convoys::Convoys;
use flotilla_engine_store::{store::Store, stream};
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_provisioning::stored::{definition::ConvoyEnsureDefinition, standing_role::StandingRoleRecord};
use flotilla_resources::{convoy_records::ConvoyRecord, AdmissionDocument, ConvoyEnsure, ConvoyPhase, Project};
use flotilla_schema::{Frozen, Kind, KindRegistry, Records, Timestamp};
use flotilla_schema_sqlite_testkit::origin;
use flotilla_state_machines::{
    machines::convoy::{
        AdmissionBytes, Configuration, Convoy, ConvoyEdge, ConvoySpec, CountFailures, Duty, DutyId, DutyScope, HeldBranch, Seat, SeatName,
        Start, Terms, Want,
    },
    Resource,
};

use crate::{
    later_build::store_file,
    standing_ended_runs::{declare, host, run_at, WORKFLOW},
};

/// The store of `home`'s stopped daemon, under `dir`.
fn store(dir: &Path, home: &str) -> Store {
    let kinds = flotilla_provisioning::stored::decided_registry().expect("kinds");
    Store::open(&store_file(dir).expect("the store"), home, kinds).expect("open")
}

/// Convoy `name` as `store` holds it at its own home.
fn held(store: &mut Store, name: &str) -> flotilla_engine_store::store::Loaded<Resource<Convoy>> {
    let home = store.home().to_owned();
    let mut read = store.read().expect("read");
    let id = read.resolve(Resource::<Convoy>::CODE, name, &home).expect("resolve").expect("the convoy");
    read.load::<Resource<Convoy>>(id).expect("load").expect("held")
}

/// Opens a convoy of `role`, which has no crew yet, in `like`'s project, as the next build does.
fn open_unstarted(store: &mut Store, like: &str, role: &str) -> String {
    let like = held(store, like).value;
    let home = store.home().to_owned();
    let launch = store.read().expect("read").last_sequence(&home).expect("position") + 2;
    let mut branches = Records::new();
    for row in like.spec().branches.iter() {
        let repository = row.record.repository.clone();
        branches.append(0, HeldBranch { repository, branch: format!("fleet/{role}").as_str().into() }).expect("room");
    }
    let spec = ConvoySpec {
        launch_of: format!("convoy-{role}").as_str().into(),
        launch,
        role: Some(role.into()),
        workflow_ref: None,
        kinds: None,
        wanted: like.spec().admission.clone(),
        admission: None,
        branches,
        seats: Records::new(),
        promises: Records::new(),
        duties: Default::default(),
        ..like.spec().clone()
    };
    let name = format!("convoy-{role}#{launch}");
    let mut write = store.write().expect("write");
    write.insert(&name, &like.with_spec(spec), &origin()).expect("insert");
    write.commit().expect("commit");
    name
}

/// Edits convoy `name` at `home`'s stopped daemon, under `dir`, as the next build does.
fn edit(dir: &Path, home: &str, name: &str, edges: Vec<ConvoyEdge>) {
    let kinds = flotilla_provisioning::stored::decided_registry().expect("kinds");
    let service = Arc::new(stream::Service::open(&store_file(dir).expect("the store"), home, kinds).expect("open"));
    let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
    Convoys::open(home, &service).expect("convoys").edit(name, now, |_, _| Ok((edges.clone(), ()))).expect("edited");
}

/// `like`'s configuration for `role`, on the role's own branch.
fn configured(like: &ConvoySpec, role: &str) -> Frozen<AdmissionBytes> {
    let admitted = like.admission.as_ref().expect("started");
    let mut document = AdmissionDocument::decode(role, admitted.value().bytes()).expect("the admission reads");
    (document.role, document.r#ref) = (role.into(), Some(format!("fleet/{role}")));
    Frozen::new(AdmissionBytes::new(document.encode().expect("encode"))).expect("freeze")
}

/// Starting `role`'s crew, of `like`'s seats, in a convoy that has none.
fn start_as(like: &ConvoySpec, role: &str) -> Start {
    let seats: Vec<Seat> = like.seats.iter().map(|row| row.record.clone()).collect();
    let owner = SeatName { role: seats[0].role.clone(), seat: seats[0].seat.clone() };
    Start {
        configuration: Configuration {
            workflow_ref: like.workflow_ref.as_deref().expect("started").into(),
            admission: configured(like, role),
            kinds: like.kinds.clone().expect("started"),
            seats,
            retire: Vec::new(),
            branches: Vec::new(),
        },
        duties: BTreeMap::from([(DutyId(0), Duty { owner, scope: DutyScope::Lifetime, terms: Terms::default() })]),
    }
}

async fn start(daemon: &TestDaemon, project: &str, name: &str) -> CommandValue {
    let mut start = catalog::dispatch(name, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND);
    if let CommandAction::ConvoyStart { intent } = &mut start {
        intent.project_ref = project.to_owned();
    }
    daemon.execute(start).await
}

async fn started(daemon: &TestDaemon, project: &str, name: &str) -> String {
    let started = start(daemon, project, name).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
    daemon.wait_convoy("admitted", |convoy| convoy.role() == name).await.launch.name
}

/// `convoys` lists `name`, holding role `waiting`, with `message`; every record of `daemon` reads.
async fn lists(daemon: &TestDaemon, name: &str, message: Option<&str>) {
    let unreadable = daemon.rows("unreadable", "").await;
    assert!(unreadable.is_empty(), "{unreadable:?}");
    let rows = daemon.rows("convoys", "").await;
    let row = rows.iter().find(|row| row["metadata.name"] == name).unwrap_or_else(|| panic!("{name} is listed: {rows:?}"));
    assert_eq!((row["spec.role"].as_str(), row["status.message"].as_str()), (Some("waiting"), message), "{row:?}");
}

/// Something written at `there`, which `here` then has read.
async fn written(there: &TestDaemon, here: &TestDaemon, project: &str) {
    let fleet = there.get::<Project>("fleet").await.expect("the fleet's project");
    there.apply::<Project>(project, fleet.spec).await;
    here.at_least(&there.written()).await;
}

// Behaviour (#5633): a host follows a home whose next build opens a standing role's convoy with no
// crew. It lists the convoy as not started, from the entries it takes, from its own snapshot of
// them as it starts again cut off, and from a full copy; it starts its own convoys meanwhile, and
// lists the convoy as started once its home has started its crew.
#[tokio::test(start_paused = true)]
async fn a_convoy_another_home_has_not_started_is_listed() {
    let there = TestDaemon::builder().agent("stall_rate = 1.0").settings("host_name = \"there\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let mut here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;
    let fleet = here.get::<Project>("fleet").await.expect("the fleet's project");
    here.apply::<Project>("own", fleet.spec).await;
    let elder = started(&there, "fleet", "elder").await;
    here.at_least(&there.written()).await;

    let (dir, home, stopped) = (there.config_dir(), there.home(), there.stop().await);
    let name = open_unstarted(&mut store(&dir, &home), &elder, "waiting");
    let there = stopped.start().await;
    written(&there, &here, "after").await;
    lists(&here, &name, Some(ConvoyRecord::NOT_STARTED)).await;
    lists(&there, &name, Some(ConvoyRecord::NOT_STARTED)).await;
    started(&here, "own", "from-entries").await;

    for copied in [false, true] {
        TestDaemon::cut(&here, &there).await;
        let (dir, home, stopped) = (here.config_dir(), here.home(), here.stop().await);
        let mut held = store(&dir, &home);
        if copied {
            // What a host asks for that holds nothing of the other's.
            let mut write = held.write().expect("write");
            write.forget(&there.home()).expect("forget");
            write.commit().expect("commit");
        } else {
            held.snapshot_now().expect("snapshots");
        }
        drop(held);
        let restarted = stopped.start().await;
        if !copied {
            lists(&restarted, &name, Some(ConvoyRecord::NOT_STARTED)).await;
        }
        TestDaemon::heal(&restarted, &there).await;
        restarted.at_least(&there.written()).await;
        lists(&restarted, &name, Some(ConvoyRecord::NOT_STARTED)).await;
        let role = if copied { "from-a-copy" } else { "from-a-snapshot" };
        started(&restarted, "own", role).await;
        here = restarted;
    }

    let (dir, home, stopped) = (there.config_dir(), there.home(), there.stop().await);
    let like = held(&mut store(&dir, &home), &elder).value.spec().clone();
    let counted = CountFailures { failures: 1, last_failure_at: Some(Timestamp(1)) };
    edit(
        &dir,
        &home,
        &name,
        vec![Want { wanted: Some(configured(&like, "waiting")) }.into(), start_as(&like, "waiting").into(), counted.into()],
    );
    let there = stopped.start().await;
    written(&there, &here, "later").await;
    lists(&here, &name, None).await;
}

// Behaviour (#5633): this build put back over a home whose next build opened one: it explains the
// convoy, starts nothing for it and everything else in the project, refuses another convoy of its
// role, and ends it.
#[tokio::test(start_paused = true)]
async fn a_convoy_not_started_at_its_own_home_holds_its_role_until_it_is_ended() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let elder = started(&daemon, "fleet", "elder").await;
    let (dir, home, stopped) = (daemon.config_dir(), daemon.home(), daemon.stop().await);
    let name = open_unstarted(&mut store(&dir, &home), &elder, "waiting");
    let daemon = stopped.start().await;
    tokio::time::sleep(Duration::from_secs(20 * 60)).await;
    lists(&daemon, &name, Some(ConvoyRecord::NOT_STARTED)).await;

    let explained = daemon.execute(CommandAction::QueryExplainConvoy { namespace: None, name: name.clone() }).await;
    let CommandValue::ConvoyExplanation(explained) = explained else { panic!("{explained:?}") };
    assert_eq!((explained.role.as_str(), explained.message.as_deref()), ("waiting", Some(ConvoyRecord::NOT_STARTED)));
    started(&daemon, "fleet", "beside").await;
    let same = start(&daemon, "fleet", "waiting").await;
    assert!(matches!(&same, CommandValue::Error { message } if message.contains("waiting")), "{same:?}");

    let abandon = CommandAction::ConvoyAbandon { namespace: Some(NAMESPACE.into()), name: name.clone(), reason: "not wanted".into() };
    let ended = daemon.execute(abandon).await;
    assert!(!matches!(ended, CommandValue::Error { .. }), "{ended:?}");
    daemon.wait_convoy("ended", |convoy| convoy.launch.name == name && convoy.is_over()).await;
    started(&daemon, "fleet", "waiting").await;
}

/// The kinds with those #5633's next build retires retired.
fn retired_kinds() -> KindRegistry {
    let gone = [ConvoyEnsureDefinition::CODE, StandingRoleRecord::CODE];
    let mut kinds = KindRegistry::new();
    for set in flotilla_provisioning::stored::decided_registry().expect("kinds").iter().filter(|set| !gone.contains(&set.code)) {
        kinds.register_table_set(set.clone()).expect("kind");
    }
    for code in gone {
        kinds.retire_kind(code).expect("retired");
    }
    kinds
}

// Behaviour (#5633): the project's home, on this build, keeps a standing role's convoy and its crew
// when the host that declared the role moves to the next build, which has dropped its declaration:
// the entries that host then sends say nothing of it, and a full copy of its records leaves the
// home with no declaration, which it does not take for a role removed from git.
#[tokio::test(start_paused = true)]
async fn a_declaring_host_that_dropped_its_declarations_closes_no_convoy() {
    let here = host("here").await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let there = host("there").await;
    TestDaemon::trust(&here, &there).await;
    declare(&there, WORKFLOW).await;
    let run = run_at(&here, &here.home(), ConvoyPhase::Active).await;
    there.at_least(&here.written()).await;
    here.at_least(&there.written()).await;

    let (dir, home, stopped) = (there.config_dir(), there.home(), there.stop().await);
    let next = |home: &str| Store::open(&store_file(&dir).expect("the store"), home, retired_kinds()).expect("the next build");
    let mut here = here;
    for copied in [false, true] {
        let mut there = next(&home);
        let mut write = there.write().expect("write");
        let session = flotilla_schema_sqlite_testkit::agent_session::sample();
        write.insert(if copied { "later" } else { "after" }, &session, &origin()).expect("insert");
        write.commit().expect("commit");

        let (dir, own, paused) = (here.config_dir(), here.home(), here.stop().await);
        let mut held = store(&dir, &own);
        let after = held.read().expect("read").watermark(&home).expect("watermark").home_seq;
        let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
        stream::Follower::new(&mut held)
            .receive(&home, |sink| stream::serve(&mut there, (!copied).then_some(after), now, sink).map(drop))
            .expect("received");
        drop(held);
        here = paused.start().await;

        let declared = here.list::<ConvoyEnsure>().await;
        assert_eq!(declared.is_empty(), copied, "copied: {copied}: {declared:?}");
        tokio::time::sleep(Duration::from_secs(30 * 60)).await;
        let runs: Vec<_> = here.convoys().into_iter().filter(|convoy| convoy.launch.ensured_from().is_some()).collect();
        let runs: Vec<_> = runs.iter().map(|convoy| (convoy.launch.name.as_str(), convoy.is_over())).collect();
        assert_eq!(runs, [(run.as_str(), false)], "copied: {copied}");
    }
    drop(stopped);
}
