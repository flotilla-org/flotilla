//! A standing role's convoy that has not started its crew (#5633), at the hosts that follow its
//! home; and this build beside the one before it, which keeps the declarations and retry records
//! this one drops.

use std::{path::Path, time::Duration};

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_engine_store::{store::Store, stream};
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_resources::{convoy_reads::ConvoyRead, convoy_records::ConvoyRecord, ConvoyPhase, Project};
use flotilla_schema::{engine::EntryLog, Kind, KindRegistry, Stored, Text, Timestamp};
use flotilla_schema_sqlite_testkit::origin;
use flotilla_state_machines::{machines::convoy::Convoy, Resource};
use serde_json::json;

use crate::{
    later_build::store_file,
    standing_ended_runs::{declare, host, run_at, WORKFLOW},
    standing_roles::{catalog_repository, declare_roles, explain, holds, role, role_row, standing_workflow},
};

/// `home`'s stopped daemon's store, under `dir`, opened with `kinds`.
fn store(dir: &Path, home: &str, kinds: KindRegistry) -> Store {
    Store::open(&store_file(dir).expect("the store"), home, kinds).expect("open")
}

fn this_build() -> KindRegistry {
    flotilla_provisioning::stored::decided_registry().expect("kinds")
}

/// The build before's `ConvoyEnsure` and `StandingRole`, as far as this one tells them: their codes.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "ConvoyEnsure", code = "ce")]
struct Ensure {
    role: Text,
}

#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "StandingRole", code = "sr")]
struct Retries {
    strikes: u32,
}

/// The build before this one's kinds: these, and the two this one retired.
fn build_before() -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<Ensure>().expect("kind");
    kinds.register::<Retries>().expect("kind");
    for set in this_build().iter() {
        kinds.register_table_set(set.clone()).expect("kind");
    }
    kinds
}

/// Writes `n`'s declaration and retries, and another pair it deletes, as the build before does.
fn write_before(store: &mut Store, n: &str) {
    let mut write = store.write().expect("write");
    write.insert(n, &Ensure { role: "governor".into() }, &origin()).expect("a declaration");
    write.insert(n, &Retries { strikes: 2 }, &origin()).expect("retries");
    let deleted = format!("{n}-deleted");
    let ensure = write.insert(&deleted, &Ensure { role: "scout".into() }, &origin()).expect("a declaration");
    let retries = write.insert(&deleted, &Retries { strikes: 1 }, &origin()).expect("retries");
    write.delete::<Ensure>(ensure, &origin()).expect("delete");
    write.delete::<Retries>(retries, &origin()).expect("delete");
    write.commit().expect("commit");
}

/// The kinds `log`'s newest snapshot in `store` holds parts of.
fn snapshot_kinds(store: &mut Store, log: &str) -> Vec<String> {
    let read = store.log();
    let newest = read.snapshots(log).expect("snapshots").into_iter().map(|info| info.position).max().expect("a snapshot");
    read.load_snapshot(log, newest).expect("load").parts.into_iter().map(|part| part.kind).collect()
}

/// `to` receives what `from` has of its own: a full copy, or the entries after what `to` holds.
fn follow(from: &mut Store, to: &mut Store, copied: bool) {
    let home = from.home().to_owned();
    let after = to.read().expect("read").watermark(&home).expect("watermark").home_seq;
    let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
    stream::Follower::new(to)
        .receive(&home, |sink| stream::serve(from, (!copied).then_some(after), now, sink).map(drop))
        .expect("received");
}

async fn started(daemon: &TestDaemon, project: &str, name: &str) -> String {
    let mut start = catalog::dispatch(name, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND);
    if let CommandAction::ConvoyStart { intent } = &mut start {
        intent.project_ref = project.to_owned();
    }
    let started = daemon.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
    daemon.wait_convoy("admitted", |convoy| convoy.role() == name).await.launch.name
}

/// `daemon` lists `name`, holding the governor role, as not started; its every record reads.
async fn lists_unstarted(daemon: &TestDaemon, name: &str) {
    let unreadable = daemon.rows("unreadable", "").await;
    assert!(unreadable.is_empty(), "{unreadable:?}");
    let row = role_row(daemon, "governor", |_| true).await;
    let read = (&row["metadata.name"], &row["status.message"], &row["standing.started"]);
    assert_eq!(read, (&json!(name), &json!(ConvoyRecord::NOT_STARTED), &json!(false)), "at {}: {row:?}", daemon.host_name());
}

// Behaviour (#5633): a host lists a convoy another home has opened and not started as not started,
// from the entries it takes, from its own snapshot of them as it starts again cut off, and from a
// full copy; it starts its own convoys meanwhile. Asked there why, `explain` answers with the
// home's reason. It lists the convoy as started once its home has started its crew.
#[tokio::test(start_paused = true)]
async fn a_convoy_another_home_has_not_started_is_listed() {
    let there = TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let mut here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;
    let fleet = here.get::<Project>("fleet").await.expect("the fleet's project");
    here.apply::<Project>("own", fleet.spec).await;

    let repository = catalog_repository(&there).await;
    declare_roles(&there, "fleet", vec![role("governor", WORKFLOW, vec![repository])]).await;
    let name = crate::text(&role_row(&there, "governor", |_| true).await, "metadata.name").to_owned();
    here.at_least(&there.written()).await;
    lists_unstarted(&here, &name).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let message = explain(&here, &name).await.message.expect("why it has not started");
    assert!(message.starts_with(ConvoyRecord::NOT_STARTED) && message.contains(WORKFLOW), "{message}");
    started(&here, "own", "from-entries").await;

    for copied in [false, true] {
        TestDaemon::cut(&here, &there).await;
        let (dir, home, stopped) = (here.config_dir(), here.home(), here.stop().await);
        let mut held = store(&dir, &home, this_build());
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
            lists_unstarted(&restarted, &name).await;
        }
        TestDaemon::heal(&restarted, &there).await;
        restarted.at_least(&there.written()).await;
        lists_unstarted(&restarted, &name).await;
        started(&restarted, "own", if copied { "from-a-copy" } else { "from-a-snapshot" }).await;
        here = restarted;
    }

    standing_workflow(&there, WORKFLOW).await;
    assert_eq!(run_at(&here, &there.home(), ConvoyPhase::Active).await, name);
    role_row(&here, "governor", |row| row["standing.started"] == json!(true)).await;
}

// Behaviour (#5633): a convoy not started holds its role across a restart, while everything else in
// its project starts, until a person ends it; then another convoy may take the role.
#[tokio::test(start_paused = true)]
async fn a_convoy_not_started_holds_its_role_until_it_is_ended() {
    let daemon = TestDaemon::builder().start().await;
    let repository = catalog_repository(&daemon).await;
    declare_roles(&daemon, "fleet", vec![role("governor", WORKFLOW, vec![repository])]).await;
    let name = crate::text(&role_row(&daemon, "governor", |_| true).await, "metadata.name").to_owned();
    let daemon = daemon.restart().await;
    tokio::time::sleep(Duration::from_secs(20 * 60)).await;
    lists_unstarted(&daemon, &name).await;
    started(&daemon, "fleet", "beside").await;

    let abandon = CommandAction::ConvoyAbandon { namespace: Some(NAMESPACE.into()), name: name.clone(), reason: "not wanted".into() };
    let ended = daemon.execute(abandon).await;
    assert!(!matches!(ended, CommandValue::Error { .. }), "{ended:?}");
    daemon.wait_convoy_named(&name, "ended", |convoy| convoy.is_over()).await;
    assert_ne!(started(&daemon, "fleet", "governor").await, name);
}

// Behaviour (#5633): a convoy opened at a host that was the project's home, as far as it knew, starts
// there once it can, though another host turns out to be the home: it holds the role, so the home
// opens none beside it.
#[tokio::test(start_paused = true)]
async fn a_convoy_not_started_when_its_projects_home_moved_starts_where_it_opened() {
    let there = TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    let repository = catalog_repository(&here).await;
    let declared = || vec![role("governor", WORKFLOW, vec![repository.clone()])];
    declare_roles(&here, "fleet", declared()).await;
    let name = crate::text(&role_row(&here, "governor", |_| true).await, "metadata.name").to_owned();
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;

    assert!(declare_roles(&here, "fleet", declared()).await.is_empty(), "the home opens none beside it");
    standing_workflow(&here, WORKFLOW).await;
    assert_eq!(run_at(&there, &here.home(), ConvoyPhase::Active).await, name);
    assert_eq!(governors(&there), [(name, false)]);
}

/// The governor's convoys at `daemon`, by name, with whether each has ended.
fn governors(daemon: &TestDaemon) -> Vec<(String, bool)> {
    let runs = daemon.convoys().into_iter().filter(|convoy: &ConvoyRead| holds(convoy, "fleet", "governor"));
    runs.map(|convoy| (convoy.name().to_owned(), convoy.is_over())).collect()
}

// Behaviour (#5633): this build is the project's home, and the host that declares its role is still
// on the build before. The home starts on a store that build left, with the role's convoy running,
// and follows that host by entries and by a full copy. It keeps none of either's declarations and
// retry records, deleted ones included; no set has reached it, which it does not take for a role
// removed from git, so the convoy stays open and its crew at work. The set, once that host sends
// it, finds the convoy as declared.
#[tokio::test(start_paused = true)]
async fn a_home_beside_a_host_on_the_build_before_closes_no_convoy() {
    let here = host("here").await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let there = host("there").await;
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;
    declare(&there, WORKFLOW).await;
    let run = run_at(&here, &here.home(), ConvoyPhase::Active).await;
    there.at_least(&here.written()).await;
    here.at_least(&there.written()).await;
    TestDaemon::cut(&here, &there).await;

    let (dir, home, _stopped) = (there.config_dir(), there.home(), there.stop().await);
    let mut here = here;
    for (n, copied) in [("after", false), ("later", true)] {
        let mut before = store(&dir, &home, build_before());
        write_before(&mut before, n);
        let (dir, own, paused) = (here.config_dir(), here.home(), here.stop().await);
        {
            let mut left = store(&dir, &own, build_before());
            write_before(&mut left, n);
            left.snapshot_now().expect("snapshots");
            assert!(snapshot_kinds(&mut left, &own).contains(&"ce".to_owned()));
        }
        follow(&mut before, &mut store(&dir, &own, this_build()), copied);
        here = paused.start().await;
        tokio::time::sleep(Duration::from_secs(30 * 60)).await;
        assert_eq!(governors(&here), [(run.clone(), false)], "copied: {copied}");
        assert_eq!(here.convoy(&run).expect("the convoy").phase, ConvoyPhase::Active, "copied: {copied}");

        let paused = here.stop().await;
        let mut held = store(&dir, &own, this_build());
        held.snapshot_now().expect("snapshots");
        for log in [&own, &home] {
            let kinds = snapshot_kinds(&mut held, log);
            assert!(!kinds.iter().any(|kind| kind == "ce" || kind == "sr"), "copied: {copied}, {log}: {kinds:?}");
        }
        drop(held);
        here = paused.start().await;
    }
    let repository = catalog_repository(&here).await;
    let changes = declare_roles(&here, "fleet", vec![role("governor", WORKFLOW, vec![repository])]).await;
    assert!(changes.is_empty(), "{changes:?}");
    assert_eq!(governors(&here), [(run, false)]);
}

// Behaviour (#5633): a host on the build before follows a home on this one, by entries and by a full
// copy: it reads every convoy, the ones with no crew too, and keeps its own declarations and retry
// records, which the home holds nothing of.
#[tokio::test(start_paused = true)]
async fn a_host_on_the_build_before_follows_a_home_on_this_one() {
    let here = TestDaemon::builder().start().await;
    let repository = catalog_repository(&here).await;
    declare_roles(&here, "fleet", vec![role("governor", WORKFLOW, vec![repository])]).await;
    let waiting = crate::text(&role_row(&here, "governor", |_| true).await, "metadata.name").to_owned();
    let elder = started(&here, "fleet", "elder").await;
    let (dir, home, _stopped) = (here.config_dir(), here.home(), here.stop().await);
    let mut from = store(&dir, &home, this_build());
    let mut before = Store::in_memory("before", build_before()).expect("a store");
    write_before(&mut before, "declared");
    // The first copy is whole whichever is asked: it holds nothing yet.
    for copied in [true, false, true] {
        let mut write = from.write().expect("write");
        let session = flotilla_schema_sqlite_testkit::agent_session::sample();
        let named = format!("session-{}", write.last_sequence(&home).expect("position"));
        write.insert(&named, &session, &origin()).expect("insert");
        write.commit().expect("commit");
        follow(&mut from, &mut before, copied);
        let mut read = before.read().expect("read");
        for (name, unstarted) in [(&waiting, true), (&elder, false)] {
            let id = read.resolve(Resource::<Convoy>::CODE, name, &home).expect("resolve").expect("the convoy");
            let held = read.load::<Resource<Convoy>>(id).expect("load").expect("held").value;
            assert_eq!(held.spec().admission.is_none(), unstarted, "{name}, copied: {copied}");
        }
        for code in [Ensure::CODE, Retries::CODE] {
            assert!(read.resolve(code, "declared", "before").expect("resolve").is_some(), "{code}");
        }
    }
}
