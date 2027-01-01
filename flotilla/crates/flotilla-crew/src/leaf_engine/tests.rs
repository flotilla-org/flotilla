use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};
use std::{collections::HashMap, sync::Arc};

use flotilla_provisioning_testkit::hosts::HeldHosts;

use crate::convoy::ConvoyReconciler;
use crate::engine_home::EngineHome;
use crate::{agent_reads, agents};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_change_request::observation;
use flotilla_change_request::observation::ChangeRequestKey;
use flotilla_forge_github::github::GithubRateLimit;
use flotilla_forge_github::github::GithubRateLimitKind;
use flotilla_forge_github::github::GithubRetrySource;
use flotilla_protocol::{DaemonEvent, Leaf, LeafFire, WaitSubscriptionRequest};
use flotilla_protocol::{LeafAddress, LeafOperator};
use flotilla_provider_runtime::ObservationError;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::checkout_records::CheckoutRecords as _;
use flotilla_resources::convoy_notes::NotePatch;
use flotilla_resources::convoy_reads::{self, ConvoyRead};
use flotilla_resources::convoy_records::ConvoyNotes;
use flotilla_resources::lifecycle_reads::LifecycleReads;
use flotilla_resources::promises::DueObservation;
use flotilla_resources::terminal_records::TerminalRecords as _;
use flotilla_resources::{
    lifecycle_reads::RecordChange,
    vessel_records::{VesselRecords as _, VesselStep},
};
use flotilla_resources::{
    Artifact, ChangeRequest, ConvoyAttention, HoldAct, Issue, LeafMaker, NudgeObligation, ObservedChecks, Project, ResourceError,
    RetryCeiling, StallEvidenceSource, StallRung, StalledCondition, SupervisionTarget, TerminalAttention, TerminalAttentionSource,
    TerminalAttentionState, TurnDeliveryEpisode, TurnDeliveryOutcome, TurnDeliveryRule, TurnDeliveryRung,
};
use flotilla_resources::{
    BoundChangeRequest, CheckoutSpec, ControllerRetry, ConvoyPhase, ConvoyRepositorySpec, ConvoySpec, CrewWorkPhase, ExitDeclaration,
    InputMeta, ObservedCheckoutSpec, RepositoryKey, WorkPhase, WorkflowSnapshot,
};
use flotilla_resources::{ResourceObject, SubjectDiscoverySource};
use futures::StreamExt;
use tokio::sync::broadcast;

use super::routing::RowDependencies;
use super::sources::*;
use super::stalls::*;
use super::subscriptions::*;
use super::wake::*;
use super::*;
use flotilla_observation::change_request_observer::ChangeRequestRefresher;
use flotilla_observation::issue_observer::IssueRefreshCadence;
use flotilla_observation::issue_observer::IssueRefresher;
use flotilla_protocol_testkit::event_sink::broadcast_test_sink;
use flotilla_replay_testkit::test_runner;
use flotilla_replay_testkit::Masks;
use flotilla_replay_testkit::Session;
use flotilla_store_testkit::cr_name;

struct UnavailableChangeRequests;

#[async_trait]
impl observation::ChangeRequestObservationSource for UnavailableChangeRequests {
    async fn observe(&self, _subject: &observation::ChangeRequestKey) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        Err("unavailable in non-CR leaf contract".into())
    }
}

struct CountingChangeRequests {
    calls: Arc<AtomicUsize>,
}

struct ControlledChangeRequests {
    merged: AtomicBool,
}

#[derive(Default)]
struct RecordingTurnDelivery {
    requests: std::sync::Mutex<Vec<CrewTurnIntent>>,
    holds: AtomicUsize,
    // Boundary fake: turn delivery may fail while the agent session reconnects.
    unavailable: AtomicBool,
    // Another writer's act: a launch that ends once a delivery about it is on its way.
    ends: std::sync::Mutex<Option<(Arc<EngineHome>, String)>>,
}

#[async_trait]
impl TurnDeliveryActuator for RecordingTurnDelivery {
    async fn deliver(&self, request: &CrewTurnIntent) -> Result<CrewTurnAdmission, String> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err("supervisor reconnecting".into());
        }
        let ends = self.ends.lock().expect("the launch that ends").take();
        if let Some((home, launch)) = ends {
            home.end(&launch, ConvoyPhase::Abandoned).await;
            return Err(format!("convoy `{launch}` is terminal"));
        }
        let mut requests = self.requests.lock().expect("record turn-delivery request");
        let rung = if requests.is_empty() { TurnDeliveryRung::WarmSession } else { TurnDeliveryRung::FreshAgent };
        requests.push(request.clone());
        Ok(CrewTurnAdmission {
            new_turn: true,
            rung,
            message: flotilla_protocol::ResourceRef::new(
                "flotilla.work/v1",
                "Message",
                &request.namespace,
                format!("fake-{}-{}", request.source, request.subject_revision),
            ),
        })
    }

    async fn hold(&self, _request: &CrewTurnIntent, _act: &HoldAct, _reason: &str) -> Result<(), String> {
        self.holds.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl observation::ChangeRequestObservationSource for ControlledChangeRequests {
    async fn observe(&self, _subject: &observation::ChangeRequestKey) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        let observed_at = flotilla_resources::clock::now();
        let state = if self.merged.load(Ordering::SeqCst) {
            flotilla_resources::ObservedChangeRequestState::Merged
        } else {
            flotilla_resources::ObservedChangeRequestState::Open
        };
        Ok(flotilla_resources::ChangeRequestStatus {
            failing_checks: Vec::new(),
            title: Default::default(),
            author: Default::default(),
            review_decision: Default::default(),
            review_requested_from_owner: Default::default(),
            state: flotilla_resources::Observation::known(state, observed_at),
            head_sha: flotilla_resources::Observation::known("abc".to_string(), observed_at),
            checks: flotilla_resources::Observation::known(flotilla_resources::ObservedChecks::Pass, observed_at),
            review: flotilla_resources::ChangeRequestReviewObservation {
                actionable_at_head: flotilla_resources::Observation::known(false, observed_at),
            },
            mergeable: flotilla_resources::Observation::known(flotilla_resources::ObservedMergeability::Mergeable, observed_at),
        })
    }
}

#[async_trait]
impl observation::ChangeRequestObservationSource for CountingChangeRequests {
    async fn observe(&self, _subject: &observation::ChangeRequestKey) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let observed_at = flotilla_resources::clock::now();
        Ok(flotilla_resources::ChangeRequestStatus {
            failing_checks: Vec::new(),
            title: Default::default(),
            author: Default::default(),
            review_decision: Default::default(),
            review_requested_from_owner: Default::default(),
            state: flotilla_resources::Observation::known(flotilla_resources::ObservedChangeRequestState::Open, observed_at),
            head_sha: flotilla_resources::Observation::known("abc".to_string(), observed_at),
            checks: flotilla_resources::Observation::known(flotilla_resources::ObservedChecks::Pass, observed_at),
            review: flotilla_resources::ChangeRequestReviewObservation {
                actionable_at_head: flotilla_resources::Observation::known(false, observed_at),
            },
            mergeable: flotilla_resources::Observation::known(flotilla_resources::ObservedMergeability::Mergeable, observed_at),
        })
    }
}

/// A caller's wait, on connection `connection_id`, for launch `launch` to fail.
fn overload_row(connection_id: uuid::Uuid, launch: &str) -> LeafSubscriptionRow {
    LeafSubscriptionRow {
        id: uuid::Uuid::new_v4(),
        namespace: "flotilla".into(),
        leaves: vec![leaf(LeafAddress::Convoy { name: launch.into() }, ".status.phase", "Failed")],
        watcher: LeafWatcher::WaitCaller { connection_id },
        maker: LeafMaker::Observed { refresher: "test".into(), external_party: "test".into() },
        freshness_demand: None,
        created_at: flotilla_resources::clock::now(),
        episode_key: EpisodeKeyFields::default(),
    }
}

async fn overload_demand(table: &LeafSubscriptionTable, id: uuid::Uuid) {
    table
        .inner
        .change_requests
        .demand(
            id,
            ChangeRequestKey::new(
                "flotilla",
                flotilla_resources::address::stored_change_request_address("github.com", "org/repo", 1, &[]).expect("address"),
            )
            .expect("key"),
            None,
        )
        .await
        .expect("refresher demand");
    assert_eq!(table.inner.change_requests.active_demands().await, 1);
}

/// Changes launch `launch`'s notes, through a note no leaf reads: an event on it.
async fn touch(home: &EngineHome, launch: &str) {
    // A touch is a change only when its stamp differs from the last.
    tokio::time::advance(Duration::from_secs(1)).await;
    home.note(launch, |notes| notes.branch_subject_scan_at = Some(flotilla_resources::clock::now()));
}

/// Waits until `ready` holds, for at most two seconds of virtual time. A wait polled by hand is
/// polled in `ready` until it parks on its changes.
async fn until(what: &str, mut ready: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !ready().await {
        assert!(tokio::time::Instant::now() < deadline, "{what} within two seconds");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// Now, at the microsecond the engine stores an instant at: a test that compares an instant it
/// wrote with the one read back writes this.
fn stored_now() -> DateTime<Utc> {
    use chrono::SubsecRound;
    flotilla_resources::clock::now().trunc_subsecs(6)
}

fn convoy_spec() -> ConvoySpec {
    ConvoySpec::builder().workflow_ref("workflow".to_string()).project_ref("flotilla".to_string()).build()
}

fn leaf(address: LeafAddress, field_path: &str, literal: &str) -> Leaf {
    Leaf { address, field_path: field_path.to_string(), operator: LeafOperator::Equal, literal: literal.to_string() }
}

/// A leaf test's surface, serving the launches, vessels and sessions of one engine at its home
/// (#3108), and that engine. The home's fleet is designated, so its Message path delivers.
async fn engine_backend() -> (ResourceReads, Arc<EngineHome>) {
    let home = Arc::new(EngineHome::open("flotilla", "test-host"));
    let surface = home.surface().clone();
    flotilla_engine_messages_testkit::designate_fleet(&surface, "flotilla").await;
    (surface, home)
}

/// A frozen workflow of one vessel, `work`, crewed by an agent `role`: the least a
/// convoy owes to be admitted.
fn single_agent(role: &str) -> WorkflowSnapshot {
    flotilla_engine_convoys_testkit::single_agent(role)
}

/// Admits convoy `name` with [`convoy_spec`] and `workflow`, the way admission does; returns its
/// launch.
async fn create_convoy(home: &EngineHome, name: &str, workflow: WorkflowSnapshot) -> String {
    home.admit(name, convoy_spec(), workflow).await
}

fn supervision_wake(home: &EngineHome) -> ReconcilerWake {
    supervision_wake_with_limit(home, 3)
}

fn supervision_wake_with_limit(home: &EngineHome, limit: u32) -> ReconcilerWake {
    supervision_wake_over(home, home.reads(), limit)
}

/// A wake whose table takes `reads`, as a daemon that holds them does.
fn supervision_wake_over(home: &EngineHome, reads: Arc<dyn LifecycleReads>, limit: u32) -> ReconcilerWake {
    let (event_tx, _) = broadcast::channel(16);
    let refresher = ChangeRequestRefresher::new(
        home.change_request_reads(),
        "test-host".into(),
        Arc::new(UnavailableChangeRequests),
        flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default(),
    );
    ReconcilerWake::new(LeafSubscriptionTable::with_episode_limit(
        home.leaf_reads(),
        home.issue_reads(),
        broadcast_test_sink(event_tx),
        refresher,
        reads,
        crate::leaf_engine::Engines { messages: home.message_path(), convoys: home.path() },
        limit,
    ))
}

/// The supervision scenario: a coder's work launched on the engine, and the leaf subscriptions
/// that judge it.
struct Case {
    surface: ResourceReads,
    home: Arc<EngineHome>,
    wake: ReconcilerWake,
    delivery: Arc<RecordingTurnDelivery>,
    /// The work's launch.
    work: String,
    /// The launch of the work's vessel.
    vessel: String,
    /// The governors' launches, by the names the case was given them.
    governors: BTreeMap<String, String>,
}

impl Case {
    /// The work's launch as it reads.
    fn convoy(&self) -> ConvoyRead {
        self.home.view(&self.work)
    }

    /// The work's launch as it reads, keyed for a judge.
    fn objects(&self) -> HashMap<String, Arc<ConvoyRead>> {
        HashMap::from([(self.work.clone(), Arc::new(self.convoy()))])
    }

    /// The oldest stall of the work.
    fn stalled(&self) -> Option<StalledCondition> {
        self.convoy().stalled().cloned()
    }

    /// The coder's address, as a Message names its receiver.
    fn coder(&self) -> String {
        flotilla_resources::crew_role_address("wheelhouse", &self.work, "work", "coder")
    }

    /// A wake as a restarted daemon builds it, with this case's delivery.
    async fn restarted_wake(&self) -> ReconcilerWake {
        let wake = supervision_wake(&self.home);
        wake.subscriptions.set_turn_delivery_actuator(self.delivery.clone()).await;
        wake
    }

    /// Changes the home's notes on the work.
    fn note(&self, change: impl FnOnce(&mut ConvoyNotes)) -> ConvoyRead {
        self.home.note(&self.work, change)
    }

    /// Notes `patch` on the work.
    fn patch(&self, patch: &NotePatch) -> ConvoyRead {
        self.home.patch(&self.work, patch)
    }

    /// The launch session `session` serves now.
    fn launch(&self, session: &str) -> String {
        self.home.fixture().terminals.record(session).name
    }

    /// `wake` judges the work's launch as it reads, at `now`.
    async fn judge(&self, wake: &ReconcilerWake, now: DateTime<Utc>) {
        wake.judge_stalls_at("flotilla", &self.objects(), now).await.expect("judge scenario");
    }

    /// The launch of the governor the case was given as `name`.
    fn governor(&self, name: &str) -> String {
        self.governors[name].clone()
    }
}

/// The work's frozen workflow: one vessel, `work`, whose agent coder owes a decision ledger.
fn supervised_workflow() -> WorkflowSnapshot {
    WorkflowSnapshot {
        cascade: None,
        stall_nudges: Default::default(),
        supervision: None,
        exit: Some(ExitDeclaration::standard_table()),
        turn_delivery: Default::default(),
        vessels: vec![flotilla_resources::VesselRequirement::builder()
            .name("work".into())
            .crew(vec![flotilla_resources::CrewSpec::builder()
                .role("coder".into())
                .source(flotilla_resources::CrewSource::Agent {
                    selector: flotilla_resources::Selector::for_capability("coding"),
                    prompt: None,
                    brief_template: None,
                })
                .completion_conditions(vec![flotilla_resources::CompletionCondition::artifact_exists(
                    "coder",
                    "decision-ledger",
                    flotilla_resources::ArtifactSubjectBinding::Convoy,
                )])
                .build()])
            .build()],
    }
}

/// A coder's work in wheelhouse, admitted with `workflow` and running in its vessel, whose coder
/// declared it is stalled ("needs decision") before any session of it started. Each governor is
/// a launch of the project's governor role at its generation, its governor at work, or ended as
/// its phase names. The coder's actor row is armed.
async fn supervised_case(workflow: WorkflowSnapshot, governors: &[(&str, u64, ConvoyPhase)]) -> Case {
    let (surface, home) = engine_backend().await;
    let wake = supervision_wake(&home);
    let delivery = Arc::new(RecordingTurnDelivery::default());
    wake.subscriptions.set_turn_delivery_actuator(delivery.clone()).await;
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).role("graphql-budget".into()).project_ref("wheelhouse".into()).build();
    let work = home.admit("stalled-work", spec, workflow).await;
    let vessel = home.vessel(&work, "work", "env");
    let mut case = Case { surface, home, wake, delivery, work, vessel, governors: BTreeMap::new() };
    for (name, generation, phase) in governors {
        let launch = admit_governor(&case, name, *generation, "governor").await;
        if phase.is_terminal() {
            case.home.end(&launch, *phase).await;
        }
        case.governors.insert((*name).to_owned(), launch);
    }
    let now = flotilla_resources::clock::now();
    case.patch(&NotePatch::StallCrew {
        vessel: "work".into(),
        role: "coder".into(),
        at: now,
        reason: flotilla_resources::StallReason::Other,
        proposed_disposition: None,
        message: "needs decision".into(),
    });
    let leaf = Leaf {
        address: LeafAddress::Work { convoy: case.work.clone(), work: "work".into() },
        field_path: ".crew.coder.phase".into(),
        operator: LeafOperator::Equal,
        literal: "Done".into(),
    };
    let id = uuid::Uuid::new_v4();
    case.wake.subscriptions.inner.rows.lock().await.insert(
        id,
        LeafSubscriptionRow {
            id,
            namespace: "flotilla".into(),
            leaves: vec![leaf],
            watcher: LeafWatcher::ReconcilerWake { convoy: case.work.clone() },
            maker: LeafMaker::Actor { vessel: "work".into(), role: "coder".into() },
            freshness_demand: None,
            created_at: flotilla_resources::clock::now(),
            episode_key: EpisodeKeyFields::default(),
        },
    );
    case
}

async fn project_supervision_case(governors: &[(&str, u64, ConvoyPhase)]) -> Case {
    supervised_case(supervised_workflow(), governors).await
}

// Exercise the actor-row scenario through resource observations and the
// recording delivery collaborator, with explicit time rather than sleeps.
/// An operator's Message to the coder, accepted and waiting for delivery.
async fn message_to_coder(case: &Case, name: &str, body: &str) {
    let inbox = flotilla_resources::convoy::engine::role_inbox(&case.coder()).expect("the coder's inbox");
    // The operator sends as the operator role of the coder's project.
    let project = inbox.get(flotilla_address::Kind::Project).expect("the coder's project").to_owned();
    let operator = flotilla_engine_messages_testkit::party(&format!("project:{project}/role:operator"));
    let spec = flotilla_messaging::Intent::new(operator, inbox, flotilla_resources::MessageRelation::Supervisor, body);
    case.home.messages().primitives().admit(name, &spec).await.expect("message accepted");
}

/// Records Message `name` delivered to the coder's session at `at`, as its delivery does.
async fn deliver_to_coder(case: &Case, name: &str, at: DateTime<Utc>) {
    case.home.deliver_turn_at(&case.coder(), name, &case.launch("resumed-coder"), at).await;
}

async fn idle_nudge_scenario() -> Case {
    actor_nudge_scenario(&[]).await
}

/// [`project_supervision_case`] once the coder is back at work: its stall settled and its
/// session, `resumed-coder`, running in the work's vessel.
async fn actor_nudge_scenario(governors: &[(&str, u64, ConvoyPhase)]) -> Case {
    let case = project_supervision_case(governors).await;
    case.note(|notes| notes.stalls.clear());
    resume_coder(&case);
    case
}

/// Starts the coder's session, `resumed-coder`, in the work's vessel; returns its launch.
fn resume_coder(case: &Case) -> String {
    case.home.session(&case.vessel, "coder", "resumed-coder", "env")
}

async fn observe_actor(case: &Case, wake: &ReconcilerWake, state: TerminalAttentionState, now: DateTime<Utc>) {
    observe_actor_source(case, wake, state, TerminalAttentionSource::Screen, now).await;
}

async fn observe_actor_source(
    case: &Case,
    wake: &ReconcilerWake,
    state: TerminalAttentionState,
    source: TerminalAttentionSource,
    now: DateTime<Utc>,
) {
    observe_session(&case.home, "resumed-coder", Some(TerminalAttention { state, as_of: now, source }));
    observe_agent(&case.home, "resumed-coder", state, source, now);
    case.judge(wake, now).await;
}

/// This home observes `attention` of session `session`'s running launch.
fn observe_session(home: &EngineHome, session: &str, attention: Option<TerminalAttention>) {
    let launch = home.fixture().terminals.record(session).name;
    let terminals = home.fixture().terminals.terminals.clone();
    terminals.observations().update(&launch, |observation| observation.attention = attention);
}

/// Records an observation of the agent in session `session`'s running launch on its AgentSession,
/// as the daemon does beside the terminal's attention (#3108). An unobservable screen records
/// nothing.
fn observe_agent(home: &EngineHome, session: &str, state: TerminalAttentionState, source: TerminalAttentionSource, at: DateTime<Utc>) {
    let launch = home.fixture().terminals.record(session).name;
    let activity = match state {
        TerminalAttentionState::Working => flotilla_protocol::AgentActivity::Working,
        TerminalAttentionState::Idle => flotilla_protocol::AgentActivity::Idle,
        TerminalAttentionState::NeedsInput => flotilla_protocol::AgentActivity::NeedsInput,
        TerminalAttentionState::Unobservable => return,
    };
    let cause = match source {
        TerminalAttentionSource::Screen => flotilla_resources::agent_activity::SCREEN_CAUSE,
        TerminalAttentionSource::Hook => "hook",
    };
    agents().observe(&launch, activity, cause, at);
    if source == TerminalAttentionSource::Hook {
        agents().progress.hook(&launch, at);
    }
}

async fn observe_claude_hook(case: &Case, wake: &ReconcilerWake, event: &str, now: DateTime<Utc>) {
    use flotilla_agent::hooks::ClaudeCodeParser;
    use flotilla_agent::hooks::HarnessHookParser;
    let parsed = ClaudeCodeParser.parse_event(event, br#"{"session_id":"claude-scenario"}"#).expect("Claude hook");
    let state = match parsed.event_type {
        flotilla_protocol::AgentEventType::Active | flotilla_protocol::AgentEventType::ToolActive => TerminalAttentionState::Working,
        flotilla_protocol::AgentEventType::Idle => TerminalAttentionState::Idle,
        other => panic!("unexpected hook: {other:?}"),
    };
    if parsed.event_type == flotilla_protocol::AgentEventType::ToolActive {
        agents().progress.tool(&case.home.fixture().terminals.record("resumed-coder").name, now);
    }
    observe_actor_source(case, wake, state, TerminalAttentionSource::Hook, now).await;
}

#[derive(Clone, Copy, Debug)]
enum GovernorUnavailable {
    DeliveryError,
    NoLiveGeneration,
    CrewMissing,
}

impl GovernorUnavailable {
    const ALL: [Self; 3] = [Self::DeliveryError, Self::NoLiveGeneration, Self::CrewMissing];
}

// #2488: unavailable delivery, missing live convoy, and missing crew must recover
// in one pass once reachable. Repeated reconciliation must neither freeze nor duplicate delivery.
async fn unavailable_governor_scenario(unavailable: GovernorUnavailable, restarts: &[bool]) {
    let crewed = !matches!(unavailable, GovernorUnavailable::CrewMissing);
    let case = project_supervision_case(&[]).await;
    // A governor whose workflow crews no governor seat is a governor without its crew.
    let first = admit_governor(&case, "governor", 1, if crewed { "governor" } else { "deputy" }).await;
    let delivery = case.delivery.clone();
    let mut wake = case.wake.clone();
    match unavailable {
        GovernorUnavailable::DeliveryError => delivery.unavailable.store(true, Ordering::SeqCst),
        GovernorUnavailable::NoLiveGeneration => {
            let governor = case.home.view(&first);
            case.home.engine().abandon(&governor.launch, "abandoned").await.expect("abandon the governor");
        }
        GovernorUnavailable::CrewMissing => {}
    }
    let now = flotilla_resources::clock::now();
    for restart in restarts {
        if *restart {
            wake = case.restarted_wake().await;
        }
        let objects = case.wake.local_convoys().expect("convoys");
        wake.sync_rows("flotilla", &objects).await.expect("rebuild rows");
        wake.judge_stalls_at("flotilla", &objects, now).await.expect("judge unavailable governor");
        let stalled = case.stalled().expect("stall");
        assert_eq!(stalled.rung, StallRung::Operator);
        assert!(stalled.supervisor.is_none());
        assert!(stalled.evidence.starts_with("needs decision"));
        assert_eq!(
            stalled
                .evidence
                .matches(if matches!(unavailable, GovernorUnavailable::DeliveryError) {
                    "supervisor delivery failed"
                } else {
                    "no live governor"
                })
                .count(),
            1
        );
        assert!(delivery.requests.lock().expect("deliveries").is_empty());
    }
    let began_at = case.stalled().expect("stall").began_at;
    let reachable = if crewed && !matches!(unavailable, GovernorUnavailable::NoLiveGeneration) {
        first
    } else {
        // An abandoned generation stays terminal, and a crewless one stays crewless until it ends.
        // A new live generation follows rather than resurrecting the old one.
        if !crewed {
            let governor = case.home.view(&first);
            case.home.engine().abandon(&governor.launch, "abandoned").await.expect("end the crewless governor");
        }
        admit_governor(&case, "governor", 2, "governor").await
    };
    delivery.unavailable.store(false, Ordering::SeqCst);
    for _ in 0..2 {
        let objects = case.wake.local_convoys().expect("convoys");
        wake.sync_rows("flotilla", &objects).await.expect("rebuild rows");
        wake.judge_stalls_at("flotilla", &objects, now).await.expect("judge reachable governor");
        let stalled = case.stalled().expect("stall");
        assert_eq!(stalled.rung, StallRung::Governor, "unavailability {unavailable:?}");
        assert_eq!(stalled.began_at, began_at);
        assert_eq!(stalled.supervisor.expect("supervisor").convoy, reachable);
        assert_eq!(delivery.requests.lock().expect("deliveries").len(), 1);
    }
}

/// Launches generation `generation` of wheelhouse's governor role, as `name`, its `govern`
/// vessel crewed by an agent `seat` at work; returns the launch.
async fn admit_governor(case: &Case, name: &str, generation: u64, seat: &str) -> String {
    let spec = ConvoySpec::builder()
        .workflow_ref("workflow".into())
        .project_ref("wheelhouse".into())
        .role("governor".into())
        .generation(generation)
        .build();
    let mut workflow = single_agent(seat);
    workflow.vessels[0].name = "govern".into();
    let launch = case.home.admit(name, spec, workflow).await;
    let vessel = case.home.vessel(&launch, "govern", "env");
    case.home.session(&vessel, seat, &format!("{name}-{generation}-{seat}"), "env");
    launch
}

/// The supervisor's running session, `governor-session` in the work's `supervise` vessel, with
/// this attention observed.
fn governor_session(case: &Case, supervise: &str, governor: Option<TerminalAttentionState>, now: DateTime<Utc>) {
    case.home.session(supervise, "governor", "governor-session", "env");
    let attention = governor.map(|state| TerminalAttention { state, as_of: now, source: TerminalAttentionSource::Hook });
    observe_session(&case.home, "governor-session", attention);
    if let Some(state) = governor {
        observe_agent(&case.home, "governor-session", state, TerminalAttentionSource::Hook, now);
    }
}

/// A coder beside its convoy's crew supervisor, whose session runs with this
/// attention, under a supervision policy naming that supervisor first. The coder
/// has either declared its stall or is working with its own session observed.
async fn coder_beside_governor(declared: bool, governor: Option<TerminalAttentionState>, now: DateTime<Utc>) -> Case {
    let mut workflow = supervised_workflow();
    workflow.vessels.push(
        flotilla_resources::VesselRequirement::builder()
            .name("supervise".into())
            .crew(vec![flotilla_engine_convoys_testkit::agent("governor")])
            .build(),
    );
    workflow.supervision = Some(vec![
        flotilla_resources::SupervisionTarget::ConvoyCrew { vessel: "supervise".into(), role: "governor".into() },
        flotilla_resources::SupervisionTarget::Operator,
    ]);
    let case = supervised_case(workflow, &[]).await;
    if !declared {
        case.note(|notes| notes.stalls.clear());
        resume_coder(&case);
    }
    let supervise = case.home.vessel(&case.work, "supervise", "env");
    governor_session(&case, &supervise, governor, now);
    let id = uuid::Uuid::new_v4();
    case.wake.subscriptions.inner.rows.lock().await.insert(
        id,
        LeafSubscriptionRow {
            id,
            namespace: "flotilla".into(),
            leaves: vec![leaf(LeafAddress::Work { convoy: case.work.clone(), work: "supervise".into() }, ".crew.governor.phase", "Done")],
            watcher: LeafWatcher::ReconcilerWake { convoy: case.work.clone() },
            maker: LeafMaker::Actor { vessel: "supervise".into(), role: "governor".into() },
            freshness_demand: None,
            created_at: now,
            episode_key: EpisodeKeyFields::default(),
        },
    );
    case
}

// #3893: a crew's declared stall escalates to its convoy's crew supervisor on
// its own evidence. Neither the supervisor's unjudged row (running, no attention
// yet) nor its unable row (needs input), in either row order, holds the stall
// at the operator rung.
#[tokio::test(start_paused = true)]
async fn a_declared_crew_stall_reaches_its_supervisor_beside_other_rows() {
    for governor in [None, Some(TerminalAttentionState::NeedsInput)] {
        // Rows are judged in the subscription table's hash order, which a test
        // cannot fix; 16 runs miss an order with probability about 3e-5.
        for _ in 0..16 {
            let now = flotilla_resources::clock::now();
            let case = coder_beside_governor(true, governor, now).await;
            case.wake.judge_stalls_at("flotilla", &case.objects(), now).await.expect("judge");
            let stalled = case.convoy().notes.stalls.about(Some(("work", "coder"))).cloned().expect("the coder's stall");
            assert_eq!(stalled.source, StallEvidenceSource::Crew, "governor {governor:?}");
            let supervisor = stalled.supervisor.expect("the crew rung");
            assert_eq!((supervisor.vessel.as_str(), supervisor.role.as_str()), ("supervise", "governor"), "governor {governor:?}");
            assert_eq!(case.delivery.requests.lock().expect("deliveries").iter().filter(|request| request.role == "governor").count(), 1);
        }
    }
}

// #3893: only the crew's own declaration overrides its neighbours. A coder
// unable on its session's evidence (needs input), beside a working supervisor,
// is still held: no stall is raised and nothing is escalated.
#[tokio::test(start_paused = true)]
async fn an_undeclared_unable_row_beside_an_able_row_still_holds() {
    for _ in 0..4 {
        let now = flotilla_resources::clock::now();
        let case = coder_beside_governor(false, Some(TerminalAttentionState::Working), now).await;
        observe_actor_source(&case, &case.wake, TerminalAttentionState::NeedsInput, TerminalAttentionSource::Hook, now).await;
        let convoy = case.convoy();
        assert!(convoy.stalled().is_none(), "an able neighbour holds an undeclared stall: {:?}", convoy.stalled());
        assert!(case.delivery.requests.lock().expect("deliveries").is_empty(), "nothing escalated");
    }
}

// Behaviour (#6005): a coder at a permission prompt, or whose terminal keeps refusing its turns, is
// raised though its supervisor works on: only a person can move it.
#[tokio::test(start_paused = true)]
async fn a_seat_only_a_person_can_move_is_raised_beside_an_able_row() {
    use flotilla_protocol::{AgentEventType, AgentHarness, AgentHookEvent, AttachableId, HookToolCall};
    use flotilla_resources::DeliveryRefusals;
    let ask = AgentHookEvent::builder()
        .attachable_id(AttachableId::new("coder"))
        .harness(AgentHarness::ClaudeCode)
        .event_type(AgentEventType::WaitingForPermission)
        .hook_event("PermissionRequest".into())
        .tool_call(HookToolCall { digest: "call".into(), asks: Some("Bash: ls".into()) })
        .build();
    for (state, evidence) in [
        (TerminalAttentionState::NeedsInput, "NeedsInput: its agent asks permission for Bash: ls"),
        (TerminalAttentionState::Idle, "refuses its turns: its terminal refused every turn offered since "),
    ] {
        let now = flotilla_resources::clock::now();
        let case = coder_beside_governor(false, Some(TerminalAttentionState::Working), now).await;
        let launch = case.home.fixture().terminals.record("resumed-coder").name;
        let reads = &case.wake.subscriptions.inner.lifecycle_reads;
        if state == TerminalAttentionState::NeedsInput {
            let terminals = reads.terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::HOOKS).expect("terminals");
            terminals.observations().update(&launch, |observed| observed.asks.observe(&ask));
        } else {
            let refusals = DeliveryRefusals { since: now, attempts: DeliveryRefusals::ATTENTION_AFTER, reason: "no composer".into() };
            reads.deliveries().expect("deliveries").update(&launch, |delivery| delivery.refusals = Some(refusals));
        }
        observe_actor_source(&case, &case.wake, state, TerminalAttentionSource::Hook, now).await;
        let stalled = case.convoy().notes.stalls.about(Some(("work", "coder"))).cloned().expect("the coder's stall");
        assert!(stalled.evidence.starts_with(evidence), "{stalled:?}");
        assert!(stalled.nudge_history.is_empty(), "{stalled:?}");
    }
}

/// A hook of the main agent's `hook`, for a call that would run `what`.
fn call_hook(hook: &str, what: &str) -> flotilla_protocol::AgentHookEvent {
    flotilla_protocol::AgentHookEvent::builder()
        .attachable_id(flotilla_protocol::AttachableId::new("coder"))
        .harness(flotilla_protocol::AgentHarness::ClaudeCode)
        .event_type(flotilla_protocol::AgentEventType::WaitingForPermission)
        .hook_event(hook.into())
        .tool_call(flotilla_protocol::HookToolCall { digest: what.into(), asks: Some(what.into()) })
        .build()
}

// Behaviour (#6051): a permission prompt that opens as its crew is judged is told with what it asks from
// the first, and the next one with its own, where the ladder names no person too.
#[tokio::test(start_paused = true)]
async fn a_permission_prompt_is_first_told_with_what_it_asks() {
    let mut workflow = supervised_workflow();
    workflow.supervision = Some(vec![flotilla_resources::SupervisionTarget::ProjectCrew {
        convoy_role: "governor".into(),
        vessel: String::new(),
        role: "governor".into(),
    }]);
    let case = supervised_case(workflow, &[]).await;
    case.note(|notes| notes.stalls.clear());
    let launch = resume_coder(&case);
    let now = flotilla_resources::clock::now();
    observe_actor_source(&case, &case.wake, TerminalAttentionState::Working, TerminalAttentionSource::Hook, now).await;
    assert!(case.convoy().stalled().is_none());

    let terminals = case.home.fixture().terminals.terminals.clone();
    let (opens, record) = (terminals.clone(), launch.clone());
    agents().before_next_read(move || {
        // In the order the daemon takes a hook in.
        opens.observations().update(&record, |observed| observed.asks.observe(&call_hook("PermissionRequest", "Bash: ls")));
        agents().observe(&record, flotilla_protocol::AgentActivity::NeedsInput, "PermissionRequest", now);
    });
    let evidence = || case.convoy().notes.stalls.about(Some(("work", "coder"))).expect("the coder's stall").evidence.clone();
    case.judge(&case.wake, now).await;
    assert!(evidence().starts_with("NeedsInput: its agent asks permission for Bash: ls; no live governor"), "{}", evidence());

    // Each is answered as the next opens, one whose question begins the last one's among them.
    let mut last = "Bash: ls";
    for next in ["Bash: git push; ls", "Bash: git push --force", "Bash: git push"] {
        terminals.observations().update(&launch, |observed| {
            observed.asks.observe(&call_hook("PermissionRequest", next));
            observed.asks.observe(&call_hook("PostToolUse", last));
        });
        last = next;
        for _ in 0..2 {
            case.judge(&case.wake, now).await;
            let asks = format!("NeedsInput: its agent asks permission for {next}; no live governor");
            assert!(evidence().starts_with(&asks), "{next}: {}", evidence());
        }
    }

    // One answered as it is judged, before the session is recorded moving on, is not told without it.
    case.note(|notes| notes.stalls.clear());
    agents().before_next_read(move || {
        terminals.observations().update(&launch, |observed| observed.asks.observe(&call_hook("PostToolUse", last)));
    });
    case.judge(&case.wake, now).await;
    assert!(evidence().starts_with("NeedsInput: its agent asks permission for Bash: git push; no live"), "{}", evidence());
}

// A crew's own stall remains actionable across judge ticks even when its
// workflow declares no claims. Settling the crew's seat removes that obligation.
#[tokio::test(start_paused = true)]
async fn promise_less_crew_stall_survives_judge_ticks() {
    for resolved in [CrewWorkPhase::Failed, CrewWorkPhase::HandedBack] {
        let mut workflow = supervised_workflow();
        let member = &mut workflow.vessels[0].crew[0];
        member.promises.clear();
        member.completion_conditions.clear();
        let case = supervised_case(workflow, &[]).await;
        case.wake.subscriptions.inner.rows.lock().await.clear();
        let now = flotilla_resources::clock::now();
        for tick in 0..4 {
            let objects = case.objects();
            case.wake.sync_rows("flotilla", &objects).await.expect("sync actor rows");
            case.wake.judge_stalls_at("flotilla", &objects, now + chrono::Duration::seconds(tick)).await.expect("judge tick");
            let convoy = case.convoy();
            assert!(convoy.stalled().is_some(), "crew stall erased at tick {tick}");
            assert_eq!(convoy.crew["work"]["coder"].phase, CrewWorkPhase::Stalled);
        }
        case.home.seat(&case.work, (&case.vessel, "work"), ("coder", "resumed-coder"), resolved).await;
        let objects = case.objects();
        case.wake.sync_rows("flotilla", &objects).await.expect("sync resolved rows");
        case.wake.judge_stalls_at("flotilla", &objects, now + chrono::Duration::seconds(5)).await.expect("judge resolution");
        let convoy = case.convoy();
        assert!(convoy.stalled().is_none(), "resolved {resolved:?} at {:?}: {:?}", convoy.phase, convoy.stalled());
    }
}

async fn receive_fire(events: &mut broadcast::Receiver<DaemonEvent>, subscription_id: uuid::Uuid) -> LeafFire {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let DaemonEvent::LeafFired(fire) = events.recv().await.expect("leaf event stream") {
                if fire.subscription_id == subscription_id {
                    return fire;
                }
            }
        }
    })
    .await
    .expect("leaf should fire")
}

async fn assert_leaf_subscription_contract() {
    let home = EngineHome::open("flotilla", "test-host");
    let (event_tx, _) = broadcast::channel(16);
    let refresher = refresher_at(
        &home,
        Arc::new(UnavailableChangeRequests),
        flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default(),
    );
    let table = engine_table(&home, broadcast_test_sink(event_tx.clone()), refresher);
    let connection_id = uuid::Uuid::new_v4();
    let mut events = event_tx.subscribe();
    // A wait can name a launch before it is admitted: admission reserves it first.
    let demo = home.reserve("demo").await;

    let unknown = WaitSubscriptionRequest {
        namespace: "flotilla".to_string(),
        leaves: vec![leaf(LeafAddress::Convoy { name: demo.clone() }, ".status.typo", "Landed")],
        freshness_demand: None,
    };
    let error = table.subscribe_wait(connection_id, unknown).await.expect_err("unknown path admission");
    assert!(error.contains("admitted vocabulary"));
    assert!(error.contains("work.latest-claim.disposition"));

    let absent = WaitSubscriptionRequest {
        namespace: "flotilla".to_string(),
        leaves: vec![leaf(LeafAddress::Convoy { name: demo.clone() }, ".status.phase", "Landed")],
        freshness_demand: None,
    };
    let absent_id = table.subscribe_wait(connection_id, absent).await.expect("subscribe absent leaf");
    assert!(tokio::time::timeout(Duration::from_millis(40), events.recv()).await.is_err(), "absent record must remain unknown");

    // The coder owes a decision ledger, so its launch lands once that is kept.
    home.admit_reserved(&demo, convoy_spec(), ledger_owed()).await;
    home.vessel(&demo, "work", "env");
    assert_eq!(home.view(&demo).phase, ConvoyPhase::Active);
    assert!(tokio::time::timeout(Duration::from_millis(40), events.recv()).await.is_err(), "false leaf must not fire");
    home.keep(&demo, "work", "coder").await;
    home.end(&demo, ConvoyPhase::Landed).await;
    let fire = receive_fire(&mut events, absent_id).await;
    assert_eq!(fire.leaf.address, LeafAddress::Convoy { name: demo.clone() });
    assert_eq!(fire.value, "Landed");

    let immediate = WaitSubscriptionRequest {
        namespace: "flotilla".to_string(),
        leaves: vec![
            leaf(LeafAddress::Vessel { name: "missing".to_string() }, ".status.phase", "Ready"),
            leaf(LeafAddress::Convoy { name: demo.clone() }, ".status.phase", "Landed"),
        ],
        freshness_demand: None,
    };
    let immediate_id = table.subscribe_wait(connection_id, immediate).await.expect("subscribe immediate OR-set");
    assert_eq!(receive_fire(&mut events, immediate_id).await.leaf.address, LeafAddress::Convoy { name: demo.clone() });

    let recorded_at = flotilla_resources::clock::now();
    let artifact_address = LeafAddress::Artifact {
        convoy: demo.clone(),
        producer: "reviewer".to_string(),
        kind: "review-round".to_string(),
        subject: "head-X".to_string(),
    };
    let artifact_wait = WaitSubscriptionRequest {
        namespace: "flotilla".to_string(),
        leaves: vec![leaf(artifact_address.clone(), ".summary.disposition", "approve")],
        freshness_demand: Some(recorded_at - chrono::Duration::seconds(1)),
    };
    let artifact_id = table.subscribe_wait(connection_id, artifact_wait).await.expect("subscribe artifact leaf");
    let name = flotilla_resources::address::record_name(
        &flotilla_resources::address::artifact_address(&demo, "reviewer", "review-round", "head-X").expect("artifact address"),
    )
    .expect("record name");
    home.keyed::<Artifact>()
        .create(
            "flotilla",
            &InputMeta::builder().name(name).build(),
            flotilla_resources::ArtifactSpec::builder()
                .convoy(demo.clone())
                .producer("reviewer".to_string())
                .kind("review-round".to_string())
                .subject("head-X".to_string())
                .summary(BTreeMap::from([("disposition".to_string(), serde_json::json!("approve"))]))
                .digest(flotilla_resources::artifact::blob_digest_of(b"review"))
                .size(1)
                .media_type("text/plain".to_string())
                .recorded_at(recorded_at)
                .expires_at(recorded_at + chrono::Duration::days(1))
                .build(),
        )
        .await
        .expect("publish artifact");
    assert_eq!(receive_fire(&mut events, artifact_id).await.leaf.address, artifact_address);

    table.unsubscribe_connection(connection_id).await;
    assert!(table.rows().await.is_empty(), "connection teardown must remove WaitCaller rows");
}

// #2701: a merged PR wakes an unclaimed crew exactly once, including after
// subscription reconstruction. A claimed or terminal crew is never reopened.
async fn merged_unclaimed_scenario(repeats: usize, unknown_head: bool, stalled: bool, open_ledger: bool) {
    use flotilla_resources::convoy::engine::Actor;
    use flotilla_resources::{Observation, ObservedChangeRequestState};
    let (surface, home) = engine_backend().await;
    let wake = supervision_wake(&home);
    let table = &wake.subscriptions;
    let actuator = Arc::new(RecordingTurnDelivery::default());
    table.set_turn_delivery_actuator(actuator.clone()).await;
    let base = flotilla_resources::clock::now() - chrono::Duration::seconds(2);
    let records = surface.listed::<ChangeRequest>();
    let name = cr_name("github.com", "flotilla-org/flotilla", 2596);
    // The home's Host is the forge's only observer, so the record is its own: a foreign
    // authority would be taken over, and its observation dropped, once a row demands it.
    let spec = flotilla_resources::ChangeRequestSpec::builder()
        .service("github.com".into())
        .scope("flotilla-org/flotilla".into())
        .number(2596)
        .observing_authority("test-host".into())
        .build();
    records.create("flotilla", &InputMeta::builder().name(name.clone()).build(), spec.clone()).await.expect("PR record");
    // Pending and terminal crews do not owe an active settlement turn.
    for phase in [CrewWorkPhase::Pending, CrewWorkPhase::Done, CrewWorkPhase::Failed, CrewWorkPhase::HandedBack] {
        let launch = produced_pr_launch(&home, "single-agent", "coder", phase).await;
        let updated = home.view(&launch);
        wake.sync_rows("flotilla", &HashMap::from([(launch, Arc::new(updated))])).await.expect("inactive subscriptions");
        assert!(
            !table
                .rows()
                .await
                .iter()
                .any(|row| matches!(&row.watcher, LeafWatcher::TurnDelivery { source, .. } if source == "merged-unclaimed")),
            "{phase:?}"
        );
    }
    // An unclaimed crew still at work. (A crew reads Interrupted only once its vessel is lost,
    // which interrupts the launch too, and an Interrupted launch arms no rows.)
    let launch = produced_pr_launch(&home, "single-agent", "coder", CrewWorkPhase::Working).await;
    let launch = launch.as_str();
    if stalled {
        use flotilla_resources::promises::{PromiseKind, PromiseOperation, PromiseSource, Submission};
        let engine = home.engine();
        // The launch owes the workflow's promises: the crew submits its PR to the PR promise, and
        // without an open ledger an operator waives the ledger promise.
        let mut operations = vec![(
            Actor::Crew,
            PromiseOperation::Submit {
                id: "template/pr".into(),
                kind: PromiseKind::Pr,
                source: PromiseSource::Crew,
                submission: Submission {
                    reference: "cr/github.com/flotilla-org/flotilla/2596".into(),
                    metadata: BTreeMap::new(),
                    submitted_at: Some(base),
                    verdict: None,
                },
            },
        )];
        if !open_ledger {
            operations.push((
                Actor::Operator,
                PromiseOperation::Retract { id: "template/decision-ledger".into(), reason: "not required in this scenario".into() },
            ));
        }
        for (actor, operation) in operations {
            let convoy = home.view(launch);
            engine.promise(&convoy.launch, "work", "coder", &operation, actor).await.expect("the promise edit");
        }
        let reason = flotilla_resources::StallReason::Infra;
        let (vessel, role, message) = ("work".into(), "coder".into(), "waiting on PR".into());
        home.patch(launch, &NotePatch::StallCrew { vessel, role, at: base, reason, proposed_disposition: None, message });
        let convoy = home.view(launch);
        assert_eq!(convoy.crew["work"]["coder"].phase, CrewWorkPhase::Stalled);
        assert_eq!(convoy.stalled().expect("crew stall").rung, StallRung::Operator);
    }
    let observed = flotilla_resources::ChangeRequestStatus {
        failing_checks: Vec::new(),
        state: Observation::known(ObservedChangeRequestState::Merged, flotilla_resources::clock::now()),
        head_sha: if unknown_head {
            Observation::unknown(flotilla_resources::clock::now())
        } else {
            Observation::known("merged-head".into(), flotilla_resources::clock::now())
        },
        title: Default::default(),
        author: Default::default(),
        review_decision: Default::default(),
        review_requested_from_owner: Default::default(),
        checks: Observation::known(ObservedChecks::Pass, flotilla_resources::clock::now()),
        mergeable: Default::default(),
        review: flotilla_resources::ChangeRequestReviewObservation { actionable_at_head: Default::default() },
    };
    // Arm this launch's rows before the PR is observed: the sync retires the earlier launches'
    // rows, and the record they alone demanded is collected; the observer writes it again when it
    // next observes the PR, as below. Disarm their watches so the merged observation fires only
    // through the deterministic evaluation below.
    let objects = HashMap::from([(launch.to_owned(), Arc::new(home.view(launch)))]);
    wake.sync_rows("flotilla", &objects).await.expect("active subscriptions");
    for task in table.inner.tasks.lock().await.drain().map(|(_, task)| task) {
        task.abort();
    }
    // The armed rows demand the PR, so its observer's refresh loop creates the record when it
    // first runs, in no order against this test: whichever creates it first wins.
    let record = match records.create("flotilla", &InputMeta::builder().name(name.clone()).build(), spec.clone()).await {
        Ok(record) => record,
        Err(ResourceError::Conflict { .. }) => records.get("flotilla", &name).await.expect("observed PR record"),
        Err(error) => panic!("record: {error}"),
    };
    let record = records.set_status("flotilla", &name, &record.metadata.resource_version, &observed).await.expect("merged observation");
    if stalled {
        let observed = observe_promise(&home, launch, &BTreeMap::from([(name.clone(), record.clone())]), &BTreeMap::new()).await;
        assert!(observed, "PR merge keeps submitted promise");
        let convoy = home.view(launch);
        let submitted = flotilla_resources::promises::owned(&convoy.launch.promises, "work", "coder")
            .iter()
            .find(|promise| promise.id == "template/pr")
            .expect("submitted promise")
            .state;
        assert_eq!(submitted, flotilla_resources::promises::PromiseState::Kept);
        if !open_ledger {
            // With the ledger waived, the merge keeps the last promise the crew owed: that is its
            // claim, so the launch lands and no merged-unclaimed turn is armed.
            assert_eq!(convoy.phase, ConvoyPhase::Landing);
            let objects = HashMap::from([(launch.to_owned(), Arc::new(home.view(launch)))]);
            wake.sync_rows("flotilla", &objects).await.expect("subscriptions");
            assert!(!table
                .rows()
                .await
                .iter()
                .any(|row| matches!(&row.watcher, LeafWatcher::TurnDelivery { source, .. } if source == "merged-unclaimed")));
            return;
        }
    }
    for _ in 0..repeats {
        let objects = HashMap::from([(launch.to_owned(), Arc::new(home.view(launch)))]);
        wake.sync_rows("flotilla", &objects).await.expect("subscriptions");
        for task in table.inner.tasks.lock().await.drain().map(|(_, task)| task) {
            task.abort();
        }
        let rows = table.rows().await;
        let row = rows
            .iter()
            .find(|row| matches!(&row.watcher, LeafWatcher::TurnDelivery { source, .. } if source == "merged-unclaimed"))
            .expect("merged subscription");
        let empty = HashMap::new();
        let change_requests = HashMap::from([(name.clone(), record.clone())]);
        let subjects = LeafSubjects {
            convoys: &objects,
            vessels: &empty,
            change_requests: &change_requests,
            issues: &HashMap::new(),
            artifacts: &HashMap::new(),
        };
        let fire = evaluate_row(
            row,
            &subjects,
            &RowDependencies::derive(row, &[]).names,
            LeafObservationStaleness { change_request: Duration::from_secs(60), issue: Duration::from_secs(60) },
        )
        .expect("evaluate merged")
        .expect("merged fires");
        table.fire(row.id, fire).await;
        // Exercise competing CI and review firings from the same merged record.
        for competing in
            rows.iter().filter(|candidate| candidate.id != row.id && matches!(candidate.watcher, LeafWatcher::TurnDelivery { .. }))
        {
            if let Some(fire) = evaluate_row(
                competing,
                &subjects,
                &RowDependencies::derive(competing, &[]).names,
                LeafObservationStaleness { change_request: Duration::from_secs(60), issue: Duration::from_secs(60) },
            )
            .expect("competing evaluation")
            {
                table.fire(competing.id, fire).await;
            }
        }
        let LeafWatcher::TurnDelivery { source, rule, .. } = &row.watcher else { unreachable!() };
        table.deliver_turn(row.id, launch, source, rule, &row.leaves[0]).await.expect("duplicate delivery");
        assert_eq!(actuator.requests.lock().expect("requests").len(), 1);
        let current = home.view(launch);
        assert_eq!(current.notes.turn_deliveries["merged-unclaimed"].episodes.len(), 1);
    }
    let brief = actuator.requests.lock().expect("requests")[0].brief.clone();
    // With no pending promises, merged settlement preserves the existing brief
    // without appending an empty promise-resolution section.
    if !stalled {
        assert!(!brief.contains("Resolve these non-terminal promises"));
    }
    if stalled {
        assert_eq!(brief.contains("- `template/decision-ledger` (decision-ledger)"), open_ledger);
        assert!(!brief.contains("- `template/pr`"));
        let current = home.view(launch);
        assert_eq!(current.crew["work"]["coder"].phase, CrewWorkPhase::Working);
    }
    let (kind, _, revision) = turn_subject(&actuator.requests.lock().unwrap()[0]);
    assert_eq!(kind, flotilla_address::Kind::ChangeRequest);
    if unknown_head {
        // The change request at its observation record's revision.
        assert!(!revision.is_empty());
    } else {
        assert_eq!(revision, "merged-head");
    }
    assert!(actuator.requests.lock().expect("requests")[0].brief.contains("PR merged"));
    assert!(actuator.requests.lock().expect("requests")[0].brief.contains("decision ledger"));
    if stalled {
        if open_ledger {
            let artifacts = surface.listed::<Artifact>();
            let ledger_name = flotilla_resources::address::record_name(
                &flotilla_resources::address::artifact_address(launch, "coder", "decision-ledger", launch).expect("artifact address"),
            )
            .expect("record name");
            let ledger = artifacts
                .create(
                    "flotilla",
                    &InputMeta::builder().name(ledger_name.clone()).build(),
                    flotilla_resources::ArtifactSpec::builder()
                        .convoy(launch.into())
                        .producer("coder".into())
                        .kind("decision-ledger".into())
                        .subject(launch.into())
                        .digest(flotilla_resources::artifact::blob_digest_of(b"ledger"))
                        .size(1)
                        .media_type("text/markdown".into())
                        .expires_at(flotilla_resources::clock::now() + chrono::Duration::days(1))
                        .build(),
                )
                .await
                .expect("ledger artifact");
            let artifacts = BTreeMap::from([(ledger_name, ledger)]);
            let change_requests = BTreeMap::from([(name.clone(), record.clone())]);
            for _ in 0..8 {
                if !observe_promise(&home, launch, &change_requests, &artifacts).await {
                    break;
                }
            }
        }
        let read = home.view(launch);
        assert!(flotilla_resources::promises::pending(&read.launch.promises, "work", "coder").is_empty());
        // Every promise kept is the crew's settlement: the launch lands once delivered.
        assert_eq!(read.phase, ConvoyPhase::Landing);
        let reconciler = ConvoyReconciler::new(home.reads(), Arc::new(HeldHosts::default()), home.path(), home.message_path(), "flotilla")
            .with_change_requests(surface.keyed::<ChangeRequest>(), Duration::from_secs(60));
        let passing = home.reads();
        let passed = launch.to_owned();
        // Its own edits are what pass it again, as the controller's log follows them.
        let controller = tokio::spawn(async move {
            loop {
                let convoy = convoy_reads::held(passing.as_ref(), &passed).expect("convoy");
                reconciler.pass(&convoy).await.expect("pass");
                tokio::task::yield_now().await;
            }
        });
        let landed = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if home.view(launch).phase == ConvoyPhase::Landed {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(landed.is_ok(), "merged stalled crew completes and convoy lands: {:?}", home.view(launch));
        controller.abort();
        // The stalled scenario ends at Landed; cached-row and claimed-crew
        // assertions below exercise the non-stalled path before landing.
        return;
    }
    // The crew settles: an operator keeps what it owes.
    home.keep(launch, "work", "coder").await;
    assert_eq!(home.view(launch).phase, ConvoyPhase::Landing);
    let stale_row = table
        .rows()
        .await
        .into_iter()
        .find(|row| matches!(&row.watcher, LeafWatcher::TurnDelivery { source, .. } if source == "merged-unclaimed"))
        .expect("cached merge row");
    let LeafWatcher::TurnDelivery { source, rule, .. } = &stale_row.watcher else { unreachable!() };
    // A cached firing must recheck the parked settlement claim. Clear the episode to prove
    // eligibility, rather than deduplication, prevents reopening a claimed crew.
    home.note(launch, |notes| notes.turn_deliveries.clear());
    table.deliver_turn(stale_row.id, launch, source, rule, &stale_row.leaves[0]).await.expect("cached firing after claim");
    assert_eq!(actuator.requests.lock().expect("requests").len(), 1);
    let updated = home.view(launch);
    wake.sync_rows("flotilla", &HashMap::from([(launch.to_owned(), Arc::new(updated))])).await.expect("settled subscriptions");
    assert!(!table
        .rows()
        .await
        .iter()
        .any(|row| matches!(&row.watcher, LeafWatcher::TurnDelivery { source, .. } if source == "merged-unclaimed")));
}

// #2596: an active crew with a produced PR yields while checks are pending;
// settled checks deliver once per head, with the existing episode ceiling.
/// The PR the settlement scenarios' crews produce.
fn produced_pr() -> flotilla_protocol::Subject {
    flotilla_protocol::Subject {
        kind: flotilla_protocol::SubjectKind::ChangeRequest,
        source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "flotilla-org/flotilla".into() },
        id: "2596".into(),
    }
}

/// Records the next promise observation `change_requests` and `artifacts` show of launch `launch`,
/// as the convoy reconciler records it; whether there was one.
async fn observe_promise(
    home: &EngineHome,
    launch: &str,
    change_requests: &BTreeMap<String, ResourceObject<ChangeRequest>>,
    artifacts: &BTreeMap<String, ResourceObject<Artifact>>,
) -> bool {
    let convoy = home.view(launch);
    let due = flotilla_resources::promises::due_observations(
        &convoy,
        change_requests,
        artifacts,
        &[],
        flotilla_resources::clock::now(),
        Duration::from_secs(60),
    );
    let Some(DueObservation { vessel, role, operation }) = due.into_iter().next() else {
        return false;
    };
    let observer = flotilla_resources::convoy::engine::Actor::Observer;
    home.engine().promise(&convoy.launch, &vessel, &role, &operation, observer).await.expect("the observed promise edge");
    true
}

/// The stock workflow `workflow_ref` names, frozen as admission freezes it.
fn stock_snapshot(workflow_ref: &str) -> WorkflowSnapshot {
    let workflow = match workflow_ref {
        "implement-review" => flotilla_resources::implement_review_workflow_spec(),
        "single-agent" => flotilla_resources::single_agent_workflow_spec(),
        other => panic!("no stock workflow `{other}`"),
    };
    WorkflowSnapshot {
        cascade: None,
        stall_nudges: workflow.stall_nudges,
        supervision: workflow.supervision,
        exit: workflow.exit,
        turn_delivery: workflow.turn_delivery,
        vessels: workflow.vessels,
    }
}

/// A launch on stock workflow `workflow_ref`, named for `phase`, running in its vessel, whose crew
/// claimed [`produced_pr`] as what it produces, and whose `role` seat reads `phase`.
async fn produced_pr_launch(home: &EngineHome, workflow_ref: &str, role: &str, phase: CrewWorkPhase) -> String {
    let launch = home
        .admit(
            &format!("checks-wake-{phase:?}").to_lowercase(),
            ConvoySpec::builder().workflow_ref(workflow_ref.into()).project_ref("flotilla".into()).build(),
            stock_snapshot(workflow_ref),
        )
        .await;
    let vessel = home.vessel(&launch, "work", "env");
    let convoy = home.view(&launch);
    home.engine().link(&convoy.launch, &produced_pr(), SubjectDiscoverySource::Claim).await.expect("the crew claims its PR");
    let session = format!("{}-{role}", launch.replace('#', "-"));
    home.seat(&launch, (&vessel, "work"), (role, &session), phase).await;
    // What is observed of the PR comes after the work started: evidence no newer asks for nothing.
    tokio::time::advance(Duration::from_secs(1)).await;
    launch
}

/// The single-agent workflow [`launch_at`] admits: its coder owes a decision ledger.
fn ledger_owed() -> WorkflowSnapshot {
    let mut workflow = single_agent("coder");
    workflow.vessels[0].crew[0].promises = vec![flotilla_resources::TemplatePromise::decision_ledger("coder")];
    workflow
}

/// Admits `name` with `workflow` (a [`ledger_owed`] one) and brings the launch to
/// `phase` by the facts that make it so: Active runs its vessel; Interrupted loses it; Landing
/// keeps what the coder owes; Landed then delivers it; Failed and Abandoned end it so. (No launch
/// reads Pending: one with no work to start is refused.) Returns the launch.
async fn launch_at(home: &EngineHome, name: &str, workflow: WorkflowSnapshot, phase: ConvoyPhase) -> String {
    let launch = home.admit(name, convoy_spec(), workflow).await;
    let vessel = home.vessel(&launch, "work", "env");
    match phase {
        ConvoyPhase::Interrupted => {
            home.fixture().vessels.step(&vessel, VesselStep::Lost { reason: "environment lost".into() });
        }
        ConvoyPhase::Landing | ConvoyPhase::Landed => home.keep(&launch, "work", "coder").await,
        _ => {}
    }
    if phase.is_terminal() {
        home.end(&launch, phase).await;
    }
    assert_eq!(home.view(&launch).phase, phase, "the launch's facts read as its phase");
    launch
}

/// [`landing_launch_with_vessel`], its vessel then released: the checkout it never made is
/// discharged, so only the exit table decides settlement. Returns the launch.
async fn landing_launch(home: &EngineHome, name: &str, spec: ConvoySpec, exit: ExitDeclaration) -> String {
    let (launch, vessel) = landing_launch_with_vessel(home, name, spec, exit).await;
    home.fixture().vessels.step(&vessel, VesselStep::Released);
    assert_eq!(home.view(&launch).phase, ConvoyPhase::Landing);
    launch
}

/// Admits `name` with `spec` and exit `exit`, its coder owing a decision ledger, starts the
/// coder, and keeps its ledger: the launch is Landing, its vessel live. Returns the launch and
/// its vessel.
async fn landing_launch_with_vessel(home: &EngineHome, name: &str, spec: ConvoySpec, exit: ExitDeclaration) -> (String, String) {
    let mut workflow = ledger_owed();
    workflow.exit = Some(exit);
    let launch = home.admit(name, spec, workflow).await;
    let vessel = home.vessel(&launch, "work", "env");
    let session = format!("{}-coder", launch.replace('#', "-"));
    home.seat(&launch, (&vessel, "work"), ("coder", &session), CrewWorkPhase::Working).await;
    home.keep(&launch, "work", "coder").await;
    assert_eq!(home.view(&launch).phase, ConvoyPhase::Landing);
    (launch, vessel)
}

/// The convoy reconciler over `home`'s engine, observing change requests no older than
/// `stale_after` when given it, passed as the daemon's Convoy controller passes it: each convoy at
/// the start, then each convoy the leaf rows of `table` wake, each the engine edits and each whose
/// vessel's record the log commits.
fn convoy_controller(
    home: &EngineHome,
    table: &LeafSubscriptionTable,
    stale_after: Option<Duration>,
) -> tokio::task::JoinHandle<Result<(), ResourceError>> {
    // These convoys place on no host: no Host is read and no Host change wakes them.
    let reconciler = ConvoyReconciler::new(home.reads(), Arc::new(HeldHosts::default()), home.path(), home.message_path(), "flotilla");
    let reconciler = match stale_after {
        Some(stale_after) => reconciler.with_change_requests(home.keyed::<ChangeRequest>(), stale_after),
        None => reconciler,
    };
    let mut rows = table.reconciler_wakes("flotilla".into());
    let mut edits = home.reads().convoys().expect("the convoys").changes();
    let vessels = Arc::clone(&home.fixture().vessels.vessels);
    let follower = vessels.follow(Arc::clone(home.service())).expect("follow the vessels");
    let mut vessel_changes = vessels.changes();
    let reads = home.reads();
    tokio::spawn(async move {
        let _follower = tokio_util::task::AbortOnDropHandle::new(follower);
        let pass = |name: String| {
            let (reads, reconciler) = (Arc::clone(&reads), reconciler.clone());
            async move {
                match convoy_reads::get(reads.as_ref(), &name).map_err(ResourceError::other)? {
                    Some(convoy) => reconciler.pass(&convoy).await.map(drop),
                    None => Ok(()),
                }
            }
        };
        let local = || {
            let listed = convoy_reads::listed(reads.as_ref()).map_err(ResourceError::other)?;
            Ok::<_, ResourceError>(listed.convoys.into_iter().filter(|convoy| convoy.here).map(|convoy| convoy.launch.name))
        };
        for name in local()? {
            pass(name).await?;
        }
        loop {
            let name = tokio::select! {
                wake = rows.next() => match wake {
                    Some(Ok(name)) => name,
                    Some(Err(why)) => return Err(ResourceError::other(why)),
                    None => return Ok(()),
                },
                edit = edits.recv() => match edit {
                    Ok(RecordChange::Changed { name, .. }) => name,
                    Ok(RecordChange::Rescanned) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                },
                change = vessel_changes.recv() => match change {
                    Ok(RecordChange::Changed { name, home }) => match vessels.get(&name, Some(&home)).map_err(ResourceError::other)? {
                        Some(vessel) => vessel.convoy,
                        None => continue,
                    },
                    Ok(RecordChange::Rescanned) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        for name in local()? {
                            pass(name).await?;
                        }
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                },
            };
            pass(name).await?;
        }
    })
}

/// The coder of launch `launch` submits the decision ledger it owes, at `reference`, at `at`.
async fn submit_ledger(home: &EngineHome, launch: &str, reference: &str, at: DateTime<Utc>) {
    use flotilla_resources::promises::{owned, PromiseKind, PromiseOperation, Submission};
    let convoy = home.view(launch);
    let ledger = owned(&convoy.launch.promises, "work", "coder")
        .iter()
        .find(|promise| promise.kind == PromiseKind::DecisionLedger)
        .expect("the ledger the coder owes")
        .clone();
    let operation = PromiseOperation::Submit {
        id: ledger.id,
        kind: PromiseKind::DecisionLedger,
        source: ledger.source,
        submission: Submission { reference: reference.into(), metadata: BTreeMap::new(), submitted_at: Some(at), verdict: None },
    };
    let crew = flotilla_resources::convoy::engine::Actor::Crew;
    home.engine().promise(&convoy.launch, "work", "coder", &operation, crew).await.expect("the coder submits its ledger");
}

/// Whether this home's notes changed since `notes` last looked: a write.
/// Waits until `wake`'s views have heard change request `record` as it now reads: a judge reads
/// a change request through them.
async fn change_request_heard(wake: &ReconcilerWake, record: &ResourceObject<ChangeRequest>) {
    let cell = wake.views("flotilla").await.expect("views");
    view_heard(&cell.get().expect("initialized views").change_requests, record).await;
}

async fn view_heard<T: flotilla_resources::Resource>(view: &flotilla_store::WatchView<T>, object: &ResourceObject<T>) {
    let (name, current) = (&object.metadata.name, &object.metadata.resource_version);
    let mut changes = view.subscribe();
    let have = std::sync::Mutex::new(Vec::new());
    // Engine reads run on blocking threads, which a loaded test process may hold back.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let heard = view.shared_named(name).await.expect("view");
            *have.lock().unwrap() = heard.iter().map(|r| r.object.metadata.resource_version.clone()).collect::<Vec<_>>();
            if heard.iter().any(|read| read.object.metadata.resource_version == *current) {
                return;
            }
            changes.changed().await.expect("the view runs");
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the views hear {name} at {current}: they hold {:?}", have.lock().unwrap()));
}

fn notes_changed(notes: &mut broadcast::Receiver<String>) -> bool {
    let mut changed = false;
    loop {
        match notes.try_recv() {
            Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => changed = true,
            Err(_) => return changed,
        }
    }
}

async fn active_checks_scenario(outcomes: &[bool], watch_events: bool, role: &str) {
    use flotilla_resources::{Observation, ObservedChecks};

    let (surface, home) = engine_backend().await;
    let wake = supervision_wake(&home);
    let table = &wake.subscriptions;
    let actuator = Arc::new(RecordingTurnDelivery::default());
    table.set_turn_delivery_actuator(actuator.clone()).await;
    let workflow = if role == "reviewer" { "implement-review" } else { "single-agent" };
    let records = surface.listed::<ChangeRequest>();
    let name = cr_name("github.com", "flotilla-org/flotilla", 2596);
    records
        .create(
            "flotilla",
            &InputMeta::builder().name(name.clone()).build(),
            flotilla_resources::ChangeRequestSpec::builder()
                .service("github.com".into())
                .scope("flotilla-org/flotilla".into())
                .number(2596)
                .observing_authority("test-host".into())
                .build(),
        )
        .await
        .expect("PR record");
    // Pending roles await handoff, and handed-back or failed roles must not be reopened by CI/review
    // probes. A Done seat has claimed by keeping its promises, and its landing launch still gets
    // check failures and actionable reviews after the claim (#3108 Q5). Each phase is a launch
    // whose seat's facts read so.
    let mut inactive = Vec::new();
    for phase in [CrewWorkPhase::Pending, CrewWorkPhase::Done, CrewWorkPhase::HandedBack, CrewWorkPhase::Failed] {
        let launch = produced_pr_launch(&home, workflow, role, phase).await;
        let updated = home.view(&launch);
        wake.sync_rows("flotilla", &HashMap::from([(launch.clone(), Arc::new(updated))])).await.expect("inactive subscriptions");
        let armed = table.rows().await.iter().any(|row| {
            matches!(&row.watcher, LeafWatcher::TurnDelivery { rule, .. }
            if matches!(flotilla_resources::legacy_field_path(&rule.on.path).as_str(), ".checks" | ".review.actionable-at-head"))
        });
        // A Done reviewer beside a coder still pending leaves its launch Active, where a claimed
        // seat is not probed.
        let landing = home.view(&launch).phase == ConvoyPhase::Landing;
        assert_eq!(armed, phase == CrewWorkPhase::Done && landing, "{phase:?}");
        inactive.push((phase, launch, landing));
    }
    // A working crew. (An Interrupted crew's launch is Interrupted too, and arms no rows.)
    let launch = produced_pr_launch(&home, workflow, role, CrewWorkPhase::Working).await;
    let updated = home.view(&launch);
    wake.sync_rows("flotilla", &HashMap::from([(launch.clone(), Arc::new(updated))])).await.expect("active subscriptions");
    assert!(table.rows().await.iter().any(|row| matches!(&row.watcher, LeafWatcher::TurnDelivery { rule, .. } if rule.to.role == role && flotilla_resources::legacy_field_path(&rule.on.path) == ".checks")));
    let launch = launch.as_str();
    let objects = HashMap::from([(launch.to_owned(), Arc::new(home.view(launch)))]);
    // Drive each evaluation deterministically, using the same evaluator and
    // firing path as the resource watch, rather than scheduling background watches.
    if !watch_events {
        for task in table.inner.tasks.lock().await.drain().map(|(_, task)| task) {
            task.abort();
        }
    }
    let row = table
        .rows()
        .await
        .into_iter()
        .find(|row| {
            matches!(&row.watcher,
                LeafWatcher::TurnDelivery { rule, .. } if rule.to.role == role && flotilla_resources::legacy_field_path(&rule.on.path) == ".checks"
            )
        })
        .expect("active checks-settled subscription");
    let LeafWatcher::TurnDelivery { source, rule, .. } = &row.watcher else { unreachable!() };
    // Subscribe before writing observations so a delivery racing the status
    // read remains buffered, with no polling or missed notification.
    let mut noted = home.engine().memory().subscribe();
    for (index, pass) in outcomes.iter().enumerate() {
        for checks in [None, Some(ObservedChecks::Pending), Some(if *pass { ObservedChecks::Pass } else { ObservedChecks::Fail })] {
            let observed = flotilla_resources::ChangeRequestStatus {
                failing_checks: Vec::new(),
                title: Default::default(),
                author: Default::default(),
                review_decision: Default::default(),
                review_requested_from_owner: Default::default(),
                state: Default::default(),
                head_sha: Observation::known(format!("head-{index}"), flotilla_resources::clock::now()),
                checks: Observation { value: checks, observed_at: flotilla_resources::clock::now() },
                review: flotilla_resources::ChangeRequestReviewObservation { actionable_at_head: Default::default() },
                mergeable: Default::default(),
            };
            let updated = loop {
                let current = records.get("flotilla", &name).await.expect("record");
                match records.set_status("flotilla", &name, &current.metadata.resource_version, &observed).await {
                    Ok(updated) => break updated,
                    Err(ResourceError::Conflict { .. }) => continue,
                    Err(error) => panic!("observe checks: {error}"),
                }
            };
            let empty = HashMap::new();
            let change_requests = HashMap::from([(name.clone(), updated)]);
            let fire = evaluate_row(
                &row,
                &LeafSubjects {
                    convoys: &objects,
                    vessels: &empty,
                    change_requests: &change_requests,
                    issues: &HashMap::new(),
                    artifacts: &HashMap::new(),
                },
                &RowDependencies::derive(&row, &[]).names,
                LeafObservationStaleness { change_request: Duration::from_secs(60), issue: Duration::from_secs(60) },
            )
            .expect("evaluate checks");
            assert_eq!(fire.is_some(), checks.is_some_and(|value| value != ObservedChecks::Pending));
            if let Some(fire) = fire {
                if watch_events {
                    tokio::time::timeout(Duration::from_secs(2), async {
                        loop {
                            let current = home.view(launch);
                            if current.notes.turn_deliveries.get(source).is_some_and(|state| state.episodes.len() == index + 1) {
                                break;
                            }
                            noted.recv().await.expect("delivery event");
                        }
                    })
                    .await
                    .expect("the leaf's watch delivers settled checks");
                } else {
                    table.fire(row.id, fire).await;
                }
                table.deliver_turn(row.id, launch, source, rule, &row.leaves[0]).await.expect("duplicate observation");
            } else {
                // A firing left from an earlier observation (a second wake still in flight) reaches
                // delivery after this one is written, and finds nothing settled to deliver.
                table.deliver_turn(row.id, launch, source, rule, &row.leaves[0]).await.expect("stale firing");
            }
            let convoy = home.view(launch);
            let settled = checks.is_some_and(|value| value != ObservedChecks::Pending);
            // Each new head is progress: the episode limit never holds a
            // crew that keeps pushing review rounds (#3565).
            assert_eq!(convoy.notes.turn_deliveries.get(source).map_or(0, |state| state.episodes.len()), index + usize::from(settled));
            assert_eq!(actuator.requests.lock().expect("requests").len(), index + usize::from(settled));
            if settled {
                // Agent-facing observations use the same plain convoy words
                // as the leaf vocabulary, including unknown review evidence.
                let requests = actuator.requests.lock().expect("requests");
                let brief = &requests.last().expect("settled turn").brief;
                assert!(brief.contains(&format!("- Checks: {}", if *pass { "pass" } else { "fail" })));
                assert!(brief.contains("- Review actionable at head: unknown"));
            }
        }
    }
    assert_eq!(actuator.holds.load(Ordering::SeqCst), 0);
    {
        let requests = actuator.requests.lock().expect("requests");
        assert!(requests[0].brief.contains("Head SHA: `head-0`"));
        assert!(requests[0].brief.contains("Inspect checks and reviews"));
    }
    // Drive review feedback through the same active delivery path for both
    // roles; the review source deduplicates independently of settled checks.
    for task in table.inner.tasks.lock().await.drain().map(|(_, task)| task) {
        task.abort();
    }
    // A cached checks row cannot reopen an inactive role, even for a new
    // settled head that has no delivery episode yet. At a Done seat of a landing
    // launch the head settled after its claim, so the cached row delivers.
    loop {
        let current = records.get("flotilla", &name).await.expect("record");
        let mut observed = current.status.expect("observation");
        observed.head_sha = Observation::known("inactive-head".into(), flotilla_resources::clock::now());
        observed.checks = Observation::known(ObservedChecks::Pass, flotilla_resources::clock::now());
        match records.set_status("flotilla", &name, &current.metadata.resource_version, &observed).await {
            Ok(_) => break,
            Err(ResourceError::Conflict { .. }) => continue,
            Err(error) => panic!("observe inactive head: {error}"),
        }
    }
    let mut requests_before = actuator.requests.lock().expect("requests").len();
    let holds_before = actuator.holds.load(Ordering::SeqCst);
    for (phase, inactive, landing) in &inactive {
        // Keep the old row armed to model delivery racing its removal: it fires for a launch
        // whose seat no longer works.
        table.deliver_turn(row.id, inactive, source, rule, &row.leaves[0]).await.expect("ignore cached inactive row");
        requests_before += usize::from(*phase == CrewWorkPhase::Done && *landing);
        assert_eq!(actuator.requests.lock().expect("requests").len(), requests_before, "{phase:?}");
        assert_eq!(actuator.holds.load(Ordering::SeqCst), holds_before, "{phase:?}");
        let current = home.view(inactive);
        assert_eq!(current.crew["work"][role].phase, *phase);
    }
    loop {
        let current = records.get("flotilla", &name).await.expect("record");
        let mut observed = current.status.expect("observation");
        observed.review.actionable_at_head = Observation::known(true, flotilla_resources::clock::now());
        observed.mergeable = Observation::known(flotilla_resources::ObservedMergeability::Conflicting, flotilla_resources::clock::now());
        match records.set_status("flotilla", &name, &current.metadata.resource_version, &observed).await {
            Ok(_) => break,
            Err(ResourceError::Conflict { .. }) => continue,
            Err(error) => panic!("observe feedback: {error}"),
        }
    }
    let review = table
        .rows()
        .await
        .into_iter()
        .find(|row| {
            matches!(&row.watcher,
                LeafWatcher::TurnDelivery { rule, .. } if rule.to.role == role && flotilla_resources::legacy_field_path(&rule.on.path) == ".review.actionable-at-head"
            )
        })
        .expect("active review subscription");
    let LeafWatcher::TurnDelivery { source, rule, .. } = &review.watcher else { unreachable!() };
    let before = actuator.requests.lock().expect("requests").len();
    table.deliver_turn(review.id, launch, source, rule, &review.leaves[0]).await.expect("active review turn");
    table.deliver_turn(review.id, launch, source, rule, &review.leaves[0]).await.expect("duplicate review");
    {
        let requests = actuator.requests.lock().expect("requests");
        assert_eq!(requests.len(), before + 1);
        assert_eq!(requests.last().expect("review request").role, role);
        assert!(requests.last().expect("review request").brief.contains("- Review actionable at head: true"));
    }
    if role == "coder" {
        // Active conflict turns honor the workflow's declared instructions.
        let conflict = table.rows().await.into_iter().find(|row| is_conflict_probe(&row.leaves[0])).expect("active conflict subscription");
        let LeafWatcher::TurnDelivery { source, rule, .. } = &conflict.watcher else { unreachable!() };
        table.deliver_turn(conflict.id, launch, source, rule, &conflict.leaves[0]).await.expect("active conflict turn");
        let brief = actuator.requests.lock().expect("requests").last().expect("conflict request").brief.clone();
        assert!(brief.starts_with(rule.brief.trim()));
        // #3083: turn briefs carry no settlement-claim pressure.
        assert!(!brief.contains("settlement claim"), "{brief}");
    }
    for row in table.rows().await {
        table.finish(row.id).await;
    }
}

async fn assert_turn_delivery_enforces_head_identity_and_records_rungs(
    source: &str,
    condition: &str,
    field_path: &str,
    literal: &str,
    actionable_review: bool,
    mergeability: flotilla_resources::ObservedMergeability,
    brief: &str,
) {
    let (surface, home) = engine_backend().await;
    let (event_tx, _) = broadcast::channel(4);
    let refresher = refresher_at(
        &home,
        Arc::new(UnavailableChangeRequests),
        flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default(),
    );
    let table = engine_table(&home, broadcast_test_sink(event_tx), refresher);
    let actuator = Arc::new(RecordingTurnDelivery::default());
    table.set_turn_delivery_actuator(actuator.clone()).await;
    let rule = TurnDeliveryRule::builder()
        .on(flotilla_resources::parse_leaf_template(condition).expect("wake leaf"))
        .to(flotilla_resources::TurnDeliveryTarget::builder().vessel("work".to_string()).role("coder".to_string()).build())
        .brief(brief.to_string())
        .hold(HoldAct::State)
        .build();
    let repo_ref = RepositoryKey("repo".to_string());
    let convoy_spec = ConvoySpec::builder()
        .workflow_ref("workflow".to_string())
        .project_ref("flotilla".to_string())
        .repositories(vec![ConvoyRepositorySpec::builder()
            .url("https://github.com/flotilla-org/flotilla".to_string())
            .repo_ref(repo_ref.clone())
            .source_ref("feature/wake".to_string())
            .target_ref("main".to_string())
            .workspace_slug("flotilla".to_string())
            .subpaths(Vec::new())
            .build()])
        .build()
        .with_subjects(
            Vec::new(),
            Some(BoundChangeRequest::builder().id("1392".to_string()).repository_ref(repo_ref).title("wake".to_string()).build()),
        )
        .expect("subjects");
    let cr_name = cr_name("github.com", "flotilla-org/flotilla", 1392);
    let records = surface.listed::<ChangeRequest>();
    let record = records
        .create(
            "flotilla",
            &InputMeta::builder().name(cr_name).build(),
            flotilla_resources::ChangeRequestSpec::builder()
                .service("github.com".to_string())
                .scope("flotilla-org/flotilla".to_string())
                .number(1392)
                .observing_authority("test-host".to_string())
                .build(),
        )
        .await
        .expect("change request");
    let stale_at = flotilla_resources::clock::now();
    let stale_status = flotilla_resources::ChangeRequestStatus {
        failing_checks: Vec::new(),
        title: Default::default(),
        author: Default::default(),
        review_decision: Default::default(),
        review_requested_from_owner: Default::default(),
        state: flotilla_resources::Observation::known(flotilla_resources::ObservedChangeRequestState::Open, stale_at),
        head_sha: flotilla_resources::Observation::known("stale".to_string(), stale_at),
        checks: flotilla_resources::Observation::known(flotilla_resources::ObservedChecks::Fail, stale_at),
        review: flotilla_resources::ChangeRequestReviewObservation {
            actionable_at_head: flotilla_resources::Observation::known(actionable_review, stale_at),
        },
        mergeable: flotilla_resources::Observation::known(mergeability, stale_at),
    };
    let updated = records
        .set_status("flotilla", &record.metadata.name, &record.metadata.resource_version, &stale_status)
        .await
        .expect("observe stale head");
    let mut record_version = updated.metadata.resource_version;
    // The stale head was observed before the launch started: no turn follows from it.
    tokio::time::advance(Duration::from_secs(1)).await;
    let base = flotilla_resources::clock::now();
    // The coder's work is done: it kept the decision ledger it owed, and the launch is landing.
    let mut snapshot = single_agent("coder");
    snapshot.exit = Some(ExitDeclaration::standard_table());
    snapshot.turn_delivery = indexmap::IndexMap::from([(source.to_string(), rule.clone())]);
    snapshot.vessels[0].crew[0].promises = vec![flotilla_resources::TemplatePromise::decision_ledger("coder")];
    let launch = home.admit("wake-turn", convoy_spec, snapshot).await;
    let launch = launch.as_str();
    let vessel = home.vessel(launch, "work", "env");
    home.seat(launch, (&vessel, "work"), ("coder", "wake-turn-coder"), CrewWorkPhase::Working).await;
    submit_ledger(&home, launch, "https://github.com/flotilla-org/flotilla/pull/1392#issuecomment-1", base).await;
    // The claim lands after the submission, as it does in a running daemon.
    tokio::time::advance(Duration::from_secs(1)).await;
    home.keep(launch, "work", "coder").await;
    assert_eq!(home.view(launch).phase, ConvoyPhase::Landing);
    let leaf = Leaf {
        address: LeafAddress::ChangeRequest { service: "github.com".to_string(), scope: "flotilla-org/flotilla".to_string(), number: 1392 },
        field_path: field_path.to_string(),
        operator: LeafOperator::Equal,
        literal: literal.to_string(),
    };
    let subscription_id = uuid::Uuid::new_v4();
    table.inner.rows.lock().await.insert(
        subscription_id,
        LeafSubscriptionRow {
            id: subscription_id,
            namespace: "flotilla".to_string(),
            leaves: vec![leaf.clone()],
            watcher: LeafWatcher::TurnDelivery { convoy: launch.to_owned(), source: source.to_string(), rule: Box::new(rule.clone()) },
            maker: LeafMaker::Observed { refresher: "test".into(), external_party: "test".into() },
            freshness_demand: Some(base),
            created_at: base,
            episode_key: EpisodeKeyFields::default(),
        },
    );

    table.deliver_turn(subscription_id, launch, source, &rule, &leaf).await.expect("ignore stale firing");
    assert_eq!(table.inner.rows.lock().await[&subscription_id].episode_key.subject_revision, None);
    assert!(home.view(launch).notes.turn_deliveries.is_empty());

    for (index, head) in ["aaa", "bbb", "ccc", "ddd"].into_iter().enumerate() {
        tokio::time::advance(Duration::from_secs(2)).await;
        let observed_at = flotilla_resources::clock::now();
        let cr_status = flotilla_resources::ChangeRequestStatus {
            failing_checks: Vec::new(),
            title: Default::default(),
            author: Default::default(),
            review_decision: Default::default(),
            review_requested_from_owner: Default::default(),
            state: flotilla_resources::Observation::known(flotilla_resources::ObservedChangeRequestState::Open, observed_at),
            head_sha: flotilla_resources::Observation::known(head.to_string(), observed_at),
            // The fourth review round turns the checks green.
            checks: flotilla_resources::Observation::known(
                if index == 3 { flotilla_resources::ObservedChecks::Pass } else { flotilla_resources::ObservedChecks::Fail },
                observed_at,
            ),
            review: flotilla_resources::ChangeRequestReviewObservation {
                actionable_at_head: flotilla_resources::Observation::known(actionable_review, observed_at),
            },
            mergeable: flotilla_resources::Observation::known(mergeability, observed_at),
        };
        let updated = records.set_status("flotilla", &record.metadata.name, &record_version, &cr_status).await.expect("observe head");
        record_version = updated.metadata.resource_version;
        table.deliver_turn(subscription_id, launch, source, &rule, &leaf).await.expect("process firing");
        if index == 0 {
            table.deliver_turn(subscription_id, launch, source, &rule, &leaf).await.expect("same head is a no-op");
        }
    }

    let read = home.view(launch);
    let episodes = &read.notes.turn_deliveries[source].episodes;
    assert_eq!(episodes.len(), 4, "same-head redelivery must not create an episode");
    // Message admission is a workflow latch, not confirmation of an agent turn.
    assert_eq!(serde_json::to_value(&episodes[0].outcome).unwrap()["kind"], "message-accepted");
    assert!(
        matches!(&episodes[1].outcome, TurnDeliveryOutcome::MessageAccepted { rung: TurnDeliveryRung::FreshAgent, message, .. } if message.kind == "Message")
    );
    // Each round is a new head, so no run reaches the episode limit (#3565).
    assert!(episodes.iter().all(|episode| matches!(episode.outcome, TurnDeliveryOutcome::MessageAccepted { .. })));
    assert_eq!(actuator.requests.lock().expect("requests").len(), 4);
    assert_eq!(actuator.holds.load(Ordering::SeqCst), 0);
    assert!(read.notes.attention.is_none());
    assert!(read.turn_delivery_holds().is_empty());
    let last_brief = actuator.requests.lock().expect("requests")[3].brief.clone();
    assert!(last_brief.contains("Head SHA: `ddd`") && last_brief.contains("- Checks: Some(Pass)"), "{last_brief}");
    let first_brief = &actuator.requests.lock().expect("requests")[0].brief;
    assert!(first_brief.contains("Head SHA: `aaa`"));
    assert_eq!(
        first_brief.contains("- Review feedback: https://github.com/flotilla-org/flotilla/pull/1392"),
        source == "review",
        "review link appears only in review turns"
    );
    assert!(first_brief.contains("feature/wake"));
    assert!(first_brief.contains(&format!("Durable convoy record: `flotilla/{launch}`")));
    // The ledger the brief names is the kept ledger promise's artifact record, not the reference
    // the coder submitted.
    let ledger = flotilla_resources::address::artifact_slot_record_name(launch, "coder", "decision-ledger", launch).expect("ledger slot");
    assert!(first_brief.contains(&format!("Decision ledger: {ledger}")), "{first_brief}");
}

/// The engines of a home of their own, for a table whose test reads none of their records. The
/// home lives as long as the process.
fn detached_engines() -> super::Engines {
    let home: &'static EngineHome = Box::leak(Box::new(EngineHome::open("flotilla", "detached")));
    super::Engines { messages: home.message_path(), convoys: home.path() }
}

/// A subscription table reading `home`'s kinds, whose readings serve no held checkouts and whose
/// engines are a home of their own; a test that holds checkouts gives the table its own readings.
fn served_table(
    home: &EngineHome,
    event_sink: Arc<dyn super::EventSink>,
    change_requests: ChangeRequestRefresher,
) -> LeafSubscriptionTable {
    LeafSubscriptionTable::new(home.leaf_reads(), home.issue_reads(), event_sink, change_requests, agent_reads(), detached_engines())
}

/// A subscription table over `home`'s engine, as a daemon serving it builds one.
fn engine_table(
    home: &EngineHome,
    event_sink: Arc<dyn super::EventSink>,
    change_requests: ChangeRequestRefresher,
) -> LeafSubscriptionTable {
    LeafSubscriptionTable::new(
        home.leaf_reads(),
        home.issue_reads(),
        event_sink,
        change_requests,
        home.reads(),
        super::Engines { messages: home.message_path(), convoys: home.path() },
    )
}

/// `home`'s change request refresher, observing through `source`: the home is the authority its
/// observations name.
fn refresher_at(
    home: &EngineHome,
    source: Arc<dyn observation::ChangeRequestObservationSource>,
    cadence: flotilla_observation::change_request_observer::ChangeRequestRefreshCadence,
) -> ChangeRequestRefresher {
    ChangeRequestRefresher::new(home.change_request_reads(), home.home.engine.home().to_owned(), source, cadence)
}

/// A turn's subject: the kind and name of the address its subject reference names, at its
/// revision.
fn turn_subject(request: &CrewTurnIntent) -> (flotilla_address::Kind, String, String) {
    let subject = request.references.iter().rev().find(|reference| reference.subject).expect("the turn names a subject");
    (subject.address.kind(), subject.address.name().to_owned(), subject.revision.to_string())
}

mod change_request_authority;
mod dehydration;
mod interrupted_stalls;
mod judge_schedule;
mod operator_stalls;
mod settlement;
mod stalls_supervision;
mod subscriptions;
mod turn_delivery;
mod waiting;

mod landing_stalls;

mod performance;
