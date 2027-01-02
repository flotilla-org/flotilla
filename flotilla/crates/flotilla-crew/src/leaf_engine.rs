use flotilla_daemon_api::event_sink::EventSink;
use flotilla_resources::{EpisodeKeyFields, LeafFiringRecord, LeafSubscriptionRow, LeafWatcher};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_change_request::observation::ChangeRequestKey;
use flotilla_protocol::{By, Leaf};
use flotilla_provider_runtime::ObservationError;
use flotilla_resources::{HoldAct, LeafMaker, TerminalAttentionSource, TerminalAttentionState, TurnDeliveryRung};
use flotilla_store::{
    kind_ports::{KindKeyed, KindQueried},
    Followed,
};
use tokio::{
    sync::{broadcast, Mutex},
    task::JoinHandle,
};

use flotilla_observation::{
    change_request_observer::ChangeRequestRefresher,
    forge_events::ForgeEvents,
    issue_observer::{IssueKey, IssueObservationSource, IssueObserverReads, IssueRefreshCadence, IssueRefresher},
};
use turn_delivery::UnavailableTurnDeliveryActuator;
use wake::ReconcilerWake;

struct UnavailableIssues;

#[async_trait]
impl IssueObservationSource for UnavailableIssues {
    async fn observe(&self, _subject: &IssueKey) -> Result<flotilla_resources::IssueStatus, String> {
        Err("issue observation source unavailable".into())
    }
}

/// In-process workflow activation context. Only the resulting Message resource
/// crosses hosts; transport requests are not a wire protocol.
#[derive(Debug, Clone, PartialEq, Eq, bon::Builder)]
pub struct CrewTurnIntent {
    /// Who the turn goes to when it names them; otherwise the crew member `role` of `convoy`.
    pub receiver: Option<Party>,
    pub namespace: String,
    pub convoy: String,
    pub source: String,
    pub vessel: String,
    pub role: String,
    pub brief: String,
    pub subject_revision: String,
    pub subject: Option<flotilla_protocol::Subject>,
    pub sender: Party,
    #[builder(default = flotilla_resources::MessageRelation::System)]
    pub relation: flotilla_resources::MessageRelation,
    /// What the turn refers to; at most one is its subject.
    #[builder(default)]
    pub references: Vec<flotilla_messaging::IntentReference>,
    pub delivery_condition: Option<flotilla_address::Condition>,
    #[builder(default)]
    pub expectation: flotilla_messaging::IntentExpectation,
    /// The stall this supervision is about, with its evidence.
    pub stall_of: Option<flotilla_messaging::StallOf>,
}

/// One end of a crew message: whom it is from or to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Party {
    /// A person, as records say them where they are known: they send and receive as the role they hold
    /// in the project the message concerns.
    Person(Option<String>),
    /// A person, as a charter names them.
    Named(String),
    /// A crew member: role `role` of convoy `convoy` in `project`.
    Seat { project: String, convoy: String, role: String },
    /// A fleet role, by name: read on the FleetDesignation where the message is sent.
    Fleet(String),
    /// An inbox already named.
    Inbox(flotilla_address::Address),
    /// An agent session flotilla did not start, by its address (#5323): it does what a person at
    /// its machine may, and is recorded as itself.
    Session(flotilla_address::Address),
}

impl Party {
    /// Whoever asks as an operator does, `by`: a session flotilla did not start, or a person.
    pub fn operator(by: &By) -> Self {
        match by.address() {
            Some(address) if flotilla_resources::outside_session(&address).is_some() => Self::Session(address),
            Some(address) if address.kind() == flotilla_address::Kind::Person => Self::Person(Some(address.name().to_owned())),
            _ => Self::Person(None),
        }
    }

    /// Whoever had `convoy` started, as they send: a session flotilla did not start, or the person
    /// it was started for.
    pub(crate) fn dispatcher(convoy: &flotilla_resources::convoy_records::ConvoyRecord) -> Self {
        match convoy.starter().filter(|starter| flotilla_resources::outside_session(starter).is_some()) {
            Some(session) => Self::Session(session),
            None => Self::Person(convoy.dispatcher()),
        }
    }

    /// Whether what it sends is an operator's: a person's, or a session's acting as one may.
    pub fn is_operator(&self) -> bool {
        matches!(self, Self::Person(_) | Self::Named(_) | Self::Session(_))
    }

    /// A fleet role, by name.
    pub fn fleet(role: &str) -> Self {
        Self::Fleet(role.to_owned())
    }

    /// The party a supervision policy's address names: a person by `person:<name>`, else the
    /// role inbox a crew role address names.
    pub fn of_policy_address(address: &str) -> Result<Self, String> {
        let inbox = flotilla_resources::SupervisionTarget::inbox(address)?;
        Ok(match flotilla_resources::person_name(address) {
            Some(person) => Self::Named(person.to_owned()),
            None => Self::Inbox(inbox),
        })
    }

    /// Who is sent a turn at the rung `address` names, whose agent is `role` of convoy `convoy`. An
    /// address naming a convoy may name it by a role it holds, and its crew reads under its own name.
    pub fn of_held_address(address: &str, convoy: &str, role: &str) -> Result<Self, String> {
        match address.parse::<flotilla_address::RoleAddress>() {
            Ok(flotilla_address::RoleAddress { project, convoy: Some(_), .. }) => {
                Ok(Self::Seat { project, convoy: convoy.to_owned(), role: role.to_owned() })
            }
            _ => Self::of_policy_address(address),
        }
    }

    /// The inbox this party sends and receives at, read through `messages` in `namespace`; a
    /// person's is the role they hold in `project`, and a fleet role's is read on the
    /// FleetDesignation by its name.
    pub async fn inbox(
        &self,
        messages: &dyn flotilla_messaging::EngineMessages,
        namespace: &str,
        project: &str,
    ) -> Result<flotilla_address::Address, String> {
        match self {
            Self::Person(person) => messages.person(namespace, person.as_deref(), Some(project)).await.map_err(|error| error.to_string()),
            Self::Named(name) => {
                let person = messages.person_named(name);
                messages.person(namespace, Some(&person), Some(project)).await.map_err(|error| error.to_string())
            }
            Self::Fleet(role) => messages.fleet_role(namespace, role).await.map_err(|error| error.to_string()),
            Self::Seat { project, convoy, role } => flotilla_address::Address::project(project)
                .map_err(|error| error.to_string())
                .and_then(|project| flotilla_resources::convoy::engine::seat_address(&project, convoy, role)),
            Self::Inbox(inbox) | Self::Session(inbox) => Ok(inbox.clone()),
        }
    }
}

/// Canonical receiver admission is a workflow latch, not a delivery receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrewTurnAdmission {
    pub new_turn: bool,
    pub rung: TurnDeliveryRung,
    pub message: flotilla_protocol::ResourceRef,
}

/// Producers publish ordinary resource intent through the command router;
/// receiver homes own delivery and no transport request crosses this seam.
#[async_trait]
pub trait ResourceIntentPublisher: Send + Sync {
    async fn publish(self: Arc<Self>, namespace: &str, document: serde_json::Value) -> Result<flotilla_protocol::ResourceRef, String>;
    /// [`Self::publish`], with the home that admitted it when the receiver
    /// home reports one (the engine path does, #3587 layer 7).
    async fn publish_admitted(
        self: Arc<Self>,
        namespace: &str,
        document: serde_json::Value,
    ) -> Result<(flotilla_protocol::ResourceRef, Option<String>), String> {
        Ok((self.publish(namespace, document).await?, None))
    }
    /// The home that would admit the message `document`, where this port can tell.
    async fn message_home(self: Arc<Self>, _namespace: &str, _document: serde_json::Value) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// Has the crew member `context` names started at `home`, which holds its vessel's sessions, as
    /// a message to it is admitted there (#5558): `Err` says, naming the host, why it was not.
    async fn start_crew(self: Arc<Self>, home: &str, _context: flotilla_protocol::CrewCommandContext) -> Result<(), String> {
        Err(format!("no way to home {home} is installed"))
    }
}

#[async_trait]
pub trait TurnDeliveryActuator: Send + Sync {
    async fn deliver(&self, request: &CrewTurnIntent) -> Result<CrewTurnAdmission, String>;
    async fn hold(&self, request: &CrewTurnIntent, act: &HoldAct, reason: &str) -> Result<(), String>;
}

/// The records the leaf engine reads and follows, at its home `home`: each by its key, a declared
/// query or a watch, and whole only through the views it follows.
#[derive(Clone)]
pub struct LeafReads {
    pub home: flotilla_protocol::NodeId,
    pub sessions: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
    pub change_requests: Arc<dyn KindQueried<flotilla_resources::ChangeRequest>>,
    pub issues: Arc<dyn KindQueried<flotilla_resources::Issue>>,
    pub artifacts: Arc<dyn KindQueried<flotilla_resources::Artifact>>,
    pub projects: Arc<dyn KindKeyed<flotilla_resources::Project>>,
    pub designations: Arc<dyn KindKeyed<flotilla_resources::FleetDesignation>>,
    pub crew_defaults: Arc<dyn KindQueried<flotilla_resources::CrewDefaults>>,
    pub followed: LeafFollowed,
    pub attentions: Arc<dyn flotilla_resources::attentions::Attentions>,
}

/// The kinds the leaf engine's views follow whole: listed as a view starts, then kept by their
/// changes.
#[derive(Clone)]
pub struct LeafFollowed {
    pub crew_defaults: Followed<flotilla_resources::CrewDefaults>,
    pub designations: Followed<flotilla_resources::FleetDesignation>,
    pub projects: Followed<flotilla_resources::Project>,
    pub change_requests: Followed<flotilla_resources::ChangeRequest>,
    pub forges: Followed<flotilla_resources::Forge>,
}

impl LeafReads {
    fn cascade_sources(&self) -> flotilla_store::CascadeSources {
        flotilla_store::CascadeSources {
            projects: Arc::clone(&self.projects),
            designations: Arc::clone(&self.designations),
            crew_defaults: Arc::clone(&self.crew_defaults),
        }
    }
}

/// The engine's Messages and Convoys, which the table reads and writes them through.
#[derive(Clone)]
pub struct Engines {
    pub messages: crate::ports::MessagePath,
    pub convoys: flotilla_resources::convoy::engine::EngineConvoyPath,
}

#[derive(Clone)]
pub struct LeafSubscriptionTable {
    inner: Arc<LeafSubscriptionTableInner>,
}

struct LeafSubscriptionTableInner {
    /// The convoys every pass reads.
    convoys: flotilla_resources::held_convoys::HeldConvoys,
    lifecycle_reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
    clock: Arc<dyn flotilla_resources::Clock>,
    reads: LeafReads,
    watch_views: Mutex<HashMap<String, Arc<tokio::sync::OnceCell<wake::LeafViews>>>>,
    /// The engine's Messages.
    message_path: crate::ports::MessagePath,
    /// The engine's Convoys: promises are read from the engine when it holds a convoy.
    convoy_engine: flotilla_resources::convoy::engine::EngineConvoyPath,
    charter_brief_renderer: Arc<dyn flotilla_messaging::CharterBriefRenderer>,
    event_sink: Arc<dyn EventSink>,
    rows: Mutex<HashMap<uuid::Uuid, LeafSubscriptionRow>>,
    last_firings: Mutex<HashMap<(uuid::Uuid, Leaf), LeafFiringRecord>>,
    observer_grace: Mutex<HashMap<(uuid::Uuid, ChangeRequestKey), DateTime<Utc>>>,
    unable_since: Mutex<HashMap<uuid::Uuid, (UnableEvidenceKey, DateTime<Utc>)>>,
    stale_attention_reported: Mutex<HashSet<uuid::Uuid>>,
    pending_launches: Mutex<stalls::PendingLaunches>,
    tasks: Mutex<HashMap<uuid::Uuid, JoinHandle<()>>>,
    routing: Mutex<routing::SubscriptionRouting>,
    change_requests: ChangeRequestRefresher,
    issues: IssueRefresher,
    reconciler_tx: broadcast::Sender<String>,
    turn_delivery: Mutex<Arc<dyn TurnDeliveryActuator>>,
    /// Where a started convoy's report body is read, for the turn its starter is told (#4969).
    artifact_bodies: Mutex<Arc<dyn crate::children::ArtifactBodies>>,
    /// The turns started convoys' starters were told, so a convoy judged again is not told again.
    children_told: std::sync::Mutex<HashSet<children::Told>>,
    /// The questions asked of the sessions that started their convoys, by namespace, convoy and
    /// asking role, so the ladder knows whether one was heard before it tells a person (#5459).
    session_asked: std::sync::Mutex<HashMap<(String, String, String), children::Asked>>,
    /// Ended launches that retired before a pass told their starters, read by name with how they
    /// ended, by namespace and name: each pass tells them, as it does the convoys it holds, and
    /// leaves out each once told (#4969).
    retired_children: std::sync::Mutex<HashMap<(String, String), flotilla_resources::convoy_reads::ConvoyRead>>,
    /// Which vessels may be suspended while their crews wait.
    vessel_suspension: Mutex<Arc<dyn crate::ports::VesselSuspension>>,
    /// Each vessel's last activity sample read, by vessel launch.
    activity_samples: std::sync::Mutex<HashMap<String, suspension::Sample>>,
    episode_limit: u32,
    /// Turn-delivery failures awaiting their convoy's single status write (#3455).
    pending_failures: turn_delivery::PendingFailureMap,
    decisions: crate::decision_log::DecisionLog,
    supervisor_context: Mutex<HashMap<stalls::SupervisorContextKey, String>>,
    operator_told: Mutex<stalls::OperatorTold>,
    /// The namespaces whose open stalls are noted again since the start. Held only while they are
    /// read, never over a send.
    stalls_restored: Mutex<HashSet<String>>,
    /// The convoys a stall's durable record and its note are being written or withdrawn for.
    stall_records: stalls::StallRecords,
    #[cfg(test)]
    snapshot_loads: AtomicUsize,
    #[cfg(test)]
    evaluations: AtomicUsize,
    #[cfg(test)]
    store_reads: AtomicUsize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnableEvidenceKey {
    Attention { state: TerminalAttentionState, source: TerminalAttentionSource },
    Absent,
}

impl LeafSubscriptionTable {
    /// A restarted daemon's table: these subscriptions, read through the restarted daemon's
    /// `reads`. Before the table is shared.
    #[cfg(test)]
    pub(crate) fn restarted_with(mut self, reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>) -> Self {
        Arc::get_mut(&mut self.inner).expect("restart before sharing subscriptions").lifecycle_reads = reads;
        self
    }

    /// Use the daemon clock for stall freshness, idle grace and nudge backoff.
    pub fn with_clock(mut self, clock: Arc<dyn flotilla_resources::Clock>) -> Self {
        Arc::get_mut(&mut self.inner).expect("configure clock before sharing subscriptions").clock = clock;
        self
    }

    pub fn with_charter_brief_renderer(mut self, renderer: Arc<dyn flotilla_messaging::CharterBriefRenderer>) -> Self {
        Arc::get_mut(&mut self.inner).expect("configure rendering before sharing subscriptions").charter_brief_renderer = renderer;
        self
    }

    pub(crate) fn message_primitives(&self) -> Arc<dyn flotilla_messaging::EngineMessages> {
        Arc::clone(&self.inner.message_path)
    }

    pub fn new(
        reads: LeafReads,
        issue_reads: IssueObserverReads,
        event_sink: Arc<dyn EventSink>,
        change_requests: ChangeRequestRefresher,
        lifecycle_reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
        engines: Engines,
    ) -> Self {
        Self::with_episode_limit(reads, issue_reads, event_sink, change_requests, lifecycle_reads, engines, 3)
    }

    pub fn with_episode_limit(
        reads: LeafReads,
        issue_reads: IssueObserverReads,
        event_sink: Arc<dyn EventSink>,
        change_requests: ChangeRequestRefresher,
        lifecycle_reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
        engines: Engines,
        episode_limit: u32,
    ) -> Self {
        let issues = IssueRefresher::new(issue_reads, "unavailable".into(), Arc::new(UnavailableIssues), IssueRefreshCadence::default());
        Self::with_issues_and_episode_limit(reads, event_sink, change_requests, issues, lifecycle_reads, engines, episode_limit)
    }

    pub fn with_issues(
        reads: LeafReads,
        event_sink: Arc<dyn EventSink>,
        change_requests: ChangeRequestRefresher,
        issues: IssueRefresher,
        lifecycle_reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
        engines: Engines,
    ) -> Self {
        Self::with_issues_and_episode_limit(reads, event_sink, change_requests, issues, lifecycle_reads, engines, 3)
    }

    fn with_issues_and_episode_limit(
        reads: LeafReads,
        event_sink: Arc<dyn EventSink>,
        change_requests: ChangeRequestRefresher,
        issues: IssueRefresher,
        lifecycle_reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
        engines: Engines,
        episode_limit: u32,
    ) -> Self {
        // The limit judges the latest run of retained episodes (at most limit+1).
        assert!(
            (episode_limit as usize) < flotilla_resources::TurnDeliveryStatus::EPISODE_HISTORY,
            "turn-delivery episode limit must stay below the retained episode history"
        );
        let (reconciler_tx, _) = broadcast::channel(32);
        Self {
            inner: Arc::new(LeafSubscriptionTableInner {
                lifecycle_reads,
                convoys: Default::default(),
                clock: Arc::new(flotilla_resources::SystemClock),
                reads,
                watch_views: Default::default(),
                message_path: engines.messages,
                convoy_engine: engines.convoys,
                charter_brief_renderer: Arc::new(flotilla_messaging::CharterProseRenderer),
                event_sink,
                rows: Mutex::new(HashMap::new()),
                last_firings: Mutex::new(HashMap::new()),
                unable_since: Mutex::new(HashMap::new()),
                observer_grace: Mutex::new(HashMap::new()),
                stale_attention_reported: Mutex::new(HashSet::new()),
                pending_launches: Default::default(),
                tasks: Mutex::new(HashMap::new()),
                routing: Default::default(),
                change_requests,
                issues,
                reconciler_tx,
                turn_delivery: Mutex::new(Arc::new(UnavailableTurnDeliveryActuator)),
                artifact_bodies: Mutex::new(Arc::new(crate::children::NoArtifactBodies)),
                children_told: Default::default(),
                session_asked: Default::default(),
                retired_children: Default::default(),
                vessel_suspension: Mutex::new(Arc::new(crate::ports::NoSuspension)),
                activity_samples: Default::default(),
                episode_limit,
                pending_failures: Default::default(),
                decisions: Default::default(),
                supervisor_context: Default::default(),
                operator_told: Default::default(),
                stalls_restored: Default::default(),
                stall_records: Default::default(),
                #[cfg(test)]
                snapshot_loads: AtomicUsize::new(0),
                #[cfg(test)]
                evaluations: AtomicUsize::new(0),
                #[cfg(test)]
                store_reads: AtomicUsize::new(0),
            }),
        }
    }

    /// Step locally authored convoys once. Supervisor and child context is read
    /// from the replica view during judgement; replica convoys are never actuated.
    pub async fn reconcile_stalls_once(&self, namespace: &str) -> Result<(), String> {
        let wake = ReconcilerWake::new(self.clone());
        let convoys = wake.local_convoys()?;
        wake.sync_rows(namespace, &convoys).await?;
        wake.judge_stalls(namespace, &convoys).await
    }

    pub async fn set_turn_delivery_actuator(&self, actuator: Arc<dyn TurnDeliveryActuator>) {
        *self.inner.turn_delivery.lock().await = actuator;
    }

    /// Where started convoys' report bodies are read, for the turns their starters are told.
    pub async fn set_artifact_bodies(&self, bodies: Arc<dyn crate::children::ArtifactBodies>) {
        *self.inner.artifact_bodies.lock().await = bodies;
    }

    pub async fn artifact_bodies(&self) -> Arc<dyn crate::children::ArtifactBodies> {
        self.inner.artifact_bodies.lock().await.clone()
    }

    pub async fn set_vessel_suspension(&self, suspension: Arc<dyn crate::ports::VesselSuspension>) {
        *self.inner.vessel_suspension.lock().await = suspension;
    }

    /// The convoys the leaf rows wake, for their controller: the rows follow their inputs and the
    /// stall judge judges them while the stream is held. The stream ends, with why, when they
    /// stop.
    pub fn reconciler_wakes(&self, namespace: String) -> futures::stream::BoxStream<'static, Result<String, String>> {
        use futures::StreamExt;
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let wake = ReconcilerWake::new(self.clone());
        let (ended, end) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(flotilla_store::load_metrics::inherit(async move {
            let why = match wake.run(namespace, sender).await {
                Ok(()) => "the leaf rows stopped".to_owned(),
                Err(error) => error,
            };
            let _ = ended.send(why);
        }));
        // The rows run while the stream is held.
        let names =
            futures::stream::unfold((receiver, tokio_util::task::AbortOnDropHandle::new(task)), |(mut receiver, running)| async move {
                receiver.recv().await.map(|name| (Ok(name), (receiver, running)))
            });
        let end = futures::stream::once(async move { Err(end.await.unwrap_or_else(|_| "the leaf rows stopped".to_owned())) });
        names.chain(end).boxed()
    }

    pub fn change_request_stale_after(&self) -> Duration {
        self.inner.change_requests.stale_after()
    }

    pub fn issue_stale_after(&self) -> Duration {
        self.inner.issues.stale_after()
    }

    pub async fn change_request_observation_error(&self, subject: &ChangeRequestKey) -> Option<ObservationError> {
        self.inner.change_requests.observation_error(subject).await
    }

    pub async fn watch_change_request_convoy_demands(&self, namespace: &str) {
        self.inner.change_requests.watch_convoy_demands(namespace).await;
    }

    /// The way in for the events of what the leaf engine's observers follow.
    pub fn forge_events(&self) -> ForgeEvents {
        ForgeEvents::new(self.inner.change_requests.clone(), self.inner.issues.clone())
    }

    pub async fn rows(&self) -> Vec<LeafSubscriptionRow> {
        self.inner.rows.lock().await.values().cloned().collect()
    }

    /// Those of [`Self::rows`] whose watcher is one of `convoys` in `namespace`.
    pub(crate) async fn rows_of(&self, namespace: &str, convoys: &HashSet<String>) -> Vec<LeafSubscriptionRow> {
        let rows = self.inner.rows.lock().await;
        let watched = rows.values().filter(|row| {
            row.namespace == namespace
                && matches!(&row.watcher, LeafWatcher::ReconcilerWake { convoy } | LeafWatcher::TurnDelivery { convoy, .. }
                    if convoys.contains(convoy))
        });
        watched.cloned().collect()
    }

    /// The convoys with a row that a crew of one of `convoys` is to move as its supervisor.
    pub(crate) async fn supervised_by(&self, convoys: &HashSet<String>) -> HashSet<String> {
        let rows = self.inner.rows.lock().await;
        let supervised = rows.values().filter_map(|row| match (&row.maker, &row.watcher) {
            (LeafMaker::Supervisor { convoy, .. }, LeafWatcher::ReconcilerWake { convoy: supervised }) if convoys.contains(convoy) => {
                Some(supervised.clone())
            }
            _ => None,
        });
        supervised.collect()
    }

    pub async fn diagnostics(&self) -> Vec<(LeafSubscriptionRow, Vec<LeafFiringRecord>)> {
        let mut rows = self.rows().await;
        rows.sort_by_key(|row| row.created_at);
        let firings = self.inner.last_firings.lock().await;
        rows.into_iter()
            .map(|row| {
                let mut row_firings =
                    firings.iter().filter(|((id, _), _)| *id == row.id).map(|(_, firing)| firing.clone()).collect::<Vec<_>>();
                row_firings.sort_by_key(|firing| firing.fired_at);
                (row, row_firings)
            })
            .collect()
    }
}

mod children;
mod routing;
mod schedule;
mod sources;
mod stalls;
mod subscriptions;
mod supervision;
mod suspension;
pub(crate) use supervision::EscalationAdmission;
mod turn_delivery;
mod wake;

pub use stalls::NO_EXIT_STALL_EVIDENCE;
pub(crate) use stalls::{crew_role_address, DeclaredStall};
pub use supervision::supervises;
pub(crate) use turn_delivery::turn_message_producer_key;

#[cfg(test)]
mod tests;
