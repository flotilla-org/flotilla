//! The engine's state as its readers and writers meet it (#4662): a read asking for a write's
//! token sees it, a woken controller decides from a view holding what woke it, and two writers of
//! one kind run at once, the store refusing the one whose read moved.

use std::time::Duration;

use flotilla_daemon::runtime::RuntimeOptions;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE, OPERATOR};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, AgentActivity, CommandAction, CrewCommandContext, QueryId, ResultSet, SubjectKind};
use flotilla_resources::{Convoy, ConvoyPhase, FulfilmentKind, ResourceObject};

// Behaviour (#4662): a read that asks for a write's token sees that write, even where the views
// are behind it. A FulfilmentKind written at a reaches b as a's log replicates; while b holds a's
// stream back, a read at b asking for the write's token waits, and once the stream moves on it
// reads the write.
#[tokio::test(start_paused = true)]
async fn a_read_asking_for_a_writes_token_sees_that_write() {
    let (a, b) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"tokens-a\"\n").start(),
        TestDaemon::builder().settings("host_name = \"tokens-b\"\n").start()
    );
    let peering = TestDaemon::link(&a, &b).await;
    peering.hold(&a.home());
    let before = a.written();
    let spec = catalog::cloud_fulfilment_kind();
    a.apply::<FulfilmentKind>("tokened", spec.clone()).await;
    let written = a.written();
    assert_ne!(written, before, "the apply's commit is its token");
    let replica =
        async |daemon: &TestDaemon| daemon.list::<FulfilmentKind>().await.into_iter().find(|kind| kind.metadata.name == "tokened");

    let behind = tokio::time::timeout(Duration::from_secs(30), b.at_least(&written)).await;
    assert!(behind.is_err(), "b's views held a write its stream from a held back");
    assert!(replica(&b).await.is_none(), "b read a write it does not hold");

    peering.release(&a.home());
    b.at_least(&written).await;
    let read = replica(&b).await.expect("the read asking for the write's token holds it");
    assert_eq!(read.spec, spec);
}

// Behaviour (#4662): a controller woken by a write decides from a view that holds it. An operator
// fails the coder's seat; that commit wakes the convoy's controller, which reads the convoy failed
// and ends it. Nothing else wakes it and no resync is near, so it ends the convoy on that first
// wake, before any timer could pass it again.
#[tokio::test(start_paused = true)]
async fn a_woken_controller_decides_from_what_woke_it() {
    let daemon =
        TestDaemon::builder().resync(RuntimeOptions::default().controller_resync_interval).agent("turn_delay_ms = 86400000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon.wait("a launched coder", |_: &ResourceObject<Convoy>| daemon.counts().sessions_launched == 1).await;
    let vessel = daemon.rows("vessels", "").await.into_iter().find(crate::ready_vessel_of(&convoy)).expect("the coder's vessel");
    let fail = CommandAction::CrewFail {
        context: CrewCommandContext {
            namespace: Some(NAMESPACE.into()),
            convoy: Some(convoy.clone()),
            vessel_ref: Some(crate::text(&vessel, "metadata.name").to_owned()),
            role: Some("coder".into()),
            crew_id: None,
        },
        message: "an operator failed the seat".into(),
        force: true,
    };
    assert_eq!(daemon.execute(fail).await, CommandValue::Ok);
    let written = tokio::time::Instant::now();
    let ended = daemon
        .wait("ended by its controller", |found: &ResourceObject<Convoy>| {
            found.metadata.name == convoy && found.status.as_ref().is_some_and(|status| status.finished_at.is_some())
        })
        .await;
    assert!(written.elapsed() < Duration::from_secs(1), "the controller ended the convoy only {:?} after the write", written.elapsed());
    let status = ended.status.expect("status");
    assert_eq!(status.phase, ConvoyPhase::Failed);
    // The controller's reason for the end: the failed seat it read.
    assert!(status.message.as_deref().is_some_and(|message| message.contains("an operator failed the seat")), "{status:?}");
}

// Behaviour (#4662): two writes of one kind run at once, and the store refuses the one whose read
// another moved; it is taken again against what that write left, and both land. Two operators'
// links of one convoy each read the convoy and wait on the store's lock; the first to take it
// writes, the second is refused, then links on top.
#[tokio::test(start_paused = true)]
async fn concurrent_writes_of_one_kind_refuse_the_moved_one_then_both_land() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let link = |issue: u32| {
        daemon.execute(CommandAction::ConvoyLink {
            namespace: Some(NAMESPACE.into()),
            name: convoy.clone(),
            reference: format!("{}:{}#{issue}", catalog::DUMMY_FORGE_ID, catalog::DUMMY_REPOSITORY),
        })
    };
    // The crew's turn has begun, and runs for a day: its launch writes nothing more, so the
    // writers that wait on the hold are the links.
    let working = |set: &ResultSet| {
        let row = set.rows.as_convoys().and_then(|rows| rows.iter().find(|row| row.resource.name == convoy));
        let mut crew = row.into_iter().flat_map(|row| &row.vessels).flat_map(|vessel| &vessel.crew);
        crew.any(|crew| crew.agent_session.as_ref().is_some_and(|session| session.activity == Some(AgentActivity::Working)))
    };
    daemon.wait_query(QueryId::Convoys { scope: None }, working).await;
    let (reads, holds) = (daemon.operator_reads(), daemon.store_load());
    let held = daemon.hold_store();
    let (first, second, ()) = tokio::join!(link(4701), link(4702), held.release_once_waiting(2));
    assert_eq!((first, second), (CommandValue::Ok, CommandValue::Ok));

    let refused = flotilla_store::load_metrics::counts_since(&daemon.operator_reads(), &reads);
    assert!(refused.get("Convoy").is_some_and(|convoy| convoy.refused >= 1), "no link was refused: {refused:?}");
    // Each link took the store's lock to write, and the refused one took it again.
    let writes = daemon.store_load().since(&holds).callers.get(OPERATOR).map(|holds| holds.write.holds);
    assert!(writes >= Some(3), "the operator's writes: {writes:?}");
    let linked = |found: &ResourceObject<Convoy>| {
        let issues: Vec<&str> = found
            .status
            .iter()
            .flat_map(|status| &status.subjects)
            .filter(|linked| linked.subject.kind == SubjectKind::Issue)
            .map(|linked| linked.subject.id.as_str())
            .collect();
        found.metadata.name == convoy && issues.contains(&"4701") && issues.contains(&"4702")
    };
    daemon.wait("both links", linked).await;
}
