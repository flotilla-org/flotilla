//! The engine convoy controller (#3108 C4'): what its home observes of a launch becomes the
//! launch's edges and the home's notes, and the controller writes no status. The convoy here is
//! read as its home would read it, through an engine that records what it is
//! asked; the artifacts and change requests it names are the engine's records at one home.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_crew::convoy::ConvoyReconciler;
use flotilla_engine_convoys_testkit::{workflow, EngineHome};
use flotilla_provisioning_testkit::hosts::HeldHosts;
use flotilla_provisioning_testkit::EngineReads;
use flotilla_resources::{
    address::{artifact_address, record_name, stored_change_request_address},
    artifact::blob_digest_of,
    convoy::engine::{Actor, Delivery, EngineConvoyPath, EngineConvoys, SettlementEvidence, VerdictScope},
    convoy_reads::ConvoyRead,
    convoy_records::{ConvoyEnd, ConvoyNotes, ConvoyRecord, Ending, SeatRecord},
    host_records::{HostFacts, HostRecords},
    promises::{Promise, PromiseKind, PromiseOperation, PromiseSource, PromiseState, Submission},
    Artifact, ArtifactSpec, ChangeRequest, ChangeRequestReviewObservation, ChangeRequestSpec, ChangeRequestStatus, ConvoyPhase, ConvoySpec,
    ExitDeclaration, InputMeta, Observation, ObservedChangeRequestState, VesselRequirement,
};
use flotilla_store::{
    kind_ports::KindKeyed,
    load_metrics::{measure, ReadCounts},
};

use crate::common::{kept, owing_tool, running};

const NAMESPACE: &str = "flotilla";

/// An engine that records what it is asked, holds what it is told to.
#[derive(Default)]
struct Recording {
    holds: bool,
    promises: Mutex<Vec<(String, String, PromiseOperation, Actor)>>,
    /// The engine's change feed, when the test publishes on one.
    changes: Mutex<Option<tokio::sync::broadcast::Sender<String>>>,
    /// The disposition the engine delivered the convoy with, once it has.
    delivered: Option<String>,
    /// How many times the convoy was delivered.
    deliveries: Mutex<usize>,
    /// The log position the engine reports.
    position: BTreeMap<String, u64>,
    /// The evidence each delivery was asked on.
    evidence: Mutex<Vec<SettlementEvidence>>,
    /// Whether the engine finds the evidence moved, and writes nothing.
    moved: bool,
    /// The reasons the convoy was ended as failed with.
    failures: Mutex<Vec<String>>,
    memory: flotilla_resources::convoy_records::ConvoyMemory,
}

#[async_trait]
impl EngineConvoys for Recording {
    fn holds(&self, _: &ConvoyRecord) -> bool {
        self.holds
    }
    async fn reserve(&self, launch_of: &str) -> Result<String, String> {
        Ok(format!("{launch_of}#1"))
    }
    async fn admit_reserved(&self, _: &ConvoyRecord, _: &[flotilla_resources::account_access::PendingBinding]) -> Result<(), String> {
        Ok(())
    }
    async fn promise(&self, _: &ConvoyRecord, vessel: &str, role: &str, operation: &PromiseOperation, actor: Actor) -> Result<(), String> {
        self.promises.lock().expect("promises").push((vessel.into(), role.into(), operation.clone(), actor));
        Ok(())
    }
    async fn reassign(&self, _: &ConvoyRecord, _: (&str, &str), _: (&str, &str), _: &[String]) -> Result<(), String> {
        Ok(())
    }
    async fn keep_by_verdict(&self, _: &ConvoyRecord, _: &VerdictScope, _: &str, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    async fn verdict(&self, _: &ConvoyRecord, _: &str, _: bool, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn position(&self) -> Result<BTreeMap<String, u64>, String> {
        Ok(self.position.clone())
    }
    async fn deliver(&self, _: &ConvoyRecord, _: &str, evidence: &SettlementEvidence) -> Result<Delivery, String> {
        *self.deliveries.lock().expect("deliveries") += 1;
        self.evidence.lock().expect("evidence").push(evidence.clone());
        Ok(if self.moved { Delivery::Moved("a turn was admitted".into()) } else { Delivery::Delivered })
    }
    fn delivered(&self, _: &ConvoyRecord) -> Option<String> {
        self.delivered.clone()
    }
    async fn abandon(&self, _: &ConvoyRecord, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    async fn end_delivered(&self, _: &ConvoyRecord, _: &flotilla_resources::convoy::engine::ConvoyEnder, _: &str) -> Result<(), String> {
        Ok(())
    }
    async fn delete(&self, _: &ConvoyRecord, _: &str) -> Result<std::collections::BTreeSet<String>, String> {
        Ok(Default::default())
    }
    async fn fail(&self, _: &ConvoyRecord, _: &str, reason: &str) -> Result<(), String> {
        self.failures.lock().expect("failures").push(reason.to_owned());
        Ok(())
    }
    fn changes(&self) -> tokio::sync::broadcast::Receiver<String> {
        match self.changes.lock().expect("changes").as_ref() {
            Some(sender) => sender.subscribe(),
            None => tokio::sync::broadcast::channel(1).1,
        }
    }
    fn memory(&self) -> &flotilla_resources::convoy_records::ConvoyMemory {
        &self.memory
    }
    async fn fail_seat(&self, _: &ConvoyRecord, _: &str, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    async fn link(
        &self,
        _: &ConvoyRecord,
        _: &flotilla_protocol::Subject,
        _: flotilla_resources::SubjectDiscoverySource,
        _: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    async fn unlink(&self, _: &ConvoyRecord, _: &flotilla_protocol::Subject, _: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rename(&self, _: &ConvoyRecord, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
}

/// The engine's records at one home, where the artifacts and change requests a pass reads are.
fn store() -> EngineReads {
    EngineReads::open_in("home", NAMESPACE)
}

/// The launch the passes here judge.
const LAUNCH: &str = "c#1";

/// Launch [`LAUNCH`] of a workflow whose one seat, a coder, owes a decision ledger.
fn ledger_launch() -> ConvoyRecord {
    let workflow = workflow(vec![VesselRequirement::builder().name("work".to_string()).crew(vec![owing_tool("coder", "test")]).build()]);
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("w".to_string()).build();
    flotilla_engine_convoys_testkit::convoy(LAUNCH, spec, workflow)
}

/// [`ledger_launch`] running, its coder's ledger artifact published at `store` and not submitted.
async fn ledger_convoy(store: &EngineReads) -> ConvoyRead {
    publish_ledger(&*store.keyed::<Artifact>(), LAUNCH).await;
    running(ledger_launch(), ConvoyNotes::default())
}

/// [`ledger_convoy`], whose coder kept its ledger promise: it is Landing, and with no subject and
/// no checkout its standard exit settles as a claim exit.
async fn landing_convoy(store: &EngineReads) -> ConvoyRead {
    let mut convoy = ledger_convoy(store).await;
    convoy.launch.admission_mut().expect("started").workflow_snapshot.exit = Some(ExitDeclaration::standard_table());
    let landing = running(kept(convoy.launch), ConvoyNotes::default());
    assert_eq!(landing.phase, ConvoyPhase::Landing);
    landing
}

/// Publishes convoy `convoy`'s coder's decision ledger artifact.
async fn publish_ledger(artifacts: &dyn KindKeyed<Artifact>, convoy: &str) {
    let name = record_name(&artifact_address(convoy, "coder", "decision-ledger", convoy).expect("address")).expect("record name");
    artifacts
        .create(
            NAMESPACE,
            &InputMeta::builder().name(name).build(),
            ArtifactSpec::builder()
                .convoy(convoy.to_string())
                .producer("coder".to_string())
                .kind("decision-ledger".to_string())
                .subject(convoy.to_string())
                .digest(blob_digest_of(b"ledger"))
                .size(1)
                .media_type("text/markdown".to_string())
                .expires_at(flotilla_resources::clock::now() + chrono::Duration::days(1))
                .build(),
        )
        .await
        .expect("artifact");
}

/// A home whose engine holds `convoy`'s launch, so a pass reads its vessels by it.
async fn home_of(convoy: &ConvoyRead) -> EngineHome {
    let home = EngineHome::open_in("home", NAMESPACE);
    assert_eq!(home.launch(ledger_launch()).await, convoy.name());
    home
}

/// The engine store reads one pass over the ledger convoy makes, with `others` other convoys'
/// ledgers held.
async fn ledger_pass_reads(others: usize) -> ReadCounts {
    let store = store();
    let convoy = ledger_convoy(&store).await;
    for n in 0..others {
        publish_ledger(&*store.keyed::<Artifact>(), &format!("other-{n}#1")).await;
    }
    let home = home_of(&convoy).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler_messaging(&store, engine, Arc::clone(home.lifecycle()), crate::common::detached_messages());
    let (passed, reads) = measure(reconciler.pass(&convoy)).await;
    passed.expect("prepare");
    reads
}

/// Runs `scenario` with no and with many unrelated records and requires the same result, so its
/// reads stay flat as unrelated records grow; returns the first.
async fn assert_flat_reads<R, Fut>(sizes: [usize; 2], mut scenario: impl FnMut(usize) -> Fut) -> R
where
    R: PartialEq + std::fmt::Debug,
    Fut: std::future::Future<Output = R>,
{
    let first = scenario(sizes[0]).await;
    let second = scenario(sizes[1]).await;
    assert_eq!(first, second, "reads changed with unrelated records, at {sizes:?}");
    first
}

/// No kind is read whole from the engine's stores.
fn no_whole_kind(reads: &ReadCounts) {
    for (kind, counts) in reads {
        assert_eq!(counts.whole_kind, 0, "no whole {kind} read: {reads:#?}");
    }
}

// Behaviour: a pass reads the artifacts its ledger promises name, each by its name, not every
// convoy's artifacts.
#[tokio::test(start_paused = true)]
async fn a_pass_reads_only_its_ledgers_artifacts() {
    let reads = assert_flat_reads([0, 40], ledger_pass_reads).await;
    no_whole_kind(&reads);
}

/// Stores change request `number` of `github.com/org/repo`, merged, under its record name.
async fn publish_merged_change_request(store: &EngineReads, number: u64) {
    let name = record_name(&stored_change_request_address("github.com", "org/repo", number, &[]).expect("address")).expect("record name");
    let requests = store.keyed::<ChangeRequest>();
    let spec = ChangeRequestSpec::builder()
        .service("github.com".into())
        .scope("org/repo".into())
        .number(number)
        .observing_authority("test".into())
        .build();
    let created = requests.create(NAMESPACE, &InputMeta::builder().name(name.clone()).build(), spec).await.expect("change request");
    let status = ChangeRequestStatus {
        failing_checks: Vec::new(),
        state: Observation::known(ObservedChangeRequestState::Merged, flotilla_resources::clock::now()),
        head_sha: Default::default(),
        title: Default::default(),
        author: Default::default(),
        review_decision: Default::default(),
        review_requested_from_owner: Default::default(),
        checks: Default::default(),
        mergeable: Default::default(),
        review: ChangeRequestReviewObservation { actionable_at_head: Default::default() },
    };
    requests.set_status(NAMESPACE, &name, &created.metadata.resource_version, &status).await.expect("status");
}

/// The reads one pass over a convoy whose coder submitted PR 1 makes, and the edges it asked
/// for, with `others` other change requests held.
async fn pr_pass_reads(others: usize) -> (ReadCounts, Vec<(bool, String, String)>) {
    let store = store();
    let mut convoy = ledger_convoy(&store).await;
    convoy.launch.promises.clear();
    submit_pr(&mut convoy, 1);
    publish_merged_change_request(&store, 1).await;
    for number in 0..others as u64 {
        publish_merged_change_request(&store, 100 + number).await;
    }
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let home = home_of(&convoy).await;
    let reconciler = reconciler_messaging(&store, Arc::clone(&engine), Arc::clone(home.lifecycle()), crate::common::detached_messages())
        .with_change_requests(store.keyed::<ChangeRequest>(), std::time::Duration::from_secs(180));
    let (passed, reads) = measure(reconciler.pass(&convoy)).await;
    passed.expect("prepare");
    // The verdicts asked for, without their times.
    let verdicts = engine
        .promises
        .lock()
        .expect("promises")
        .iter()
        .map(|(_, _, operation, _)| match operation {
            PromiseOperation::Verdict { verdict, .. } => (verdict.accepted, verdict.who.clone(), verdict.why.clone()),
            other => panic!("a verdict, not {other:?}"),
        })
        .collect();
    (reads, verdicts)
}

// Behaviour: a pass reads the change requests its promises name, each by its record name, not
// every change request held; the merged PR still becomes the observer's accepting verdict.
#[tokio::test(start_paused = true)]
async fn a_pass_reads_only_its_change_requests() {
    let (reads, verdicts) = assert_flat_reads([0, 40], pr_pass_reads).await;
    no_whole_kind(&reads);
    assert_eq!(verdicts, [(true, "forge".to_string(), "PR merged".to_string())]);
}

// Behaviour (#3108 ruling 1): an abandoned convoy's submitted PR still resolves by the world. Its
// pass reads that change request, noting it so the change request's changes wake the convoy, and
// the merge becomes the observer's accepting verdict.
#[tokio::test(start_paused = true)]
async fn an_abandoned_convoys_merged_pr_is_the_observers_verdict() {
    let store = store();
    let mut convoy = ledger_convoy(&store).await;
    convoy.launch.promises.clear();
    submit_pr(&mut convoy, 1);
    let convoy = ended(convoy.launch, ConvoyEnd::Abandoned { reason: "stopped".into() });
    publish_merged_change_request(&store, 1).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler =
        reconciler(&store, Arc::clone(&engine)).with_change_requests(store.keyed::<ChangeRequest>(), std::time::Duration::from_secs(180));
    reconciler.pass(&convoy).await.expect("prepare");
    let name = record_name(&stored_change_request_address("github.com", "org/repo", 1, &[]).expect("address")).expect("record name");
    assert_eq!(engine.memory.reading(<ChangeRequest as flotilla_resources::Resource>::API_PATHS.kind, &name), [LAUNCH]);
    let calls = engine.promises.lock().expect("promises").clone();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (vessel, role, operation, actor) = &calls[0];
    assert_eq!((vessel.as_str(), role.as_str(), actor), ("work", "coder", &Actor::Observer));
    assert!(
        matches!(operation, PromiseOperation::Verdict { id, verdict, .. } if id == "pr" && verdict.accepted && verdict.who == "forge"),
        "{operation:?}"
    );
}

/// `launch` ended by `end`, as its home reads it.
fn ended(mut launch: ConvoyRecord, end: ConvoyEnd) -> ConvoyRead {
    launch.ended = Some(Ending::Held(end, flotilla_resources::clock::now()));
    running(launch, ConvoyNotes::default())
}

fn reconciler(store: &EngineReads, engine: Arc<Recording>) -> ConvoyReconciler {
    reconciler_on(store, engine, Arc::new(HeldHosts::default()))
}

/// [`reconciler`], reading the hosts its placements chose through `hosts`.
fn reconciler_on(store: &EngineReads, engine: Arc<Recording>, hosts: Arc<dyn HostRecords>) -> ConvoyReconciler {
    let reads = flotilla_provisioning_testkit::EngineFixture::default().reads();
    let path: EngineConvoyPath = engine;
    ConvoyReconciler::new(reads, hosts, path, crate::common::detached_messages(), NAMESPACE).with_artifacts(store.keyed::<Artifact>())
}

/// [`reconciler`], reading the engine's lifecycle readings through `reads` and its messages through
/// `messages`.
fn reconciler_messaging(
    store: &EngineReads,
    engine: Arc<Recording>,
    reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
    messages: flotilla_crew::ports::MessagePath,
) -> ConvoyReconciler {
    let path: EngineConvoyPath = engine;
    ConvoyReconciler::new(reads, Arc::new(HeldHosts::default()), path, messages, NAMESPACE).with_artifacts(store.keyed::<Artifact>())
}

// Behaviour: the observed ledger is the engine's Submit by an observer, and the controller writes
// no status.
#[tokio::test(start_paused = true)]
async fn an_observation_is_the_engines_edge() {
    let store = store();
    let convoy = ledger_convoy(&store).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&store, Arc::clone(&engine));
    reconciler.pass(&convoy).await.expect("prepare");
    let calls = engine.promises.lock().expect("promises").clone();
    assert_eq!(calls.len(), 1);
    let (vessel, role, operation, actor) = &calls[0];
    assert_eq!((vessel.as_str(), role.as_str(), actor), ("work", "coder", &Actor::Observer));
    assert!(matches!(operation, PromiseOperation::Submit { id, .. } if id == "template/decision-ledger"));
}

// Behaviour: an observer edge is written only when the observation changes what the engine
// holds. Once the launch's promise stands where the evidence puts it, further passes over the same
// evidence write nothing.
#[tokio::test(start_paused = true)]
async fn an_unchanged_observation_writes_no_edge() {
    let home = EngineHome::open_in("home", NAMESPACE);
    let launch = home.launch(ledger_launch()).await;
    publish_ledger(&*home.keyed::<Artifact>(), &launch).await;
    let hosts = Arc::new(HeldHosts::default());
    let messages = crate::common::detached_messages();
    let reconciler = ConvoyReconciler::new(Arc::clone(home.lifecycle()), hosts, home.convoys.path(), messages, NAMESPACE)
        .with_artifacts(home.keyed::<Artifact>());
    let mut states = Vec::new();
    let mut versions = Vec::new();
    for _ in 0..4 {
        reconciler.pass(&home.convoy(&launch)).await.expect("prepare");
        let convoy = home.convoy(&launch).launch;
        states.push(convoy.promises["work"]["coder"][0].state);
        versions.push(convoy.version);
    }
    assert_eq!(states, [PromiseState::Submitted, PromiseState::Kept, PromiseState::Kept, PromiseState::Kept]);
    assert!(versions[0] < versions[1], "the verdict is an edge: {versions:?}");
    assert_eq!(versions[1..], [versions[1]; 3], "a pass over what is recorded writes nothing");
}

// Behaviour: a convoy held at another home is that home's to judge: this home asks its engine
// nothing and notes nothing.
#[tokio::test(start_paused = true)]
async fn a_convoy_held_elsewhere_is_left_to_its_home() {
    let store = store();
    let convoy = ledger_convoy(&store).await;
    let engine = Arc::new(Recording::default());
    let reconciler = reconciler(&store, Arc::clone(&engine));
    let outcome = reconciler.pass(&convoy).await.expect("prepare");
    assert!(engine.promises.lock().expect("promises").is_empty());
    assert!(outcome.requeue_after().is_none());
    assert_eq!(engine.memory.get(LAUNCH), Default::default());
}

// Behaviour: a convoy that reads Failed before its launch has ended (a work failed) ends
// Failed on the engine, with the failed seat's reason; once it has ended, its home's notes on it are
// dropped, and it is not ended again.
#[tokio::test(start_paused = true)]
async fn a_failed_work_ends_the_launch_and_an_ended_launch_is_forgotten() {
    let store = store();
    let mut launch = ledger_launch();
    let failed = SeatRecord { failed: Some("coder failed".into()), ..SeatRecord::default() };
    launch.seats = BTreeMap::from([("work".into(), BTreeMap::from([("coder".into(), failed)]))]);
    let convoy = running(launch, ConvoyNotes::default());
    assert_eq!(convoy.phase, ConvoyPhase::Failed);
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&store, Arc::clone(&engine));
    reconciler.pass(&convoy).await.expect("prepare failed");
    assert_eq!(*engine.failures.lock().expect("failures"), ["work work failed: crew coder failed: coder failed"]);

    engine.memory.update(LAUNCH, |notes| notes.branch_subject_scan_error = Some("held".into()));
    let convoy = ended(convoy.launch, ConvoyEnd::Failed { reason: "coder failed".into() });
    reconciler.pass(&convoy).await.expect("prepare ended");
    assert_eq!(engine.failures.lock().expect("failures").len(), 1, "an ended launch is not ended again");
    assert_eq!(engine.memory.get(LAUNCH), Default::default(), "an ended launch's notes are dropped");
}

// Behaviour: a convoy whose placement chose a host that is not ready notes a capacity stall in its
// home's memory, and looks again when the host's heartbeat goes stale: any other change wakes it.
// A sleeping host's wake is its one deadline. Once the host has room the stall is cleared.
// Nothing is written to the convoy.
#[tokio::test(start_paused = true)]
async fn a_capacity_wait_is_a_note() {
    use flotilla_resources::{HostStatus, StallCause};
    let store = store();
    let hosts = Arc::new(HeldHosts::default());
    let slots = |free| host_with_slots("feta", free).status.expect("status");
    let at = |status: HostStatus| HostFacts { status: Some(status), ..host_with_slots("feta", 0) };
    hosts.put(at(HostStatus { ready: false, ..slots(1) }));
    let mut convoy = unleased_convoy(&store, "feta").await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler_on(&store, Arc::clone(&engine), hosts.clone());
    let outcome = reconciler.pass(&convoy).await.expect("prepare unready");
    let silent = std::time::Duration::from_secs(60);
    assert!(outcome.requeue_after().is_some_and(|after| after.abs_diff(silent) < std::time::Duration::from_secs(1)), "{outcome:?}");
    let stall = engine.memory.get(LAUNCH).stalls.about(None).cloned().expect("a capacity stall is noted");
    assert_eq!(stall.cause, Some(StallCause::Capacity));
    assert!(stall.evidence.contains("on host `feta` is unavailable"), "{}", stall.evidence);
    assert!(engine.promises.lock().expect("promises").is_empty(), "a waiting convoy observes nothing yet");

    // The host sleeps for an hour: its wake is the deadline.
    let asleep = HostStatus { sleeping_until: Some(flotilla_resources::clock::now() + chrono::Duration::hours(1)), ..slots(1) };
    hosts.put(at(asleep));
    let prepared = reconciler.pass(&convoy).await.expect("prepare asleep");
    let requeue = prepared.requeue_after().expect("the host's wake");
    assert!(requeue > std::time::Duration::from_secs(59 * 60) && requeue <= std::time::Duration::from_secs(3600), "{requeue:?}");

    // The convoy reads with the note; the host wakes with a free slot.
    convoy.notes = engine.memory.get(LAUNCH);
    hosts.put(at(slots(1)));
    let prepared = reconciler.pass(&convoy).await.expect("prepare free");
    assert!(prepared.requeue_after().is_some_and(|after| after.abs_diff(silent) < std::time::Duration::from_secs(1)), "{prepared:?}");
    assert_eq!(engine.memory.get(LAUNCH).stalls.about(None), None, "the capacity stall is cleared");
}

// Behaviour: a host whose heartbeat has gone stale is what its convoy waits on, said so, and no
// timer is set: hearing from it is told as its change. This home's own host is never silent, so a
// convoy waiting on it sets no timer for that.
#[tokio::test(start_paused = true)]
async fn a_silent_host_is_a_capacity_wait() {
    let store = store();
    let hosts = Arc::new(HeldHosts::default());
    let convoy = unleased_convoy(&store, "feta").await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler_on(&store, Arc::clone(&engine), hosts.clone());
    hosts.put(HostFacts { here: true, ..host_with_slots("feta", 1) });
    assert_eq!(reconciler.pass(&convoy).await.expect("pass").requeue_after(), None, "this home's own host");

    let mut silent = host_with_slots("feta", 1);
    silent.status.as_mut().expect("status").heartbeat_at = Some(flotilla_resources::clock::now() - chrono::Duration::seconds(61));
    hosts.put(silent);
    assert_eq!(reconciler.pass(&convoy).await.expect("pass").requeue_after(), None);
    let stall = engine.memory.get(LAUNCH).stalls.about(None).cloned().expect("a capacity stall is noted");
    assert!(stall.evidence.ends_with("on host `feta` is unavailable (it has gone silent)"), "{}", stall.evidence);
}

// Behaviour: what the placed host's home decides a lease on, as it is held here, tells why it
// refuses the lease: its free space, or its cap filled by leases on it. A convoy with one vessel
// running and another refused waits too, and its running crew is still observed; once the slot is
// free it waits for nothing.
#[tokio::test(start_paused = true)]
async fn a_lease_its_host_refuses_is_a_capacity_wait() {
    let home = EngineHome::open_in("home", NAMESPACE);
    let vessel = |name: &str| VesselRequirement::builder().name(name.to_string()).crew(vec![owing_tool("coder", "test")]).build();
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("w".to_string()).build();
    let mut record = flotilla_engine_convoys_testkit::convoy(LAUNCH, spec, workflow(vec![vessel("work"), vessel("review")]));
    record.admission_mut().expect("started").placement_decision = Some(placement_on("feta"));
    let launch = home.launch(record).await;
    let hosts = Arc::new(HeldHosts::default());
    let messages = crate::common::detached_messages();
    let reconciler = ConvoyReconciler::new(Arc::clone(home.lifecycle()), hosts.clone(), home.convoys.path(), messages, NAMESPACE)
        .with_artifacts(home.keyed::<Artifact>());
    let evidence = || home.convoy(&launch).notes.stalls.about(None).map(|stall| stall.evidence.clone());
    let ssh = || HostFacts {
        connection: flotilla_resources::HostConnection::SshHost { owning_daemon: "kiwi".into(), destination: "crew@feta".into() },
        max_vessels: Some(2),
        ..host_with_slots("feta", 0)
    };

    let mut full_disk = ssh();
    full_disk.status.as_mut().expect("status").below_free_space_floor = Some(true);
    hosts.put(full_disk);
    let pass = reconciler.pass(&home.convoy(&launch)).await.expect("pass");
    assert!(evidence().is_some_and(|why| why.starts_with("placement refused on host `feta`: free space is below")), "{:?}", evidence());
    assert!(pass.requeue_after().is_some(), "it may still go silent");

    hosts.put(ssh());
    reconciler.pass(&home.convoy(&launch)).await.expect("pass");
    assert_eq!(evidence(), None, "there is room for one");

    let vessels = &home.engine.engine.vessels;
    let other = vessels.request("other", "work", "feta");
    vessels.request(&launch, "work", "feta");
    publish_ledger(&*home.keyed::<Artifact>(), &launch).await;
    reconciler.pass(&home.convoy(&launch)).await.expect("pass");
    assert_eq!(evidence().as_deref(), Some("placement refused on host `feta`: all 2 of its vessel slots are leased"));
    assert_eq!(home.convoy(&launch).launch.promises["work"]["coder"][0].state, PromiseState::Submitted, "the running crew is observed");
    assert_eq!(home.convoys.path().memory().reading("Host", "feta"), std::slice::from_ref(&launch));

    let moved = || HostFacts { home: "elsewhere".into(), ..ssh() };
    hosts.put(moved());
    reconciler.pass(&home.convoy(&launch)).await.expect("pass");
    assert_eq!(evidence(), None, "its home counts only the leases it wrote");

    hosts.put(ssh());
    vessels.ready(&other, "env-other");
    vessels.step(&other, flotilla_resources::vessel_records::VesselStep::Lost { reason: "gone".into() });
    reconciler.pass(&home.convoy(&launch)).await.expect("pass");
    assert_eq!(evidence(), None, "the slot is free");
}

// Behaviour: a convoy whose works wait on two hosts says why of each, a line each: one host's wait
// does not hide that the other has gone silent.
#[tokio::test(start_paused = true)]
async fn each_host_a_convoy_waits_on_gives_its_reason() {
    let vessel = |name: &str| VesselRequirement::builder().name(name.to_string()).crew(vec![owing_tool("coder", "test")]).build();
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("w".to_string()).build();
    let mut launch = flotilla_engine_convoys_testkit::convoy(LAUNCH, spec, workflow(vec![vessel("review"), vessel("work")]));
    let admission = launch.admission_mut().expect("started");
    admission.placement_decision = Some(placement_on("feta"));
    let pin = flotilla_resources::VesselPlacementPin { kind_ref: "docker".into(), decision: placement_on("brie") };
    admission.vessel_placements.insert("work".into(), pin);
    let convoy = ConvoyRead::derived(launch, &BTreeMap::new(), &Default::default(), None, true);
    let hosts = Arc::new(HeldHosts::default());
    let changed = |name: &str, change: fn(&mut flotilla_resources::HostStatus)| {
        let mut host = host_with_slots(name, 0);
        change(host.status.as_mut().expect("status"));
        hosts.put(host);
    };
    changed("feta", |status| status.below_free_space_floor = Some(true));
    changed("brie", |status| status.heartbeat_at = Some(flotilla_resources::clock::now() - chrono::Duration::seconds(61)));
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    reconciler_on(&store(), Arc::clone(&engine), hosts.clone()).pass(&convoy).await.expect("pass");
    let stall = engine.memory.get(LAUNCH).stalls.about(None).cloned().expect("a capacity stall is noted");
    let [full, silent] = stall.evidence.lines().collect::<Vec<_>>()[..] else { panic!("two reasons: {}", stall.evidence) };
    assert!(
        full.contains("`feta`: free space is below") && silent.ends_with("`brie` is unavailable (it has gone silent)"),
        "{full} {silent}"
    );
}

/// [`ledger_convoy`] placed on `host`, before its vessel is leased.
async fn unleased_convoy(store: &EngineReads, host: &str) -> ConvoyRead {
    let mut launch = ledger_convoy(store).await.launch;
    launch.admission_mut().expect("started").placement_decision = Some(placement_on(host));
    ConvoyRead::derived(launch, &BTreeMap::new(), &Default::default(), None, true)
}

/// A docker placement on `host`, as admission records it.
fn placement_on(host: &str) -> flotilla_protocol::PlacementDecision {
    use flotilla_protocol::{CanonicalHostId, FulfilmentAllocation, FulfilmentAllocationCandidate, PlacementDecision, PlacementTargetHost};
    PlacementDecision {
        provider_instance: None,
        provider_workspace_root: None,
        provider_storage_host: None,
        provider_capture: None,
        kind: "docker".into(),
        target_host: PlacementTargetHost { reference: CanonicalHostId::resolved(host), display_name: host.into() },
        minimal_alternatives: Vec::new(),
        escalation_reason: None,
        refused_candidates: Vec::new(),
        viable_not_selected: Vec::new(),
        allocation: Some(FulfilmentAllocation {
            chosen_kind: "docker".into(),
            reservation_reason: None,
            candidates: vec![FulfilmentAllocationCandidate {
                kind: "docker".into(),
                host: host.into(),
                cost_class: "owned_idle".into(),
                host_ready: true,
                sleeping_until: None,
                free_vessel_slots: Some(0),
                max_vessels: None,
                single_tenant: false,
                reserved_for_platform: false,
                minimal: true,
                available: false,
            }],
        }),
    }
}

/// Host `name`, ready, with `free` docker vessel slots.
fn host_with_slots(name: &str, free: u32) -> HostFacts {
    use flotilla_resources::{FulfilmentFacts, HostConnection, HostStatus};
    let status = HostStatus {
        ready: true,
        heartbeat_at: Some(flotilla_resources::clock::now()),
        below_free_space_floor: Some(false),
        fulfilment_facts: BTreeMap::from([(
            "docker".to_string(),
            FulfilmentFacts { free_vessel_slots: Some(free), observed_at: flotilla_resources::clock::now(), ..Default::default() },
        )]),
        ..Default::default()
    };
    HostFacts {
        name: name.into(),
        connection: HostConnection::Daemon,
        max_vessels: None,
        units: BTreeMap::new(),
        home: "home".into(),
        here: false,
        status: Some(status),
    }
}

// Behaviour: a convoy with no vessel yet notes in its home's memory the host it was placed on, so
// that host's changes wake it, ready or not: a host with room may yet fill before it leases one.
#[tokio::test(start_paused = true)]
async fn a_capacity_wait_notes_the_host_it_waits_on() {
    let store = store();
    let hosts = Arc::new(HeldHosts::default());
    let unready = host_with_slots("feta", 1);
    hosts.put(HostFacts { status: unready.status.map(|status| flotilla_resources::HostStatus { ready: false, ..status }), ..unready });
    let mut convoy = unleased_convoy(&store, "feta").await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler_on(&store, Arc::clone(&engine), hosts.clone());

    reconciler.pass(&convoy).await.expect("prepare unready");
    assert!(engine.memory.get(LAUNCH).waits_for_capacity());
    assert_eq!(engine.memory.reading("Host", "feta"), [LAUNCH]);

    // The convoy reads with the note; the host is ready.
    convoy.notes = engine.memory.get(LAUNCH);
    hosts.put(host_with_slots("feta", 1));
    reconciler.pass(&convoy).await.expect("prepare ready");
    assert!(!engine.memory.get(LAUNCH).waits_for_capacity());
    assert_eq!(engine.memory.reading("Host", "feta"), [LAUNCH], "its vessel is not leased yet");
}

fn change_request_name(number: u64) -> String {
    record_name(&stored_change_request_address("github.com", "org/repo", number, &[]).expect("address")).expect("record name")
}

/// The record name of convoy `convoy`'s coder's decision ledger slot.
fn ledger_name(convoy: &str) -> String {
    record_name(&artifact_address(convoy, "coder", "decision-ledger", convoy).expect("address")).expect("record name")
}

/// [`ledger_convoy`], whose coder has also submitted PR `number`.
async fn pr_ledger_convoy(store: &EngineReads, number: u64) -> ConvoyRead {
    let mut convoy = ledger_convoy(store).await;
    submit_pr(&mut convoy, number);
    convoy
}

/// The coder of `convoy` submits PR `number`.
fn submit_pr(convoy: &mut ConvoyRead, number: u64) {
    let submission = Submission {
        reference: format!("cr/github.com/org/repo/{number}"),
        metadata: BTreeMap::new(),
        submitted_at: Some(flotilla_resources::clock::now()),
        verdict: None,
    };
    let promise = Promise {
        id: "pr".into(),
        vessel: "work".into(),
        role: "coder".into(),
        source: PromiseSource::Crew,
        kind: PromiseKind::Pr,
        state: PromiseState::Submitted,
        retraction_reason: None,
        submissions: vec![submission],
    };
    convoy.launch.promises.entry("work".into()).or_default().entry("coder".into()).or_default().push(promise);
}

// Behaviour: a pass notes in its home's memory the evidence records it reads, the change request
// its PR promise names and the artifact its ledger promise names, and an ended convoy reads none.
#[tokio::test(start_paused = true)]
async fn a_pass_notes_the_evidence_it_reads() {
    let store = store();
    let mut convoy = pr_ledger_convoy(&store, 1).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler =
        reconciler(&store, Arc::clone(&engine)).with_change_requests(store.keyed::<ChangeRequest>(), std::time::Duration::from_secs(180));
    reconciler.pass(&convoy).await.expect("prepare");
    assert_eq!(engine.memory.reading("ChangeRequest", &change_request_name(1)), [LAUNCH]);
    assert_eq!(engine.memory.reading("Artifact", &ledger_name(LAUNCH)), [LAUNCH]);

    convoy.phase = ConvoyPhase::Failed;
    reconciler.pass(&convoy).await.expect("prepare");
    assert!(engine.memory.reading("ChangeRequest", &change_request_name(1)).is_empty(), "an ended convoy reads no evidence");
    assert!(engine.memory.reading("Artifact", &ledger_name(LAUNCH)).is_empty(), "an ended convoy reads no evidence");
}

// Behaviour: a pass notes the names it looks up, found or not, so a change request or ledger
// artifact created later under one of them wakes the convoy, and a convoy that read other records
// is not woken. A ledger's artifact is looked up by its slot's record name (convoy, role, kind
// and subject), so an artifact the convoy has never seen reaches it under that name.
#[tokio::test(start_paused = true)]
async fn a_pass_notes_the_records_it_looked_for_and_found_none() {
    let store = store();
    // The convoy's ledger is published at a store of its own, so neither its ledger nor its PR
    // exists where the pass looks.
    let convoy = pr_ledger_convoy(&self::store(), 1).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    engine.memory.note_evidence("unrelated", "ChangeRequest", [change_request_name(2)].into());
    engine.memory.note_evidence("unrelated", "Artifact", [ledger_name("unrelated")].into());
    let reconciler =
        reconciler(&store, Arc::clone(&engine)).with_change_requests(store.keyed::<ChangeRequest>(), std::time::Duration::from_secs(180));
    reconciler.pass(&convoy).await.expect("prepare");
    assert!(engine.promises.lock().expect("promises").is_empty(), "the pass found nothing to observe");
    assert_eq!(engine.memory.reading("ChangeRequest", &change_request_name(1)), [LAUNCH], "the PR the convoy looked for wakes it alone");
    assert_eq!(engine.memory.reading("Artifact", &ledger_name(LAUNCH)), [LAUNCH], "the ledger the convoy looked for wakes it alone");
}

// Behaviour: after a restart the home's memory is empty, so a change before a convoy's first
// pass wakes nothing; that pass, which the controller queues for every convoy from its initial
// listing (store-testkit controller_loop_reconciles_existing_primary_objects_from_initial_list),
// reads the change, and notes the record so the next change wakes it.
#[tokio::test(start_paused = true)]
async fn after_a_restart_the_first_pass_reads_what_changed_before_it() {
    let store = store();
    // Only the PR promise, so the pass's one observation is its verdict.
    let mut convoy = ledger_convoy(&store).await;
    convoy.launch.promises.clear();
    submit_pr(&mut convoy, 1);
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    publish_merged_change_request(&store, 1).await;
    assert!(engine.memory.reading("ChangeRequest", &change_request_name(1)).is_empty(), "nothing is noted before the first pass");

    let reconciler =
        reconciler(&store, Arc::clone(&engine)).with_change_requests(store.keyed::<ChangeRequest>(), std::time::Duration::from_secs(180));
    reconciler.pass(&convoy).await.expect("prepare");
    let verdicts = engine
        .promises
        .lock()
        .expect("promises")
        .iter()
        .filter_map(|(_, _, operation, _)| match operation {
            PromiseOperation::Verdict { verdict, .. } => Some((verdict.accepted, verdict.why.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(verdicts, [(true, "PR merged".to_string())], "the first pass reads the merge that came before it");
    assert_eq!(engine.memory.reading("ChangeRequest", &change_request_name(1)), [LAUNCH]);
}

/// The Forge port with no forge declared, or a refusal to read any while `failing`.
#[derive(Debug, Default)]
struct Forges {
    failing: std::sync::atomic::AtomicBool,
}

impl Forges {
    fn read(&self) -> Result<(), String> {
        if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("the forges are unreadable".into());
        }
        Ok(())
    }
}

#[async_trait]
impl flotilla_resources::forge_records::ForgeRecords for Forges {
    async fn forge(&self, _: &str) -> Result<Option<flotilla_resources::ForgeSpec>, String> {
        self.read().map(|()| None)
    }
    async fn at_service_url(&self, _: &str) -> Result<Option<flotilla_resources::ForgeSpec>, String> {
        self.read().map(|()| None)
    }
    async fn changes(&self) -> Result<futures::stream::BoxStream<'_, Result<flotilla_resources::ForgeSpec, String>>, String> {
        Ok(futures::StreamExt::boxed(futures::stream::pending()))
    }
}

// Behaviour: a convoy whose pass fails before it has noted which change requests it reads, and
// that no earlier pass noted, is woken by any change request, as every open convoy once was; a
// pass that completes notes only the ones it reads, and a later failing pass keeps that note.
#[tokio::test(start_paused = true)]
async fn a_convoy_failing_before_its_first_note_is_woken_by_any_change_request() {
    let store = store();
    let forges = Arc::new(Forges { failing: true.into() });
    let mut convoy = ledger_convoy(&store).await;
    convoy.launch.promises.clear();
    submit_pr(&mut convoy, 1);
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&store, Arc::clone(&engine))
        .with_change_requests(store.keyed::<ChangeRequest>(), std::time::Duration::from_secs(180))
        .with_forges(Arc::clone(&forges) as Arc<dyn flotilla_resources::forge_records::ForgeRecords>);

    reconciler.pass(&convoy).await.expect_err("the forges are unreadable");
    assert_eq!(
        engine.memory.reading("ChangeRequest", &change_request_name(2)),
        [LAUNCH],
        "an unrelated change request wakes the failing convoy"
    );

    forges.failing.store(false, std::sync::atomic::Ordering::SeqCst);
    reconciler.pass(&convoy).await.expect("prepare");
    assert!(engine.memory.reading("ChangeRequest", &change_request_name(3)).is_empty(), "a completed pass reads only its own");
    assert_eq!(engine.memory.reading("ChangeRequest", &change_request_name(1)), [LAUNCH]);

    forges.failing.store(true, std::sync::atomic::Ordering::SeqCst);
    reconciler.pass(&convoy).await.expect_err("the forges are unreadable");
    assert!(engine.memory.reading("ChangeRequest", &change_request_name(3)).is_empty(), "a failed pass keeps the last note");
    assert_eq!(engine.memory.reading("ChangeRequest", &change_request_name(1)), [LAUNCH]);
}

/// The engine Message path's one answer the hold reads: until when the crew's
/// undelivered turn holds delivery. The convoy reconciler asks it nothing else.
struct Turns {
    held_until: Option<chrono::DateTime<chrono::Utc>>,
    inbox: Option<flotilla_address::Address>,
}

#[async_trait]
impl flotilla_messaging::EngineMessages for Turns {
    async fn unread_seats(
        &self,
        _namespace: &str,
        _receivers: &[String],
    ) -> Result<BTreeMap<String, String>, flotilla_resources::ResourceError> {
        Ok(BTreeMap::new())
    }

    async fn holds(&self, _: &flotilla_address::Address, _: &str) -> Result<bool, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler reads no message by name")
    }
    async fn admitted(
        &self,
        _: &flotilla_address::Address,
        _: &str,
    ) -> Result<Option<flotilla_messaging::AdmittedMessage>, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler reads no message views")
    }
    async fn open_superseded(&self, _: &flotilla_messaging::Intent) -> Result<Option<String>, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler reads no message views")
    }
    async fn undelivered_from(
        &self,
        _: &flotilla_messaging::Intent,
    ) -> Result<Option<flotilla_messaging::SentMessage>, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler reads no message views")
    }
    async fn awaited_reply_from(
        &self,
        _: &flotilla_address::Address,
        _: &flotilla_address::Address,
        _: &[flotilla_address::Address],
    ) -> Result<Option<String>, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler reads no message views")
    }
    async fn fleet_role(&self, _: &str, _: &str) -> Result<flotilla_address::Address, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler sends nothing")
    }
    async fn person(&self, _: &str, _: &str, _: Option<&str>) -> Result<flotilla_address::Address, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler sends nothing")
    }
    async fn queued_briefs(
        &self,
        _: &str,
        _: &[String],
    ) -> Result<Vec<flotilla_messaging::SentMessage>, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler reads no message views")
    }
    async fn latest_guidance(
        &self,
        _: &str,
        _: &str,
        _: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Option<flotilla_messaging::SeatMessage>, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler reads no message views")
    }
    async fn seat_standings(
        &self,
        _: &str,
        _: &[String],
        _: &[(String, String)],
    ) -> Result<Vec<flotilla_messaging::SeatMessage>, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler reads no message views")
    }
    async fn sent_messages(
        &self,
        _: &str,
        _: &[(String, String)],
    ) -> Result<Vec<flotilla_messaging::SentMessage>, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler reads no message views")
    }
    async fn admit(
        &self,
        _: &str,
        _: &flotilla_messaging::Intent,
    ) -> Result<flotilla_messaging::Admitted, flotilla_resources::ResourceError> {
        unreachable!("the convoy reconciler admits nothing")
    }
    async fn resolve_in_reply_to(&self, _: &flotilla_messaging::Intent) -> flotilla_messaging::MessageResolution {
        unreachable!("the convoy reconciler links no replies")
    }
    async fn withdraw(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), String> {
        unreachable!("the convoy reconciler withdraws nothing")
    }
    fn home(&self) -> String {
        "home-a".into()
    }
    async fn await_reply(
        &self,
        _: &str,
        _: &str,
        _: &flotilla_messaging::Intent,
        _: &str,
        _: &str,
        _: Option<&flotilla_messaging::StallOf>,
    ) -> Result<bool, String> {
        unreachable!("the convoy reconciler records no replies")
    }
    async fn end_stalls(&self, _: &str, _: &[String], _: &[String], _: &str) -> Result<Vec<String>, String> {
        unreachable!("the convoy reconciler ends no stalls")
    }
    async fn delivery_hold(&self, namespace: &str, receiver: &str) -> Result<flotilla_messaging::DeliveryHold, String> {
        assert_eq!((namespace, receiver), (NAMESPACE, "flotilla/c#1/work/coder"));
        Ok(flotilla_messaging::DeliveryHold { inbox: self.inbox.clone(), until: self.held_until })
    }
    async fn delivery_wait(&self, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, flotilla_resources::ResourceError> {
        Ok(Box::pin(futures::stream::pending()))
    }
    fn inbox_changes(
        &self,
    ) -> Result<futures::stream::BoxStream<'static, flotilla_messaging::InboxChange>, flotilla_resources::ResourceError> {
        Ok(Box::pin(futures::stream::pending()))
    }
    fn charter_notices(self: Arc<Self>, namespace: &str) -> Box<dyn flotilla_messaging::CharterNotices> {
        Box::new(NoCharterNotices(namespace.to_owned()))
    }
}

/// These tests apply no charter revision, so no pass reaches a notice: one refuses.
struct NoCharterNotices(String);

#[async_trait::async_trait]
impl flotilla_messaging::CharterNotices for NoCharterNotices {
    fn namespace(&self) -> &str {
        &self.0
    }
    fn pass(&self) -> Arc<tokio::sync::Mutex<()>> {
        Arc::default()
    }
    async fn sender(&self) -> Result<Option<flotilla_address::Address>, flotilla_resources::ResourceError> {
        Ok(Some("fleet:lab/role:fleet-store".parse().expect("the fleet-store role")))
    }
    async fn existing(&self, _: &flotilla_address::Address, _: &str) -> Result<bool, flotilla_resources::ResourceError> {
        Err(flotilla_resources::ResourceError::invalid("these tests admit no charter notice"))
    }
    async fn admit(&self, _: &str, _: &flotilla_messaging::Intent) -> Result<(), flotilla_resources::ResourceError> {
        Err(flotilla_resources::ResourceError::invalid("these tests admit no charter notice"))
    }
}

// Behaviour (#3894): a landing convoy is delivered only once no turn to a live crew session is
// undelivered; while one is, delivery holds, noted in its home's memory so a Message change wakes
// it, with the hold's end as its one deadline. The engine's reading of the session's launch
// decides whether it is live.
#[tokio::test(start_paused = true)]
async fn an_undelivered_turn_holds_delivery() {
    use flotilla_provisioning_testkit::{EngineFixture, TerminalsFixture};
    for (awaiting, live) in [(true, true), (false, true), (true, false)] {
        let store = store();
        let convoy = landing_convoy(&store).await;
        // The session's holder is the work's engine launch, which names its convoy and work.
        let engine = EngineFixture::default();
        let holder = engine.vessels.request(LAUNCH, "work", "home");
        let fixture = engine.terminals;
        let mut request = TerminalsFixture::agent(&holder, "coder", "env");
        request.session = "coder-session".into();
        let launch = fixture.request(&request);
        fixture.ready(&launch, "sid", &Default::default());
        if !live {
            fixture.release(&launch);
        }
        let held_until = awaiting.then(|| flotilla_resources::clock::now() + chrono::Duration::minutes(5));
        let messages: flotilla_crew::ports::MessagePath = Arc::new(Turns { held_until, inbox: None });
        let engine = Arc::new(Recording { holds: true, ..Default::default() });
        let reconciler = reconciler_messaging(&store, Arc::clone(&engine), fixture.reads.clone(), messages);
        let outcome = reconciler.pass(&convoy).await.expect("prepare");
        let delivered = *engine.deliveries.lock().expect("deliveries") == 1;
        assert_eq!(delivered, !(awaiting && live), "awaiting {awaiting}, live {live}");
        let noted = engine.memory.get(LAUNCH).delivery_held_until;
        if awaiting && live {
            let requeue = outcome.requeue_after().expect("the hold's end");
            assert!(requeue > std::time::Duration::from_secs(4 * 60) && requeue <= std::time::Duration::from_secs(5 * 60), "{requeue:?}");
            assert_eq!(noted, held_until, "the hold is noted for a Message change to wake");
        } else {
            assert_eq!(outcome.requeue_after(), None);
            assert_eq!(noted, None);
        }
    }
}

// Behaviour: a landing convoy is delivered on what settlement read after the engine's log
// position, its crews' inboxes among it, so the engine can refuse delivery when any of it was written
// since. A refused delivery is judged again at once, on what is there then.
#[tokio::test(start_paused = true)]
async fn delivery_is_asked_on_the_evidence_settlement_read() {
    let inbox: flotilla_address::Address = "fleet:lab/role:coder".parse().expect("inbox");
    for moved in [false, true] {
        let store = store();
        let convoy = landing_convoy(&store).await;
        let messages: flotilla_crew::ports::MessagePath = Arc::new(Turns { held_until: None, inbox: Some(inbox.clone()) });
        let position = BTreeMap::from([("home-a".to_owned(), 7)]);
        let engine = Arc::new(Recording { holds: true, position: position.clone(), moved, ..Default::default() });
        let reads = flotilla_provisioning_testkit::EngineFixture::default().reads();
        let reconciler = reconciler_messaging(&store, Arc::clone(&engine), reads, messages);
        let outcome = reconciler.pass(&convoy).await.expect("prepare");
        let asked = engine.evidence.lock().expect("evidence").clone();
        assert_eq!(asked, [SettlementEvidence { inboxes: [inbox.to_string()].into(), ..SettlementEvidence::after(position) }]);
        let again = moved.then_some(std::time::Duration::ZERO);
        assert_eq!(outcome.requeue_after(), again, "moved {moved}");
    }
}

/// A clock that moves a millisecond on with every reading, as a real one moves between reads.
struct TickingClock(std::sync::atomic::AtomicI64);

impl flotilla_resources::Clock for TickingClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::UNIX_EPOCH
            + chrono::Duration::days(20_000)
            + chrono::Duration::milliseconds(self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
    }
}

// Behaviour: a landing convoy whose change request this home observes settles on what it reads.
// That observation is confirmed as it is read, so the pass ages it against a clock read after the
// read: a request closed unmerged, whose state can still change and so can age, settles the
// convoy, never reading as stale.
#[tokio::test(start_paused = true)]
async fn a_closed_change_request_this_home_observes_settles_landing() {
    let clock: Arc<dyn flotilla_resources::Clock> = Arc::new(TickingClock(Default::default()));
    let observed = EngineReads::open_with("home-a", NAMESPACE, Arc::clone(&clock));
    let requests = observed.keyed::<ChangeRequest>();
    let name = change_request_name(7);
    let spec = ChangeRequestSpec::builder()
        .service("github.com".into())
        .scope("org/repo".into())
        .number(7)
        .observing_authority("home-a".into())
        .build();
    let created = requests.create(NAMESPACE, &InputMeta::builder().name(name.clone()).build(), spec).await.expect("change request");
    let status = ChangeRequestStatus {
        failing_checks: Vec::new(),
        state: Observation::known(ObservedChangeRequestState::Closed, clock.now()),
        head_sha: Default::default(),
        title: Default::default(),
        author: Default::default(),
        review_decision: Default::default(),
        review_requested_from_owner: Default::default(),
        checks: Default::default(),
        mergeable: Default::default(),
        review: ChangeRequestReviewObservation { actionable_at_head: Default::default() },
    };
    requests.set_status(NAMESPACE, &name, &created.metadata.resource_version, &status).await.expect("closed");

    let store = store();
    let mut convoy = landing_convoy(&store).await;
    convoy.launch.admission_mut().expect("started").subjects = vec![flotilla_resources::DeclaredSubject {
        subject: flotilla_protocol::Subject {
            kind: flotilla_protocol::SubjectKind::ChangeRequest,
            source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "org/repo".into() },
            id: "7".into(),
        },
        relationship: flotilla_protocol::Relationship::Produces,
        issue: None,
        change_request: None,
    }];
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&store, Arc::clone(&engine))
        .with_change_requests(observed.keyed::<ChangeRequest>(), std::time::Duration::from_secs(180))
        .with_clock(clock);
    reconciler.pass(&convoy).await.expect("prepare");
    assert_eq!(*engine.deliveries.lock().expect("deliveries"), 1, "the closed request settles the convoy");
}
