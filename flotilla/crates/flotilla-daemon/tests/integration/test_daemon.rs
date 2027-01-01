//! Behaviour through the public daemon harness (#4321): each scenario starts
//! a daemon as `flotillad` composes one and touches only what an operator, a
//! crew or the environment vendor touches.

use crate::text;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND},
    DummyVendor,
};
use flotilla_protocol::{
    commands::{CommandValue, CrewSupervisionAction},
    table::{Message, Row},
    AgentActivity, AgentSessionReading, CommandAction, EnvironmentInfo, EnvironmentStatus, QueryId, ResultSet, Rows,
};
use flotilla_resources::convoy_reads::ConvoyRead;
use flotilla_resources::{
    access_delivery::access_key, AccessDelivery, AccessDeliverySpec, ChangeRequest, ConvoyPhase, ObservedChangeRequestState, ResourceObject,
};

use crate::host_direct_kind;

/// An environment held for one of `convoy`'s vessels, in `state`.
fn of_convoy<'a>(convoy: &'a str, state: &'a str) -> impl Fn(&Row) -> bool + 'a {
    move |row| {
        let holder = text(row, "holder");
        let vessel = holder.rsplit([':', '/']).next().unwrap_or(holder);
        // A vessel is a launch of `<convoy launch_of>-<work>`.
        vessel.starts_with(&format!("{}-", flotilla_resources::convoy::launch_of(convoy))) && text(row, "state") == state
    }
}

fn in_phase(phase: ConvoyPhase) -> impl Fn(&ConvoyRead) -> bool {
    move |found| found.phase == phase
}

// Behaviour (#5530): a test run inside a crew's session calls its daemon as the operator, not as
// that crew. A test's calls come from the test's own process, whose environment is the session's;
// the variables are set here for a process of their own, so this shows it wherever it runs.
#[test]
fn a_test_run_inside_a_crews_session_calls_its_daemon_as_the_operator() {
    let scenario = "dummy_fleet::an_operator_resumes_and_abandons_convoys_through_their_verbs";
    let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", scenario])
        .envs(flotilla_protocol::CREW_CLAIM_VARIABLES.map(|variable| (variable, "outer-crew")))
        .output()
        .expect("run the scenario as a crew");
    let told = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && told.contains("1 passed"), "{told}{}", String::from_utf8_lossy(&output.stderr));
}

// A daemon's time is virtual: it moves only while nothing runs (#4385). A blocking-pool job,
// such as the engine store's, is work the runtime cannot see run, and it counts as running: a
// timer due while it works fires only once it has ended, at the time it was due.
#[tokio::test(start_paused = true)]
async fn a_timer_due_during_blocking_work_fires_only_once_the_work_ends() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    let _daemon = TestDaemon::builder().start().await;
    let ended = Arc::new(AtomicBool::new(false));
    let started = tokio::time::Instant::now();
    let timer = tokio::spawn({
        let ended = Arc::clone(&ended);
        async move {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            (ended.load(Ordering::SeqCst), started.elapsed())
        }
    });
    let work = tokio::task::spawn_blocking({
        let ended = Arc::clone(&ended);
        move || {
            // Real work on a thread: what the blocking pool lets the runtime see.
            std::thread::sleep(std::time::Duration::from_millis(300));
            ended.store(true, Ordering::SeqCst);
        }
    });
    work.await.expect("the blocking work");
    let (after_the_work, at) = timer.await.expect("the timer");
    assert!(after_the_work, "the timer fired while the blocking work ran");
    assert!(at <= std::time::Duration::from_millis(2), "the timer fired {at:?} after it was set, not when it was due");
}

// A cloud sandbox the vendor deletes, or stops with no resume available, is
// Lost: the daemon learns it only from what the vendor reports, and no stored
// record is touched to make it so; the Lost status is written only as the
// engine's answer.
#[tokio::test(start_paused = true)]
async fn a_cloud_sandbox_the_vendor_deletes_becomes_lost() {
    cloud_sandbox_becomes_lost(DummyVendor::vanish).await;
}

#[tokio::test(start_paused = true)]
async fn a_cloud_sandbox_the_vendor_stops_becomes_lost() {
    cloud_sandbox_becomes_lost(DummyVendor::stop).await;
}

async fn cloud_sandbox_becomes_lost(vendor: fn(&DummyVendor, &str) -> bool) {
    let daemon = TestDaemon::builder().start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
    let ready = daemon.wait_row("a Realised cloud sandbox", "environment", "", of_convoy(&convoy, "Realised")).await;
    // A cloud sandbox's recipe sizes the sandbox.
    assert!(ready.get("recipe").and_then(|recipe| recipe.get("size")).is_some(), "{ready:?}");
    let name = text(&ready, "resource.name").to_owned();
    assert!(vendor(daemon.vendor(), &name), "{ready:?}");
    daemon
        .wait_row("Lost", "environment", "", |row| {
            text(row, "resource.name") == name && text(row, "state") == "Gone" && text(row, "ending") == "Lost"
        })
        .await;
}

// A vessel whose backing the vendor deletes mid-exchange is relaunched, and its role passes to
// the new launch's session, so the governor's turns reach the new aide and the convoy lands. The
// governor's handoffs in the gap are refused until the next launch replaces the lost one, so it
// stalls, and the operator resumes it once the new aide runs.
#[tokio::test(start_paused = true)]
async fn a_relaunched_vessels_role_passes_to_its_new_session() {
    the_aides_role_passes_to_its_relaunch(false).await;
}

// As above, with the daemon restarting just after the loss, as b0's did: the restarted daemon
// finds the backing gone at adoption and relaunches the vessel.
#[tokio::test(start_paused = true)]
async fn a_vessel_lost_across_a_restart_passes_its_role_to_its_relaunch() {
    the_aides_role_passes_to_its_relaunch(true).await;
}

async fn the_aides_role_passes_to_its_relaunch(restart: bool) {
    let daemon = TestDaemon::builder().start().await;
    let convoy = daemon.dispatch(CrewMix::LongRunner, DUMMY_FULFILMENT_KIND).await;
    daemon
        .wait_row("both crews exchanging turns", "terminal_session", "", |_| {
            daemon.counts().sessions_launched == 2 && daemon.counts().turns_received >= 2
        })
        .await;
    let assist = |row: &Row| of_convoy(&convoy, "Realised")(row) && text(row, "holder").contains("-aide#");
    let ready = daemon.wait_row("the aide's Realised environment", "environment", "", assist).await;
    let name = text(&ready, "resource.name").to_owned();
    assert!(DummyVendor::vanish(daemon.vendor(), &name), "{ready:?}");
    let daemon = if restart { daemon.restart().await } else { daemon };
    // A lost launch is replaced only after the provisioning backoff, 30 s of wall time.
    let waiting = daemon
        .wait_convoy_named(&convoy, "the aide relaunched", |found: &ConvoyRead| {
            (found.stalled().is_some() || found.phase == ConvoyPhase::Landed) && daemon.counts().sessions_launched == 3
        })
        .await;
    if waiting.phase == ConvoyPhase::Landed {
        return;
    }
    let resume = CommandAction::ConvoyResolveStall {
        namespace: Some(NAMESPACE.into()),
        convoy: convoy.clone(),
        vessel: "governor".into(),
        role: "governor".into(),
        operation: CrewSupervisionAction::Resume,
        message: "The aide is back.".into(),
        actor_crew_id: None,
    };
    let resumed = daemon.execute(resume).await;
    assert!(!matches!(resumed, CommandValue::Error { .. }), "{resumed:?}");
    daemon.wait_convoy_named(&convoy, "Landed", in_phase(ConvoyPhase::Landed)).await;
}

// A crew member's row shows its AgentSession as the decided store holds it (#3108), joined by
// the TerminalSession's record name. The crew reports working, then idle once its work is
// done, as a harness's hooks do; each is written after the view began following the store, so
// the row reaching it shows the view woke on the store's commit. Its change request is not
// merged while the scenario runs, so the convoy waits on it, idle, rather than landing at once.
#[tokio::test(start_paused = true)]
async fn a_crew_members_row_follows_its_agent_session() {
    let daemon = TestDaemon::builder().change_request("merge_after_ms = 86400000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let reading = |set: &ResultSet| -> Option<AgentSessionReading> {
        let row = set.rows.as_convoys()?.iter().find(|row| row.resource.name == convoy)?;
        row.vessels.iter().flat_map(|vessel| &vessel.crew).find_map(|crew| crew.agent_session.clone())
    };
    let activity = |set: &ResultSet, activity: AgentActivity| reading(set).is_some_and(|reading| reading.activity == Some(activity));
    let working = daemon.wait_query(QueryId::Convoys { scope: None }, |set| activity(set, AgentActivity::Working)).await;
    let working = reading(&working).expect("working reading");
    assert_eq!(working.ended, None, "{working:?}");
    assert_eq!(working.activity_cause.as_deref(), Some("UserPromptSubmit"), "{working:?}");
    let idle = daemon.wait_query(QueryId::Convoys { scope: None }, |set| activity(set, AgentActivity::Idle)).await;
    let idle = reading(&idle).expect("idle reading");
    assert_eq!(idle.activity_cause.as_deref(), Some("Stop"), "{idle:?}");
    assert!(idle.activity_since > working.activity_since, "{working:?} then {idle:?}");
}

// Another home's crew shows its AgentSession here too: the session is written at its home, and
// this daemon reads the replica its decided store follows from that home's log, joined to the
// replicated TerminalSession by home and record name. A stalled crew waits idle for guidance, so
// its reading holds still while the peers connect.
#[tokio::test(start_paused = true)]
async fn a_crew_members_row_shows_its_agent_session_at_another_home() {
    let (a, b) = tokio::join!(
        TestDaemon::builder().agent("stall_rate = 1.0").settings("host_name = \"agents-a\"\n").start(),
        TestDaemon::builder().agent("stall_rate = 1.0").settings("host_name = \"agents-b\"\n").start()
    );
    let convoy = a.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let reading = |set: &ResultSet| -> Option<AgentSessionReading> {
        let row = set.rows.as_convoys()?.iter().find(|row| row.resource.name == convoy)?;
        row.vessels.iter().flat_map(|vessel| &vessel.crew).find_map(|crew| crew.agent_session.clone())
    };
    let idle = |set: &ResultSet| reading(set).is_some_and(|reading| reading.activity == Some(AgentActivity::Idle));
    let at_home = reading(&a.wait_query(QueryId::Convoys { scope: None }, idle).await).expect("reading at its home");
    let _peering = TestDaemon::link(&a, &b).await;
    let elsewhere = b.wait_query(QueryId::Convoys { scope: None }, |set| reading(set).is_some_and(|reading| reading == at_home)).await;
    assert_eq!(reading(&elsewhere), Some(at_home));
}

// A daemon's tables serve every row it holds: another home's convoy and its agent session read
// here as they read at their home, and the convoy's changes there reach a watch here as they
// replicate. The watch opens before the convoy exists, so its row arrives as a change.
#[tokio::test(start_paused = true)]
async fn another_homes_convoy_and_session_are_rows_here_and_its_changes_reach_a_watch() {
    // Fleet hosts trust each other's Tender: either may observe a forge source the other asks about.
    // A crew that finishes takes its rows with it at both homes; one that stalls keeps them.
    // a starts first, so its copy of the Fleet project is the earliest and a is the project's home.
    let a = TestDaemon::builder().agent("stall_rate = 1.0").settings("host_name = \"tables-a\"\n").tender(true).start().await;
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    let b = TestDaemon::builder().settings("host_name = \"tables-b\"\n").tender(true).start().await;
    // Read before the two are joined, while a holds only its own Host: trust alone brings a b's.
    let a_home = home(&a).await;
    TestDaemon::trust(&a, &b).await;
    let _peering = TestDaemon::link(&a, &b).await;
    let mut convoys = b.watch_table("convoys").await;
    let convoy = a.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    // The title of the convoy's next row to arrive as an upsert.
    let mut upserted = async || {
        let arrived = async {
            loop {
                match convoys.next().await {
                    Message::Upsert { row, .. } if text(&row, "metadata.name") == convoy => break row,
                    _ => {}
                }
            }
        };
        let row = tokio::time::timeout(std::time::Duration::from_secs(60 * 60), arrived).await.expect("a change at a reaches b's watch");
        assert_eq!(text(&row, "home"), a_home, "a's row: {row:?}");
        text(&row, "spec.title").to_owned()
    };
    // No deadline here runs on the time a's news takes to reach b: b is waited for until it holds what
    // a had written. The later change is made once the creation has arrived, as changes that cross
    // together arrive as one, and after a has the session, so that b, holding the change, holds the
    // session.
    b.at_least(&a.written()).await;
    assert_eq!(upserted().await, "", "the convoy as it was created");
    let ours = |row: &crate::Row| text(row, "convoy") == convoy && text(row, "resource.home") == a_home;
    a.wait_row("its crew session", "agent_session", "", ours).await;
    let renamed = a.execute(CommandAction::ConvoyRename { namespace: None, name: convoy.clone(), title: "Renamed at a".into() }).await;
    assert!(!matches!(renamed, CommandValue::Error { .. }), "{renamed:?}");
    b.at_least(&a.written()).await;
    let session = b.wait_row("a's crew session", "agent_session", "", ours).await;
    assert!(!text(&session, "address").is_empty(), "{session:?}");
    use flotilla_resources::Resource as _;
    // Both homes hold the Fleet project under one name; a table keyed by name shows one row of
    // it, this home's.
    let mut projects = b.watch_table(flotilla_resources::Project::API_PATHS.plural).await;
    let mut held = Vec::new();
    loop {
        match projects.next().await {
            Message::Rows { rows, .. } => {
                held.extend(rows.into_iter().filter(|row| text(row, "metadata.name") == flotilla_dummy_fleet::catalog::FLEET_PROJECT))
            }
            Message::Synced { .. } => break,
            _ => {}
        }
    }
    assert_eq!(held.len(), 1, "{held:?}");
    assert!(held[0]["metadata.annotations"].get(flotilla_resources::ORIGIN_ROOT_ANNOTATION).is_none(), "b's own copy: {held:?}");
    while upserted().await != "Renamed at a" {}
}

// Once the peering drops, another home's crew reading goes stale here at the moment it stops
// being current: HOME_HEARD_WITHIN after this daemon last heard from that home. Nothing else
// happens then, so the row changing shows the reader's one deadline wake. The daemons' clock
// is the runtime's virtual time, so the clock and the deadline sleep move together.
#[tokio::test(start_paused = true)]
async fn a_crew_members_row_goes_stale_at_its_deadline_once_its_home_is_unheard() {
    use flotilla_resources::{agent_activity::HOME_HEARD_WITHIN, clock::now};
    let (a, b) = tokio::join!(
        TestDaemon::builder().agent("stall_rate = 1.0").settings("host_name = \"agents-a\"\n").start(),
        TestDaemon::builder().agent("stall_rate = 1.0").settings("host_name = \"agents-b\"\n").start()
    );
    let convoy = a.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let reading = |set: &ResultSet| -> Option<AgentSessionReading> {
        let row = set.rows.as_convoys()?.iter().find(|row| row.resource.name == convoy)?;
        row.vessels.iter().flat_map(|vessel| &vessel.crew).find_map(|crew| crew.agent_session.clone())
    };
    let idle = |set: &ResultSet| reading(set).is_some_and(|reading| reading.activity == Some(AgentActivity::Idle));
    let at_home = reading(&a.wait_query(QueryId::Convoys { scope: None }, idle).await).expect("reading at its home");
    let peering = TestDaemon::link(&a, &b).await;
    b.wait_query(QueryId::Convoys { scope: None }, |set| reading(set).is_some_and(|reading| reading == at_home)).await;

    drop(peering);
    // The last keepalive it heard came at most one held round before the drop.
    let dropped = now();
    let stale = b.wait_query(QueryId::Convoys { scope: None }, |set| reading(set).is_some_and(|reading| reading.stale)).await;
    let stale_after = now() - dropped;
    assert!(
        stale_after <= HOME_HEARD_WITHIN && stale_after > HOME_HEARD_WITHIN - chrono::Duration::seconds(15),
        "stale {stale_after} after the drop"
    );
    assert_eq!(reading(&stale).map(|reading| AgentSessionReading { stale: false, ..reading }), Some(at_home), "only its freshness changed");
}

// A convoy idle on a change request that is not changing is not stalled on its observer (run 5
// R5-1): the observer's reads keep confirming the record though they write nothing, and the stall
// judge counts those confirmations, before a restart and after it, when the record's last write
// is older than the observer's staleness bound.
#[tokio::test(start_paused = true)]
async fn a_convoy_idle_on_an_unchanged_change_request_is_not_stalled_across_a_restart() {
    // The change request is never merged while the scenario runs.
    let daemon = TestDaemon::builder().change_request("merge_after_ms = 86400000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon
        .wait("its open change request", |found: &ResourceObject<ChangeRequest>| {
            found.status.as_ref().expect("status").state.value == Some(ObservedChangeRequestState::Open)
        })
        .await;
    let reading = |set: &ResultSet| -> Option<AgentSessionReading> {
        let row = set.rows.as_convoys()?.iter().find(|row| row.resource.name == convoy)?;
        row.vessels.iter().flat_map(|vessel| &vessel.crew).find_map(|crew| crew.agent_session.clone())
    };
    daemon
        .wait_query(QueryId::Convoys { scope: None }, |set| {
            reading(set).is_some_and(|reading| reading.activity == Some(AgentActivity::Idle))
        })
        .await;
    // Past the staleness bound and the grace of the observer's next read, with nothing changing.
    tokio::time::sleep(std::time::Duration::from_secs(300)).await;
    assert_unstalled(&daemon, &convoy, "idle before the restart").await;
    let daemon = daemon.restart().await;
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    assert_unstalled(&daemon, &convoy, "after the restart").await;
    // Most of half an hour more: on virtual time a wait this long costs only the daemon's passes.
    tokio::time::sleep(std::time::Duration::from_secs(25 * 60)).await;
    assert_unstalled(&daemon, &convoy, "idle after the restart").await;
}

// Behaviour (#5283): only a standing role keeps a finished crew running. A dispatched convoy whose
// coder has finished, held open by a workflow with no exit, gets no new vessel for one it loses.
#[tokio::test(start_paused = true)]
async fn a_dispatched_convoys_finished_crew_is_not_launched_again() {
    let daemon = TestDaemon::builder().start().await;
    let mut no_exit = CrewMix::Coder.workflow(2);
    no_exit.exit = None;
    daemon.apply::<flotilla_resources::WorkflowTemplate>(CrewMix::Coder.workflow_name(), no_exit).await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let (environment, _) = coder_environment(&daemon, &convoy).await;
    daemon.wait_convoy_named(&convoy, "Landing", in_phase(ConvoyPhase::Landing)).await;
    assert!(daemon.vendor().vanish(&environment), "the vendor holds {environment}");
    // Far past the delay before a lost vessel is replaced.
    tokio::time::sleep(std::time::Duration::from_secs(10 * 60)).await;
    assert_eq!(daemon.counts().sessions_launched, 1, "{:?}", daemon.counts());
    daemon.wait_convoy_named(&convoy, "still Landing", in_phase(ConvoyPhase::Landing)).await;
}

// After a restart over the same store the controller's start pass reads the open convoy again and
// notes the change request its PR names, so that request's merge, the next change after the
// restart, wakes the convoy and it lands.
#[tokio::test(start_paused = true)]
async fn after_a_restart_a_later_merge_wakes_the_convoy() {
    let daemon = TestDaemon::builder().change_request("merge_after_ms = 120000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon
        .wait("its open change request", |found: &ResourceObject<ChangeRequest>| {
            found.status.as_ref().expect("status").state.value == Some(ObservedChangeRequestState::Open)
        })
        .await;
    let daemon = daemon.restart().await;
    assert_unstalled(&daemon, &convoy, "after the restart, before the merge").await;
    daemon.wait_convoy_named(&convoy, "Landed", in_phase(ConvoyPhase::Landed)).await;
    assert_eq!(daemon.counts().sessions_launched, 1, "the coder was adopted, not relaunched: {:?}", daemon.counts());
}

// A convoy whose change request another host observes lands when that host writes it merged,
// though the convoy's own host still holds the copy it wrote while it observed the request alone,
// and that copy is the one its watches read the record by.
#[tokio::test(start_paused = true)]
async fn a_merge_another_host_observes_lands_the_convoy_beside_its_hosts_stale_copy() {
    let (a, _b, convoy, _peering) = observed_elsewhere().await;
    a.wait_convoy_named(&convoy, "Landed", in_phase(ConvoyPhase::Landed)).await;
}

// A host that no longer observes a change request's source deletes the copy it wrote while it did.
#[tokio::test(start_paused = true)]
async fn a_host_that_stops_observing_a_change_request_deletes_its_copy() {
    let (a, _b, _convoy, _peering) = observed_elsewhere().await;
    let mut changes = a.watch_table("change_request").await;
    while !a.rows("change_request", "").await.is_empty() {
        changes.next().await;
    }
}

/// Two hosts, each with its own dummy forge, on which their convoys open the same change request
/// number of the same repository. `b`'s Project is declared first, so once the hosts peer it
/// observes that request; its forge merges the request a few minutes in. `a`, whose forge keeps
/// the request open, observes it alone for its convoy until the hosts peer. A record's copies are
/// read in their homes' order, the last read as the record, and homes are drawn at random: `a` is
/// drawn until its home sorts after `b`'s, so its own copy is the one read. The draw comes before
/// either convoy, as it can take many tries and the merge's minutes run from `b`'s convoy. Returns
/// `a`, `b`, `a`'s convoy and the peering.
async fn observed_elsewhere() -> (TestDaemon, TestDaemon, String, flotilla_daemon_testkit::daemon::Linked) {
    let b = TestDaemon::builder().change_request("merge_after_ms = 300000").settings("host_name = \"observer\"\n").start().await;
    let a = loop {
        let a = TestDaemon::builder()
            .change_request("merge_after_ms = 86400000")
            .settings("host_name = \"convoy-host\"\n")
            // Nothing but the change request's events wakes the convoy.
            .resync(std::time::Duration::from_secs(24 * 60 * 60))
            .start()
            .await;
        if home(&a).await > home(&b).await {
            break a;
        }
    };
    b.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let convoy = a.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    a.wait("its open change request", |found: &ResourceObject<ChangeRequest>| {
        found.status.as_ref().expect("status").state.value == Some(ObservedChangeRequestState::Open)
    })
    .await;
    let peering = TestDaemon::link(&a, &b).await;
    (a, b, convoy, peering)
}

/// The home `daemon`'s engine records are written at, as its Host row names it: read before it
/// peers, while the only Host it holds is its own.
async fn home(daemon: &TestDaemon) -> String {
    let host = daemon.wait_row("its Host", "host", "", |_| true).await;
    text(&host, "resource.home").to_owned()
}

/// `convoy` is still Active and has no stall, `when`.
async fn assert_unstalled(daemon: &TestDaemon, convoy: &str, when: &str) {
    let found = daemon.convoy(convoy).expect("the convoy");
    let status = found;
    assert_eq!(status.phase, ConvoyPhase::Active, "{when}: {status:?}");
    assert!(status.notes.stalls.is_empty() && status.stalled().is_none(), "{when}: stalled: {:?}", status.stalled());
}

// A vendor that refuses to provision fails the convoy before any crew launches, and the convoy
// says why; once it accepts again, the next convoy lands.
#[tokio::test(start_paused = true)]
async fn a_vendor_refusing_to_provision_fails_its_convoy() {
    let daemon = TestDaemon::builder().start().await;
    daemon.vendor().refuse_provisioning(true);
    let refused = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let failed = daemon
        .wait_convoy_named(&refused, "ended Failed", |found: &ConvoyRead| {
            in_phase(ConvoyPhase::Failed)(found) && found.finished_at().is_some()
        })
        .await;
    let reason = failed.message().unwrap_or_default();
    assert!(reason.contains("dummy vendor refuses to provision"), "the convoy names why its work failed: {reason}");
    assert_eq!((daemon.counts().environments_provisioned, daemon.counts().sessions_launched), (0, 0));

    // The operator reads which convoy failed, by the name they gave it, and why below that.
    let inbox = crate::person_push::person_inbox(&daemon).await;
    let [told] = inbox.as_slice() else { panic!("one message: {inbox:#?}") };
    let (first, why) = told.body.split_once('\n').expect("the reason below");
    assert_eq!(first, format!("{} failed", failed.role()), "{told:?}");
    assert!(!first.contains(&refused) && !first.contains(&failed.launch.launch_of), "no record name: {first}");
    assert!(why.contains("dummy vendor refuses to provision") && !why.contains("failed: "), "{why}");
    let row = daemon.wait_row("the message", "inbox", r#"to == "operator" && state == "waiting""#, |_| true).await;
    let title = text(&row, "title");
    let why = format!("{first}: dummy vendor refuses to provision");
    assert!(title.starts_with(&why), "the inbox lists it by what failed and why: {title}");

    daemon.vendor().refuse_provisioning(false);
    let accepted = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon.wait_convoy_named(&accepted, "Landed", in_phase(ConvoyPhase::Landed)).await;
}

/// A resource watch's records up to its bookmark, by name, and the bookmark's cursor.
async fn watched_snapshot(
    watch: &mut flotilla_client::resource::ResourceWatch,
) -> (std::collections::BTreeMap<String, serde_json::Value>, flotilla_protocol::ResourceCursor) {
    let mut records = std::collections::BTreeMap::new();
    loop {
        let envelope = watch.next().await.expect("the watch reads").expect("the watch is open");
        for record in envelope.records {
            match (record.record_type, record.object) {
                (flotilla_protocol::ResourceRecordType::Bookmark, _) => return (records, envelope.cursor),
                (_, Some(object)) => {
                    let name = object["metadata"]["name"].as_str().expect("a named record").to_owned();
                    records.insert(name, object);
                }
                (_, None) => {}
            }
        }
    }
}

// A client whose watch of an engine-served kind drops reconnects with its cursor: the resume names
// the update and the delete made in the gap, without a snapshot, and a fresh watch converges on
// the records as they are.
#[tokio::test(start_paused = true)]
async fn a_resource_watch_reconnecting_after_a_gap_converges_on_the_records() {
    use flotilla_client::resource::ResourceWatchRequest;
    use flotilla_resources::{FulfilmentGrant, FulfilmentKind, FulfilmentKindSpec};

    let daemon = TestDaemon::builder().start().await;
    let base = daemon.get::<FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("the dummy fulfilment kind").spec;
    daemon.apply::<FulfilmentKind>("watched-kept", base.clone()).await;
    daemon.apply::<FulfilmentKind>("watched-gone", base.clone()).await;
    let request = || ResourceWatchRequest::builder().kind("FulfilmentKind".into()).namespace(NAMESPACE.into());

    let mut watch = daemon.resources().watch(request().build()).await.expect("watch");
    let (records, cursor) = watched_snapshot(&mut watch).await;
    assert!(records.contains_key("watched-kept") && records.contains_key("watched-gone"), "{:?}", records.keys());
    watch.cancel().await.expect("disconnect");

    let mut updated = base.clone();
    updated.grants.insert(FulfilmentGrant::network("watched".into()));
    daemon.apply::<FulfilmentKind>("watched-kept", updated.clone()).await;
    let deleted = daemon
        .execute(CommandAction::ResourceDelete {
            namespace: NAMESPACE.into(),
            kind: "FulfilmentKind".into(),
            name: "watched-gone".into(),
            replica_origin: None,
        })
        .await;
    assert!(matches!(deleted, CommandValue::ResourceDeleted(_)), "delete: {deleted:?}");

    let mut resumed = daemon.resources().watch(request().cursor(cursor).build()).await.expect("reconnect");
    let mut gap = std::collections::BTreeMap::new();
    while !(gap.contains_key("watched-kept") && gap.contains_key("watched-gone")) {
        let envelope = tokio::time::timeout(std::time::Duration::from_secs(10), resumed.next())
            .await
            .expect("the gap's changes in time")
            .expect("the resume reads")
            .expect("the resume is open");
        for record in envelope.records {
            assert_ne!(record.record_type, flotilla_protocol::ResourceRecordType::Current, "a resume sends no snapshot");
            if let Some(object) = record.object {
                let name = object["metadata"]["name"].as_str().expect("a named record").to_owned();
                gap.insert(name, (record.record_type, object));
            }
        }
    }
    let (kept_type, kept) = gap.get("watched-kept").expect("the update made in the gap");
    assert_eq!(*kept_type, flotilla_protocol::ResourceRecordType::Modified);
    let kept: FulfilmentKindSpec = serde_json::from_value(kept["spec"].clone()).expect("spec");
    assert_eq!(kept.grants, updated.grants, "the resume carries the update");
    assert_eq!(gap.get("watched-gone").map(|(record_type, _)| *record_type), Some(flotilla_protocol::ResourceRecordType::Deleted));
    resumed.cancel().await.expect("cancel");

    let mut fresh = daemon.resources().watch(request().build()).await.expect("watch again");
    let (records, _) = watched_snapshot(&mut fresh).await;
    assert!(!records.contains_key("watched-gone"), "the record deleted in the gap is gone: {:?}", records.keys());
    let kept: FulfilmentKindSpec =
        serde_json::from_value(records.get("watched-kept").expect("the updated record is present")["spec"].clone()).expect("spec");
    assert_eq!(kept.grants, updated.grants, "the record holds the update made in the gap");
    fresh.cancel().await.expect("cancel");
}

// A resource table over an engine-served kind opens on its records, though the engine's listing
// carries no position, and streams a record created after it opened.
#[tokio::test(start_paused = true)]
async fn a_table_over_an_engine_kind_opens_and_streams_a_later_change() {
    use flotilla_resources::{Project, Resource};

    let daemon = TestDaemon::builder().start().await;
    let base = daemon.get::<Project>(flotilla_dummy_fleet::catalog::FLEET_PROJECT).await.expect("the Fleet project").spec;
    daemon.apply::<Project>("tabled-before", base.clone()).await;

    let mut watch = daemon.watch_table(Project::API_PATHS.plural).await;
    let mut names = Vec::new();
    loop {
        match watch.next().await {
            Message::Rows { rows, .. } => names.extend(rows.iter().map(|row| text(row, "metadata.name").to_owned())),
            Message::Synced { .. } => break,
            Message::Resync { reason } => panic!("the table opens without a resync: {reason}"),
            _ => {}
        }
    }
    assert!(names.iter().any(|name| name == "tabled-before"), "the table opens on the records: {names:?}");

    daemon.apply::<Project>("tabled-after", base).await;
    loop {
        match watch.next().await {
            Message::Upsert { row, .. } if text(&row, "metadata.name") == "tabled-after" => break,
            Message::Resync { reason } => panic!("the table streams the change without a resync: {reason}"),
            _ => {}
        }
    }
}

// A landed convoy whose worktree its crew moved onto another, already merged branch is torn down
// with no person: its checkout is removed with nothing saved, then its vessel and environment are
// released, and the convoy retires.
#[tokio::test(start_paused = true)]
async fn a_landed_convoy_on_another_merged_branch_releases_everything_and_retires() {
    let fleet = TestDaemon::builder().vcs("off_branch_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_convoy_named(&name, "Landed", in_phase(ConvoyPhase::Landed)).await;
    // Its one checkout, the fleet's only one.
    fleet.wait_row("its checkout removed", "checkout", "", |row| text(row, "state") == "Gone").await;
    fleet.wait_row("its environment released", "environment", "", of_convoy(&name, "Gone")).await;
    fleet.wait_logged("convoy", &name, "Retired").await;
    let counts = fleet.counts();
    assert_eq!(counts.checkouts_saved, 0, "its commits are on the forge: {counts:?}");
    assert_eq!(counts.environments_destroyed, 1, "{counts:?}");
}

/// The home sequence of record `name`'s move into `state` in the log `log` holds.
fn entered(log: &[Row], name: &str, state: &str) -> u64 {
    log.iter()
        .find(|entry| text(entry, "name") == name && text(entry, "to") == state)
        .and_then(|entry| entry.get("sequence").and_then(serde_json::Value::as_u64))
        .unwrap_or_else(|| panic!("no entry of {name} into {state}: {log:?}"))
}

// A convoy ends in order. Its checkout is released only once its crew's terminal session is gone, so
// no crew writes to it after its work is judged. Its terminal sessions and environment hold it as
// its checkouts and vessel do: it retires only once they are gone.
#[tokio::test(start_paused = true)]
async fn a_convoy_ends_its_sessions_then_its_checkout_and_environment_then_retires() {
    let fleet = TestDaemon::builder().start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_logged("convoy", &name, "Retired").await;
    let retired = entered(&fleet.rows("convoy.log", "").await, &name, "Retired");
    let environment = fleet.wait_row("its environment released", "environment", "", of_convoy(&name, "Gone")).await;
    let gone = entered(&fleet.rows("environment.log", "").await, text(&environment, "resource.name"), "Gone");
    assert!(gone < retired, "its environment was gone ({gone}) before it retired ({retired})");
    // Its one checkout, the fleet's only one.
    let checkout = fleet.wait_row("its checkout removed", "checkout", "", |row| text(row, "state") == "Gone").await;
    let releasing = entered(&fleet.rows("checkout.log", "").await, text(&checkout, "resource.name"), "Releasing");
    let sessions: Vec<Row> = fleet.rows("terminal_session", "").await.into_iter().filter(|row| text(row, "convoy") == name).collect();
    assert!(!sessions.is_empty(), "its crew ran in a terminal session");
    let log = fleet.rows("terminal_session.log", "").await;
    for session in &sessions {
        let gone = entered(&log, text(session, "resource.name"), "Gone");
        assert!(gone < retired, "its terminal session was gone ({gone}) before it retired ({retired})");
        assert!(gone < releasing, "its terminal session was gone ({gone}) before its checkout was released ({releasing})");
    }
}

// A checkout whose removal keeps failing stays releasing and is tried again on its own: after a
// few failures a person is told, once, what could not be removed and why, and once it is removed
// its record ends, the person is told no longer and the convoy retires.
#[tokio::test(start_paused = true)]
async fn a_failing_removal_retries_tells_a_person_once_and_ends_only_when_it_succeeds() {
    let fleet = TestDaemon::builder().vcs("failed_removals = 4").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_convoy_named(&name, "Landed", in_phase(ConvoyPhase::Landed)).await;
    fleet.wait_query(QueryId::Convoys { scope: None }, told_could_not_be_removed(&name)).await;
    let rows = fleet.rows("checkout", "").await;
    assert!(rows.iter().all(|row| text(row, "state") == "Releasing"), "its record stays while its removal fails: {rows:?}");
    fleet.wait_row("its checkout removed", "checkout", "", |row| text(row, "state") == "Gone").await;
    fleet.wait_logged("convoy", &name, "Retired").await;
    assert_told_once_and_withdrawn(&fleet).await;
}

/// Whether convoy `name`'s row tells a person that its checkout could not be removed, and why.
fn told_could_not_be_removed(name: &str) -> impl Fn(&ResultSet) -> bool + '_ {
    move |set: &ResultSet| {
        set.rows.as_convoys().is_some_and(|rows| {
            rows.iter().any(|row| {
                row.resource.name == name
                    && row.surface_state == flotilla_protocol::result_set::SurfaceState::NeedsYou
                    && row
                        .message
                        .as_deref()
                        .is_some_and(|message| message.contains("could not be removed") && message.contains("Permission denied"))
            })
        })
    }
}

/// Teardown's attentions are its messages to the convoy's dispatching person, in their own fleet
/// inbox as the project's charter declares no role they hold (#4720): there was one, and it was
/// withdrawn.
async fn assert_told_once_and_withdrawn(fleet: &TestDaemon) {
    let told: Vec<Row> = fleet
        .rows("message", "")
        .await
        .into_iter()
        .filter(|row| text(row, "sender") == "fleet:lab/role:teardown" && text(row, "inbox") == "fleet:lab/role:operator")
        .collect();
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert_eq!((text(&told[0], "state"), text(&told[0], "reason")), ("Dropped", "Withdrawn"), "{told:?}");
}

/// Abandons a convoy dispatched on `daemon`'s host-direct kind once its checkout is realised, and
/// gives the convoy and the checkout's path.
async fn abandon_host_direct_checkout(daemon: &TestDaemon) -> (String, std::path::PathBuf) {
    let name = daemon.dispatch(CrewMix::Coder, &host_direct_kind(daemon).await).await;
    // Its one checkout, the fleet's only one.
    let checkout = daemon.wait_row("its checkout realised", "checkout", "", |row| text(row, "state") == "Realised").await;
    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: name.clone(), reason: "the work is not needed".into() };
    assert_eq!(daemon.execute(abandon).await, CommandValue::ConvoyAbandoned { name: name.clone() });
    (name, text(&checkout, "path").into())
}

// A removal that moved its checkout's tree aside and then failed to delete it has not finished,
// though the checkout's own path is gone: the checkout stays releasing, a person is told after
// repeated failures, and it is gone only once the tree aside is deleted, with its convoy's
// directory.
#[tokio::test(start_paused = true)]
async fn a_removal_that_failed_partway_ends_only_once_nothing_it_started_is_left() {
    let fleet = TestDaemon::builder().host_direct(true).vcs("failed_removals = 4").start().await;
    let (name, path) = abandon_host_direct_checkout(&fleet).await;
    let aside = std::path::PathBuf::from(format!("{}.flotilla-removing", path.display()));
    let convoy_directory = path.parent().expect("its convoy's directory");
    fleet.wait_query(QueryId::Convoys { scope: None }, told_could_not_be_removed(&name)).await;
    let rows = fleet.rows("checkout", "").await;
    assert!(rows.iter().all(|row| text(row, "state") == "Releasing"), "its record stays while its removal fails: {rows:?}");
    assert!(!path.exists() && aside.exists(), "its tree waits aside");
    fleet.wait_row("its checkout removed", "checkout", "", |row| text(row, "state") == "Gone").await;
    assert!(!aside.exists(), "its tree aside is deleted");
    assert!(!convoy_directory.exists(), "its convoy's directory goes with it");
    fleet.wait_logged("convoy", &name, "Retired").await;
    assert_told_once_and_withdrawn(&fleet).await;
}

// Behaviour: a person told by an earlier run of the daemon that a vessel or a checkout could not be
// removed, which has gone since, is no longer told once the daemon starts; what is told of another
// host's checkout stays, as this one cannot say.
#[tokio::test(start_paused = true)]
async fn what_was_told_of_things_long_gone_is_withdrawn_as_the_daemon_starts() {
    let fleet = TestDaemon::builder().start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_convoy_named(&name, "Landed", in_phase(ConvoyPhase::Landed)).await;
    fleet.wait_logged("convoy", &name, "Retired").await;
    let home = text(&fleet.rows("checkout", "").await[0], "resource.home").to_owned();
    let vessel = flotilla_address::Address::project(flotilla_dummy_fleet::catalog::FLEET_PROJECT)
        .and_then(|project| project.child(flotilla_address::Kind::Convoy, &name))
        .and_then(|convoy| convoy.child(flotilla_address::Kind::Vessel, "coder"))
        .expect("the vessel");
    for (told, subject) in [
        ("vessel", vessel.to_string()),
        ("checkout", format!("host:{home}/checkout:long-gone")),
        ("elsewhere", "host:another/checkout:long-gone".to_owned()),
    ] {
        let document = serde_json::json!({
            "apiVersion": "flotilla.work/v1",
            "kind": "Message",
            "metadata": { "name": told, "namespace": flotilla_daemon_testkit::daemon::NAMESPACE },
            "spec": {
                "sender": "fleet:lab/role:teardown",
                "inbox": "fleet:lab/role:operator",
                "relation": "supervisor",
                "body": format!("{told} could not be removed, and is tried again"),
                "references": [{ "address": subject, "revision": "1", "subject": true }],
            },
        });
        let applied =
            fleet.execute(CommandAction::ResourceApply { namespace: flotilla_daemon_testkit::daemon::NAMESPACE.into(), document }).await;
        assert!(!matches!(applied, CommandValue::Error { .. }), "{told}: {applied:?}");
    }
    let waiting = r#"to == "operator" && state == "waiting""#;
    assert_eq!(fleet.rows("inbox", waiting).await.len(), 3);

    let fleet = fleet.restart().await;
    for told in ["vessel", "checkout"] {
        let over = |row: &Row| text(row, "body").starts_with(told) && text(row, "state") == "over";
        fleet.wait_row("it is withdrawn", "inbox", r#"to == "operator""#, over).await;
    }
    let left = fleet.rows("inbox", waiting).await;
    assert!(left.len() == 1 && text(&left[0], "body").starts_with("elsewhere"), "{left:?}");
}

// A checkout removed at its first try takes its convoy's directory with it.
#[tokio::test(start_paused = true)]
async fn a_checkout_removed_at_once_takes_its_convoys_directory() {
    let fleet = TestDaemon::builder().host_direct(true).start().await;
    let (_, path) = abandon_host_direct_checkout(&fleet).await;
    fleet.wait_row("its checkout removed", "checkout", "", |row| text(row, "state") == "Gone").await;
    assert!(!path.exists() && !path.parent().expect("its convoy's directory").exists());
}

// A landed convoy's dirty worktree is saved, then removed: nothing waits for a person.
#[tokio::test(start_paused = true)]
async fn a_dirty_worktree_is_saved_then_removed() {
    let fleet = TestDaemon::builder().vcs("dirty_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_convoy_named(&name, "Landed", in_phase(ConvoyPhase::Landed)).await;
    // Its one checkout, the fleet's only one.
    let checkout = fleet.wait_row("its checkout removed", "checkout", "", |row| text(row, "state") == "Gone").await;
    assert_eq!(fleet.counts().checkouts_saved, 1, "its work was saved first: {checkout:?}");
}

// Fleet health counts a capped host's free vessel slots from the vessels the engine holds there:
// `flotilla fleet check`, `fleet spread` and the plain `flotilla fleet` dashboard all ask it.
#[tokio::test(start_paused = true)]
async fn fleet_health_counts_a_capped_hosts_free_slots_from_its_engine_vessels() {
    use flotilla_resources::{Host, HostSpec};
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 60000").start().await;
    let host = daemon.list::<Host>().await.into_iter().next().expect("the local host");
    daemon.apply::<Host>(&host.metadata.name, HostSpec { max_vessels: Some(4), ..host.spec.clone() }).await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon.wait_row("a Realised environment", "environment", "", of_convoy(&convoy, "Realised")).await;

    let health = match daemon.execute(CommandAction::QueryFleetHealth {}).await {
        CommandValue::FleetHealth(health) => health,
        other => panic!("fleet health: {other:?}"),
    };
    let kind = health
        .hosts
        .iter()
        .flat_map(|row| row.fulfilments.iter())
        .find(|kind| kind.name == DUMMY_FULFILMENT_KIND)
        .unwrap_or_else(|| panic!("the dummy fulfilment kind: {health:?}"));
    assert_eq!((kind.max_vessels, kind.free_vessel_slots), (Some(4), Some(3)), "{kind:?}");
}

// What a host answers of its vessels is what it holds: neither command asks a vessel's provider how
// it is, however many run.
#[tokio::test(start_paused = true)]
async fn fleet_check_and_host_list_ask_no_provider_about_the_running_vessels() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 6000000").start().await;
    for kind in [DUMMY_FULFILMENT_KIND, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND] {
        let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
        let runs = |row: &Row| text(row, "convoy") == convoy && text(row, "state") == "Realised";
        daemon.wait_row("its crew running", "terminal_session", "", runs).await;
    }

    let before = daemon.counts().environments_observed;
    let health = daemon.execute(CommandAction::QueryFleetHealth {}).await;
    assert!(matches!(&health, CommandValue::FleetHealth(health) if health.hosts.iter().any(|row| row.crew_count == 3)), "{health:?}");
    let hosts = daemon.execute(CommandAction::QueryHostList {}).await;
    let CommandValue::HostList(hosts) = hosts else { panic!("the hosts: {hosts:?}") };
    let target_environment_id =
        hosts.hosts.iter().find(|host| host.is_local).and_then(|host| host.environment_id.clone()).expect("this host");
    let status = daemon.execute(CommandAction::QueryHostStatus { target_environment_id }).await;
    let CommandValue::HostStatus(status) = status else { panic!("this host's status: {status:?}") };
    assert_eq!(daemon.counts().environments_observed, before, "no vendor was asked about a vessel");

    let running = |environment: &EnvironmentInfo| matches!(environment, EnvironmentInfo::Provisioned { status, .. } if *status == EnvironmentStatus::Running);
    assert_eq!(status.visible_environments.iter().filter(|environment| running(environment)).count(), 3, "{status:?}");
}

// A client that subscribes to the fleet's hosts is sent them as they change, with no command asked
// again: a crew that starts work, and one that ends. What every reading of them would move is left
// out, so an unchanged fleet sends nothing.
#[tokio::test(start_paused = true)]
async fn a_view_of_the_fleets_hosts_follows_their_crews() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 60000").start().await;
    let crews = |count| {
        move |set: &ResultSet| {
            let Rows::FleetHosts { rows } = &set.rows else { panic!("not the fleet's hosts: {set:?}") };
            rows.iter().any(|row| {
                row.is_local
                    && row.crew_count == count
                    && row.daemon_started_at.is_some()
                    && row.disk_free_bytes.is_some()
                    && (row.daemon_uptime_seconds, row.heartbeat_at, row.replica_last_sync) == (None, None, None)
            })
        }
    };
    daemon.wait_query(QueryId::FleetHosts, crews(0)).await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon.wait_query(QueryId::FleetHosts, crews(1)).await;
    daemon.wait_convoy_named(&convoy, "Landed", in_phase(ConvoyPhase::Landed)).await;
    daemon.wait_query(QueryId::FleetHosts, crews(0)).await;
}

// A host's status states the version ranges its daemon speaks, as `--version` prints them, and
// fleet health carries them for `fleet spread` to group hosts by.
#[tokio::test(start_paused = true)]
async fn fleet_health_states_each_hosts_interface_versions() {
    use flotilla_resources::Host;
    let daemon = TestDaemon::builder().start().await;
    let ranges = flotilla_protocol::versions::ranges();
    daemon
        .wait("the local host's interface versions", |host: &ResourceObject<Host>| {
            host.status.as_ref().and_then(|status| status.interface_versions.as_deref()) == Some(ranges.as_str())
        })
        .await;
    let health = match daemon.execute(CommandAction::QueryFleetHealth {}).await {
        CommandValue::FleetHealth(health) => health,
        other => panic!("fleet health: {other:?}"),
    };
    let local = health.hosts.iter().find(|row| row.is_local).unwrap_or_else(|| panic!("the local host: {health:?}"));
    assert_eq!(local.interface_versions.as_deref(), Some(ranges.as_str()), "{local:?}");
}

// #4421: a crew whose terminal session vanishes from its pool mid-run is relaunched from its
// brief, and its convoy lands. The landed convoy then retires, and the lost launch with it.
#[tokio::test(start_paused = true)]
async fn a_landed_convoy_whose_crew_session_was_lost_retires_with_the_lost_launch() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 5000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let launched = daemon
        .wait_row("the coder's session", "terminal_session", "", |row| {
            text(row, "convoy") == convoy && daemon.counts().sessions_launched == 1
        })
        .await;
    let lost = text(&launched, "resource.name").to_owned();
    assert!(daemon.lose_crew(&convoy, "coder"), "the coder's session vanishes from its pool");
    daemon.wait_convoy_named(&convoy, "Landed", in_phase(ConvoyPhase::Landed)).await;
    assert_eq!(daemon.counts().sessions_launched, 2, "the coder relaunched once: {:?}", daemon.counts());
    daemon.wait_logged("convoy", &convoy, "Retired").await;
    daemon.wait_logged("terminal_session", &lost, "Gone").await;
}

// A crew whose harness exits at every launch, before it does anything, is launched three times and
// no more: its convoy fails, and its explanation shows what the harness wrote last, with the token
// in it masked.
#[tokio::test(start_paused = true)]
async fn a_crew_whose_harness_exits_at_every_launch_stops_and_explains_with_its_last_output() {
    let agent = "exits_at_launch = 'cannot be used with root privileges (token fake0secret1fake2secret3)'";
    let daemon = TestDaemon::builder().agent(agent).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon
        .wait_convoy_named(&convoy, "Failed, with its reason", |found: &ConvoyRead| {
            in_phase(ConvoyPhase::Failed)(found) && found.message().is_some()
        })
        .await;
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: convoy };
    let CommandValue::ConvoyExplanation(explanation) = daemon.execute(explain).await else { panic!("an explanation") };
    let message = explanation.message.expect("why it failed");
    assert!(message.contains("exited with code 1 at launch") && message.contains("cannot be used with root privileges"), "{message}");
    assert!(!message.contains("fake0secret1fake2secret3"), "{message}");
    tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    assert_eq!(daemon.counts().sessions_launched, 3, "{:?}", daemon.counts());
}

// A crew whose harness got to work before it exited is relaunched each time, however often.
#[tokio::test(start_paused = true)]
async fn a_crew_that_worked_before_each_exit_is_always_relaunched() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 60000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let mut ended = Vec::new();
    for _ in 1..=5 {
        let text = |row: &flotilla_protocol::table::Row, field: &str| {
            row.get(field).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned()
        };
        let working = daemon
            .wait_row("the coder at work", "agent_session", "", |row| {
                text(row, "convoy") == convoy && text(row, "activity") == "Working" && !ended.contains(&text(row, "resource.name"))
            })
            .await;
        ended.push(text(&working, "resource.name"));
        assert!(daemon.end_crew(&convoy, "coder"), "the coder runs");
    }
    daemon.wait_convoy_named(&convoy, "Landed", in_phase(ConvoyPhase::Landed)).await;
    assert_eq!(daemon.counts().sessions_launched, 6, "{:?}", daemon.counts());
}

// #4421: a stalled crew whose session its pool loses is not relaunched, so its lost launch stays
// its session's newest. An operator completes the crew and the convoy lands. The convoy and the
// lost launch retire, and stay retired once the daemon restarts and reads every launch again.
#[tokio::test(start_paused = true)]
async fn a_landed_convoy_whose_stalled_crew_lost_its_session_retires_with_the_lost_launch() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon.wait_convoy_named(&convoy, "a stall", |found: &ConvoyRead| found.stalled().is_some()).await;
    let session = crate::crew_terminal(&daemon, &convoy, "coder").await;
    let lost = text(&session, "resource.name").to_owned();
    assert!(daemon.lose_crew(&convoy, "coder"), "the coder's session vanishes from its pool");
    daemon
        .wait_row("the session lost", "terminal_session", "", |row| text(row, "resource.name") == lost && text(row, "ending") == "Lost")
        .await;
    let completed = daemon
        .execute(CommandAction::CrewComplete {
            context: flotilla_protocol::query::CrewCommandContext {
                namespace: Some(NAMESPACE.into()),
                convoy: Some(convoy.clone()),
                vessel_ref: Some(text(&session, "vessel").to_owned()),
                role: Some("coder".into()),
                ..Default::default()
            },
            message: Some("operator accepted the ledger-less claim".into()),
            disposition: None,
        })
        .await;
    assert_eq!(completed, CommandValue::Ok);
    daemon.wait_convoy_named(&convoy, "Landed", in_phase(ConvoyPhase::Landed)).await;
    assert_eq!(daemon.counts().sessions_launched, 1, "the stalled coder was not relaunched: {:?}", daemon.counts());
    daemon.wait_logged("convoy", &convoy, "Retired").await;
    daemon.wait_logged("terminal_session", &lost, "Gone").await;
    let daemon = daemon.restart().await;
    daemon.wait_logged("convoy", &convoy, "Retired").await;
    daemon.wait_logged("terminal_session", &lost, "Gone").await;
}

/// An access to `convoy`'s coder in its `work`, delivered at `place`.
fn delivery(convoy: &str, work: &str, place: &str) -> AccessDeliverySpec {
    AccessDeliverySpec {
        access: access_key("fleet", convoy, work, "coder").into(),
        place: place.into(),
        harness: "claude-code".into(),
        home: "/requesters/probe".into(),
        needs: Default::default(),
        retry: None,
    }
}

/// `convoy`'s coder's Realised environment, and the work whose crew the coder is, as the
/// convoy's admitted workflow records it.
async fn coder_environment(daemon: &TestDaemon, convoy: &str) -> (String, String) {
    let ready = daemon.wait_row("a Realised environment", "environment", "", of_convoy(convoy, "Realised")).await;
    let place = text(&ready, "resource.name").to_owned();
    let admitted = daemon.convoy(convoy).expect("the convoy").workflow().clone();
    let work =
        admitted.vessels.into_iter().find(|work| work.crew.iter().any(|crew| crew.role == "coder")).expect("a work with a coder").name;
    (place, work)
}

// #4415: an access delivered at a live place follows that place: kept while its environment
// lives, and removed once the vendor's loss ends the environment, though nothing writes the record
// then. Runs the same on the old ControllerLoop reconciler and on the engine Controller.
#[tokio::test(start_paused = true)]
async fn an_access_delivery_follows_its_environment_and_goes_when_it_ends() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 600000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let (place, work) = coder_environment(&daemon, &convoy).await;
    daemon.apply::<AccessDelivery>("at-the-place", delivery(&convoy, &work, &place)).await;
    // The reconciles its creation wakes run while its place and convoy are live, and keep it.
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    assert!(daemon.get::<AccessDelivery>("at-the-place").await.is_some(), "kept while its environment lives");

    assert!(DummyVendor::vanish(daemon.vendor(), &place), "the vendor holds {place}");
    daemon
        .wait_row("Lost", "environment", "", |row| {
            text(row, "resource.name") == place && text(row, "state") == "Gone" && text(row, "ending") == "Lost"
        })
        .await;
    daemon.wait_gone::<AccessDelivery>("at-the-place").await;
}

// #4414: a repository whose leaf slug collides with the convoy's is found by the slug index, so
// the convoy's shared clone is planned at the qualified slug allocation gives it, not at the bare
// leaf the repository would have had alone.
#[tokio::test(start_paused = true)]
async fn a_shared_clone_is_planned_at_the_slug_its_colliding_repository_leaves_it() {
    let daemon = TestDaemon::builder().start().await;
    let convoys = daemon.list::<flotilla_resources::Repository>().await;
    let own = convoys.into_iter().next().expect("the dummy fleet's repository");
    let colliding = flotilla_resources::RepositorySpec::remote("https://elsewhere.example/other/fleet.git").expect("remote");
    daemon.apply::<flotilla_resources::Repository>(&colliding.key().to_string(), colliding.clone()).await;
    daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let clone = daemon.wait_row("the crew's clone", "clone", "", |_| true).await;
    let path = text(&clone, "path");
    let (own_key, colliding_key) = (own.spec.key(), colliding.key());
    let slugs = flotilla_resources::repository_workspace_slugs([(&own_key, &own.spec), (&colliding_key, &colliding)]);
    assert_ne!(slugs[&own_key], "fleet", "the collision qualifies the slug");
    assert!(path.ends_with(&format!("/{}", slugs[&own_key])), "the clone is at {} not {}", slugs[&own_key], path);
}

// #4414: a convoy resolves its change request's address through the forge its repository is on,
// read by host rather than by listing every forge; the dummy forge is declared, so the request is
// found and the convoy lands on its merge.
#[tokio::test(start_paused = true)]
async fn a_convoys_change_request_evidence_finds_its_declared_forge() {
    let daemon = TestDaemon::builder().change_request("merge_after_ms = 1000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon
        .wait("its merged change request", |found: &ResourceObject<ChangeRequest>| {
            found.status.as_ref().expect("status").state.value == Some(ObservedChangeRequestState::Merged)
        })
        .await;
    daemon.wait_convoy_named(&convoy, "the convoy landed on it", in_phase(ConvoyPhase::Landed)).await;
}

// Each convoy's workflow snapshot is its own, though both convoys run the same workflow: a convoy's
// teardown releases its own snapshot and leaves the one admission wrote for the convoy admitted
// beside it, which host occupancy reads that convoy's vessels from.
#[tokio::test(start_paused = true)]
async fn a_teardown_releases_its_own_workflow_snapshot_and_no_other() {
    use flotilla_resources::{WorkflowTemplate, CONVOY_LABEL};
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 5000").start().await;
    let snapshot = |convoy: &ConvoyRead| convoy.launch.admission.as_ref().expect("started").workflow_template.clone().expect("snapshot");
    let first = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let first_snapshot = snapshot(&daemon.convoy(&first).expect("first convoy"));
    daemon.wait_convoy_named(&first, "Landed", in_phase(ConvoyPhase::Landed)).await;
    let second = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let second_snapshot = snapshot(&daemon.convoy(&second).expect("second convoy"));
    assert_ne!(first_snapshot, second_snapshot, "each convoy is admitted with its own snapshot");

    daemon.wait_gone::<WorkflowTemplate>(&first_snapshot).await;
    let kept = daemon.get::<WorkflowTemplate>(&second_snapshot).await.expect("the second convoy's snapshot is kept");
    assert_eq!(kept.metadata.labels.get(CONVOY_LABEL), Some(&second));
    assert!(!kept.spec.vessels.is_empty(), "it names the convoy's vessels");
}

// A crew on its host's own host-direct kind whose terminal session vanishes from its pool is
// relaunched, as a crew in a container is, and its convoy stays live. The dummy crew cannot reach
// a host-direct daemon socket here, so the scenario stops at the relaunched session.
#[tokio::test(start_paused = true)]
async fn a_host_direct_crew_whose_session_vanishes_is_relaunched() {
    let daemon = TestDaemon::builder().host_direct(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let convoy = daemon.dispatch(CrewMix::Coder, &kind).await;
    let running = |row: &Row| text(row, "convoy") == convoy && text(row, "state") == "Realised";
    let first = daemon.wait_row("the coder's session", "terminal_session", "", running).await;
    assert!(daemon.lose_crew(&convoy, "coder"), "the coder's session vanishes from its pool");
    let relaunched = |row: &Row| running(row) && text(row, "resource.name") != text(&first, "resource.name");
    daemon.wait_row("the coder relaunched", "terminal_session", "", relaunched).await;
    assert_eq!(daemon.counts().sessions_launched, 2, "the coder relaunched once: {:?}", daemon.counts());
    let phase = daemon.convoy(&convoy).map(|found| found.phase);
    assert_eq!(phase, Some(ConvoyPhase::Active));
}

// A crew dispatched onto the host-direct kind after its daemon's process restarts launches in the
// same pool the kind's crews ran in before, not in whichever pool the restarted host lists first.
#[tokio::test(start_paused = true)]
async fn a_host_direct_crew_launches_in_the_fleet_pool_after_a_process_restart() {
    let daemon = TestDaemon::builder().host_direct(true).start().await.restart_process().await;
    let kind = host_direct_kind(&daemon).await;
    let convoy = daemon.dispatch(CrewMix::Coder, &kind).await;
    daemon
        .wait_row("the coder's session", "terminal_session", "", |row| text(row, "convoy") == convoy && text(row, "state") == "Realised")
        .await;
    assert_eq!(daemon.counts().sessions_launched, 1, "the coder launched in the fleet's pool: {:?}", daemon.counts());
}

// A role whose choice runs as a feeder of Fearnought (`claude-code:sdk`) is refused at admission
// by a placement whose vessels have no `fearnought`, with the reason; never run in a terminal
// instead.
#[tokio::test(start_paused = true)]
async fn an_sdk_role_on_vessels_without_fearnought_is_refused_with_the_reason() {
    let daemon = TestDaemon::builder().start().await;
    let mut start = flotilla_dummy_fleet::catalog::dispatch("sdk-coder", CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.agent_overrides = vec!["coding=claude-code:opus:sdk".parse().expect("claude-code declares opus and sdk")];
    let refused = daemon.execute(start).await;
    let CommandValue::Error { message } = &refused else { panic!("an sdk role without fearnought was admitted: {refused:?}") };
    assert!(message.contains(&format!("{DUMMY_FULFILMENT_KIND}: uncovered `tool:fearnought`")), "{message}");
    assert_eq!(daemon.counts().environments_provisioned, 0);
}

// #4906: a crew whose Claude Code stops its turn at the account's usage limit reads as a stopped
// turn, idle with the harness's notice and the reset it states, not as work in progress; and the
// notice is stall evidence at once, well inside the three minutes an idle seat is given, so it
// reaches the supervision ladder with the harness's own words. The crew then waits at the
// harness's prompt, as Claude Code did on feta, taking no turn.
#[tokio::test(start_paused = true)]
async fn a_crew_stopped_at_its_usage_limit_stalls_at_once_with_the_harness_notice() {
    const NOTICE: &str = "You've hit your weekly limit · resets Jan 5, 2031, 6pm (UTC)";
    let daemon = TestDaemon::builder().agent(&format!("usage_limit = \"{NOTICE}\"")).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let reading = |set: &ResultSet| -> Option<AgentSessionReading> {
        let row = set.rows.as_convoys()?.iter().find(|row| row.resource.name == convoy)?;
        row.vessels.iter().flat_map(|vessel| &vessel.crew).find_map(|crew| crew.agent_session.clone())
    };
    let stopped = daemon.wait_query(QueryId::Convoys { scope: None }, |set| reading(set).is_some_and(|r| r.stop_notice.is_some())).await;
    let stopped = reading(&stopped).expect("the stopped reading");
    assert_eq!(stopped.activity, Some(AgentActivity::Idle), "{stopped:?}");
    assert_eq!(stopped.activity_cause.as_deref(), Some("StopFailure"), "{stopped:?}");
    assert_eq!(stopped.stop_notice.as_deref(), Some(NOTICE), "{stopped:?}");
    assert_eq!(stopped.stop_resets_at, Some("2031-01-05T18:00:00Z".parse().expect("time")), "{stopped:?}");

    let stalled = daemon.wait_convoy_named(&convoy, "the stall", |found: &ConvoyRead| found.stalled().is_some()).await;
    let stall = stalled.stalled().expect("stalled");
    assert!(stall.evidence.contains(NOTICE), "{stall:?}");
    let since = stopped.activity_since.expect("since");
    assert!(stall.began_at - since < chrono::Duration::seconds(60), "stalled {} after the notice: {stall:?}", stall.began_at - since);
}
