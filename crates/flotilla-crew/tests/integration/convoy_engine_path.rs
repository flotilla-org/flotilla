//! The engine convoy controller (#3108 C4'): what its home observes of a launch becomes the
//! launch's edges and the home's notes, and the controller writes no status. The convoy here is
//! a stored object standing in for the launch's view, read through an engine that records what
//! it is asked.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_crew::convoy::ConvoyReconciler;
use flotilla_provisioning_testkit::hosts::HeldHosts;
use flotilla_resources::{
    address::{artifact_address, record_name, stored_change_request_address},
    artifact::blob_digest_of,
    convoy::engine::{Actor, Delivery, EngineConvoyPath, EngineConvoys, OldPromises, SettlementEvidence, VerdictScope},
    host_records::{HostFacts, HostRecords},
    promises::{self, PromiseKind, PromiseOperation, PromiseSource, PromiseState, Submission},
    Artifact, ArtifactSpec, ChangeRequest, ChangeRequestReviewObservation, ChangeRequestSpec, ChangeRequestStatus, Convoy, ConvoyPhase,
    ConvoySpec, ConvoyStatus, CrewSource, CrewSpec, CrewWorkPhase, CrewWorkState, InputMeta, Observation, ObservedChangeRequestState,
    ResourceObject, VesselRequirement, WorkflowSnapshot,
};
use flotilla_store::ResourceBackend;
use flotilla_store_memory::InMemoryBackend;
use flotilla_store_testkit::{assert_flat_reads, ReadCountsBackendExt, ReadOperation, ReadSnapshot, ReadTally};

const NAMESPACE: &str = "flotilla";

/// An engine that records what it is asked, holds what it is told to.
#[derive(Default)]
struct Recording {
    holds: bool,
    promises: Mutex<Vec<(String, String, PromiseOperation, Actor)>>,
    views: Mutex<usize>,
    /// The engine's change feed, when the test publishes on one.
    changes: Mutex<Option<tokio::sync::broadcast::Sender<String>>>,
    /// The promises the engine holds, once handed over from the stored status.
    held: Option<OldPromises>,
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
    fn holds(&self, _: &ResourceObject<Convoy>) -> bool {
        self.holds
    }
    async fn reserve(&self, launch_of: &str) -> Result<String, String> {
        Ok(format!("{launch_of}#1"))
    }
    async fn admit_reserved(&self, _: &ResourceObject<Convoy>) -> Result<(), String> {
        Ok(())
    }
    async fn promise(
        &self,
        _: &ResourceObject<Convoy>,
        vessel: &str,
        role: &str,
        operation: &PromiseOperation,
        actor: Actor,
    ) -> Result<(), String> {
        self.promises.lock().expect("promises").push((vessel.into(), role.into(), operation.clone(), actor));
        Ok(())
    }
    async fn reassign(&self, _: &ResourceObject<Convoy>, _: (&str, &str), _: (&str, &str), _: &[String]) -> Result<(), String> {
        Ok(())
    }
    async fn keep_by_verdict(&self, _: &ResourceObject<Convoy>, _: &VerdictScope, _: &str, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    async fn verdict(&self, _: &ResourceObject<Convoy>, _: &str, _: bool, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn position(&self) -> Result<BTreeMap<String, u64>, String> {
        Ok(self.position.clone())
    }
    async fn deliver(&self, _: &ResourceObject<Convoy>, _: &str, evidence: &SettlementEvidence) -> Result<Delivery, String> {
        *self.deliveries.lock().expect("deliveries") += 1;
        self.evidence.lock().expect("evidence").push(evidence.clone());
        Ok(if self.moved { Delivery::Moved("a turn was admitted".into()) } else { Delivery::Delivered })
    }
    fn delivered(&self, _: &ResourceObject<Convoy>) -> Option<String> {
        self.delivered.clone()
    }
    async fn abandon(&self, _: &ResourceObject<Convoy>, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    async fn delete(&self, _: &ResourceObject<Convoy>, _: &str, _: Option<&str>) -> Result<std::collections::BTreeSet<String>, String> {
        Ok(Default::default())
    }
    async fn fail(&self, _: &ResourceObject<Convoy>, _: &str, reason: &str) -> Result<(), String> {
        self.failures.lock().expect("failures").push(reason.to_owned());
        Ok(())
    }
    fn promises(&self, convoy: &ResourceObject<Convoy>, _: Option<&str>) -> Result<Option<OldPromises>, String> {
        *self.views.lock().expect("views") += 1;
        // The engine's view: the promises handed to it, else the stored promises as they are.
        Ok(self
            .holds
            .then(|| self.held.clone().unwrap_or_else(|| convoy.status.as_ref().map(|status| status.promises.clone()).unwrap_or_default())))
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
    async fn fail_seat(&self, _: &ResourceObject<Convoy>, _: &str, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    async fn link(
        &self,
        _: &ResourceObject<Convoy>,
        _: &flotilla_protocol::Subject,
        _: flotilla_resources::SubjectDiscoverySource,
        _: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    async fn unlink(&self, _: &ResourceObject<Convoy>, _: &flotilla_protocol::Subject, _: &str) -> Result<(), String> {
        Ok(())
    }
}

/// A Working coder holding an Open decision-ledger promise, and the ledger
/// artifact it names: the old observer submits it.
async fn ledger_convoy(backend: &ResourceBackend) -> ResourceObject<Convoy> {
    let crew = CrewSpec::builder().role("coder".to_string()).source(CrewSource::Tool { command: "test".into() }).build();
    let mut status = ConvoyStatus {
        phase: ConvoyPhase::Active,
        workflow_snapshot: Some(WorkflowSnapshot {
            cascade: None,
            exit: None,
            turn_delivery: Default::default(),
            stall_nudges: Default::default(),
            supervision: None,
            vessels: vec![VesselRequirement::builder().name("work".to_string()).crew(vec![crew]).build()],
        }),
        crew_work: BTreeMap::from([(
            "work".to_string(),
            BTreeMap::from([("coder".to_string(), CrewWorkState::builder().phase(CrewWorkPhase::Working).build())]),
        )]),
        ..Default::default()
    };
    let declare = PromiseOperation::Declare {
        id: "template/decision-ledger".into(),
        kind: PromiseKind::DecisionLedger,
        source: PromiseSource::Template,
    };
    promises::apply(&mut status, "work", "coder", &declare);
    let convoys = backend.clone().using::<Convoy>(NAMESPACE);
    let created = convoys
        .create(
            &InputMeta::builder().name("c".to_string()).build(),
            &ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("w".to_string()).build(),
        )
        .await
        .expect("convoy");
    publish_ledger(backend, "c").await;
    convoys.update_status("c", &created.metadata.resource_version, &status).await.expect("status")
}

/// Publishes convoy `convoy`'s coder's decision ledger artifact.
async fn publish_ledger(backend: &ResourceBackend, convoy: &str) {
    let name = record_name(&artifact_address(convoy, "coder", "decision-ledger", convoy).expect("address")).expect("record name");
    backend
        .clone()
        .using::<Artifact>(NAMESPACE)
        .create(
            &InputMeta::builder().name(name).build(),
            &ArtifactSpec::builder()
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

/// The reads one pass over the ledger convoy makes, with `others` other convoys' ledgers held.
async fn ledger_pass_reads(others: usize) -> ReadSnapshot {
    let backend = ResourceBackend::new(InMemoryBackend::default()).with_read_counts();
    let convoy = ledger_convoy(&backend).await;
    for n in 0..others {
        publish_ledger(&backend, &format!("other-{n}")).await;
    }
    let reconciler = reconciler(&backend, Arc::new(Recording { holds: true, ..Default::default() }));
    let before = backend.read_snapshot();
    reconciler.pass(&convoy).await.expect("prepare");
    backend.read_snapshot().since(&before)
}

// Behaviour: a pass reads the artifacts its ledger promises name, each by its name, not every
// convoy's artifacts.
#[tokio::test(start_paused = true)]
async fn a_pass_reads_only_its_ledgers_artifacts() {
    let reads = assert_flat_reads([0, 40], ledger_pass_reads).await;
    assert_eq!(reads.calls("Artifact", ReadOperation::List), 0, "{reads}");
    assert_eq!(reads.objects("Artifact", ReadOperation::Get), 1, "{reads}");
}

/// Stores change request `number` of `github.com/org/repo`, merged, under its record name.
async fn publish_merged_change_request(backend: &ResourceBackend, number: u64) {
    let name = record_name(&stored_change_request_address("github.com", "org/repo", number, &[]).expect("address")).expect("record name");
    let requests = backend.clone().using::<ChangeRequest>(NAMESPACE);
    let spec = ChangeRequestSpec::builder()
        .service("github.com".into())
        .scope("org/repo".into())
        .number(number)
        .observing_authority("test".into())
        .build();
    let created = requests.create(&InputMeta::builder().name(name.clone()).build(), &spec).await.expect("change request");
    let status = ChangeRequestStatus {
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
    requests.update_status(&name, &created.metadata.resource_version, &status).await.expect("status");
}

/// The reads one pass over a convoy whose coder submitted PR 1 makes, and the edges it asked
/// for, with `others` other change requests held.
async fn pr_pass_reads(others: usize) -> (ReadSnapshot, Vec<(bool, String, String)>) {
    let backend = ResourceBackend::new(InMemoryBackend::default()).with_read_counts();
    let mut convoy = ledger_convoy(&backend).await;
    let status = convoy.status.as_mut().expect("status");
    status.promises.clear();
    let submit = PromiseOperation::Submit {
        id: "pr".into(),
        kind: PromiseKind::Pr,
        source: PromiseSource::Crew,
        submission: Submission {
            reference: "cr/github.com/org/repo/1".into(),
            metadata: BTreeMap::new(),
            submitted_at: Some(flotilla_resources::clock::now()),
            verdict: None,
        },
    };
    promises::apply(status, "work", "coder", &submit);
    publish_merged_change_request(&backend, 1).await;
    for number in 0..others as u64 {
        publish_merged_change_request(&backend, 100 + number).await;
    }
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&backend, Arc::clone(&engine))
        .with_change_requests(backend.including_replicas::<ChangeRequest>(NAMESPACE), std::time::Duration::from_secs(180));
    let before = backend.read_snapshot();
    reconciler.pass(&convoy).await.expect("prepare");
    let reads = backend.read_snapshot().since(&before);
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
    assert_eq!(reads.calls("ChangeRequest", ReadOperation::List), 0, "{reads}");
    // Its one name's copies: this home's and the replicas', one of them held.
    assert_eq!(reads.tally("ChangeRequest", ReadOperation::Get), ReadTally { calls: 2, objects: 1 }, "{reads}");
    assert_eq!(verdicts, [(true, "forge".to_string(), "PR merged".to_string())]);
}

// Behaviour (#3108 ruling 1): an abandoned convoy's submitted PR still resolves by the world. Its
// pass reads that change request, noting it so the change request's changes wake the convoy, and
// the merge becomes the observer's accepting verdict.
#[tokio::test(start_paused = true)]
async fn an_abandoned_convoys_merged_pr_is_the_observers_verdict() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let mut convoy = ledger_convoy(&backend).await;
    let status = convoy.status.as_mut().expect("status");
    status.promises.clear();
    let submit = PromiseOperation::Submit {
        id: "pr".into(),
        kind: PromiseKind::Pr,
        source: PromiseSource::Crew,
        submission: Submission {
            reference: "cr/github.com/org/repo/1".into(),
            metadata: BTreeMap::new(),
            submitted_at: Some(flotilla_resources::clock::now()),
            verdict: None,
        },
    };
    promises::apply(status, "work", "coder", &submit);
    status.phase = ConvoyPhase::Abandoned;
    status.finished_at = Some(flotilla_resources::clock::now());
    publish_merged_change_request(&backend, 1).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&backend, Arc::clone(&engine))
        .with_change_requests(backend.including_replicas::<ChangeRequest>(NAMESPACE), std::time::Duration::from_secs(180));
    reconciler.pass(&convoy).await.expect("prepare");
    let name = record_name(&stored_change_request_address("github.com", "org/repo", 1, &[]).expect("address")).expect("record name");
    assert_eq!(engine.memory.reading(<ChangeRequest as flotilla_resources::Resource>::API_PATHS.kind, &name), ["c"]);
    let calls = engine.promises.lock().expect("promises").clone();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (vessel, role, operation, actor) = &calls[0];
    assert_eq!((vessel.as_str(), role.as_str(), actor), ("work", "coder", &Actor::Observer));
    assert!(
        matches!(operation, PromiseOperation::Verdict { id, verdict, .. } if id == "pr" && verdict.accepted && verdict.who == "forge"),
        "{operation:?}"
    );
}

fn reconciler(backend: &ResourceBackend, engine: Arc<Recording>) -> ConvoyReconciler {
    reconciler_on(backend, engine, Arc::new(HeldHosts::default()))
}

/// [`reconciler`], reading the hosts its placements chose through `hosts`.
fn reconciler_on(backend: &ResourceBackend, engine: Arc<Recording>, hosts: Arc<dyn HostRecords>) -> ConvoyReconciler {
    let reads = flotilla_provisioning_testkit::EngineFixture::default().reads();
    let path: EngineConvoyPath = engine;
    ConvoyReconciler::new(reads, hosts, path, crate::common::detached_messages())
        .with_artifacts(backend.including_replicas::<Artifact>(NAMESPACE))
}

/// [`reconciler`], reading the engine's lifecycle readings through `reads` and its messages through
/// `messages`.
fn reconciler_messaging(
    backend: &ResourceBackend,
    engine: Arc<Recording>,
    reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
    messages: flotilla_crew::ports::MessagePath,
) -> ConvoyReconciler {
    let path: EngineConvoyPath = engine;
    ConvoyReconciler::new(reads, Arc::new(HeldHosts::default()), path, messages)
        .with_artifacts(backend.including_replicas::<Artifact>(NAMESPACE))
}

// Behaviour: the observed ledger is the engine's Submit by an observer, and the controller writes
// no status.
#[tokio::test(start_paused = true)]
async fn an_observation_is_the_engines_edge() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let convoy = ledger_convoy(&backend).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&backend, Arc::clone(&engine));
    reconciler.pass(&convoy).await.expect("prepare");
    let calls = engine.promises.lock().expect("promises").clone();
    assert_eq!(calls.len(), 1);
    let (vessel, role, operation, actor) = &calls[0];
    assert_eq!((vessel.as_str(), role.as_str(), actor), ("work", "coder", &Actor::Observer));
    assert!(matches!(operation, PromiseOperation::Submit { id, .. } if id == "template/decision-ledger"));
}

// Behaviour: an observer edge is written only when the observation changes what the engine
// holds. Each recorded edge is applied as the engine applies it; once the launch's promise
// stands where the evidence puts it, further passes over the same evidence write nothing.
#[tokio::test(start_paused = true)]
async fn an_unchanged_observation_writes_no_edge() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let mut convoy = ledger_convoy(&backend).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&backend, Arc::clone(&engine));
    let mut written = Vec::new();
    for _ in 0..4 {
        reconciler.pass(&convoy).await.expect("prepare");
        let calls = std::mem::take(&mut *engine.promises.lock().expect("promises"));
        for (vessel, role, operation, _) in calls {
            promises::apply(convoy.status.as_mut().expect("status"), &vessel, &role, &operation);
            written.push(operation);
        }
    }
    assert!(
        matches!(written.as_slice(), [PromiseOperation::Submit { .. }, PromiseOperation::Verdict { verdict, .. }] if verdict.accepted),
        "{written:?}"
    );
    let held = &convoy.status.as_ref().expect("status").promises["work"]["coder"][0];
    assert_eq!(held.state, PromiseState::Kept);
}

// Behaviour: a convoy held at another home is that home's to judge: this home asks its engine
// nothing and notes nothing.
#[tokio::test(start_paused = true)]
async fn a_convoy_held_elsewhere_is_left_to_its_home() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let convoy = ledger_convoy(&backend).await;
    let engine = Arc::new(Recording::default());
    let reconciler = reconciler(&backend, Arc::clone(&engine));
    let outcome = reconciler.pass(&convoy).await.expect("prepare");
    assert!(engine.promises.lock().expect("promises").is_empty());
    assert!(outcome.requeue_after().is_none());
    assert_eq!(engine.memory.get("c"), Default::default());
}

// Behaviour: a convoy whose view reads Failed before its launch has ended (a work failed) ends
// Failed on the engine, with the view's reason; once it has ended, its home's notes on it are
// dropped, and it is not ended again.
#[tokio::test(start_paused = true)]
async fn a_failed_work_ends_the_launch_and_an_ended_launch_is_forgotten() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let mut convoy = ledger_convoy(&backend).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&backend, Arc::clone(&engine));
    let status = convoy.status.as_mut().expect("status");
    status.phase = ConvoyPhase::Failed;
    status.message = Some("coder failed".into());
    reconciler.pass(&convoy).await.expect("prepare failed");
    assert_eq!(*engine.failures.lock().expect("failures"), ["coder failed"]);

    engine.memory.update("c", |notes| notes.branch_subject_scan_error = Some("held".into()));
    convoy.status.as_mut().expect("status").finished_at = Some(flotilla_resources::clock::now());
    reconciler.pass(&convoy).await.expect("prepare ended");
    assert_eq!(engine.failures.lock().expect("failures").len(), 1, "an ended launch is not ended again");
    assert_eq!(engine.memory.get("c"), Default::default(), "an ended launch's notes are dropped");
}

// Behaviour: a convoy whose placement chose a full host notes a capacity stall in its home's
// memory and sets no timer: a change wakes it (a_host_change_wakes_only_the_convoys_waiting_on_it).
// A sleeping host's wake is its one deadline. Once the host has room the stall is cleared.
// Nothing is written to the convoy.
#[tokio::test(start_paused = true)]
async fn a_capacity_wait_is_a_note() {
    use flotilla_protocol::{CanonicalHostId, FulfilmentAllocation, FulfilmentAllocationCandidate, PlacementDecision, PlacementTargetHost};
    use flotilla_resources::{HostStatus, StallCause};
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let hosts = Arc::new(HeldHosts::default());
    let slots = |free| host_with_slots("feta", free).status.expect("status");
    let at = |status: HostStatus| HostFacts { status: Some(status), ..host_with_slots("feta", 0) };
    hosts.put(host_with_slots("feta", 0));
    let mut convoy = ledger_convoy(&backend).await;
    convoy.status.as_mut().expect("status").placement_decision = Some(PlacementDecision {
        provider_instance: None,
        provider_workspace_root: None,
        kind: "docker".into(),
        target_host: PlacementTargetHost { reference: CanonicalHostId::resolved("feta"), display_name: "feta".into() },
        minimal_alternatives: Vec::new(),
        escalation_reason: None,
        refused_candidates: Vec::new(),
        viable_not_selected: Vec::new(),
        allocation: Some(FulfilmentAllocation {
            chosen_kind: "docker".into(),
            reservation_reason: None,
            candidates: vec![FulfilmentAllocationCandidate {
                kind: "docker".into(),
                host: "feta".into(),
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
    });
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler_on(&backend, Arc::clone(&engine), hosts.clone());
    let outcome = reconciler.pass(&convoy).await.expect("prepare full");
    assert_eq!(outcome.requeue_after(), None, "no timer: a change wakes it");
    let stall = engine.memory.get("c").stalls.about(None).cloned().expect("a capacity stall is noted");
    assert_eq!(stall.cause, Some(StallCause::Capacity));
    assert!(stall.evidence.contains("no free vessel slots"), "{}", stall.evidence);
    assert!(engine.promises.lock().expect("promises").is_empty(), "a waiting convoy observes nothing yet");

    // The host sleeps for an hour: its wake is the deadline.
    let asleep = HostStatus { sleeping_until: Some(flotilla_resources::clock::now() + chrono::Duration::hours(1)), ..slots(1) };
    hosts.put(at(asleep));
    let prepared = reconciler.pass(&convoy).await.expect("prepare asleep");
    let requeue = prepared.requeue_after().expect("the host's wake");
    assert!(requeue > std::time::Duration::from_secs(59 * 60) && requeue <= std::time::Duration::from_secs(3600), "{requeue:?}");

    // The view shows the note; the host wakes with a free slot.
    engine.memory.get("c").write_into(convoy.status.as_mut().expect("status"));
    hosts.put(at(slots(1)));
    let prepared = reconciler.pass(&convoy).await.expect("prepare free");
    assert_eq!(prepared.requeue_after(), None);
    assert_eq!(engine.memory.get("c").stalls.about(None), None, "the capacity stall is cleared");
}

/// A docker placement on `host`, as admission records it.
fn placement_on(host: &str) -> flotilla_protocol::PlacementDecision {
    use flotilla_protocol::{CanonicalHostId, FulfilmentAllocation, FulfilmentAllocationCandidate, PlacementDecision, PlacementTargetHost};
    PlacementDecision {
        provider_instance: None,
        provider_workspace_root: None,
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
        fulfilment_facts: BTreeMap::from([(
            "docker".to_string(),
            FulfilmentFacts { free_vessel_slots: Some(free), observed_at: flotilla_resources::clock::now(), ..Default::default() },
        )]),
        ..Default::default()
    };
    HostFacts { name: name.into(), connection: HostConnection::Daemon, max_vessels: None, status: Some(status) }
}

// Behaviour: a capacity wait notes in its home's memory the host it waits on, so that host's
// changes wake it, and a pass that no longer waits notes none.
#[tokio::test(start_paused = true)]
async fn a_capacity_wait_notes_the_host_it_waits_on() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let hosts = Arc::new(HeldHosts::default());
    hosts.put(host_with_slots("feta", 0));
    let mut convoy = ledger_convoy(&backend).await;
    convoy.status.as_mut().expect("status").placement_decision = Some(placement_on("feta"));
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler_on(&backend, Arc::clone(&engine), hosts.clone());

    reconciler.pass(&convoy).await.expect("prepare full");
    assert!(engine.memory.get("c").waits_for_capacity());
    assert_eq!(engine.memory.reading("Host", "feta"), ["c"]);

    // The view shows the note; the host frees a slot.
    engine.memory.get("c").write_into(convoy.status.as_mut().expect("status"));
    hosts.put(host_with_slots("feta", 1));
    reconciler.pass(&convoy).await.expect("prepare free");
    assert!(!engine.memory.get("c").waits_for_capacity());
    assert!(engine.memory.readers("Host").is_empty(), "a convoy with room waits on no host");
}

fn change_request_name(number: u64) -> String {
    record_name(&stored_change_request_address("github.com", "org/repo", number, &[]).expect("address")).expect("record name")
}

/// The record name of convoy `convoy`'s coder's decision ledger slot.
fn ledger_name(convoy: &str) -> String {
    record_name(&artifact_address(convoy, "coder", "decision-ledger", convoy).expect("address")).expect("record name")
}

/// [`ledger_convoy`], whose coder has also submitted PR `number`.
async fn pr_ledger_convoy(backend: &ResourceBackend, number: u64) -> ResourceObject<Convoy> {
    let mut convoy = ledger_convoy(backend).await;
    submit_pr(&mut convoy, number);
    convoy
}

/// The coder of `convoy` submits PR `number`.
fn submit_pr(convoy: &mut ResourceObject<Convoy>, number: u64) {
    let submit = PromiseOperation::Submit {
        id: "pr".into(),
        kind: PromiseKind::Pr,
        source: PromiseSource::Crew,
        submission: Submission {
            reference: format!("cr/github.com/org/repo/{number}"),
            metadata: BTreeMap::new(),
            submitted_at: Some(flotilla_resources::clock::now()),
            verdict: None,
        },
    };
    promises::apply(convoy.status.as_mut().expect("status"), "work", "coder", &submit);
}

/// An engine path holding `engine`, for a wake beside the reconciler that reads through it.
// Behaviour: a pass notes in its home's memory the evidence records it reads, the change request
// its PR promise names and the artifact its ledger promise names, and an ended convoy reads none.
#[tokio::test(start_paused = true)]
async fn a_pass_notes_the_evidence_it_reads() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let mut convoy = pr_ledger_convoy(&backend, 1).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&backend, Arc::clone(&engine))
        .with_change_requests(backend.including_replicas::<ChangeRequest>(NAMESPACE), std::time::Duration::from_secs(180));
    reconciler.pass(&convoy).await.expect("prepare");
    assert_eq!(engine.memory.reading("ChangeRequest", &change_request_name(1)), ["c"]);
    assert_eq!(engine.memory.reading("Artifact", &ledger_name("c")), ["c"]);

    convoy.status.as_mut().expect("status").phase = ConvoyPhase::Failed;
    reconciler.pass(&convoy).await.expect("prepare");
    assert!(engine.memory.reading("ChangeRequest", &change_request_name(1)).is_empty(), "an ended convoy reads no evidence");
    assert!(engine.memory.reading("Artifact", &ledger_name("c")).is_empty(), "an ended convoy reads no evidence");
}

// Behaviour: a pass notes the names it looks up, found or not, so a change request or ledger
// artifact created later under one of them wakes the convoy, and a convoy that read other records
// is not woken. A ledger's artifact is looked up by its slot's record name (convoy, role, kind
// and subject), so an artifact the convoy has never seen reaches it under that name.
#[tokio::test(start_paused = true)]
async fn a_pass_notes_the_records_it_looked_for_and_found_none() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    // The convoy's view is built on a backend of its own, so neither its ledger nor its PR exists
    // where the pass looks.
    let convoy = pr_ledger_convoy(&ResourceBackend::new(InMemoryBackend::default()), 1).await;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    engine.memory.note_evidence("unrelated", "ChangeRequest", [change_request_name(2)].into());
    engine.memory.note_evidence("unrelated", "Artifact", [ledger_name("unrelated")].into());
    let reconciler = reconciler(&backend, Arc::clone(&engine))
        .with_change_requests(backend.including_replicas::<ChangeRequest>(NAMESPACE), std::time::Duration::from_secs(180));
    reconciler.pass(&convoy).await.expect("prepare");
    assert!(engine.promises.lock().expect("promises").is_empty(), "the pass found nothing to observe");
    assert_eq!(engine.memory.reading("ChangeRequest", &change_request_name(1)), ["c"], "the PR the convoy looked for wakes it alone");
    assert_eq!(engine.memory.reading("Artifact", &ledger_name("c")), ["c"], "the ledger the convoy looked for wakes it alone");
}

// Behaviour: after a restart the home's memory is empty, so a change before a convoy's first
// pass wakes nothing; that pass, which the controller queues for every convoy from its initial
// listing (store-testkit controller_loop_reconciles_existing_primary_objects_from_initial_list),
// reads the change, and notes the record so the next change wakes it.
#[tokio::test(start_paused = true)]
async fn after_a_restart_the_first_pass_reads_what_changed_before_it() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    // Only the PR promise, so the pass's one observation is its verdict.
    let mut convoy = ledger_convoy(&backend).await;
    convoy.status.as_mut().expect("status").promises.clear();
    submit_pr(&mut convoy, 1);
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    publish_merged_change_request(&backend, 1).await;
    assert!(engine.memory.reading("ChangeRequest", &change_request_name(1)).is_empty(), "nothing is noted before the first pass");

    let reconciler = reconciler(&backend, Arc::clone(&engine))
        .with_change_requests(backend.including_replicas::<ChangeRequest>(NAMESPACE), std::time::Duration::from_secs(180));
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
    assert_eq!(engine.memory.reading("ChangeRequest", &change_request_name(1)), ["c"]);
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
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let forges = Arc::new(Forges { failing: true.into() });
    let mut convoy = ledger_convoy(&backend).await;
    convoy.status.as_mut().expect("status").promises.clear();
    submit_pr(&mut convoy, 1);
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&backend, Arc::clone(&engine))
        .with_change_requests(backend.including_replicas::<ChangeRequest>(NAMESPACE), std::time::Duration::from_secs(180))
        .with_forges(Arc::clone(&forges) as Arc<dyn flotilla_resources::forge_records::ForgeRecords>);

    reconciler.pass(&convoy).await.expect_err("the forges are unreadable");
    assert_eq!(
        engine.memory.reading("ChangeRequest", &change_request_name(2)),
        ["c"],
        "an unrelated change request wakes the failing convoy"
    );

    forges.failing.store(false, std::sync::atomic::Ordering::SeqCst);
    reconciler.pass(&convoy).await.expect("prepare");
    assert!(engine.memory.reading("ChangeRequest", &change_request_name(3)).is_empty(), "a completed pass reads only its own");
    assert_eq!(engine.memory.reading("ChangeRequest", &change_request_name(1)), ["c"]);

    forges.failing.store(true, std::sync::atomic::Ordering::SeqCst);
    reconciler.pass(&convoy).await.expect_err("the forges are unreadable");
    assert!(engine.memory.reading("ChangeRequest", &change_request_name(3)).is_empty(), "a failed pass keeps the last note");
    assert_eq!(engine.memory.reading("ChangeRequest", &change_request_name(1)), ["c"]);
}

/// The engine Message path's one answer the hold reads: until when the crew's
/// undelivered turn holds delivery. The convoy reconciler asks it nothing else.
struct Turns {
    held_until: Option<chrono::DateTime<chrono::Utc>>,
    inbox: Option<flotilla_address::Address>,
}

#[async_trait]
impl flotilla_messaging::EngineMessages for Turns {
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
        assert_eq!((namespace, receiver), (NAMESPACE, "flotilla/c/work/coder"));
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
    fn admission(&self) -> Arc<tokio::sync::Mutex<()>> {
        Arc::default()
    }
    async fn sender(&self) -> Result<Option<flotilla_address::Address>, flotilla_resources::ResourceError> {
        Ok(Some("fleet:lab/role:fleet-store".parse().expect("the fleet-store role")))
    }
    async fn existing(&self, _: &flotilla_address::Address, _: &str) -> Result<bool, flotilla_resources::ResourceError> {
        Err(flotilla_resources::ResourceError::invalid("these tests admit no charter notice"))
    }
    async fn open_charter_notice(
        &self,
        _: &flotilla_address::Address,
        _: &flotilla_address::Address,
        _: &str,
    ) -> Result<Option<String>, flotilla_resources::ResourceError> {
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
        let backend = ResourceBackend::new(InMemoryBackend::default());
        let mut convoy = ledger_convoy(&backend).await;
        let status = convoy.status.as_mut().expect("status");
        status.phase = ConvoyPhase::Landing;
        // With no subject and no checkout, the standard exit settles as a claim exit.
        status.workflow_snapshot.as_mut().expect("snapshot").exit = Some(flotilla_resources::ExitDeclaration::standard_table());
        for promise in status.promises.get_mut("work").and_then(|crew| crew.get_mut("coder")).expect("promises") {
            promise.state = PromiseState::Kept;
        }
        status.crew_work.get_mut("work").and_then(|crew| crew.get_mut("coder")).expect("coder").phase = CrewWorkPhase::Done;
        // The session's holder is the work's engine launch, which names its convoy and work.
        let engine = EngineFixture::default();
        let holder = engine.vessels.request("c", "work", "home");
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
        let reconciler = reconciler_messaging(&backend, Arc::clone(&engine), fixture.reads.clone(), messages);
        let outcome = reconciler.pass(&convoy).await.expect("prepare");
        let delivered = *engine.deliveries.lock().expect("deliveries") == 1;
        assert_eq!(delivered, !(awaiting && live), "awaiting {awaiting}, live {live}");
        let noted = engine.memory.get("c").delivery_held_until;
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
        let backend = ResourceBackend::new(InMemoryBackend::default());
        let mut convoy = ledger_convoy(&backend).await;
        let status = convoy.status.as_mut().expect("status");
        status.phase = ConvoyPhase::Landing;
        status.workflow_snapshot.as_mut().expect("snapshot").exit = Some(flotilla_resources::ExitDeclaration::standard_table());
        for promise in status.promises.get_mut("work").and_then(|crew| crew.get_mut("coder")).expect("promises") {
            promise.state = PromiseState::Kept;
        }
        status.crew_work.get_mut("work").and_then(|crew| crew.get_mut("coder")).expect("coder").phase = CrewWorkPhase::Done;
        let messages: flotilla_crew::ports::MessagePath = Arc::new(Turns { held_until: None, inbox: Some(inbox.clone()) });
        let position = BTreeMap::from([("home-a".to_owned(), 7)]);
        let engine = Arc::new(Recording { holds: true, position: position.clone(), moved, ..Default::default() });
        let reads = flotilla_provisioning_testkit::EngineFixture::default().reads();
        let reconciler = reconciler_messaging(&backend, Arc::clone(&engine), reads, messages);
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
    let observed = flotilla_provisioning_testkit::EngineBackend::open_with("home-a", NAMESPACE, Arc::clone(&clock));
    let requests = observed.backend.clone().using::<ChangeRequest>(NAMESPACE);
    let name = change_request_name(7);
    let spec = ChangeRequestSpec::builder()
        .service("github.com".into())
        .scope("org/repo".into())
        .number(7)
        .observing_authority("home-a".into())
        .build();
    let created = requests.create(&InputMeta::builder().name(name.clone()).build(), &spec).await.expect("change request");
    let status = ChangeRequestStatus {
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
    requests.update_status(&name, &created.metadata.resource_version, &status).await.expect("closed");

    let backend = ResourceBackend::new(InMemoryBackend::default());
    let mut convoy = ledger_convoy(&backend).await;
    convoy.spec.subjects = vec![flotilla_resources::DeclaredSubject {
        subject: flotilla_protocol::Subject {
            kind: flotilla_protocol::SubjectKind::ChangeRequest,
            source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "org/repo".into() },
            id: "7".into(),
        },
        relationship: flotilla_protocol::Relationship::Produces,
        issue: None,
        change_request: None,
    }];
    let status = convoy.status.as_mut().expect("status");
    status.phase = ConvoyPhase::Landing;
    status.workflow_snapshot.as_mut().expect("snapshot").exit = Some(flotilla_resources::ExitDeclaration::standard_table());
    for promise in status.promises.get_mut("work").and_then(|crew| crew.get_mut("coder")).expect("promises") {
        promise.state = PromiseState::Kept;
    }
    status.crew_work.get_mut("work").and_then(|crew| crew.get_mut("coder")).expect("coder").phase = CrewWorkPhase::Done;
    let engine = Arc::new(Recording { holds: true, ..Default::default() });
    let reconciler = reconciler(&backend, Arc::clone(&engine))
        .with_change_requests(observed.backend.including_replicas::<ChangeRequest>(NAMESPACE), std::time::Duration::from_secs(180))
        .with_clock(clock);
    reconciler.pass(&convoy).await.expect("prepare");
    assert_eq!(*engine.deliveries.lock().expect("deliveries"), 1, "the closed request settles the convoy");
}
