//! Resource-store Aggregator maintaining named-query result sets.
//! Convoy events update source keys; secondary joins use maintained key indexes.
//! See [workload and assumptions](../../../docs/implementation-choices/convoy-event-cost.md).

use flotilla_daemon_api::event_sink::EventSink;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use crate::{
    aggregator_projection::AggregatorProjectionState,
    ports::{AgentSessionKey, AgentSessionUpdate},
    salience::{AttentionFact, RaisedFact, SalienceFacts},
    terminal_health,
};
use flotilla_charter::ops_entry::ENSURED_FROM_ANNOTATION;
#[cfg(test)]
use flotilla_daemon_api::event_sink::BroadcastEventSink;
use flotilla_protocol::{
    result_set::{
        CheckoutRow, ConvoyPhase, ConvoyRow, CrewMemberSummary, IndependentRow, ProjectRepositoriesRow, ProjectRepositoryMembership,
        QueryChanges, QueryId, QueryScope, ReadinessBlocker, ReadinessState, ResultDelta, SessionPhase, StandingRoleRow, SurfaceState,
        VesselRow, WorkPhase,
    },
    DaemonEvent, EnvironmentKind, HostName, LifecycleAuthority, PlacementDecision, RepositoryKey, ResourceRef, UNKNOWN_REPOSITORY_LABEL,
};
use flotilla_resources::agent_activity::{self, AgentActivityView};
use flotilla_resources::attentions::{Attentions, OpenAttention, Sender, Subject as AttentionSubject, HOLD_ESCALATES_AFTER};
use flotilla_resources::discovered_checkouts::DiscoveredCheckouts;
use flotilla_resources::lifecycle_reads::RecordChange;
use flotilla_resources::{
    api_version, convoy_subject_rows, repository_display_labels, subject_relationship_conflicts, Checkout, CheckoutSpec, Convoy,
    ConvoyEnsure, ConvoyPhase as ResourceConvoyPhase, ConvoyStatus, CrewSource, FulfilmentKind, FulfilmentRealisation, Project,
    ReadResourceObject, ReadWatchEvent, Repository, Resource, ResourceError, ResourceObject, ResourceProvenance, StallRung,
    StalledCondition, VesselRequirement, WorkPhase as ResourceWorkPhase, WorkState, CONVOY_LABEL, CONVOY_UNREADABLE_ANNOTATION, ROLE_LABEL,
};
use flotilla_resources::{
    convoy::vessel_fulfilment_kind,
    crew_changes::{self, CrewChange},
    terminal_reads::{self, TerminalRead},
    vessel_reads::{self, VesselRead},
};
#[cfg(test)]
use flotilla_resources::{ReadResourceList, ResourceList, WatchEvent, WatchStart, WatchStream};
#[cfg(test)]
use flotilla_store::LocalViewSource as AggregatorWatchSource;
use flotilla_store::{recover_view, ViewSource as AggregatorReplicaWatchSource};
use futures::{stream::BoxStream, StreamExt};
use tokio::{
    sync::broadcast,
    time::{Duration, Instant},
};
use tracing::debug;

use crate::issue_materializer::{IssueMaterializationResolver, IssueMaterializer, IssuePollingHealth};

mod crews;
use crews::Crews;
mod held_launches;
use held_launches::HeldLaunches;
mod readiness;
use flotilla_resources::checkout_records::{latest_launches, CheckoutHolder};
use readiness::{apply_readiness_event, next_checkout_change, readiness_resources, HeldCheckouts};

type RepositorySourceKey = (String, String, Option<flotilla_protocol::NodeId>);

type ConvoyKey = (String, String, Option<flotilla_protocol::NodeId>);
type EnsureKey = (String, String, Option<flotilla_protocol::NodeId>);
/// The API version a vessel or a terminal session is referred to in.
const CREW_API: &str = "flotilla.work/v1";
/// How many of the crew changes waiting one projection takes.
const CREW_CHANGES_AT_ONCE: usize = 256;
const CONVOY_PROJECTION_COALESCE_INTERVAL: Duration = Duration::from_millis(25);

#[derive(bon::Builder)]
pub struct AggregatorResolvers {
    durable_convoys: Box<dyn AggregatorReplicaWatchSource<Convoy>>,
    durable_convoy_ensures: Box<dyn AggregatorReplicaWatchSource<ConvoyEnsure>>,
    durable_fulfilment_kinds: Option<Box<dyn AggregatorReplicaWatchSource<FulfilmentKind>>>,
    durable_projects: Box<dyn AggregatorReplicaWatchSource<Project>>,
    durable_fleet_designation: Option<Box<dyn AggregatorReplicaWatchSource<flotilla_resources::FleetDesignation>>>,
    durable_repositories: Box<dyn AggregatorReplicaWatchSource<Repository>>,
    durable_hosts: Box<dyn AggregatorReplicaWatchSource<flotilla_resources::Host>>,
}

#[derive(bon::Builder)]
struct AggregatorSourceRefs<'a> {
    durable_convoys: &'a dyn AggregatorReplicaWatchSource<Convoy>,
    durable_convoy_ensures: &'a dyn AggregatorReplicaWatchSource<ConvoyEnsure>,
    durable_fulfilment_kinds: Option<&'a dyn AggregatorReplicaWatchSource<FulfilmentKind>>,
    durable_projects: &'a dyn AggregatorReplicaWatchSource<Project>,
    durable_fleet_designation: Option<&'a dyn AggregatorReplicaWatchSource<flotilla_resources::FleetDesignation>>,
    durable_repositories: &'a dyn AggregatorReplicaWatchSource<Repository>,
    durable_hosts: &'a dyn AggregatorReplicaWatchSource<flotilla_resources::Host>,
}

#[derive(Debug, Clone, Copy, Default)]
enum ConvoyProjectionDelivery {
    /// Delivers synchronously during bootstrap, before the runtime loop starts.
    #[default]
    Immediate,
    Coalesced {
        deadline: Option<Instant>,
    },
}

#[derive(bon::Builder)]
pub struct Aggregator {
    #[cfg(test)]
    #[builder(skip)]
    copied_convoys: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    #[builder(skip)]
    summarized_convoys: std::sync::atomic::AtomicUsize,
    state: AggregatorProjectionState,
    local_host: HostName,
    #[builder(skip)]
    convoys: HashMap<ConvoyKey, Arc<ReadResourceObject<Convoy>>>,
    #[builder(skip)]
    attentions: Vec<OpenAttention>,
    #[builder(skip)]
    attention_namespace: String,
    #[builder(skip)]
    attention_port: Option<Arc<dyn Attentions>>,
    #[builder(skip)]
    convoy_keys_by_name: HashMap<(String, String), HashSet<ConvoyKey>>,
    /// The vessels and sessions held at every home, as last read.
    #[builder(skip)]
    crews: Crews,
    origin_hosts: HashMap<flotilla_protocol::NodeId, HostName>,
    projects: HashMap<(String, String), ResourceObject<Project>>,
    #[builder(skip)]
    fleet_projects: BTreeMap<String, String>,
    #[builder(skip)]
    convoy_ensures: BTreeMap<EnsureKey, ResourceObject<ConvoyEnsure>>,
    /// Reads each declared role's state from its generations (#3108).
    #[builder(skip = Arc::new(crate::ports::NoStandingRoles))]
    standing_role_port: Arc<dyn crate::ports::StandingRoles>,
    /// The last reading of each declared role, by its ensure's namespace and name; `None` when
    /// it did not read.
    #[builder(skip)]
    standing_readings: HashMap<(String, String), Result<crate::ports::StandingRoleReading, String>>,
    repositories: HashMap<RepositoryKey, ResourceObject<Repository>>,
    repository_sources: BTreeMap<RepositorySourceKey, ReadResourceObject<Repository>>,
    /// The checkouts this host's refresh discovered, as Checkouts in `discovered_namespace`.
    #[builder(skip)]
    discovered_checkouts: DiscoveredCheckouts,
    #[builder(skip)]
    discovered_namespace: String,
    /// Declared Host authority by resource name, which maps a vessel's
    /// placement target to the daemon that acts on it (#4021).
    #[builder(skip)]
    hosts: BTreeMap<String, ResourceObject<flotilla_resources::Host>>,
    #[builder(skip)]
    fulfilment_kinds: BTreeMap<RepositorySourceKey, ReadResourceObject<FulfilmentKind>>,
    /// The engine's adopted checkouts at every home it follows: each name's latest launch that
    /// has not ended (#3108).
    #[builder(skip)]
    engine_checkouts: Vec<flotilla_resources::checkout_records::CheckoutLaunch>,
    /// Every launch the engine holds at every home it follows, indexed by holder.
    #[builder(skip)]
    held_launches: HeldLaunches,
    /// This home, as the engine's checkouts name it.
    #[builder(skip)]
    engine_checkout_home: Option<String>,
    bootstrapping: bool,
    /// The engine's Convoys (#3587 layer 8), and the namespace their
    /// changed convoys are named in.
    convoy_engine: flotilla_resources::convoy::engine::EngineConvoyPath,
    engine_namespace: String,
    #[builder(skip)]
    projection_delivery: ConvoyProjectionDelivery,
    #[builder(skip)]
    projection_full: bool,
    #[builder(skip)]
    projection_keys: HashSet<ConvoyKey>,
    #[builder(skip)]
    known_origins: HashSet<flotilla_protocol::NodeId>,
    emitted_queries: HashSet<QueryId>,
    /// The engine's provisioning readings (#3629 layer 4).
    lifecycle_reads: Arc<dyn crate::ports::LifecycleReads>,
    #[builder(skip)]
    issue_materializer: Option<IssueMaterializer>,
    /// The decided store's AgentSessions (#3108), joined to crew members by record name.
    #[builder(skip = Arc::new(crate::ports::NoAgentSessions))]
    agent_session_port: Arc<dyn crate::ports::AgentSessions>,
    #[builder(skip)]
    agent_sessions: HashMap<AgentSessionKey, flotilla_protocol::AgentSessionReading>,
    /// The home this daemon's own sessions carry, once following has begun.
    #[builder(skip)]
    agent_session_home: Option<flotilla_protocol::NodeId>,
    /// When this home last heard from each other home: their readings are current until
    /// `HOME_HEARD_WITHIN` after (#3108).
    #[builder(skip)]
    agent_session_heard: HashMap<flotilla_protocol::NodeId, chrono::DateTime<chrono::Utc>>,
    /// The daemon's wall clock: readings' ages, a quiet home's staleness and escalation deadlines
    /// are judged against it, so a test drives them by setting it.
    #[builder(skip = Arc::new(flotilla_resources::SystemClock))]
    clock: Arc<dyn flotilla_resources::Clock>,
    event_sink: Arc<dyn EventSink>,
}

impl Aggregator {
    #[cfg(test)]
    pub fn new(state: AggregatorProjectionState, local_host: HostName, event_tx: broadcast::Sender<DaemonEvent>) -> Self {
        // The engine holds none of the test's convoys: their rows show them as stored. A test of
        // its own engine installs one through `with_convoy_engine`.
        // The home follows its log on a runtime, which a synchronous test lacks: it follows on one
        // that lives as long as the process.
        static FOLLOWING: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
        let _following = FOLLOWING.get_or_init(|| tokio::runtime::Runtime::new().expect("a runtime to follow on")).enter();
        let surface: &'static flotilla_read_surface::ResourceReads = Box::leak(Box::new(flotilla_read_surface::ResourceReads::new()));
        let home: &'static flotilla_engine_convoys_testkit::EngineConvoysHome =
            Box::leak(Box::new(flotilla_engine_convoys_testkit::EngineConvoysHome::open(
                "detached",
                "flotilla",
                surface,
                Arc::new(flotilla_resources::SystemClock),
                Arc::new(flotilla_resources::lifecycle_reads::NoLifecycleReads),
            )));
        // Its engine holds no provisioning records; a test of them installs its own readings.
        let lifecycles: &'static flotilla_provisioning_testkit::EngineFixture =
            Box::leak(Box::new(flotilla_provisioning_testkit::EngineFixture::at("detached")));
        Self::with_events(state, local_host, Arc::new(BroadcastEventSink::new(event_tx)), home.path(), lifecycles.reads())
    }

    pub fn with_events(
        state: AggregatorProjectionState,
        local_host: HostName,
        event_sink: Arc<dyn EventSink>,
        convoy_engine: flotilla_resources::convoy::engine::EngineConvoyPath,
        lifecycle_reads: Arc<dyn crate::ports::LifecycleReads>,
    ) -> Self {
        Self {
            #[cfg(test)]
            copied_convoys: Default::default(),
            #[cfg(test)]
            summarized_convoys: Default::default(),
            state,
            local_host,
            convoys: HashMap::new(),
            attentions: Vec::new(),
            attention_namespace: String::new(),
            attention_port: None,
            convoy_keys_by_name: HashMap::new(),
            crews: Crews::default(),
            origin_hosts: HashMap::new(),
            projects: HashMap::new(),
            fleet_projects: BTreeMap::new(),
            convoy_ensures: BTreeMap::new(),
            standing_role_port: Arc::new(crate::ports::NoStandingRoles),
            standing_readings: HashMap::new(),
            repositories: HashMap::new(),
            repository_sources: BTreeMap::new(),
            discovered_checkouts: DiscoveredCheckouts::default(),
            discovered_namespace: String::new(),
            fulfilment_kinds: BTreeMap::new(),
            hosts: BTreeMap::new(),
            engine_checkouts: Vec::new(),
            held_launches: HeldLaunches::default(),
            engine_checkout_home: None,
            bootstrapping: false,
            convoy_engine,
            engine_namespace: String::new(),
            projection_delivery: ConvoyProjectionDelivery::Immediate,
            projection_full: false,
            projection_keys: HashSet::new(),
            known_origins: HashSet::new(),
            emitted_queries: HashSet::new(),
            lifecycle_reads,
            issue_materializer: None,
            agent_session_port: Arc::new(crate::ports::NoAgentSessions),
            agent_sessions: HashMap::new(),
            agent_session_home: None,
            agent_session_heard: HashMap::new(),
            clock: Arc::new(flotilla_resources::SystemClock),
            event_sink,
        }
    }

    /// Judges times against `clock`, the daemon's, rather than the system's.
    pub fn with_clock(mut self, clock: Arc<dyn flotilla_resources::Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Crew members show their AgentSessions, read from the decided store through `port`.
    pub fn with_agent_sessions(mut self, port: Arc<dyn crate::ports::AgentSessions>) -> Self {
        self.agent_session_port = port;
        self
    }

    /// Standing role rows show each role's state as `port` derives it.
    pub fn with_standing_roles(mut self, port: Arc<dyn crate::ports::StandingRoles>) -> Self {
        self.standing_role_port = port;
        self
    }

    /// Checkout rows show the checkouts this host's refresh discovered, as Checkouts in `namespace`.
    pub fn with_discovered_checkouts(mut self, discovered: DiscoveredCheckouts, namespace: &str) -> Self {
        self.discovered_checkouts = discovered;
        self.discovered_namespace = namespace.to_owned();
        self
    }

    /// Read engine-held provisioning resources through `reads` (#3629 layer 4).
    #[cfg(test)]
    pub fn with_lifecycle_reads(mut self, reads: Arc<dyn crate::ports::LifecycleReads>) -> Self {
        self.lifecycle_reads = reads;
        self
    }

    /// Names the changed convoys the engine reports in `namespace`.
    pub fn with_engine_namespace(mut self, namespace: &str) -> Self {
        self.engine_namespace = namespace.to_owned();
        self
    }

    /// Rows read a convoy's promises from `engine` when it holds the convoy, and its changed convoys
    /// are named in `namespace`.
    #[cfg(test)]
    pub fn with_convoy_engine(mut self, engine: flotilla_resources::convoy::engine::EngineConvoyPath, namespace: &str) -> Self {
        self.convoy_engine = engine;
        self.engine_namespace = namespace.to_owned();
        self
    }

    /// Rows and salience read the open attentions of `namespace` through `port`.
    pub fn with_attentions(mut self, port: Arc<dyn Attentions>, namespace: &str) -> Self {
        self.attention_port = Some(port);
        self.attention_namespace = namespace.to_owned();
        self
    }

    pub fn with_issue_resolver_arc(mut self, resolver: Arc<dyn IssueMaterializationResolver>) -> Self {
        self.issue_materializer = Some(IssueMaterializer::new(self.state.clone(), resolver, self.event_sink.clone()));
        self
    }
    /// Starts holding `hosts`, as the Host watch delivers them.
    #[cfg(test)]
    pub fn with_hosts(mut self, hosts: impl IntoIterator<Item = ResourceObject<flotilla_resources::Host>>) -> Self {
        for host in hosts {
            self.apply_host_event(ReadWatchEvent::Added(ReadResourceObject { object: host, provenance: ResourceProvenance::Local }));
        }
        self.refresh_origin_hosts();
        self
    }

    pub fn with_issue_polling_health(mut self, health: IssuePollingHealth) -> Self {
        let materializer = self.issue_materializer.take().expect("issue resolver must be configured before polling health");
        self.issue_materializer = Some(materializer.with_polling_health(health));
        self
    }

    pub async fn run(self, resolvers: AggregatorResolvers) -> Result<(), ResourceError> {
        let AggregatorResolvers {
            durable_convoys,
            durable_convoy_ensures,
            durable_fulfilment_kinds,
            durable_projects,
            durable_fleet_designation,
            durable_repositories,
            durable_hosts,
        } = resolvers;
        let sources = AggregatorSourceRefs::builder()
            .durable_convoys(&*durable_convoys)
            .durable_convoy_ensures(&*durable_convoy_ensures)
            .maybe_durable_fulfilment_kinds(durable_fulfilment_kinds.as_deref())
            .durable_projects(&*durable_projects)
            .maybe_durable_fleet_designation(durable_fleet_designation.as_deref())
            .durable_repositories(&*durable_repositories)
            .durable_hosts(&*durable_hosts)
            .build();
        self.run_with_sources(sources).await
    }

    async fn run_with_sources(mut self, sources: AggregatorSourceRefs<'_>) -> Result<(), ResourceError> {
        let AggregatorSourceRefs {
            durable_convoys,
            durable_convoy_ensures,
            durable_fulfilment_kinds,
            durable_projects,
            durable_fleet_designation,
            durable_repositories,
            durable_hosts,
        } = sources;
        // Subscribe before any source bootstrap awaits so demand arriving
        // during recovery remains observable. Also consume the initial value
        // for demand that predates Aggregator startup; #747's source-backed
        // reconciler plugs into this same initial/change path.
        let mut demand_rx = self.state.subscribe_demand();
        let mut fetch_more_rx = self.state.subscribe_fetch_more();
        let initial_demand = demand_rx.borrow_and_update().clone();
        if let Some(materializer) = &mut self.issue_materializer {
            materializer.reconcile(initial_demand);
        }
        self.bootstrapping = true;
        {
            let mut view = self.state.write().await;
            if !view.local_rows.is_empty() {
                view.local_rows.clear();
                view.seq = view.seq.saturating_add(1);
            }
        }
        self.state.replace_local_independent_rows(Vec::new()).await;
        let mut fulfilment_kind_stream = match durable_fulfilment_kinds {
            Some(source) => {
                let (items, watch) = Self::recover_replica_watch(source).await?;
                self.fulfilment_kinds = readiness_resources(items);
                watch
            }
            None => Box::pin(futures::stream::pending()) as BoxStream<'static, Result<ReadWatchEvent<FulfilmentKind>, ResourceError>>,
        };
        let mut durable_convoy_stream = self.recover_replica_convoy_watch(durable_convoys).await?;
        // The open attentions, read once here and again at each change the port signals.
        self.read_open_attentions().await;
        let mut durable_fleet_stream = match durable_fleet_designation {
            Some(source) => self.recover_fleet_designation_watch(source).await?,
            None => Box::pin(futures::stream::pending())
                as BoxStream<'static, Result<ReadWatchEvent<flotilla_resources::FleetDesignation>, ResourceError>>,
        };
        let mut durable_project_stream = self.recover_project_watch(durable_projects).await?;
        let mut durable_ensure_stream = self.recover_convoy_ensure_watch(durable_convoy_ensures).await?;
        let mut durable_repository_stream = self.recover_repository_watch(durable_repositories).await?;
        // Hosts name the origins of every replica row.
        let (items, mut host_stream) = Self::recover_replica_watch(durable_hosts).await?;
        self.replace_hosts(items);
        // The engine's checkout commits, at every home, wake the checkout rows and readiness
        // (#3108); subscribed before the first read, so a commit between the two is not missed.
        let mut checkout_changes = Some(self.lifecycle_reads.checkouts().map_err(ResourceError::other)?.changes());
        // Vessels and terminal sessions are read from the engine's records (#5273); followed before
        // the first read, so a change between the two is not missed. The changes waiting are taken
        // together: a convoy is read again once for them.
        let mut crew_changes = crew_changes::changes(Arc::clone(&self.lifecycle_reads)).ready_chunks(CREW_CHANGES_AT_ONCE);
        self.reread_every_crew().await;
        // Clones are the engine's too: a checkout's readiness reads its clone launch.
        let mut clone_changes = Some(self.lifecycle_reads.clones().map_err(ResourceError::other)?.changes());
        self.read_engine_checkouts();
        self.refresh_origin_hosts();
        // Subscribed before the first read, so a refresh between the two is not missed.
        let mut discovered_changes = self.discovered_checkouts.changes();
        self.rebuild_checkout_rows().await?;
        // AgentSessions are the engine's, at every home: followed from the decided store (#3108).
        let mut agent_session_updates = match self.agent_session_port.follow().await {
            Ok(follow) => {
                self.agent_session_home = Some(follow.home);
                self.agent_sessions = follow.held.into_iter().collect();
                self.agent_session_heard = follow.heard.into_iter().collect();
                Some(follow.updates)
            }
            Err(error) => {
                debug!(%error, "crew members show no AgentSessions");
                None
            }
        };
        self.refresh_origin_hosts();
        self.rebuild_local_projection().await;
        self.bootstrapping = false;
        self.projection_delivery = ConvoyProjectionDelivery::Coalesced { deadline: None };
        self.emitted_queries.extend(QueryId::ALWAYS_MATERIALIZED.iter().cloned());
        // Deltas were withheld while bootstrapping: a subscriber that joined
        // meanwhile catches up from a full set of every family.
        for query in QueryId::ALWAYS_MATERIALIZED {
            if let Some(set) = self.state.result_set_for(query).await {
                self.event_sink.emit(DaemonEvent::ResultSet(Box::new(set)));
            }
        }
        // Publish/bootstrap scoped demand now, rather than charging the first
        // unrelated resource change for every existing project scope.
        self.emit_scoped_convoy_result_sets().await;
        self.emit_awareness_result_sets().await;

        // An engine edge writes no old record: follow the engine's changes to
        // re-project the convoy's row (#3587 layer 8).
        let mut engine_changes = Some(self.convoy_engine.changes());
        let mut attention_changes = self.attention_port.as_ref().and_then(|port| port.changes());

        loop {
            let escalation_delay = self.next_escalation_delay(self.clock.now());
            let home_stale_delay = self.next_home_stale_delay(self.clock.now());
            let escalation = async move {
                match escalation_delay {
                    Some(delay) => tokio::time::sleep(delay).await,
                    None => futures::future::pending().await,
                }
            };
            tokio::pin!(escalation);
            // One wake, at the next moment a quiet home's readings stop being current.
            let home_stale = async move {
                match home_stale_delay {
                    Some(delay) => tokio::time::sleep(delay).await,
                    None => futures::future::pending().await,
                }
            };
            tokio::pin!(home_stale);
            let projection_deadline = match self.projection_delivery {
                ConvoyProjectionDelivery::Immediate => None,
                ConvoyProjectionDelivery::Coalesced { deadline } => deadline,
            };
            let projection_flush = async move {
                match projection_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => futures::future::pending().await,
                }
            };
            tokio::pin!(projection_flush);
            let attention_change = async {
                match attention_changes.as_mut() {
                    Some(changes) => changes.recv().await,
                    None => futures::future::pending().await,
                }
            };
            let engine_change = async {
                match engine_changes.as_mut() {
                    Some(changes) => changes.recv().await,
                    None => futures::future::pending().await,
                }
            };
            let clone_change = async {
                match clone_changes.as_mut() {
                    Some(changes) => changes.recv().await,
                    None => futures::future::pending().await,
                }
            };
            let agent_session_update = async {
                match agent_session_updates.as_mut() {
                    Some(updates) => updates.next().await,
                    None => futures::future::pending().await,
                }
            };
            tokio::select! {
                update = agent_session_update => match update {
                    Some(update) => self.agent_sessions_changed(update).await,
                    None => {
                        tracing::warn!("the AgentSession follow ended; crew members keep the last readings");
                        agent_session_updates = None;
                    }
                },
                change = attention_change => match change {
                    Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => self.refresh_attentions().await,
                    Err(broadcast::error::RecvError::Closed) => attention_changes = None,
                },
                change = engine_change => match change {
                    Ok(name) => self.engine_convoy_changed(&name).await,
                    Err(broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "aggregator lagged behind the engine's convoy changes");
                        self.rebuild_local_projection().await;
                    }
                    Err(broadcast::error::RecvError::Closed) => engine_changes = None,
                },
                () = &mut projection_flush => {
                    self.projection_delivery = ConvoyProjectionDelivery::Coalesced { deadline: None };
                    self.flush_local_projection().await;
                    tokio::task::yield_now().await;
                }
                () = &mut escalation => {
                    if self.rebuild_salience_projection().await {
                        self.emit_awareness_result_sets().await;
                    }
                }
                () = &mut home_stale => {
                    self.rebuild_local_projection().await;
                }
                demand = demand_rx.changed() => {
                    if demand.is_err() {
                        return Err(ResourceError::other("aggregator demand registry closed"));
                    }
                    let demanded = demand_rx.borrow_and_update().clone();
                    if let Some(materializer) = &mut self.issue_materializer {
                        materializer.reconcile(demanded);
                    }
                }
                intent = fetch_more_rx.recv() => match intent {
                    Ok((query, generation)) => {
                        if let Some(materializer) = &self.issue_materializer {
                            materializer.fetch_more(&query, generation);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "aggregator lagged behind fetch-more intents");
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err(ResourceError::other("aggregator fetch-more intent channel closed"));
                    }
                },
                change = clone_change => match change {
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => self.rebuild_local_projection().await,
                    Err(broadcast::error::RecvError::Closed) => clone_changes = None,
                },
                event = fulfilment_kind_stream.next() => {
                    match event {
                        Some(Ok(event)) => self.fulfilment_kind_changed(event).await,
                        Some(Err(ResourceError::WatchExpired { .. })) => {
                            if let Some(source) = durable_fulfilment_kinds {
                                let (items, watch) = Self::recover_replica_watch(source).await?;
                                self.fulfilment_kinds = readiness_resources(items);
                                fulfilment_kind_stream = watch;
                            }
                            self.rebuild_local_projection().await;
                        }
                        Some(Err(error)) => return Err(error),
                        None => return Err(ResourceError::other("aggregator fulfilment kind watch ended")),
                    }
                }
                Some(changes) = crew_changes.next() => self.crews_changed(changes).await,
                event = host_stream.next() => {
                    let changed = match event {
                        Some(Ok(event)) => self.apply_host_event(event),
                        Some(Err(ResourceError::WatchExpired { .. })) => {
                            let (items, watch) = Self::recover_replica_watch(durable_hosts).await?;
                            host_stream = watch;
                            self.replace_hosts(items)
                        }
                        Some(Err(error)) => return Err(error),
                        None => return Err(ResourceError::other("aggregator host watch ended")),
                    };
                    if changed {
                        self.hosts_changed().await?;
                    }
                }
                change = next_checkout_change(&mut checkout_changes) => {
                    if let Some(change) = change {
                        self.engine_checkout_changed(change).await?;
                    }
                }
                event = durable_convoy_stream.next() => match event {
                    Some(Ok(event)) => self.apply_replica_convoy_event(event).await,
                    Some(Err(ResourceError::WatchExpired { .. })) => {
                        durable_convoy_stream = self.recover_replica_convoy_watch(durable_convoys).await?;
                    }
                    Some(Err(err)) => return Err(err),
                    None => return Err(ResourceError::other("aggregator durable convoy watch ended")),
                },
                event = durable_fleet_stream.next() => match event {
                    Some(Ok(event)) => {
                        if matches!(event, ReadWatchEvent::DeletedByName { .. }) {
                            if let Some(source) = durable_fleet_designation {
                                durable_fleet_stream = self.recover_fleet_designation_watch(source).await?;
                            }
                            continue;
                        }
                        let (deleted, read) = match event {
                            ReadWatchEvent::Added(read) | ReadWatchEvent::Modified(read) => (false, read),
                            ReadWatchEvent::Deleted(read) => (true, read),
                            ReadWatchEvent::DeletedByName { .. } => unreachable!("handled above"),
                        };
                        if deleted {
                            self.fleet_projects.remove(&read.object.metadata.namespace);
                        } else {
                            self.fleet_projects.insert(read.object.metadata.namespace, read.object.spec.project);
                        }
                        self.rebuild_store_catalog().await;
                    }
                    Some(Err(ResourceError::WatchExpired { .. })) => {
                        if let Some(source) = durable_fleet_designation {
                            durable_fleet_stream = self.recover_fleet_designation_watch(source).await?;
                        }
                    }
                    Some(Err(error)) => return Err(error),
                    None => return Err(ResourceError::other("aggregator fleet designation watch ended")),
                },
                event = durable_project_stream.next() => match event {
                    Some(Ok(event)) => self.apply_project_event(event).await,
                    Some(Err(ResourceError::WatchExpired { .. })) => {
                        durable_project_stream = self.recover_project_watch(durable_projects).await?;
                    }
                    Some(Err(err)) => return Err(err),
                    None => return Err(ResourceError::other("aggregator durable project watch ended")),
                },
                event = durable_ensure_stream.next() => match event {
                    Some(Ok(event)) => self.apply_convoy_ensure_event(event).await,
                    Some(Err(ResourceError::WatchExpired { .. })) => {
                        durable_ensure_stream = self.recover_convoy_ensure_watch(durable_convoy_ensures).await?;
                    }
                    Some(Err(err)) => return Err(err),
                    None => return Err(ResourceError::other("aggregator durable convoy ensure watch ended")),
                },
                event = durable_repository_stream.next() => match event {
                    Some(Ok(event)) => self.apply_repository_read_event(event).await,
                    Some(Err(ResourceError::WatchExpired { .. })) => {
                        durable_repository_stream = self.recover_repository_watch(durable_repositories).await?;
                    }
                    Some(Err(err)) => return Err(err),
                    None => return Err(ResourceError::other("aggregator durable repository watch ended")),
                },
                change = discovered_changes.recv() => match change {
                    // A lagged receiver missed some changes; the rows read them all anyway.
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => self.discovered_checkouts_changed().await?,
                    Err(broadcast::error::RecvError::Closed) => return Err(ResourceError::other("aggregator discovered checkouts ended")),
                },

            }
        }
    }

    async fn recover_replica_convoy_watch(
        &mut self,
        resolver: &dyn AggregatorReplicaWatchSource<Convoy>,
    ) -> Result<BoxStream<'static, Result<ReadWatchEvent<Convoy>, ResourceError>>, ResourceError> {
        let (items, watch) = Self::recover_replica_watch(resolver).await?;
        self.replace_replica_convoys(items).await;
        Ok(watch)
    }

    async fn recover_replica_watch<T: Resource>(
        resolver: &dyn AggregatorReplicaWatchSource<T>,
    ) -> Result<(Vec<ReadResourceObject<T>>, BoxStream<'static, Result<ReadWatchEvent<T>, ResourceError>>), ResourceError> {
        let (listed, watch) = recover_view(resolver).await?;
        Ok((listed.items, watch))
    }

    async fn recover_fleet_designation_watch(
        &mut self,
        resolver: &dyn AggregatorReplicaWatchSource<flotilla_resources::FleetDesignation>,
    ) -> Result<BoxStream<'static, Result<ReadWatchEvent<flotilla_resources::FleetDesignation>, ResourceError>>, ResourceError> {
        let (items, watch) = Self::recover_replica_watch(resolver).await?;
        self.fleet_projects = items.into_iter().map(|read| (read.object.metadata.namespace, read.object.spec.project)).collect();
        self.rebuild_store_catalog().await;
        Ok(watch)
    }

    async fn recover_project_watch(
        &mut self,
        resolver: &dyn AggregatorReplicaWatchSource<Project>,
    ) -> Result<BoxStream<'static, Result<ReadWatchEvent<Project>, ResourceError>>, ResourceError> {
        let (items, watch) = Self::recover_replica_watch(resolver).await?;
        self.projects = items
            .into_iter()
            .map(|project| {
                let object = project.object;
                ((object.metadata.namespace.clone(), object.metadata.name.clone()), object)
            })
            .collect();
        self.rebuild_store_catalog().await;
        Ok(watch)
    }

    async fn recover_convoy_ensure_watch(
        &mut self,
        resolver: &dyn AggregatorReplicaWatchSource<ConvoyEnsure>,
    ) -> Result<BoxStream<'static, Result<ReadWatchEvent<ConvoyEnsure>, ResourceError>>, ResourceError> {
        let (items, watch) = Self::recover_replica_watch(resolver).await?;
        self.convoy_ensures = items
            .into_iter()
            .map(|ensure| {
                (repository_source_key(&ensure.object.metadata.namespace, &ensure.object.metadata.name, &ensure.provenance), ensure.object)
            })
            .collect();
        self.rebuild_standing_roles().await;
        Ok(watch)
    }

    async fn recover_repository_watch(
        &mut self,
        resolver: &dyn AggregatorReplicaWatchSource<Repository>,
    ) -> Result<BoxStream<'static, Result<ReadWatchEvent<Repository>, ResourceError>>, ResourceError> {
        let (items, watch) = Self::recover_replica_watch(resolver).await?;
        self.repository_sources = items
            .into_iter()
            .map(|source| {
                (repository_source_key(&source.object.metadata.namespace, &source.object.metadata.name, &source.provenance), source)
            })
            .collect();
        self.rebuild_repository_catalog().await;
        Ok(watch)
    }

    /// Rereads every launch the engine holds at every home it follows. A failed read keeps the
    /// checkouts held, and the next change reads again.
    fn read_engine_checkouts(&mut self) {
        let reads = Arc::clone(&self.lifecycle_reads);
        if self.held_launches.read_all(reads.checkouts()) {
            self.engine_checkout_home = reads.checkouts().ok().map(|checkouts| checkouts.home().to_owned());
            self.derive_engine_checkouts();
        }
    }

    /// The adopted checkouts among the launches held: each name's latest launch at its home that
    /// has not ended.
    fn derive_engine_checkouts(&mut self) {
        let mut by_home = BTreeMap::<String, Vec<_>>::new();
        for launch in self.held_launches.launches() {
            by_home.entry(launch.home.clone()).or_default().push(launch.clone());
        }
        self.engine_checkouts = by_home
            .into_values()
            .flat_map(|records| latest_launches(records).into_values())
            .filter(|record| matches!(record.spec, CheckoutSpec::Observed(_)) && !record.reading.ended())
            .collect();
    }

    /// After a commit of the engine's checkouts: a changed launch is read alone, and only the
    /// convoys it was or is held for are projected again; a rescan, or a launch that did not read,
    /// reads them all and projects every convoy.
    async fn engine_checkout_changed(&mut self, change: RecordChange) -> Result<(), ResourceError> {
        let reads = Arc::clone(&self.lifecycle_reads);
        let holders = match change {
            RecordChange::Changed { name, home } if self.held_launches.current() => {
                match reads.checkouts().and_then(|checkouts| self.held_launches.read_one(checkouts, &name, &home)) {
                    Ok(holders) => Some((holders, home)),
                    Err(error) => {
                        tracing::warn!(launch = %name, %home, %error, "aggregator could not read a changed checkout; reading them all");
                        None
                    }
                }
            }
            RecordChange::Changed { .. } | RecordChange::Rescanned => None,
        };
        let Some((holders, home)) = holders else {
            self.read_engine_checkouts();
            self.refresh_origin_hosts();
            self.rebuild_checkout_rows().await?;
            self.rebuild_local_projection().await;
            return Ok(());
        };
        self.derive_engine_checkouts();
        let origin = flotilla_protocol::NodeId::new(home.as_str());
        if self.engine_checkout_home.as_deref() != Some(home.as_str()) && !self.known_origins.contains(&origin) {
            self.refresh_origin_hosts();
        }
        self.rebuild_checkout_rows().await?;
        let keys = self.convoys_holding(&holders);
        if !keys.is_empty() {
            self.projection_keys.extend(keys);
            self.schedule_local_projection().await;
        }
        Ok(())
    }

    /// The convoys whose engine launch is one of `holders`.
    fn convoys_holding(&self, holders: &BTreeSet<CheckoutHolder>) -> Vec<ConvoyKey> {
        if holders.is_empty() {
            return Vec::new();
        }
        self.convoys
            .iter()
            .filter(|(_, convoy)| {
                flotilla_resources::convoy::engine::checkout_holder(&convoy.object).is_some_and(|holder| holders.contains(&holder))
            })
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// The host `home` names: this host for this home, else the host its origin resolves to.
    fn engine_home_host(&self, home: &str) -> Option<HostName> {
        if self.engine_checkout_home.as_deref() == Some(home) {
            Some(self.local_host.clone())
        } else {
            self.origin_hosts.get(&flotilla_protocol::NodeId::new(home)).cloned()
        }
    }

    /// Reads the open attentions from the attention port, the engine's, and recomputes salience
    /// when they changed.
    async fn read_open_attentions(&mut self) {
        if self.read_attentions().await && self.rebuild_salience_projection().await && !self.bootstrapping {
            self.emit_awareness_result_sets().await;
        }
    }

    /// Reads the open attentions; whether they changed.
    async fn read_attentions(&mut self) -> bool {
        let Some(port) = &self.attention_port else { return false };
        let mut open = match port.open(&self.attention_namespace, None, None).await {
            Ok(open) => open,
            Err(error) => {
                tracing::warn!(%error, "the open attentions did not read; rows keep the last read");
                return false;
            }
        };
        open.sort_by(|left, right| (left.sender, &left.subject, &left.reason).cmp(&(right.sender, &right.subject, &right.reason)));
        if open == self.attentions {
            return false;
        }
        self.attentions = open;
        true
    }

    async fn refresh_attentions(&mut self) {
        if self.read_attentions().await {
            self.rebuild_local_projection().await;
            // A role's hold is read from its attention.
            self.rebuild_standing_roles().await;
        }
    }

    async fn replace_replica_convoys(&mut self, convoys: Vec<ReadResourceObject<Convoy>>) {
        self.convoys = convoys.into_iter().map(|convoy| (convoy_key(&convoy), Arc::new(convoy))).collect();
        self.convoy_keys_by_name.clear();
        for key in self.convoys.keys() {
            self.convoy_keys_by_name.entry((key.0.clone(), key.1.clone())).or_default().insert(key.clone());
        }
        self.refresh_origin_hosts();
        self.rebuild_local_projection().await;
        if let Err(error) = self.rebuild_checkout_rows().await {
            debug!(%error, "could not refresh checkout orphan attention after convoy relist");
        }
        self.rebuild_standing_roles().await;
    }

    /// The role convoy `convoy` is a generation of, as its ensure's namespace and name.
    fn generation_of(convoy: &ResourceObject<Convoy>) -> Option<(String, String)> {
        convoy.metadata.annotations.get(ENSURED_FROM_ANNOTATION).map(|ensure| (convoy.metadata.namespace.clone(), ensure.clone()))
    }

    async fn apply_replica_convoy_event(&mut self, event: ReadWatchEvent<Convoy>) {
        let key = match &event {
            ReadWatchEvent::Added(convoy) | ReadWatchEvent::Modified(convoy) | ReadWatchEvent::Deleted(convoy) => convoy_key(convoy),
            ReadWatchEvent::DeletedByName { tombstone, provenance } => tombstone_key(tombstone, provenance),
        };
        // Resolve a newly seen origin once. Unknown hosts remain buffered until
        // host discovery changes; ordinary replica events do no inventory walk.
        let new_origin = key.2.as_ref().is_some_and(|origin| !self.known_origins.contains(origin));
        let previous = self.effective_convoy_key(&key).filter(|item| item.object.metadata.deletion_timestamp.is_none()).cloned();
        let role = match &event {
            ReadWatchEvent::Added(convoy) | ReadWatchEvent::Modified(convoy) | ReadWatchEvent::Deleted(convoy) => {
                Self::generation_of(&convoy.object)
            }
            ReadWatchEvent::DeletedByName { .. } => None,
        }
        .or_else(|| previous.as_ref().and_then(|item| Self::generation_of(&item.object)));
        match event {
            ReadWatchEvent::Added(convoy) | ReadWatchEvent::Modified(convoy) => {
                self.convoys.insert(key.clone(), Arc::new(convoy));
            }
            ReadWatchEvent::Deleted(_) | ReadWatchEvent::DeletedByName { .. } => {
                self.convoys.remove(&key);
            }
        }
        let identity = (key.0.clone(), key.1.clone());
        if self.effective_convoy_key(&key).is_some() {
            self.convoy_keys_by_name.entry(identity).or_default().insert(key.clone());
        } else if let Some(keys) = self.convoy_keys_by_name.get_mut(&identity) {
            keys.remove(&key);
            if keys.is_empty() {
                self.convoy_keys_by_name.remove(&identity);
            }
        }
        if new_origin {
            let old_hosts = self.origin_hosts.clone();
            self.refresh_origin_hosts();
            if self.origin_hosts != old_hosts {
                self.rebuild_local_projection().await;
                if let Err(error) = self.rebuild_checkout_rows().await {
                    debug!(%error, "could not refresh checkout orphan attention after origin change");
                }
                if let Some((namespace, ensure)) = role {
                    self.refresh_standing_role(&namespace, &ensure).await;
                }
                return;
            }
        }
        let current = self.effective_convoy_key(&key).filter(|item| item.object.metadata.deletion_timestamp.is_none()).cloned();
        self.projection_keys.insert(key);
        self.schedule_local_projection().await;
        // Orphan status changes only when parent membership changes, not on
        // progress/status churn. Checkouts contain compact references only.
        if previous.is_some() != current.is_some() {
            if let Err(error) = self.rebuild_checkout_rows().await {
                debug!(%error, "could not refresh checkout orphan attention after convoy event");
            }
        }
        // A role's state is read from its generations.
        if let Some((namespace, ensure)) = role {
            self.refresh_standing_role(&namespace, &ensure).await;
        }
    }

    /// This home's convoy `name` changed on the engine: re-project its row.
    async fn engine_convoy_changed(&mut self, name: &str) {
        let keys: Vec<ConvoyKey> = self
            .convoy_keys_by_name
            .get(&(self.engine_namespace.clone(), name.to_owned()))
            .into_iter()
            .flat_map(|keys| keys.iter().filter(|key| key.2.is_none()).cloned())
            .collect();
        if keys.is_empty() {
            return;
        }
        let role = keys.iter().filter_map(|key| self.convoys.get(key)).find_map(|convoy| Self::generation_of(&convoy.object));
        self.projection_keys.extend(keys);
        self.schedule_local_projection().await;
        if let Some((namespace, ensure)) = role {
            self.refresh_standing_role(&namespace, &ensure).await;
        }
    }

    /// Crews' records changed: the convoys they are of are read and projected again, and a session
    /// that is no crew's is read by its name.
    async fn crews_changed(&mut self, changes: impl IntoIterator<Item = CrewChange>) {
        let mut convoys = BTreeSet::new();
        let mut sessions = BTreeSet::new();
        for change in changes {
            // Where its record is gone, what was held of it says which convoy it was of.
            let held = change.vessel().and_then(|vessel| self.crews.convoy_of(vessel)).map(str::to_owned);
            convoys.extend(change.convoy().map(str::to_owned).or(held));
            match change {
                CrewChange::Every => return self.reread_every_crew().await,
                CrewChange::Session { session, convoy: None, .. } => {
                    sessions.insert(session);
                }
                CrewChange::Convoy(_) | CrewChange::Vessel { .. } | CrewChange::Session { .. } => {}
            }
        }
        let (mut vessels, mut crews) = (Vec::new(), Vec::new());
        convoys.retain(|convoy| {
            let reads = self.lifecycle_reads.as_ref();
            match vessel_reads::of_convoy(reads, convoy).and_then(|vessels| Ok((vessels, terminal_reads::of_convoy(reads, convoy)?))) {
                Ok((read, sessions)) => {
                    vessels.extend(read);
                    crews.extend(sessions);
                    true
                }
                Err(error) => {
                    tracing::warn!(%convoy, %error, "a convoy's crews could not be read; its row keeps what was last read");
                    false
                }
            }
        });
        self.crews.replace_convoys(&convoys, vessels, crews);
        for name in &sessions {
            match terminal_reads::named(self.lifecycle_reads.as_ref(), name) {
                Ok(named) => convoys.extend(self.crews.replace_session(name, named)),
                Err(error) => tracing::warn!(session = %name, %error, "a session could not be read; its row keeps what was last read"),
            }
        }
        self.project_crews(convoys).await;
    }

    /// The checkouts the engine holds for `convoy`, at every home, by checkout name (#3108), as
    /// held here: projecting a convoy reads none.
    fn held_checkouts(&self, convoy: &ResourceObject<Convoy>) -> HeldCheckouts {
        let Some(holder) = flotilla_resources::convoy::engine::checkout_holder(convoy) else { return Ok(BTreeMap::new()) };
        self.held_launches.held(&holder)
    }

    /// The open attentions about a convoy or a record under it.
    fn convoy_attentions<'a>(&'a self, namespace: &'a str, name: &'a str) -> impl Iterator<Item = &'a OpenAttention> + 'a {
        let convoy = AttentionSubject::convoy(name);
        self.attentions.iter().filter(move |open| namespace == self.attention_namespace && open.subject.within(&convoy))
    }

    async fn reread_every_crew(&mut self) {
        let reads = self.lifecycle_reads.as_ref();
        match vessel_reads::listed(reads).and_then(|vessels| Ok((vessels, terminal_reads::listed(reads)?))) {
            Ok((vessels, sessions)) => self.crews.replace(vessels, sessions),
            Err(error) => tracing::warn!(%error, "the crews could not be read; their rows keep what was last read"),
        }
        self.rebuild_independents_projection().await;
        self.rebuild_local_projection().await;
    }

    /// Projects again `convoys`, whose crews were read anew. Crews at a home not seen before
    /// resolve the homes again, and project every convoy.
    async fn project_crews(&mut self, convoys: BTreeSet<String>) {
        let origins = self.known_origins.clone();
        self.rebuild_independents_projection().await;
        if self.known_origins.is_subset(&origins) {
            let namespace = self.engine_namespace.clone();
            self.project_convoys_named(convoys.into_iter().map(|convoy| (namespace.clone(), convoy))).await;
        } else {
            self.rebuild_local_projection().await;
        }
    }

    /// A fulfilment kind's change projects again only the convoys whose vessels are placed by it.
    async fn fulfilment_kind_changed(&mut self, event: ReadWatchEvent<FulfilmentKind>) {
        let (namespace, name) = match &event {
            ReadWatchEvent::Added(source) | ReadWatchEvent::Modified(source) | ReadWatchEvent::Deleted(source) => {
                (source.object.metadata.namespace.clone(), source.object.metadata.name.clone())
            }
            ReadWatchEvent::DeletedByName { tombstone, .. } => (tombstone.namespace.clone(), tombstone.name.clone()),
        };
        apply_readiness_event(&mut self.fulfilment_kinds, event);
        let placed: Vec<_> = self
            .convoys
            .values()
            .map(|convoy| &convoy.object)
            .filter(|convoy| convoy.metadata.namespace == namespace)
            .filter(|convoy| {
                let mut vessels = self.crews.convoy_vessels(&convoy.metadata.name);
                vessels.any(|vessel| vessel_fulfilment_kind(convoy, vessel.work()) == name)
            })
            .map(|convoy| (namespace.clone(), convoy.metadata.name.clone()))
            .collect();
        self.project_convoys_named(placed).await;
    }

    fn has_convoy(&self, namespace: &str, name: &str) -> bool {
        self.convoy_keys_by_name
            .get(&(namespace.to_string(), name.to_string()))
            .is_some_and(|keys| keys.iter().any(|key| self.convoy_key_ref(key).is_some()))
    }

    fn effective_convoy_key(&self, key: &ConvoyKey) -> Option<&Arc<ReadResourceObject<Convoy>>> {
        self.convoys.get(key)
    }

    fn convoy_key_ref(&self, key: &ConvoyKey) -> Option<ResourceRef> {
        let host = match &key.2 {
            Some(origin) => self.origin_hosts.get(origin)?.clone(),
            None => self.local_host.clone(),
        };
        Some(ResourceRef::new(api_version(Convoy::API_PATHS), Convoy::API_PATHS.kind, &key.0, &key.1).on_host(host))
    }

    fn effective_convoy_reads_including_deleted(&self) -> HashMap<ResourceRef, ReadResourceObject<Convoy>> {
        #[cfg(test)]
        self.copied_convoys.fetch_add(self.convoys.len(), std::sync::atomic::Ordering::Relaxed);
        self.convoys
            .values()
            .filter_map(|convoy| self.read_convoy_ref(convoy).map(|reference| (reference, convoy.as_ref().clone())))
            .collect()
    }

    async fn rebuild_local_projection(&mut self) {
        self.projection_full = true;
        self.schedule_local_projection().await;
    }

    async fn schedule_local_projection(&mut self) {
        if let ConvoyProjectionDelivery::Coalesced { deadline } = &mut self.projection_delivery {
            // Keep the first deadline: a continuous stream cannot postpone delivery.
            deadline.get_or_insert_with(|| Instant::now() + CONVOY_PROJECTION_COALESCE_INTERVAL);
            return;
        }
        self.flush_local_projection().await;
    }

    async fn flush_local_projection(&mut self) {
        let full = std::mem::take(&mut self.projection_full);
        if full {
            self.refresh_origin_hosts();
        }
        let keys = std::mem::take(&mut self.projection_keys);
        // A deletion timestamp begins finalizer-driven reaping; it does not
        // mean the Convoy or its child resources have left the store yet.
        // Keep the parent row projected until the watch emits Deleted so
        // vessels, checkouts, and sessions never appear parentless during
        // teardown.
        let effective_convoys = if full { self.effective_convoy_reads_including_deleted() } else { HashMap::new() };
        let salience_changed = self.rebuild_salience_projection().await;
        let mut local_replacement = HashMap::new();
        let mut replica_replacements: HashMap<HostName, HashMap<ResourceRef, ConvoyRow>> = HashMap::new();
        for (reference, convoy) in effective_convoys {
            let Some(home) = reference.host.clone() else {
                tracing::warn!(convoy = %reference.name, "the convoy reference carries no home; it has no row");
                continue;
            };
            let row = self.summarize_read(&reference, home, &convoy);
            match convoy.provenance {
                ResourceProvenance::Local => {
                    local_replacement.insert(row.resource.clone(), row);
                }
                ResourceProvenance::Replica { .. } => {
                    let host = reference.host.clone().expect("replica convoy reference is host-qualified");
                    replica_replacements.entry(host).or_default().insert(row.resource.clone(), row);
                }
            }
        }

        let updates = if full {
            Vec::new()
        } else {
            keys.iter()
                .filter_map(|key| {
                    let reference = self.convoy_key_ref(key)?;
                    let row = match self.effective_convoy_key(key) {
                        Some(item) => match reference.host.clone() {
                            Some(home) => Some(self.summarize_read(&reference, home, item)),
                            None => {
                                tracing::warn!(convoy = %reference.name, "the convoy reference carries no home; it has no row");
                                return None;
                            }
                        },
                        None => None,
                    };
                    Some((reference, key.2.is_some(), row))
                })
                .collect::<Vec<_>>()
        };
        let (changed, removed, result_set) = {
            let mut view = self.state.write().await;
            let mut incremental_changed = Vec::new();
            let mut incremental_removed = Vec::new();
            if !full {
                for (reference, replica, row) in updates {
                    let rows = if replica {
                        view.replica_rows.entry(reference.host.clone().expect("replica host")).or_default()
                    } else {
                        &mut view.local_rows
                    };
                    match row {
                        Some(row) if rows.get(&reference) != Some(&row) => {
                            rows.insert(reference, row.clone());
                            incremental_changed.push(row);
                        }
                        None if rows.remove(&reference).is_some() => incremental_removed.push(reference),
                        _ => {}
                    }
                }
            }
            let changed = if !full {
                incremental_changed
            } else {
                local_replacement
                    .iter()
                    .filter(|(reference, row)| view.local_rows.get(*reference) != Some(*row))
                    .map(|(_, row)| row.clone())
                    .chain(replica_replacements.iter().flat_map(|(host, rows)| {
                        let prior = view.replica_rows.get(host);
                        rows.iter()
                            .filter(move |(reference, row)| prior.and_then(|prior| prior.get(*reference)) != Some(*row))
                            .map(|(_, row)| row.clone())
                    }))
                    .collect::<Vec<_>>()
            };
            let removed = if !full {
                incremental_removed
            } else {
                view.local_rows
                    .keys()
                    .filter(|reference| !local_replacement.contains_key(*reference))
                    .cloned()
                    .chain(view.replica_rows.iter().flat_map(|(host, rows)| {
                        let replacement = replica_replacements.get(host);
                        rows.keys()
                            .filter(move |reference| replacement.is_none_or(|replacement| !replacement.contains_key(*reference)))
                            .cloned()
                    }))
                    .collect::<Vec<_>>()
            };
            if changed.is_empty() && removed.is_empty() {
                drop(view);
                if salience_changed && !self.bootstrapping {
                    self.emit_awareness_result_sets().await;
                }
                return;
            }
            if full {
                view.local_rows = local_replacement;
                view.replica_rows = replica_replacements;
            }
            view.seq = view.seq.saturating_add(1);
            (changed, removed, (!self.emitted_queries.contains(&QueryId::Convoys { scope: None })).then(|| view.result_set()))
        };

        if self.bootstrapping {
            return;
        }
        if self.emitted_queries.contains(&QueryId::Convoys { scope: None }) {
            self.emit_delta(changed, removed).await;
        } else {
            self.emitted_queries.insert(QueryId::Convoys { scope: None });
            self.event_sink.emit(DaemonEvent::ResultSet(Box::new(result_set.expect("initial projection snapshot"))));
        }
        self.emit_scoped_convoy_result_sets().await;
        let represented = self.state.represented_issue_refs().await;
        for delta in self.state.suppress_issues(&represented) {
            self.event_sink.emit(DaemonEvent::ResultDelta(Box::new(delta)));
        }
        if let Some(materializer) = &self.issue_materializer {
            // The direct delta hides represented rows immediately; refiltering
            // republishes loaded windows so rows can reappear when representation
            // changes again.
            materializer.refilter_active_queries();
        }
        if salience_changed {
            self.emit_awareness_result_sets().await;
        }
    }

    #[cfg(test)]
    async fn apply_convoy_event(&mut self, event: WatchEvent<Convoy>) {
        self.apply_replica_convoy_event(local_read_event(event)).await;
    }

    /// Projects again every convoy named by `parents`, each `(namespace, name)`, at any home.
    async fn project_convoys_named(&mut self, parents: impl IntoIterator<Item = (String, String)>) {
        let keys: Vec<ConvoyKey> =
            parents.into_iter().flat_map(|parent| self.convoy_keys_by_name.get(&parent).into_iter().flatten().cloned()).collect();
        if !keys.is_empty() {
            self.projection_keys.extend(keys);
            self.schedule_local_projection().await;
        }
    }

    /// AgentSessions changed in the decided store: the convoys whose crew run in them are
    /// projected again; a home reread projects every convoy.
    async fn agent_sessions_changed(&mut self, update: AgentSessionUpdate) {
        match update {
            AgentSessionUpdate::Changed(sessions) => {
                let mut changed = Vec::new();
                for (key, reading) in sessions {
                    let differs = match reading {
                        Some(reading) => self.agent_sessions.insert(key.clone(), reading.clone()).as_ref() != Some(&reading),
                        None => self.agent_sessions.remove(&key).is_some(),
                    };
                    if differs {
                        changed.push(key);
                    }
                }
                let keys: Vec<ConvoyKey> = changed.iter().flat_map(|key| self.convoys_running_in(key)).collect();
                if !keys.is_empty() {
                    self.projection_keys.extend(keys);
                    self.schedule_local_projection().await;
                }
            }
            AgentSessionUpdate::Heard { home, at } => {
                let now = self.clock.now();
                let was = agent_activity::home_current(self.agent_session_heard.get(&home).copied(), now);
                self.agent_session_heard.insert(home, at);
                // A keepalive from a home already current changes no row.
                if was != agent_activity::home_current(Some(at), now) {
                    self.rebuild_local_projection().await;
                }
            }
            AgentSessionUpdate::Home { home, sessions } => {
                let held: HashMap<_, _> =
                    sessions.into_iter().map(|(name, reading)| (AgentSessionKey { home: home.clone(), name }, reading)).collect();
                let previous: HashMap<_, _> = self.agent_sessions.extract_if(|key, _| key.home == home).collect();
                let changed = previous != held;
                self.agent_sessions.extend(held);
                if changed {
                    self.rebuild_local_projection().await;
                }
            }
        }
    }

    /// The convoys with a crew member running in the launch that `key` names.
    fn convoys_running_in(&self, key: &AgentSessionKey) -> Vec<ConvoyKey> {
        self.crews
            .sessions()
            .filter(|session| {
                session.launch.agent_session.as_deref() == Some(key.name.as_str()) && session.launch.home == key.home.as_str()
            })
            .filter_map(|session| Some((self.engine_namespace.clone(), session.convoy()?.to_owned())))
            .flat_map(|convoy| self.convoy_keys_by_name.get(&convoy).into_iter().flatten().cloned())
            .collect()
    }

    /// The AgentSession of the crew member running in `session`, the one its home holds under the
    /// launch the session's view shows, as this home reads it at `now`: this home's own are always
    /// current, another home's while that home is heard from.
    fn agent_view(&self, session: &TerminalRead, now: chrono::DateTime<chrono::Utc>) -> Option<AgentActivityView> {
        let home = flotilla_protocol::NodeId::new(&session.launch.home);
        let own = Some(&home) == self.agent_session_home.as_ref();
        let heard = self.agent_session_heard.get(&home).copied();
        let current = own || agent_activity::home_current(heard, now);
        let stale_at = heard.filter(|_| current && !own).map(agent_activity::home_stale_at);
        let name = session.launch.agent_session.clone()?;
        let reading = self.agent_sessions.get(&AgentSessionKey { home, name })?.clone();
        Some(AgentActivityView { reading, current, stale_at, progress: None })
    }

    async fn apply_project_event(&mut self, event: ReadWatchEvent<Project>) {
        match event {
            ReadWatchEvent::Added(project) | ReadWatchEvent::Modified(project) => {
                let project = project.object;
                self.projects.insert((project.metadata.namespace.clone(), project.metadata.name.clone()), project);
            }
            ReadWatchEvent::Deleted(project) => {
                let project = project.object;
                self.projects.remove(&(project.metadata.namespace, project.metadata.name));
            }
            ReadWatchEvent::DeletedByName { tombstone, .. } => {
                self.projects.remove(&(tombstone.namespace, tombstone.name));
            }
        }
        self.rebuild_store_catalog().await;
    }

    async fn apply_convoy_ensure_event(&mut self, event: ReadWatchEvent<ConvoyEnsure>) {
        let key = match event {
            ReadWatchEvent::Added(ensure) | ReadWatchEvent::Modified(ensure) => {
                let key = repository_source_key(&ensure.object.metadata.namespace, &ensure.object.metadata.name, &ensure.provenance);
                self.convoy_ensures.insert(key.clone(), ensure.object);
                key
            }
            ReadWatchEvent::Deleted(ensure) => {
                let key = repository_source_key(&ensure.object.metadata.namespace, &ensure.object.metadata.name, &ensure.provenance);
                self.convoy_ensures.remove(&key);
                key
            }
            ReadWatchEvent::DeletedByName { tombstone, provenance } => {
                let key = tombstone_key(&tombstone, &provenance);
                self.convoy_ensures.remove(&key);
                key
            }
        };
        self.refresh_standing_role(&key.0, &key.1).await;
    }

    /// One declaration per role. Several roots may hold a copy of the same definition; any copy
    /// serves, since nothing of the role's state is stored on it (#3108). This host's comes first.
    fn standing_role_declarations(&self) -> BTreeMap<(String, String), ResourceObject<ConvoyEnsure>> {
        let mut declared = BTreeMap::new();
        for ((namespace, name, _), ensure) in &self.convoy_ensures {
            declared.entry((namespace.clone(), name.clone())).or_insert_with(|| ensure.clone());
        }
        declared
    }

    /// Re-reads every declared role and republishes their rows.
    async fn rebuild_standing_roles(&mut self) {
        let declared = self.standing_role_declarations();
        for (key, ensure) in &declared {
            let reading = self.standing_role_port.reading(&key.0, &ensure.spec.project_ref, &ensure.spec.role).await;
            self.standing_readings.insert(key.clone(), reading);
        }
        self.publish_standing_roles(&declared).await;
    }

    /// Re-reads the role that ensure `name` in `namespace` declares, after a change to it or to
    /// one of its generations.
    async fn refresh_standing_role(&mut self, namespace: &str, name: &str) {
        let declared = self.standing_role_declarations();
        let key = (namespace.to_owned(), name.to_owned());
        if let Some(ensure) = declared.get(&key) {
            let reading = self.standing_role_port.reading(namespace, &ensure.spec.project_ref, &ensure.spec.role).await;
            self.standing_readings.insert(key, reading);
        }
        self.publish_standing_roles(&declared).await;
    }

    async fn publish_standing_roles(&mut self, declared: &BTreeMap<(String, String), ResourceObject<ConvoyEnsure>>) {
        self.standing_readings.retain(|key, _| declared.contains_key(key));
        let rows = declared
            .iter()
            .map(|(key, ensure)| {
                standing_role_row(ensure, self.standing_readings.get(key).cloned().unwrap_or_else(|| Err("not read yet".into())))
            })
            .collect();
        let deltas = self.state.replace_standing_role_rows(rows).await;
        self.emit_store_deltas(deltas).await;
    }

    #[cfg(test)]
    async fn apply_repository_event(&mut self, event: WatchEvent<Repository>) {
        self.apply_repository_read_event(local_read_event(event)).await;
    }

    async fn apply_repository_read_event(&mut self, event: ReadWatchEvent<Repository>) {
        match event {
            ReadWatchEvent::Added(source) | ReadWatchEvent::Modified(source) => {
                let key = repository_source_key(&source.object.metadata.namespace, &source.object.metadata.name, &source.provenance);
                self.repository_sources.insert(key, source);
            }
            ReadWatchEvent::Deleted(source) => {
                self.repository_sources.remove(&repository_source_key(
                    &source.object.metadata.namespace,
                    &source.object.metadata.name,
                    &source.provenance,
                ));
            }
            ReadWatchEvent::DeletedByName { tombstone, provenance } => {
                self.repository_sources.remove(&repository_source_key(&tombstone.namespace, &tombstone.name, &provenance));
            }
        }
        self.rebuild_repository_catalog().await;
    }

    async fn rebuild_repository_catalog(&mut self) {
        self.repositories.clear();
        // Repository identity is convergent. Retain every source so deleting
        // one root's observation cannot erase another root's catalogue entry.
        // Ordered origins make the representative stable, with local first.
        for source in self.repository_sources.values() {
            self.repositories.entry(source.object.spec.key()).or_insert_with(|| source.object.clone());
        }
        self.rebuild_store_catalog().await;
        if let Err(error) = self.rebuild_checkout_rows().await {
            debug!(%error, "could not refresh checkout rows after repository update");
        }
    }

    async fn discovered_checkouts_changed(&mut self) -> Result<(), ResourceError> {
        self.rebuild_checkout_rows().await?;
        if self.rebuild_salience_projection().await {
            self.emit_awareness_result_sets().await;
        }
        Ok(())
    }

    fn repository_labels(&self) -> HashMap<RepositoryKey, String> {
        repository_display_labels(self.repositories.iter().map(|(key, repository)| (key, &repository.spec))).into_iter().collect()
    }

    async fn rebuild_store_catalog(&self) {
        let repositories = self.repository_labels();
        let projects = self
            .projects
            .values()
            .map(|project| {
                let scope = QueryScope::new(project.metadata.namespace.clone(), project.metadata.name.clone());
                let repositories = project.spec.repositories.iter().map(|repository| repository.repo.clone()).collect();
                (scope, repositories)
            })
            .collect();
        let mut deltas = self.state.replace_store_catalog(repositories, projects).await;
        let namespaces = self.projects.keys().map(|(namespace, _)| namespace).collect::<BTreeSet<_>>();
        let hierarchies = namespaces
            .into_iter()
            .filter_map(|namespace| {
                let declared = self
                    .projects
                    .iter()
                    .filter(|((ns, _), _)| ns == namespace)
                    .map(|((_, name), project)| (name.clone(), project.spec.parent.clone()))
                    .collect();
                match flotilla_resources::ProjectHierarchy::new(declared, self.fleet_projects.get(namespace).cloned()) {
                    Ok(hierarchy) => Some((namespace, hierarchy)),
                    Err(error) => {
                        tracing::warn!(%namespace, %error, "Project hierarchy unavailable during federation");
                        None
                    }
                }
            })
            .collect::<BTreeMap<_, _>>();
        let rows = self
            .projects
            .values()
            .map(|project| ProjectRepositoriesRow {
                parent: hierarchies
                    .get(&project.metadata.namespace)
                    .and_then(|hierarchy| hierarchy.parent(&project.metadata.name).ok().flatten())
                    .map(|name| ResourceRef::new("flotilla.work/v1", "Project", &project.metadata.namespace, name)),
                resource: ResourceRef::new(
                    api_version(Project::API_PATHS),
                    Project::API_PATHS.kind,
                    &project.metadata.namespace,
                    &project.metadata.name,
                ),
                display_name: project.spec.display_name.clone(),
                repositories: project
                    .spec
                    .repositories
                    .iter()
                    .map(|membership| ProjectRepositoryMembership {
                        key: membership.repo.clone(),
                        slug: self.repositories.get(&membership.repo).map(|repo| repo.spec.catalog_slug()),
                        subpath: membership.subpath.clone(),
                        subpaths: membership.subpaths.clone(),
                    })
                    .collect(),
            })
            .collect();
        deltas.extend(self.state.replace_project_repository_rows(rows).await);
        let rows = self
            .projects
            .values()
            .filter(|project| project.status.as_ref().is_none_or(|status| status.dispatch_queue_error.is_none()))
            .flat_map(|project| {
                let attention = project.status.as_ref().is_some_and(|status| status.dispatch_queue_attention.is_some());
                project.status.as_ref().into_iter().flat_map(|status| status.dispatch_queue.iter()).map(move |entry| {
                    flotilla_protocol::DispatchQueueRow::builder()
                        .namespace(project.metadata.namespace.clone())
                        .project(project.metadata.name.clone())
                        .issue(entry.issue.clone())
                        .title(entry.title.clone())
                        .ready_observed_at(entry.ready_observed_at)
                        .age_seconds(self.clock.now().signed_duration_since(entry.ready_observed_at).num_seconds().max(0) as u64)
                        .attention(attention)
                        .maybe_score(entry.score.clone())
                        .provenance(entry.provenance.clone())
                        .build()
                })
            })
            .collect();
        let errors =
            self.projects
                .values()
                .filter_map(|project| {
                    project.status.as_ref()?.dispatch_queue_error.as_ref().map(|error| {
                        (flotilla_protocol::QueryScope::new(&project.metadata.namespace, &project.metadata.name), error.clone())
                    })
                })
                .collect();
        deltas.extend(self.state.replace_dispatch_ready_rows(rows, errors).await);
        self.emit_store_deltas(deltas).await;
    }

    async fn rebuild_checkout_rows(&self) -> Result<(), ResourceError> {
        let mut replicas = HashMap::<HostName, Vec<CheckoutRow>>::new();
        let mut local = Vec::new();
        // This host's observations, and the checkouts the engine adopted at every home it follows.
        let discovered = self.discovered_checkouts.views(&self.discovered_namespace);
        let mut sources = Vec::new();
        for checkout in &discovered {
            let CheckoutSpec::Observed(spec) = &checkout.spec else { continue };
            let authority = checkout.metadata.lifecycle_authority()?.unwrap_or(LifecycleAuthority::Observed);
            let for_convoy = checkout.metadata.labels.get(CONVOY_LABEL).cloned();
            sources.push((
                &checkout.metadata.namespace,
                checkout.metadata.name.as_str(),
                spec,
                authority,
                for_convoy,
                self.local_host.clone(),
            ));
        }
        for record in &self.engine_checkouts {
            let CheckoutSpec::Observed(spec) = &record.spec else { continue };
            let Some(host) = self.engine_home_host(&record.home) else { continue };
            // The engine holds an observed checkout only once it adopted it.
            let for_convoy = record.convoy().map(str::to_owned);
            sources.push((&self.engine_namespace, record.checkout_name(), spec, LifecycleAuthority::Adopted, for_convoy, host));
        }
        for (namespace, name, spec, authority, for_convoy, host) in sources {
            let attention_reason = for_convoy
                .as_ref()
                .filter(|convoy| !self.has_convoy(namespace, convoy))
                .map(|convoy| format!("checkout {name} at {} references missing convoy {namespace}/{convoy}", spec.path));
            let row = CheckoutRow::builder()
                .resource(self.checkout_ref(namespace, name).on_host(host.clone()))
                .repo(spec.repo_ref.clone())
                .repo_label(
                    self.repositories
                        .get(&spec.repo_ref)
                        .map(|repository| repository.spec.qualified_label())
                        .unwrap_or_else(|| UNKNOWN_REPOSITORY_LABEL.to_string()),
                )
                .maybe_repo_fact(
                    self.repositories.get(&spec.repo_ref).map(|repository| flotilla_protocol::RepoKey(repository.spec.repo_fact_value())),
                )
                .path(spec.path.clone())
                .branch(spec.r#ref.clone())
                .host(host.clone())
                .authority(authority)
                .maybe_for_convoy(for_convoy)
                .needs_attention(attention_reason.is_some())
                .maybe_attention_reason(attention_reason)
                .build();
            if host == self.local_host {
                local.push(row);
            } else {
                replicas.entry(host).or_default().push(row);
            }
        }
        let mut deltas = self.state.replace_local_checkout_rows(local).await;
        deltas.extend(self.state.replace_checkout_replica_rows(replicas).await);
        self.emit_store_deltas(deltas).await;
        Ok(())
    }

    async fn emit_store_deltas(&self, deltas: Vec<ResultDelta>) {
        if self.bootstrapping {
            return;
        }
        let changed = !deltas.is_empty();
        for delta in deltas {
            self.event_sink.emit(DaemonEvent::ResultDelta(Box::new(delta)));
        }
        if changed {
            self.emit_awareness_result_sets().await;
        }
    }

    async fn rebuild_independents_projection(&mut self) {
        self.refresh_origin_hosts();
        let salience_changed = self.rebuild_salience_projection().await;

        self.publish_independents_projection(salience_changed).await;
    }

    async fn publish_independents_projection(&self, salience_changed: bool) {
        let mut local_replacement = Vec::new();
        let mut replica_replacements: HashMap<HostName, Vec<IndependentRow>> = HashMap::new();
        for session in self.crews.sessions() {
            let Some(row) = self.summarize_independent(session) else { continue };
            if session.here {
                local_replacement.push(row);
            } else {
                replica_replacements.entry(row.host.clone()).or_default().push(row);
            }
        }
        let mut deltas = self.state.replace_local_independent_rows(local_replacement).await;
        deltas.extend(self.state.replace_independent_replica_rows(replica_replacements).await);
        let store_changed = !deltas.is_empty();
        self.emit_store_deltas(deltas).await;
        if salience_changed && !store_changed && !self.bootstrapping {
            self.emit_awareness_result_sets().await;
        }
    }

    async fn emit_delta(&self, changed: Vec<ConvoyRow>, removed: Vec<ResourceRef>) {
        let seq = self.state.seq().await;
        let changes = QueryChanges::Convoys { scope: None, changed, removed };
        self.event_sink.emit(DaemonEvent::ResultDelta(Box::new(ResultDelta { seq, changes, state: None })));
        self.emit_awareness_result_sets().await;
    }

    async fn emit_scoped_convoy_result_sets(&self) {
        let subscribed_scopes =
            self.state.subscribed_queries().into_iter().filter(|query| matches!(query, QueryId::Convoys { scope: Some(_) })).count();
        let result_sets = self.state.changed_scoped_convoy_result_sets().await;
        let scoped_row_counts = result_sets.iter().map(|result_set| (result_set.query(), result_set.rows.len())).collect::<Vec<_>>();
        debug!(
            subscribed_scopes,
            changed_scopes = result_sets.len(),
            scoped_row_counts = ?scoped_row_counts,
            "projected scoped convoy snapshots"
        );
        for result_set in result_sets {
            self.event_sink.emit(DaemonEvent::ResultSet(Box::new(result_set)));
        }
    }

    async fn rebuild_salience_projection(&self) -> bool {
        self.state.replace_salience_facts(self.salience_facts()).await
    }

    fn salience_facts(&self) -> SalienceFacts {
        self.salience_facts_at(self.clock.now())
    }

    fn salience_facts_at(&self, now: chrono::DateTime<chrono::Utc>) -> SalienceFacts {
        let raised = self
            .attentions
            .iter()
            .map(|open| RaisedFact {
                target: self.attention_target(&open.subject),
                escalated: open.escalated_at(now),
                as_of: open.raised_at,
            })
            .collect();
        let mut sessions = self.crews.sessions().collect::<Vec<_>>();
        sessions.sort_by_key(|session| session.name());
        let attention = sessions
            .into_iter()
            .flat_map(|session| {
                let Some(session_host) = self.host_of(session.origin()) else { return Vec::new() };
                let (Some(convoy), Some(vessel)) = (session.convoy(), session.work()) else { return Vec::new() };
                if !session.is_running() {
                    return Vec::new();
                }
                let Some(agent) = self.agent_view(session, now) else { return Vec::new() };
                let (Some(activity), Some(since)) = (agent.live_activity(), agent.reading.activity_since) else { return Vec::new() };
                self.convoy_keys_by_name
                    .get(&(self.engine_namespace.clone(), convoy.to_owned()))
                    .into_iter()
                    .flatten()
                    .filter_map(|key| {
                        let item = self.effective_convoy_key(key)?;
                        let reference = self.convoy_key_ref(key)?;
                        let decision = flotilla_resources::vessel_placement_decision(&item.object, vessel);
                        (self.vessel_host(&reference, decision.as_ref()) == session_host).then(|| AttentionFact {
                            target: reference.subresource(format!("vessels/{vessel}")),
                            activity,
                            as_of: since,
                        })
                    })
                    .collect()
            })
            .collect();
        SalienceFacts { raised, attention }
    }

    /// How long until the next home with sessions here stops being current: when its readings
    /// show as unobservable. A home heard from again before then moves the wake along.
    fn next_home_stale_delay(&self, now: chrono::DateTime<chrono::Utc>) -> Option<std::time::Duration> {
        let homes: HashSet<&flotilla_protocol::NodeId> =
            self.agent_sessions.keys().map(|key| &key.home).filter(|home| Some(*home) != self.agent_session_home.as_ref()).collect();
        homes
            .into_iter()
            .filter_map(|home| self.agent_session_heard.get(home))
            .map(|heard| agent_activity::home_stale_at(*heard))
            .filter(|stale| *stale > now)
            .min()
            .map(|stale| (stale - now).to_std().unwrap_or_default())
    }

    /// How long until the next open hold escalates.
    fn next_escalation_delay(&self, now: chrono::DateTime<chrono::Utc>) -> Option<std::time::Duration> {
        self.attentions
            .iter()
            .filter(|open| open.is_hold())
            .map(|open| open.raised_at + HOLD_ESCALATES_AFTER)
            .filter(|at| *at > now)
            .min()
            .map(|at| (at - now).to_std().unwrap_or_default())
    }

    /// The record salience joins an attention onto: its convoy or vessel, else its project.
    fn attention_target(&self, subject: &AttentionSubject) -> ResourceRef {
        match subject {
            AttentionSubject::Convoy { convoy } | AttentionSubject::ConvoyRole { convoy, .. } => {
                self.convoy_ref(&self.attention_namespace, convoy)
            }
            AttentionSubject::Vessel { convoy, vessel } => {
                self.convoy_ref(&self.attention_namespace, convoy).subresource(format!("vessels/{vessel}"))
            }
            AttentionSubject::StandingRole { project, .. } => {
                ResourceRef::new(api_version(Project::API_PATHS), Project::API_PATHS.kind, &self.attention_namespace, project)
            }
            AttentionSubject::Checkout { checkout, .. } => ResourceRef::new(
                api_version(flotilla_resources::Checkout::API_PATHS),
                flotilla_resources::Checkout::API_PATHS.kind,
                &self.attention_namespace,
                checkout,
            ),
        }
    }

    async fn emit_awareness_result_sets(&self) {
        for query in self.state.subscribed_queries() {
            if !matches!(query, QueryId::Awareness { .. }) {
                continue;
            }
            if let Some(result_set) = self.state.result_set_for(&query).await {
                self.event_sink.emit(DaemonEvent::ResultSet(Box::new(result_set)));
            }
        }
    }

    fn convoy_ref(&self, namespace: &str, name: &str) -> ResourceRef {
        ResourceRef::new(api_version(Convoy::API_PATHS), Convoy::API_PATHS.kind, namespace, name).on_host(self.local_host.clone())
    }

    fn read_convoy_ref(&self, convoy: &ReadResourceObject<Convoy>) -> Option<ResourceRef> {
        Some(
            ResourceRef::new(
                api_version(Convoy::API_PATHS),
                Convoy::API_PATHS.kind,
                &convoy.object.metadata.namespace,
                &convoy.object.metadata.name,
            )
            .on_host(self.read_host(&convoy.provenance)?),
        )
    }

    fn read_host(&self, provenance: &ResourceProvenance) -> Option<HostName> {
        match provenance {
            ResourceProvenance::Local => Some(self.local_host.clone()),
            ResourceProvenance::Replica { origin_root, .. } => self.origin_hosts.get(origin_root).cloned(),
        }
    }

    /// The host of the daemon at `home`; this one's for none.
    fn host_of(&self, home: Option<&str>) -> Option<HostName> {
        match home {
            None => Some(self.local_host.clone()),
            Some(home) => self.origin_hosts.get(&flotilla_protocol::NodeId::new(home)).cloned(),
        }
    }

    fn refresh_origin_hosts(&mut self) {
        let origins = self
            .convoys
            .values()
            .map(|convoy| &convoy.provenance)
            .filter_map(|provenance| match provenance {
                ResourceProvenance::Local => None,
                ResourceProvenance::Replica { origin_root, .. } => Some(origin_root.clone()),
            })
            .chain(self.crews.other_homes().map(flotilla_protocol::NodeId::new))
            .chain(
                self.engine_checkouts
                    .iter()
                    .filter(|checkout| self.engine_checkout_home.as_deref() != Some(checkout.home.as_str()))
                    .map(|checkout| flotilla_protocol::NodeId::new(checkout.home.as_str())),
            )
            .collect::<HashSet<_>>();
        self.known_origins = origins;
        // Each daemon's Host record names the node it runs as.
        self.origin_hosts = self
            .hosts
            .values()
            .filter_map(|host| {
                let (node, name) = host_naming(host)?;
                Some((node.clone(), name.clone()?))
            })
            .collect();
    }

    /// `session`'s reference, on the host of its home.
    fn terminal_session_ref(&self, session: &TerminalRead) -> Option<ResourceRef> {
        let host = self.host_of(session.origin())?;
        Some(ResourceRef::new(CREW_API, "TerminalSession", &self.engine_namespace, session.name()).on_host(host))
    }

    /// The reference of `convoy`'s vessel launch `name`, on `host`.
    fn vessel_ref(convoy: &ResourceRef, name: &str, host: &HostName) -> ResourceRef {
        ResourceRef::new(CREW_API, "Vessel", &convoy.namespace, name).on_host(host.clone())
    }

    fn checkout_ref(&self, namespace: &str, name: &str) -> ResourceRef {
        ResourceRef::new(api_version(Checkout::API_PATHS), Checkout::API_PATHS.kind, namespace, name).on_host(self.local_host.clone())
    }

    fn summarize_independent(&self, session: &TerminalRead) -> Option<IndependentRow> {
        if session.convoy().is_some() || !session.is_running() {
            return None;
        }
        let resource = self.terminal_session_ref(session)?;
        let host = resource.host.clone().expect("terminal session read reference is host-qualified");
        // The session's facet as `flotilla attach` selects it: its launch under its home.
        let facet = flotilla_address::Address::root(flotilla_address::Kind::Host, &session.launch.home)
            .and_then(|host| host.child(flotilla_address::Kind::Terminal, &session.launch.name))
            .map(|address| address.to_string());
        let endpoint = session.launch.cleat_endpoint();
        Some(
            IndependentRow::builder()
                .resource(resource)
                .name(session.name())
                .host(host)
                // A Running session with an endpoint offers attach; attaching says why when it cannot.
                .maybe_attach(endpoint.is_some().then(|| session.name().to_owned()))
                .maybe_facet(facet.ok())
                .maybe_cleat_endpoint(endpoint)
                .phase(SessionPhase::Running)
                .build(),
        )
    }

    /// The daemon that acts on a vessel. Joins, attach and completion use it.
    fn vessel_host(&self, convoy_ref: &ResourceRef, decision: Option<&PlacementDecision>) -> HostName {
        self.vessel_hosts(convoy_ref, decision).0
    }

    /// The daemon that acts on a vessel, and the machine the vessel runs on
    /// (#4021). The acting daemon comes from the placement target's declared
    /// Host authority, never from who wrote a record. Without that Host record
    /// it is the target itself, which is right for every daemon-carrying host.
    fn vessel_hosts(&self, convoy_ref: &ResourceRef, decision: Option<&PlacementDecision>) -> (HostName, Option<HostName>) {
        let reference = decision.map(|decision| decision.target_host.reference.as_str());
        let carried_by = decision.map(|decision| HostName::new(&decision.target_host.display_name));
        // Until the target's Host record replicates, an SSH host vessel
        // briefly reads as its own acting daemon (no cross-host direct reason);
        // the Host event rebuilds the row.
        let acting = reference
            .and_then(|reference| self.acting_daemon(reference))
            .or_else(|| carried_by.clone())
            .or_else(|| convoy_ref.host.clone())
            .unwrap_or_else(|| self.local_host.clone());
        (acting, carried_by)
    }

    /// The display name of the daemon acting on the Host `reference` names.
    fn acting_daemon(&self, reference: &str) -> Option<HostName> {
        let resolve = |reference: &str| {
            flotilla_resources::canonical_host_id(self.hosts.values(), reference).ok().flatten().and_then(|id| self.hosts.get(id.as_str()))
        };
        let acting = flotilla_resources::acting_daemon_ref(resolve(reference)?);
        Some(HostName::new(match resolve(acting.as_str()) {
            Some(host) if !host.spec.display_name.is_empty() => host.spec.display_name.clone(),
            Some(host) => host.metadata.name.clone(),
            // The owning daemon's Host has not replicated yet: show its ref
            // until that Host event arrives and rebuilds the rows.
            None => acting.as_str().to_owned(),
        }))
    }

    /// Replace the Host authority; reports whether any vessel mapping input changed.
    /// A Host names its daemon's node: the rows from that origin take its name, and those from
    /// an origin it newly names appear.
    async fn hosts_changed(&mut self) -> Result<(), ResourceError> {
        self.rebuild_independents_projection().await;
        self.rebuild_local_projection().await;
        self.rebuild_checkout_rows().await?;
        if self.rebuild_salience_projection().await {
            self.emit_awareness_result_sets().await;
        }
        Ok(())
    }

    fn replace_hosts(&mut self, items: Vec<ReadResourceObject<flotilla_resources::Host>>) -> bool {
        let hosts = items.into_iter().map(|read| (read.object.metadata.name.clone(), read.object)).collect::<BTreeMap<_, _>>();
        let changed = hosts.len() != self.hosts.len()
            || hosts.iter().any(|(name, host)| self.hosts.get(name).is_none_or(|known| !same_host_authority(known, host)));
        self.hosts = hosts;
        changed
    }

    /// Apply one Host event; heartbeats that change no authority report false.
    fn apply_host_event(&mut self, event: ReadWatchEvent<flotilla_resources::Host>) -> bool {
        match event {
            ReadWatchEvent::Added(read) | ReadWatchEvent::Modified(read) => {
                let changed = self.hosts.get(&read.object.metadata.name).is_none_or(|known| !same_host_authority(known, &read.object));
                self.hosts.insert(read.object.metadata.name.clone(), read.object);
                changed
            }
            ReadWatchEvent::Deleted(read) => self.hosts.remove(&read.object.metadata.name).is_some(),
            ReadWatchEvent::DeletedByName { tombstone, .. } => self.hosts.remove(&tombstone.name).is_some(),
        }
    }

    /// The sessions of work `vessel` of `convoy` at `host`.
    fn vessel_sessions<'a>(&'a self, convoy: &str, vessel: &'a str, host: &'a HostName) -> impl Iterator<Item = &'a TerminalRead> {
        self.crews
            .convoy_sessions(convoy)
            .filter(move |session| session.work() == Some(vessel) && self.host_of(session.origin()).as_ref() == Some(host))
    }

    /// `read` as its row summarizes it: with the engine's promises, except for a launch the
    /// convoy views could not read, which has nothing more to read.
    fn viewed(&self, read: &ReadResourceObject<Convoy>) -> Result<ResourceObject<Convoy>, String> {
        if unreadable_reason(&read.object).is_some() {
            return Ok(read.object.clone());
        }
        flotilla_resources::convoy::engine::viewed_read(&self.convoy_engine, read)
    }

    /// The row of `read`; a convoy whose engine read fails shows as unreadable, with the error.
    fn summarize_read(&self, resource: &ResourceRef, home: HostName, read: &ReadResourceObject<Convoy>) -> ConvoyRow {
        match self.viewed(read) {
            Ok(viewed) => self.summarize(resource, home, &viewed),
            Err(error) => unreadable_row(resource, home, &read.object, error),
        }
    }

    fn summarize(&self, resource: &ResourceRef, home: HostName, convoy: &ResourceObject<Convoy>) -> ConvoyRow {
        #[cfg(test)]
        self.summarized_convoys.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(reason) = unreadable_reason(convoy) {
            return unreadable_row(resource, home, convoy, reason.clone());
        }
        let name = if convoy.spec.role.is_empty() { &convoy.metadata.name } else { &convoy.spec.role };
        let status = convoy.status.as_ref();
        let subject_conflicts = subject_relationship_conflicts(convoy);
        let project = self.projects.get(&(convoy.metadata.namespace.clone(), convoy.spec.project_ref.clone()));
        let reference_context = flotilla_resources::convoy_reference_context(
            &convoy.spec.repositories,
            Some(&convoy.spec.project_ref),
            project.map(|project| &project.spec),
            &[],
            |key| self.repositories.get(key).map(|record| &record.spec),
        );
        let mut subjects = convoy_subject_rows(convoy, &reference_context);
        for entry in &mut subjects {
            entry.repository_key = self.convoy_subject_repository_key(convoy, &entry.subject);
        }
        let phase = status.map(|status| status.phase).unwrap_or_default();
        let checkouts = self.held_checkouts(convoy);
        let mut vessels: Vec<VesselRow> = status
            .and_then(|status| status.workflow_snapshot.as_ref())
            .map(|snapshot| {
                snapshot.vessels.iter().map(|definition| self.summarize_vessel(resource, convoy, definition, &checkouts)).collect()
            })
            .unwrap_or_default();
        // Terminal convoys owe no further crew work, including before teardown
        // removes their last session observations from this projection.
        if phase.is_terminal() {
            for vessel in &mut vessels {
                vessel.surface_state = SurfaceState::Available;
            }
        }
        // #3455: a held message batch for one of this convoy's crews names
        // itself, why it is held and the command that clears it.
        let attentions: Vec<&OpenAttention> = self.convoy_attentions(&resource.namespace, &resource.name).collect();
        // #3455: a held message batch for one of this convoy's crews names
        // itself, why it is held and the command that clears it. Several held
        // crews show one, chosen lexicographically so the row is stable.
        let delivery_hold = attentions
            .iter()
            .filter(|open| open.sender == Sender::TurnRules)
            .map(|open| open.reason.clone())
            .min()
            .filter(|_| !phase.is_terminal());
        // A standing role's drift is about the role, told on its running convoy.
        let drift = (convoy.metadata.annotations.contains_key(ENSURED_FROM_ANNOTATION) && !phase.is_terminal())
            .then(|| AttentionSubject::StandingRole { project: convoy.spec.project_ref.clone(), role: convoy.spec.role.clone() })
            .and_then(|role| self.attentions.iter().find(|open| open.sender == Sender::Standing && open.subject == role));
        // A checkout held for this convoy whose removal keeps failing is about the checkout, not
        // the convoy, so it is found by the convoy's held checkouts.
        let failing_removal = checkouts.iter().flat_map(BTreeMap::values).filter_map(|launch| {
            let subject = AttentionSubject::Checkout { host: launch.home.clone(), checkout: launch.checkout_name().to_owned() };
            self.attentions.iter().find(|open| open.sender == Sender::Teardown && open.subject == subject)
        });
        let attention_demand = attentions
            .iter()
            .copied()
            .filter(|open| open.sender != Sender::TurnRules)
            .chain(failing_removal)
            .chain(drift)
            .min_by_key(|open| (open.sender != Sender::Teardown, open.sender, &open.subject));
        // Terminal records retain delivery history for explain, but delivery can no
        // longer require a turn. Filter at projection so old stored holds need no repair.
        let delivery_status = status.filter(|_| !phase.is_terminal());
        let holds = delivery_status.map(|status| status.turn_delivery_holds()).unwrap_or_default();
        let convoy_attention = status
            .and_then(|status| {
                status.attention.as_ref().filter(|attention| !phase.is_terminal() || !status.is_turn_delivery_attention(attention))
            })
            .or_else(|| holds.first());
        // Preserve unrelated convoy attention and demands even after settlement;
        // only the crew's working surface is suppressed for terminal convoys.
        let surface_state = if !subject_conflicts.is_empty()
            || delivery_hold.is_some()
            || attention_demand.is_some()
            || convoy_attention.is_some()
            || !holds.is_empty()
            || vessels.iter().any(|vessel| vessel.surface_state.needs_attention())
        {
            SurfaceState::NeedsYou
        } else if phase.is_terminal() {
            SurfaceState::Available
        } else if let Some(state) = stalls_surface_state(status.into_iter().flat_map(|status| &status.stalls)) {
            state
        } else if vessels.iter().all(|vessel| vessel.surface_state == SurfaceState::Available) && !vessels.is_empty() {
            SurfaceState::Available
        } else {
            SurfaceState::Working
        };
        let mut promise_counts = BTreeMap::<String, BTreeMap<String, usize>>::new();
        for promise in status.into_iter().flat_map(|s| s.promises.values()).flat_map(BTreeMap::values).flatten() {
            let state = serde_json::to_value(promise.state).expect("promise state").as_str().expect("state string").to_string();
            *promise_counts.entry(format!("{}/{}", promise.vessel, promise.role)).or_default().entry(state).or_default() += 1;
        }
        ConvoyRow::builder()
            .home(home)
            .promise_counts(promise_counts)
            .admission_blockers(
                status
                    .into_iter()
                    .flat_map(|status| &status.stalls)
                    .filter(|stalled| matches!(stalled.maker, Some(flotilla_resources::LeafMaker::Controller { .. })))
                    .map(|stalled| ReadinessBlocker {
                        resource: resource.clone(),
                        phase: "Admission".into(),
                        reason: stalled.evidence.clone(),
                    })
                    .collect(),
            )
            .resource(resource.clone())
            .maybe_address_role(convoy.metadata.labels.get(ROLE_LABEL).cloned())
            .maybe_ensured_from(convoy.metadata.annotations.get(ENSURED_FROM_ANNOTATION).cloned())
            .name(name)
            .generation(convoy.spec.generation)
            .workflow_ref(&convoy.spec.workflow_ref)
            .dispatching_principal_ref(convoy.spec.dispatching_principal_ref.clone())
            .phase(convoy_phase(phase))
            .maybe_landing_reason(
                status
                    .filter(|status| matches!(status.phase, ResourceConvoyPhase::Landing | ResourceConvoyPhase::Landed))
                    .and_then(|status| status.landing_entry.as_ref())
                    .map(|entry| format!("{}: {}", convoy_phase(phase), entry.reason())),
            )
            .maybe_placement_decision(status.and_then(|status| status.placement_decision.clone()))
            .initializing(convoy_is_initializing(status))
            .maybe_message(
                delivery_hold
                    .or_else(|| attention_demand.map(|open| open.reason.clone()))
                    .or_else(|| {
                        (!subject_conflicts.is_empty()).then(|| {
                            let details =
                                subject_conflicts.iter().map(|subject| subject.short(&reference_context)).collect::<Vec<_>>().join(", ");
                            format!("conflicting relationships for {details}")
                        })
                    })
                    .or_else(|| convoy_attention.map(|attention| attention.reason.clone()))
                    .or_else(|| status.and_then(|status| status.message.clone())),
            )
            .maybe_disposition(status.and_then(|status| status.disposition.clone()))
            .maybe_repo(self.convoy_repo_fact(convoy).map(flotilla_protocol::RepoKey))
            .maybe_started_at(status.and_then(|status| status.started_at))
            .maybe_finished_at(status.and_then(|status| status.finished_at))
            .maybe_observed_workflow_ref(status.and_then(|status| status.observed_workflow_ref.clone()))
            .project_ref(&convoy.spec.project_ref)
            .issues(
                convoy
                    .spec
                    .issues()
                    .map(|issue| flotilla_protocol::result_set::ConvoyIssueRow {
                        reference: issue.reference.clone(),
                        title: issue.snapshot.title.clone(),
                        state: issue.snapshot.state,
                    })
                    .collect(),
            )
            .subjects(subjects)
            .vessels(vessels)
            .surface_state(surface_state)
            .build()
    }

    fn convoy_repo_fact(&self, convoy: &ResourceObject<Convoy>) -> Option<String> {
        convoy
            .spec
            .sole_repository()
            .and_then(|snapshot| self.repositories.get(&snapshot.repo_ref))
            .map(|repository| repository.spec.repo_fact_value())
    }

    fn convoy_subject_repository_key(
        &self,
        convoy: &ResourceObject<Convoy>,
        subject: &flotilla_protocol::Subject,
    ) -> Option<RepositoryKey> {
        convoy.spec.repositories.iter().find_map(|repository| {
            let context = flotilla_resources::convoy_reference_context(
                std::slice::from_ref(repository),
                Some(&convoy.spec.project_ref),
                None,
                &[],
                |key| self.repositories.get(key).map(|record| &record.spec),
            );
            let matches = context.repositories.iter().any(|alias| alias.source == subject.source);
            matches.then(|| repository.repo_ref.clone())
        })
    }

    /// The Vessel launching work `name` of `convoy` at `host`: the newest, which holds its
    /// sessions after a handover.
    fn vessel_launch(&self, convoy: &ResourceRef, name: &str, host: &HostName) -> Option<&VesselRead> {
        self.crews
            .convoy_vessels(&convoy.name)
            .filter(|vessel| vessel.work() == name && self.host_of(vessel.origin()).as_ref() == Some(host))
            .max_by_key(|vessel| vessel.launch.launch_number())
    }

    /// The execution kind of `launch`, as the fulfilment kind `convoy` pinned for its work says.
    fn vessel_environment_kind(&self, convoy: &ResourceObject<Convoy>, launch: &VesselRead) -> Option<EnvironmentKind> {
        let kind_ref = vessel_fulfilment_kind(convoy, launch.work());
        let origin = launch.origin().map(flotilla_protocol::NodeId::new);
        let placed = placement_record(&self.fulfilment_kinds, &convoy.metadata.namespace, &kind_ref, origin)?;
        Some(match placed.object.spec.realisation {
            FulfilmentRealisation::HostDirect => EnvironmentKind::Direct,
            _ => EnvironmentKind::Provisioned,
        })
    }

    fn summarize_vessel(
        &self,
        convoy_ref: &ResourceRef,
        convoy: &ResourceObject<Convoy>,
        definition: &VesselRequirement,
        checkouts: &HeldCheckouts,
    ) -> VesselRow {
        let status = convoy.status.as_ref();
        let state = status.and_then(|status| status.work.get(&definition.name));
        let no_stalls = flotilla_resources::Stalls::default();
        let stalls = status.map_or(&no_stalls, |status| &status.stalls);
        let crew_work = status.and_then(|status| status.crew_work.get(&definition.name));
        let placement_decision = flotilla_resources::vessel_placement_decision(convoy, &definition.name);
        let (vessel_host, carried_by) = self.vessel_hosts(convoy_ref, placement_decision.as_ref());
        let now = self.clock.now();
        let launch = self.vessel_launch(convoy_ref, &definition.name, &vessel_host);
        let vessel_resource = launch.map(|vessel| Self::vessel_ref(convoy_ref, vessel.name(), &vessel_host));
        let stance = launch.and_then(VesselRead::stance).map(|stance| stance.to_string());
        let facts = launch.and_then(|vessel| vessel.environment.as_ref()?.launch.as_ref());
        let sessions: Vec<&TerminalRead> = self.vessel_sessions(&convoy_ref.name, &definition.name, &vessel_host).collect();
        let crew = definition
            .crew
            .iter()
            .map(|process| {
                let command_preview = match &process.source {
                    CrewSource::Tool { command } => command.clone(),
                    CrewSource::Agent { selector, prompt, .. } => prompt.clone().unwrap_or_else(|| selector.capability.clone()),
                };
                let session = sessions.iter().copied().find(|session| session.role() == process.role);
                let agent = session.and_then(|session| session.launch.agent());
                CrewMemberSummary {
                    session: session.map(|session| format!("{}/{}", vessel_host, session.name())),
                    adapter: agent.map(|agent| agent.adapter.clone()),
                    model: agent.and_then(|agent| agent.model.clone()),
                    role: process.role.clone(),
                    command_preview,
                    requested_stance: stance.clone(),
                    effective_stance: stance.clone(),
                    agent_session: session.and_then(|session| self.agent_view(session, now)).map(|agent| agent.row_reading()),
                }
            })
            .collect();
        let vessel_subject = AttentionSubject::Vessel { convoy: convoy_ref.name.clone(), vessel: definition.name.clone() };
        let credential_attention = self
            .convoy_attentions(&convoy_ref.namespace, &convoy_ref.name)
            .find(|open| open.sender == Sender::Capabilities && open.subject == vessel_subject);
        let terminal_conditions = sessions
            .iter()
            .filter_map(|session| {
                let condition = terminal_health::condition(session)?;
                if matches!(condition, flotilla_protocol::ExplainedTerminalCondition::ProcessExited { .. })
                    && state.is_some_and(|state| state.phase.is_terminal())
                {
                    return None;
                }
                Some(format!("{}: {condition}", session.role()))
            })
            .collect::<BTreeSet<_>>();
        let terminal_condition = (!terminal_conditions.is_empty()).then(|| terminal_conditions.into_iter().collect::<Vec<_>>().join("; "));
        // #3460: an idle agent that cannot take a turn needs an operator, and says why; so does
        // one whose terminal refused every turn offered it past the bound (#4795).
        let obstruction = sessions
            .iter()
            .filter_map(|session| {
                let described = session.attention_obstruction().or_else(|| session.refusals_needing_attention())?;
                Some(format!("{}: {described}", session.role()))
            })
            // Several blocked sessions on one vessel show one, chosen
            // lexicographically (role first) so the row is stable.
            .min();
        let surface_state = if credential_attention.is_some() || obstruction.is_some() {
            SurfaceState::NeedsYou
        } else if let Some(state) = stalls_surface_state(stalls.iter().filter(|stalled| {
            matches!(&stalled.maker, Some(flotilla_resources::LeafMaker::Actor { vessel, .. }) if vessel == &definition.name)
                || stalled
                    .leaves
                    .iter()
                    .any(|leaf| matches!(&leaf.address, flotilla_protocol::LeafAddress::Work { work, .. } if work == &definition.name))
        })) {
            state
        } else {
            sessions
                .iter()
                .filter(|session| session.is_running())
                .filter_map(|session| self.agent_view(session, now)?.live_activity())
                .map(agent_surface_state)
                .max_by_key(|state| match state {
                    SurfaceState::NeedsYou => 2,
                    SurfaceState::Working => 1,
                    SurfaceState::Available | SurfaceState::StalledHandled { .. } => 0,
                })
                .unwrap_or_default()
        };
        let (mut readiness, loss_reason) = self.vessel_readiness(convoy_ref, definition, state, crew_work, &vessel_host, checkouts);
        if readiness.state == ReadinessState::Provisioning {
            if let Some(stalled) =
                stalls.iter().find(|stalled| matches!(stalled.maker, Some(flotilla_resources::LeafMaker::Controller { .. })))
            {
                readiness.state = ReadinessState::Blocked;
                readiness.blockers.push(ReadinessBlocker {
                    resource: convoy_ref.clone(),
                    phase: "Admission".into(),
                    reason: stalled.evidence.clone(),
                });
            }
        }
        // Frozen backing loss takes precedence over credential refresh: credentials
        // cannot make this vessel usable until rehydration exists.
        let surface_state = if loss_reason.is_some() { SurfaceState::NeedsYou } else { surface_state };
        // A Running session with an endpoint offers attach; attaching says why when it cannot.
        let attachable = sessions
            .iter()
            .filter(|session| session.is_running() && session.launch.cleat_endpoint().is_some())
            .min_by_key(|session| session.name());
        VesselRow::builder()
            .maybe_environment_kind(launch.and_then(|launch| self.vessel_environment_kind(convoy, launch)))
            .readiness(readiness)
            .resource(convoy_ref.subresource(format!("vessels/{}", definition.name)))
            .maybe_vessel_resource(vessel_resource)
            .name(&definition.name)
            .phase(work_phase(state.map(|state| state.phase).unwrap_or(ResourceWorkPhase::Pending)))
            .maybe_placement_decision(placement_decision)
            .maybe_environment_ref(launch.and_then(VesselRead::environment_name).map(str::to_owned))
            .maybe_configured_limits(launch.and_then(|launch| launch.limits.clone()))
            .crew(crew)
            .maybe_ready_at(state.and_then(|state| state.ready_at))
            .maybe_started_at(state.and_then(|state| state.started_at))
            .maybe_finished_at(state.and_then(|state| state.finished_at))
            .maybe_message(loss_reason.or_else(|| {
                credential_attention.map(|open| open.reason.clone()).or_else(|| {
                    state
                        .filter(|state| state.phase == ResourceWorkPhase::Interrupted)
                        .and_then(|state| state.message.clone())
                        .or_else(|| obstruction.clone())
                        .or_else(|| terminal_condition.clone())
                        .or_else(|| state.and_then(|state| state.message.clone()))
                })
            }))
            .maybe_requested_stance(stance.clone())
            .maybe_effective_stance(stance)
            .maybe_image_ref(facts.and_then(|facts| facts.image_ref.clone()))
            .maybe_local_image_id(facts.and_then(|facts| facts.local_image_id.clone()))
            .maybe_registry_digest(facts.and_then(|facts| facts.registry_digest.clone()))
            .depends_on(definition.depends_on.clone())
            .host(vessel_host.clone())
            .maybe_carried_by(carried_by)
            .maybe_materialize(attachable.map(|session| session.name().to_owned()))
            .maybe_cleat_endpoint(attachable.and_then(|session| session.launch.cleat_endpoint()))
            .complete_work(state.is_some_and(|state| !state.phase.is_terminal()))
            .surface_state(surface_state)
            .build()
    }
}

/// `name`'s record at the vessel's origin; else, since admission can author the frozen placement
/// on a different home from the vessel, the only record of that name.
fn placement_record<'a, T: flotilla_resources::Resource>(
    records: &'a BTreeMap<RepositorySourceKey, ReadResourceObject<T>>,
    namespace: &str,
    name: &str,
    origin: Option<flotilla_protocol::NodeId>,
) -> Option<&'a ReadResourceObject<T>> {
    records.get(&(namespace.to_owned(), name.to_owned(), origin)).or_else(|| {
        let mut candidates = records
            .range((namespace.to_owned(), name.to_owned(), None)..)
            .take_while(|((held_namespace, held_name, _), _)| held_namespace == namespace && held_name == name)
            .map(|(_, record)| record);
        let candidate = candidates.next()?;
        candidates.next().is_none().then_some(candidate)
    })
}

fn repository_source_key(namespace: &str, name: &str, provenance: &ResourceProvenance) -> RepositorySourceKey {
    let origin = match provenance {
        ResourceProvenance::Local => None,
        ResourceProvenance::Replica { origin_root, .. } => Some(origin_root.clone()),
    };
    (namespace.to_string(), name.to_string(), origin)
}

/// Whether two Host records map placements to the same acting daemon. Covers
/// every Host field `acting_daemon` reads; extend it with any field read later.
fn same_host_authority(left: &ResourceObject<flotilla_resources::Host>, right: &ResourceObject<flotilla_resources::Host>) -> bool {
    left.spec.display_name == right.spec.display_name
        && left.spec.connection == right.spec.connection
        && host_naming(left) == host_naming(right)
}

/// The node a Host's daemon runs as, and the name it gives itself.
fn host_naming(host: &ResourceObject<flotilla_resources::Host>) -> Option<(&flotilla_protocol::NodeId, &Option<HostName>)> {
    let description = host.status.as_ref()?.description.as_ref()?;
    Some((&description.node.node_id, &description.host_name))
}

/// `ensure`'s row, its state from `reading`; without one the state is unknown, with why.
fn standing_role_row(ensure: &ResourceObject<ConvoyEnsure>, reading: Result<crate::ports::StandingRoleReading, String>) -> StandingRoleRow {
    let row = StandingRoleRow::builder()
        .resource(ResourceRef::new(
            api_version(ConvoyEnsure::API_PATHS),
            ConvoyEnsure::API_PATHS.kind,
            &ensure.metadata.namespace,
            &ensure.metadata.name,
        ))
        .project_ref(&ensure.spec.project_ref)
        .role(&ensure.spec.role)
        .maybe_presents_as(ensure.spec.presents_as.clone());
    match reading {
        Ok(reading) => row
            .maybe_convoy_ref(reading.convoy_ref)
            .maybe_hold(reading.hold)
            .strikes(reading.strikes)
            .maybe_next_attempt(reading.next_attempt)
            .maybe_last_failure(reading.last_failure)
            .build(),
        Err(reason) => row.state_unknown(reason).build(),
    }
}

#[cfg(test)]
fn local_read_event<T: Resource>(event: WatchEvent<T>) -> ReadWatchEvent<T> {
    let local = |object| ReadResourceObject { object, provenance: ResourceProvenance::Local };
    match event {
        WatchEvent::Added(object) => ReadWatchEvent::Added(local(object)),
        WatchEvent::Modified(object) => ReadWatchEvent::Modified(local(object)),
        WatchEvent::Deleted(object) => ReadWatchEvent::Deleted(local(object)),
        WatchEvent::DeletedByName(tombstone) => ReadWatchEvent::DeletedByName { tombstone, provenance: ResourceProvenance::Local },
    }
}

fn convoy_key(convoy: &ReadResourceObject<Convoy>) -> ConvoyKey {
    let origin = match &convoy.provenance {
        ResourceProvenance::Local => None,
        ResourceProvenance::Replica { origin_root, .. } => Some(origin_root.clone()),
    };
    (convoy.object.metadata.namespace.clone(), convoy.object.metadata.name.clone(), origin)
}

fn tombstone_key(
    tombstone: &flotilla_resources::ResourceTombstone,
    provenance: &ResourceProvenance,
) -> (String, String, Option<flotilla_protocol::NodeId>) {
    let origin = match provenance {
        ResourceProvenance::Local => None,
        ResourceProvenance::Replica { origin_root, .. } => Some(origin_root.clone()),
    };
    (tombstone.namespace.clone(), tombstone.name.clone(), origin)
}

fn agent_surface_state(activity: flotilla_protocol::AgentActivity) -> SurfaceState {
    use flotilla_protocol::AgentActivity;
    match activity {
        AgentActivity::NeedsInput => SurfaceState::NeedsYou,
        AgentActivity::Idle | AgentActivity::Interrupted => SurfaceState::Available,
        AgentActivity::Working => SurfaceState::Working,
    }
}

/// The surface of several stalls: one needing a person outranks those a rung handles.
fn stalls_surface_state<'a>(stalls: impl Iterator<Item = &'a StalledCondition>) -> Option<SurfaceState> {
    stalls.map(stalled_surface_state).max_by_key(|state| *state == SurfaceState::NeedsYou)
}

fn stalled_surface_state(stalled: &StalledCondition) -> SurfaceState {
    if stalled.maker.is_none() {
        return SurfaceState::NeedsYou;
    }
    match stalled.rung {
        StallRung::Nudge => SurfaceState::StalledHandled { rung: flotilla_protocol::result_set::HandledRung::Nudge },
        StallRung::Supervisor => SurfaceState::StalledHandled { rung: flotilla_protocol::result_set::HandledRung::Supervisor },
        StallRung::Bosun => SurfaceState::StalledHandled { rung: flotilla_protocol::result_set::HandledRung::Bosun },
        StallRung::Governor => SurfaceState::StalledHandled { rung: flotilla_protocol::result_set::HandledRung::Governor },
        StallRung::Operator => SurfaceState::NeedsYou,
    }
}

/// Why the convoy views could not read `convoy`'s launch. They list such a launch with no status
/// and the reason; a launch they read always has a status, and never carries the reason.
fn unreadable_reason(convoy: &ResourceObject<Convoy>) -> Option<&String> {
    convoy.metadata.annotations.get(CONVOY_UNREADABLE_ANNOTATION).filter(|_| convoy.status.is_none())
}

fn unreadable_row(resource: &ResourceRef, home: HostName, convoy: &ResourceObject<Convoy>, reason: String) -> ConvoyRow {
    ConvoyRow::builder()
        .resource(resource.clone())
        .home(home)
        .name(&convoy.metadata.name)
        .unreadable(reason)
        .generation(convoy.spec.generation)
        .workflow_ref(&convoy.spec.workflow_ref)
        .project_ref(&convoy.spec.project_ref)
        .build()
}

fn convoy_phase(phase: ResourceConvoyPhase) -> ConvoyPhase {
    match phase {
        ResourceConvoyPhase::Pending => ConvoyPhase::Pending,
        ResourceConvoyPhase::Active => ConvoyPhase::Active,
        ResourceConvoyPhase::Interrupted => ConvoyPhase::Interrupted,
        ResourceConvoyPhase::Landing => ConvoyPhase::Landing,
        ResourceConvoyPhase::Abandoned => ConvoyPhase::Abandoned,
        ResourceConvoyPhase::Landed => ConvoyPhase::Landed,
        ResourceConvoyPhase::Failed => ConvoyPhase::Failed,
        ResourceConvoyPhase::Ended => ConvoyPhase::Ended,
    }
}

fn convoy_phase_is_terminal(phase: ResourceConvoyPhase) -> bool {
    phase.is_terminal()
}

fn convoy_is_initializing(status: Option<&ConvoyStatus>) -> bool {
    status.is_none_or(|status| status.workflow_snapshot.is_none() && !convoy_phase_is_terminal(status.phase))
}

fn work_phase(phase: ResourceWorkPhase) -> WorkPhase {
    match phase {
        ResourceWorkPhase::Pending => WorkPhase::Pending,
        ResourceWorkPhase::Ready => WorkPhase::Ready,
        ResourceWorkPhase::Launching => WorkPhase::Launching,
        ResourceWorkPhase::Running => WorkPhase::Running,
        ResourceWorkPhase::Stalled => WorkPhase::Stalled,
        ResourceWorkPhase::Interrupted => WorkPhase::Interrupted,
        ResourceWorkPhase::Complete => WorkPhase::Complete,
        ResourceWorkPhase::Failed => WorkPhase::Failed,
        ResourceWorkPhase::Cancelled => WorkPhase::Cancelled,
        ResourceWorkPhase::Abandoned => WorkPhase::Abandoned,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, VecDeque},
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
        time::Duration,
    };

    use async_trait::async_trait;
    use chrono::Utc;
    use flotilla_engine_convoys_testkit::EngineHome;
    use flotilla_protocol::{result_set::Rows, LifecycleReading, PrincipalRef, StandingRoleHold, Subject};
    use flotilla_provisioning_testkit::TerminalsFixture;
    use flotilla_resources::{
        discovered_checkouts::DiscoveredCheckout,
        environment_records::{EnvironmentRecord, LaunchFacts},
        terminal_records::{AgentLaunch, TerminalLaunchFacts, TerminalLaunchSource, TerminalObservation, TerminalRecord},
        vessel_records::{LeaseRealisation, VesselRecord, VesselStep},
        ConvoyRepositorySpec, ConvoySpec, CrewSpec, DeclaredSubject, EnvironmentSpec, HostDirectEnvironmentSpec, InputMeta, ObjectMeta,
        ObservedCheckoutSpec, ProjectSpec, RepositorySpec, TerminalAttention, TerminalAttentionSource, TerminalAttentionState, VesselPhase,
        VesselRequirement, WorkflowSnapshot,
    };
    use flotilla_store::{
        kind_ports::ApplyMeta,
        load_metrics::{measure, ReadCounts},
    };
    use futures::{stream, stream::BoxStream};
    use tokio::{sync::Mutex, time::timeout};
    use uuid::Uuid;

    use super::*;

    /// This aggregator's own home, once a test has an agent report on it.
    const OWN_HOME: &str = "local-node-id";

    /// The launch a test session's view shows: its first. Its AgentSession is named by it.
    fn test_launch(session: &str) -> String {
        format!("{session}#1")
    }

    /// The crew in TerminalSession `session` reports `activity` on its AgentSession, named by the
    /// session's [`test_launch`], at `home` (`None`: this home), as the decided store's follow
    /// delivers it.
    async fn agent_reports(
        aggregator: &mut Aggregator,
        home: Option<&str>,
        session: &str,
        activity: flotilla_protocol::AgentActivity,
        since: chrono::DateTime<Utc>,
    ) {
        let own = aggregator.agent_session_home.get_or_insert_with(|| flotilla_protocol::NodeId::new(OWN_HOME)).clone();
        let home = home.map(flotilla_protocol::NodeId::new).unwrap_or(own);
        let reading = flotilla_protocol::AgentSessionReading {
            ended: None,
            activity: Some(activity),
            activity_since: Some(since),
            activity_cause: Some("Stop".into()),
            stop_notice: None,
            stop_resets_at: None,
            stale: false,
        };
        aggregator
            .agent_sessions_changed(AgentSessionUpdate::Changed(vec![(
                AgentSessionKey { home, name: test_launch(session) },
                Some(reading),
            )]))
            .await;
    }

    /// `aggregator` reading its convoy rows through an installed engine Convoy path, as the
    /// daemon's does; the engine holds none of the test's convoys, so their rows show them as
    /// stored. The path lives as long as the returned home.
    pub(super) fn with_convoy_engine(
        aggregator: Aggregator,
    ) -> (Aggregator, (flotilla_read_surface::ResourceReads, flotilla_engine_convoys_testkit::EngineConvoysHome)) {
        let surface = flotilla_read_surface::ResourceReads::new();
        let home = flotilla_engine_convoys_testkit::EngineConvoysHome::open(
            OWN_HOME,
            "flotilla",
            &surface,
            Arc::new(flotilla_store_testkit::PausedClock::start()),
            Arc::new(flotilla_resources::lifecycle_reads::NoLifecycleReads),
        );
        (aggregator.with_convoy_engine(home.path(), "flotilla"), (surface, home))
    }

    /// This home hears from `home` at `at`, as a keepalive or entry on its change stream.
    async fn home_heard(aggregator: &mut Aggregator, home: &str, at: chrono::DateTime<Utc>) {
        aggregator.agent_sessions_changed(AgentSessionUpdate::Heard { home: flotilla_protocol::NodeId::new(home), at }).await;
    }

    #[test]
    fn agent_activity_distinguishes_available_from_needs_you() {
        use flotilla_protocol::AgentActivity;
        assert!(agent_surface_state(AgentActivity::NeedsInput).needs_attention());
        assert!(agent_surface_state(AgentActivity::Idle) == SurfaceState::Available);
        assert!(agent_surface_state(AgentActivity::Interrupted) == SurfaceState::Available);
        assert!(!agent_surface_state(AgentActivity::Idle).needs_attention());
        assert!(!agent_surface_state(AgentActivity::Working).needs_attention());
    }

    #[tokio::test(start_paused = true)]
    async fn fleet_surface_states_keep_available_and_handled_stalls_out_of_attention() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        for name in ["governor-a", "governor-b", "governor-c", "crew", "orphan"] {
            let mut convoy = convoy_with_vessel(name).await;
            if name == "crew" || name == "orphan" {
                convoy.status.as_mut().expect("status").stalls.set(StalledCondition {
                    leaves: Vec::new(),
                    maker: (name == "crew")
                        .then(|| flotilla_resources::LeafMaker::Actor { vessel: "implement".into(), role: "coder".into() }),
                    evidence: "idle at turn end".into(),
                    source: flotilla_resources::StallEvidenceSource::Hook,
                    cause: None,
                    began_at: flotilla_resources::clock::now(),
                    rung: if name == "crew" { StallRung::Nudge } else { StallRung::Operator },
                    supervisor: None,
                    supervision_message: None,
                    supervision_index: None,
                    supervision_exhausted: false,
                    reason: None,
                    proposed_disposition: None,
                    nudge_history: Vec::new(),
                });
            }
            aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;
            if name.starts_with("governor") {
                let session = crew_session(&format!("terminal-{name}"), "observer", name, "implement");

                agent_reports(
                    &mut aggregator,
                    None,
                    &format!("terminal-{name}"),
                    flotilla_protocol::AgentActivity::Idle,
                    flotilla_resources::clock::now(),
                )
                .await;
                read_crews(&mut aggregator, vec![], vec![session]).await;
            }
        }
        let result = state.result_set().await;
        let rows = result.rows.as_convoys().expect("convoys");
        assert_eq!(rows.iter().filter(|row| row.surface_state == SurfaceState::Available).count(), 3);
        assert_eq!(
            rows.iter().find(|row| row.name == "crew").expect("crew").surface_state,
            SurfaceState::StalledHandled { rung: flotilla_protocol::result_set::HandledRung::Nudge }
        );
        assert_eq!(
            rows.iter().find(|row| row.name == "crew").expect("crew").vessels[0].surface_state,
            SurfaceState::StalledHandled { rung: flotilla_protocol::result_set::HandledRung::Nudge }
        );
        assert_eq!(rows.iter().filter(|row| row.surface_state.needs_attention()).count(), 1);
        assert_eq!(rows.iter().find(|row| row.name == "orphan").expect("orphan").surface_state, SurfaceState::NeedsYou);

        let supervised = StalledCondition {
            leaves: Vec::new(),
            maker: Some(flotilla_resources::LeafMaker::Actor { vessel: "implement".into(), role: "bosun".into() }),
            evidence: "awaiting supervisor".into(),
            source: flotilla_resources::StallEvidenceSource::Hook,
            cause: None,
            began_at: flotilla_resources::clock::now(),
            rung: StallRung::Supervisor,
            supervisor: None,
            supervision_message: None,
            supervision_index: None,
            supervision_exhausted: false,
            reason: None,
            proposed_disposition: None,
            nudge_history: Vec::new(),
        };
        let supervisor_state = stalled_surface_state(&supervised);
        assert_eq!(supervisor_state, SurfaceState::StalledHandled { rung: flotilla_protocol::result_set::HandledRung::Supervisor });
        assert_eq!(supervisor_state.label(), "stalled (rung 1: supervisor)");
        assert!(!supervisor_state.needs_attention());
        let governor = StalledCondition { rung: StallRung::Governor, ..supervised.clone() };
        assert_eq!(stalled_surface_state(&governor).label(), "stalled (rung 1: governor)");
        let no_maker = StalledCondition { maker: None, rung: StallRung::Nudge, ..supervised };
        assert_eq!(stalled_surface_state(&no_maker), SurfaceState::NeedsYou);
    }

    #[test]
    fn an_open_hold_schedules_its_escalation() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(4);
        let mut aggregator = Aggregator::new(state, HostName::new("local"), event_tx);
        let now = flotilla_resources::clock::now();
        let open = |sender, subject, minutes| OpenAttention {
            sender,
            subject,
            reason: "held".into(),
            raised_at: now - chrono::Duration::minutes(minutes),
        };
        aggregator.attentions = vec![
            open(Sender::Standing, AttentionSubject::convoy("held"), 5),
            open(Sender::Standing, AttentionSubject::convoy("escalated"), 20),
            open(Sender::Teardown, AttentionSubject::convoy("refused"), 1),
            open(Sender::Standing, AttentionSubject::StandingRole { project: "p".into(), role: "r".into() }, 1),
        ];
        assert_eq!(aggregator.next_escalation_delay(now), Some(Duration::from_secs(10 * 60)));
        assert_eq!(aggregator.next_escalation_delay(now + chrono::Duration::minutes(10)), None);
    }

    #[tokio::test(start_paused = true)]
    async fn credential_refresh_attention_marks_convoy_and_vessel_until_cleared() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(4);
        let attentions = Arc::new(SetAttentions::default());
        let (mut aggregator, _engine) = with_convoy_engine(
            Aggregator::new(state.clone(), HostName::new("local"), event_tx).with_attentions(attentions.clone(), "flotilla"),
        );
        let query = QueryId::Convoys { scope: None };
        state.replace_subscriber(Uuid::new_v4(), &[flotilla_protocol::QueryCursor { query, since: None }]);
        aggregator.apply_convoy_event(WatchEvent::Added(convoy_with_vessel("convoy-a").await)).await;
        let credential = open_attention(
            Sender::Capabilities,
            AttentionSubject::Vessel { convoy: "convoy-a".into(), vessel: "implement".into() },
            "github-app: credential `github-app` failed; expires in 120 seconds",
        );
        attentions.set(vec![credential.clone()]);
        aggregator.refresh_attentions().await;
        let result_set = state.result_set().await;
        let convoy = &result_set.rows.as_convoys().expect("convoy rows")[0];
        assert!(convoy.surface_state.needs_attention());
        assert!(convoy.vessels[0].surface_state.needs_attention());
        assert!(convoy.vessels[0].message.as_deref().is_some_and(|message| message.contains("github-app")));

        let reclaim = open_attention(Sender::Teardown, AttentionSubject::convoy("convoy-a"), "reclaim failed");
        attentions.set(vec![credential, reclaim]);
        aggregator.refresh_attentions().await;
        let result_set = state.result_set().await;
        assert_eq!(result_set.rows.as_convoys().expect("convoy rows")[0].message.as_deref(), Some("reclaim failed"));

        attentions.set(Vec::new());
        aggregator.refresh_attentions().await;
        let result_set = state.result_set().await;
        let convoy = &result_set.rows.as_convoys().expect("convoy rows")[0];
        assert!(!convoy.surface_state.needs_attention());
        assert!(!convoy.vessels[0].surface_state.needs_attention());
    }

    // #3460: an idle crew whose composer holds a stray reply is not "working":
    // the vessel and convoy need an operator, and the vessel names the
    // condition and the exact recovery command.
    #[tokio::test(start_paused = true)]
    async fn idle_crew_with_composer_text_names_itself_in_attention() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(4);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        state
            .replace_subscriber(Uuid::new_v4(), &[flotilla_protocol::QueryCursor { query: QueryId::Convoys { scope: None }, since: None }]);
        aggregator.apply_convoy_event(WatchEvent::Added(convoy_with_vessel("convoy-a").await)).await;
        let mut session = crew_session("terminal-convoy-a-implement", "observer", "convoy-a", "implement");

        session.observation.attention = Some(TerminalAttention {
            state: TerminalAttentionState::Unobservable,
            as_of: flotilla_resources::clock::now(),
            source: TerminalAttentionSource::Screen,
        });
        session.observation.screen_obstruction =
            Some(flotilla_resources::ScreenObstruction::ComposerText { reply: Some("6;24;9t".into()), chars: 7 });
        read_crews(&mut aggregator, vec![], vec![session.clone()]).await;
        let result_set = state.result_set().await;
        let convoy = &result_set.rows.as_convoys().expect("convoy rows")[0];
        assert_eq!(convoy.surface_state, SurfaceState::NeedsYou);
        assert_eq!(convoy.vessels[0].surface_state, SurfaceState::NeedsYou);
        let message = convoy.vessels[0].message.as_deref().expect("vessel names the condition");
        assert!(message.starts_with("observer: idle, composer holds unsent text `6;24;9t`"), "{message}");
        assert!(message.contains("`cleat send-keys terminal-convoy-a-implement C-u`"), "{message}");

        // #3724: hook review also names itself, under NeedsInput rather than Unobservable.
        session.observation.attention.as_mut().expect("attention").state = TerminalAttentionState::NeedsInput;
        session.observation.screen_obstruction = Some(flotilla_resources::ScreenObstruction::HookReview);
        read_crews(&mut aggregator, vec![], vec![session.clone()]).await;
        let result_set = state.result_set().await;
        let convoy = &result_set.rows.as_convoys().expect("convoy rows")[0];
        assert_eq!(convoy.surface_state, SurfaceState::NeedsYou);
        assert_eq!(convoy.vessels[0].surface_state, SurfaceState::NeedsYou);
        assert!(convoy.vessels[0].message.as_deref().unwrap().contains("Codex hook trust review"));
        session.observation.attention.as_mut().expect("attention").state = TerminalAttentionState::Unobservable;

        // Once the composer is clear the crew reads as working again.
        session.observation.screen_obstruction = None;
        read_crews(&mut aggregator, vec![], vec![session]).await;
        let result_set = state.result_set().await;
        assert_eq!(result_set.rows.as_convoys().expect("convoy rows")[0].vessels[0].surface_state, SurfaceState::Working);
    }

    // #3455: an open attention about a crew's role names itself at the top of
    // the convoy's attention instead of a generic "needs you", and clears with it.
    #[tokio::test(start_paused = true)]
    async fn an_open_crew_attention_names_itself_in_convoy_attention() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(4);
        let attentions = Arc::new(SetAttentions::default());
        let (mut aggregator, _engine) = with_convoy_engine(
            Aggregator::new(state.clone(), HostName::new("local"), event_tx).with_attentions(attentions.clone(), "flotilla"),
        );
        state
            .replace_subscriber(Uuid::new_v4(), &[flotilla_protocol::QueryCursor { query: QueryId::Convoys { scope: None }, since: None }]);
        aggregator.apply_convoy_event(WatchEvent::Added(convoy_with_vessel("convoy-a").await)).await;
        let session = crew_session("terminal-convoy-a-implement", "observer", "convoy-a", "implement");

        read_crews(&mut aggregator, vec![], vec![session.clone()]).await;

        let description = "a turn rule for flotilla/convoy-a/implement/coder needs a person to rule on it";
        let held = |convoy: &str| {
            open_attention(Sender::TurnRules, AttentionSubject::ConvoyRole { convoy: convoy.into(), role: "coder".into() }, description)
        };
        // Another convoy's held crew does not reach this convoy.
        attentions.set(vec![held("convoy-b")]);
        aggregator.refresh_attentions().await;
        let result_set = state.result_set().await;
        assert!(!result_set.rows.as_convoys().expect("convoy rows")[0].surface_state.needs_attention());

        attentions.set(vec![held("convoy-b"), held("convoy-a")]);
        aggregator.refresh_attentions().await;
        let result_set = state.result_set().await;
        let convoy = &result_set.rows.as_convoys().expect("convoy rows")[0];
        assert_eq!(convoy.surface_state, SurfaceState::NeedsYou);
        assert_eq!(convoy.message.as_deref(), Some(description));

        attentions.set(vec![held("convoy-b")]);
        aggregator.refresh_attentions().await;
        let result_set = state.result_set().await;
        let convoy = &result_set.rows.as_convoys().expect("convoy rows")[0];
        assert!(!convoy.surface_state.needs_attention());
        assert_ne!(convoy.message.as_deref(), Some(description));
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_sessions_vessel_becomes_available_and_is_told_to_subscribers() {
        let state = AggregatorProjectionState::new();
        let (event_tx, mut event_rx) = broadcast::channel(4);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        aggregator.apply_convoy_event(WatchEvent::Added(convoy_with_vessel("convoy-a").await)).await;
        let query = QueryId::Convoys { scope: None };
        state.replace_subscriber(Uuid::new_v4(), &[flotilla_protocol::QueryCursor { query: query.clone(), since: None }]);

        let session = crew_session("terminal-convoy-a-implement", "observer", "convoy-a", "implement");

        agent_reports(
            &mut aggregator,
            None,
            "terminal-convoy-a-implement",
            flotilla_protocol::AgentActivity::Idle,
            flotilla_resources::clock::now(),
        )
        .await;

        read_crews(&mut aggregator, vec![], vec![session]).await;

        let result_set = state.result_set().await;
        let convoy = result_set.rows.as_convoys().expect("convoy rows").first().expect("convoy row");
        assert_eq!(convoy.vessels.first().expect("vessel row").surface_state, SurfaceState::Available);
        assert_eq!(convoy.surface_state, SurfaceState::Available);

        let delta = timeout(Duration::from_secs(1), async {
            loop {
                if let DaemonEvent::ResultDelta(delta) = event_rx.recv().await.expect("aggregator event") {
                    if delta.query() == query {
                        break delta;
                    }
                }
            }
        })
        .await
        .expect("attention result delta");
        assert_eq!(delta.query(), query);
        let QueryChanges::Convoys { changed, .. } = &delta.changes else { panic!("expected convoy changes") };
        assert!(changed.iter().any(|convoy| convoy.name == "convoy-a" && convoy.surface_state == SurfaceState::Available));
    }

    #[tokio::test(start_paused = true)]
    async fn adopted_change_request_claim_does_not_raise_attention() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(4);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        let mut convoy = convoy_with_vessel("adopted-pr").await;
        let subject = Subject {
            kind: flotilla_protocol::SubjectKind::ChangeRequest,
            source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "flotilla-org/flotilla".into() },
            id: "2303".into(),
        };
        convoy.spec.subjects.push(DeclaredSubject {
            subject: subject.clone(),
            relationship: flotilla_protocol::Relationship::Adopts,
            issue: None,
            change_request: None,
        });
        let status = convoy.status.as_mut().expect("status");
        status.phase = ResourceConvoyPhase::Landed;
        for source in [flotilla_resources::SubjectDiscoverySource::Branch, flotilla_resources::SubjectDiscoverySource::Claim] {
            status.discover_subject(subject.clone(), flotilla_protocol::Relationship::Produces, source, flotilla_resources::clock::now());
        }
        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;
        let result = state.result_set().await;
        let row = &result.rows.as_convoys().expect("convoys")[0];
        assert_ne!(row.surface_state, SurfaceState::NeedsYou);
        assert!(!row.message.as_deref().is_some_and(|message| message.contains("conflicting relationships")));
    }

    #[tokio::test(start_paused = true)]
    async fn multiple_produced_subjects_do_not_raise_attention() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(4);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        let mut convoy = convoy_with_vessel("convoy-a").await;
        let now = flotilla_resources::clock::now();
        for number in [281, 282] {
            convoy.status.as_mut().expect("status").discover_subject(
                flotilla_protocol::Subject {
                    kind: flotilla_protocol::SubjectKind::ChangeRequest,
                    source: flotilla_protocol::provider_data::IssueSource {
                        service: "github.com".into(),
                        scope: "flotilla-org/flotilla".into(),
                    },
                    id: number.to_string(),
                },
                flotilla_protocol::Relationship::Produces,
                flotilla_resources::SubjectDiscoverySource::Claim,
                now,
            );
        }
        aggregator.apply_convoy_event(WatchEvent::Added(convoy.clone())).await;
        let result = state.result_set().await;
        let row = &result.rows.as_convoys().expect("convoys")[0];
        assert_ne!(row.surface_state, SurfaceState::NeedsYou);
        assert_eq!(row.subjects.len(), 2);

        let replacement = convoy.status.as_ref().expect("status").subjects[1].subject.clone();
        convoy.status.as_mut().expect("status").discover_subject(
            replacement,
            flotilla_protocol::Relationship::Supersedes,
            flotilla_resources::SubjectDiscoverySource::Operator,
            now,
        );
        aggregator.apply_convoy_event(WatchEvent::Modified(convoy)).await;
        let result = state.result_set().await;
        let row = &result.rows.as_convoys().expect("convoys")[0];
        assert_ne!(row.surface_state, SurfaceState::NeedsYou);
        assert_eq!(row.subjects.len(), 3);
    }

    // The TUI vessel message exposes an unreachable daemon and confirmed loss;
    // neither is hidden behind raw-resource inspection, and recovery clears it.
    #[tokio::test(start_paused = true)]
    async fn vessel_projection_surfaces_terminal_degradation_loss_and_recovery() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(4);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        aggregator.apply_convoy_event(WatchEvent::Added(convoy_with_vessel("health-convoy").await)).await;
        let mut session = crew_session("health-session", "observer", "health-convoy", "implement");

        session.observation.daemon_unreachable = Some("daemon forward down: provider offline".into());
        read_crews(&mut aggregator, vec![], vec![session.clone()]).await;
        let rows = state.result_set().await;
        let vessel = &rows.rows.as_convoys().expect("convoys")[0].vessels[0];
        assert!(vessel
            .message
            .as_deref()
            .is_some_and(|message| message.contains("provider unavailable") && message.contains("provider offline")));
        let running = session.launch.reading.clone();
        session.launch.reading = LifecycleReading::Lost { reason: Some("generation dead".into()) };
        read_crews(&mut aggregator, vec![], vec![session.clone()]).await;
        let rows = state.result_set().await;
        let vessel = &rows.rows.as_convoys().expect("convoys")[0].vessels[0];
        assert!(vessel.message.as_deref().is_some_and(|message| message.contains("session lost") && message.contains("generation dead")));
        session.launch.reading = running;
        session.observation.daemon_unreachable = None;
        read_crews(&mut aggregator, vec![], vec![session]).await;
        let rows = state.result_set().await;
        let vessel = &rows.rows.as_convoys().expect("convoys")[0].vessels[0];
        assert!(!vessel
            .message
            .as_deref()
            .is_some_and(|message| message.contains("provider unavailable") || message.contains("session lost")));
    }

    #[tokio::test(start_paused = true)]
    async fn vessel_needs_you_overrides_a_different_handled_stall() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(4);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        let mut convoy = convoy_with_vessel("convoy-a").await;
        let status = convoy.status.as_mut().expect("convoy status");
        status
            .workflow_snapshot
            .as_mut()
            .expect("workflow")
            .vessels
            .push(VesselRequirement::builder().name("review".to_string()).crew(Vec::new()).build());
        status.work.insert("review".into(), WorkState::builder().phase(ResourceWorkPhase::Ready).build());
        status.stalls.set(StalledCondition {
            leaves: Vec::new(),
            maker: Some(flotilla_resources::LeafMaker::Actor { vessel: "implement".into(), role: "coder".into() }),
            evidence: "idle at turn end".into(),
            source: flotilla_resources::StallEvidenceSource::Hook,
            cause: None,
            began_at: flotilla_resources::clock::now(),
            rung: StallRung::Nudge,
            supervisor: None,
            supervision_message: None,
            supervision_index: None,
            supervision_exhausted: false,
            reason: None,
            proposed_disposition: None,
            nudge_history: Vec::new(),
        });
        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;

        let mut session = crew_session("terminal-convoy-a-review", "observer", "convoy-a", "review");

        // An idle crew whose composer holds text needs the operator.
        session.observation.attention = Some(TerminalAttention {
            state: TerminalAttentionState::Unobservable,
            as_of: flotilla_resources::clock::now(),
            source: TerminalAttentionSource::Screen,
        });
        session.observation.screen_obstruction = Some(flotilla_resources::ScreenObstruction::ComposerText { reply: None, chars: 3 });
        read_crews(&mut aggregator, vec![], vec![session]).await;

        let result = state.result_set().await;
        let convoy = &result.rows.as_convoys().expect("convoys")[0];
        assert_eq!(convoy.surface_state, SurfaceState::NeedsYou);
        assert_eq!(
            convoy.vessels.iter().find(|vessel| vessel.name == "implement").expect("maker vessel").surface_state,
            SurfaceState::StalledHandled { rung: flotilla_protocol::result_set::HandledRung::Nudge }
        );
        assert_eq!(
            convoy.vessels.iter().find(|vessel| vessel.name == "review").expect("review vessel").surface_state,
            SurfaceState::NeedsYou
        );
    }

    #[tokio::test(start_paused = true)]
    async fn replicated_session_materializes_remote_vessel_and_federates_attention() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let named = named_host("feta-node-id", "feta");
        let (mut aggregator, _engine) =
            with_convoy_engine(Aggregator::new(state.clone(), HostName::new("kiwi"), event_tx).with_hosts([named.clone()]));
        let mut convoy = convoy_with_vessel("convoy-a").await;
        convoy.status.as_mut().expect("convoy status").placement_decision = Some(placed_on("feta"));
        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;

        let now = flotilla_resources::clock::now();
        let mut session = crew_session("terminal-convoy-a-implement-coder", "observer", "convoy-a", "implement");

        home_heard(&mut aggregator, "feta-node-id", now).await;
        agent_reports(
            &mut aggregator,
            Some("feta-node-id"),
            "terminal-convoy-a-implement-coder",
            flotilla_protocol::AgentActivity::NeedsInput,
            now,
        )
        .await;
        let endpoint = flotilla_protocol::result_set::CleatEndpoint {
            runtime_root: "/var/lib/flotilla/cleat".to_owned(),
            daemon: "work@3".to_owned(),
            session: "terminal-convoy-a-implement-coder".to_owned(),
        };
        session.launch.facts = Some(TerminalLaunchFacts {
            endpoint: Some((endpoint.runtime_root.clone(), endpoint.daemon.clone())),
            agent: None,
            build_jobs: None,
        });
        read_crews(&mut aggregator, vec![], vec![session_at("feta-node-id", session)]).await;

        let result = state.result_set().await;
        let convoy = result.rows.as_convoys().expect("convoy rows").first().expect("convoy row");
        let vessel = convoy.vessels.first().expect("vessel row");
        assert_eq!(vessel.host, HostName::new("feta"));
        assert_eq!(vessel.materialize.as_deref(), Some("terminal-convoy-a-implement-coder"));
        assert_eq!(vessel.cleat_endpoint.as_ref(), Some(&endpoint));
        assert!(vessel.surface_state.needs_attention());
        assert!(convoy.surface_state.needs_attention());
    }

    #[tokio::test(start_paused = true)]
    async fn replicated_idle_agent_stays_stable_across_refreshes_and_unrelated_rebuilds() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let named = named_host("feta-node-id", "feta");
        let (mut aggregator, _engine) =
            with_convoy_engine(Aggregator::new(state.clone(), HostName::new("kiwi"), event_tx).with_hosts([named]));
        let mut convoy = convoy_with_vessel("convoy-a").await;
        convoy.status.as_mut().expect("convoy status").placement_decision = Some(placed_on("feta"));
        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;

        let now = flotilla_resources::clock::now();
        let session = crew_session("terminal-convoy-a-implement-coder", "observer", "convoy-a", "implement");

        home_heard(&mut aggregator, "feta-node-id", now).await;
        for age in [80, 40, 0] {
            // A reading's age is not its freshness: its home was heard from just now.
            agent_reports(
                &mut aggregator,
                Some("feta-node-id"),
                "terminal-convoy-a-implement-coder",
                flotilla_protocol::AgentActivity::Idle,
                now - chrono::Duration::seconds(age),
            )
            .await;
            read_crews(&mut aggregator, vec![], vec![session_at("feta-node-id", session.clone())]).await;
            let before = state.result_set().await;
            let convoy = before.rows.as_convoys().expect("convoy rows").first().expect("convoy row");
            assert_eq!(convoy.surface_state, SurfaceState::Available, "availability dropped at observation age {age}s");
            assert_eq!(convoy.vessels[0].surface_state, SurfaceState::Available);
            read_crews(&mut aggregator, vec![], vec![crew_session("unrelated", "observer", "convoy-b", "implement")]).await;
            let after = state.result_set().await;
            assert_eq!(after.seq, before.seq, "unrelated rebuild changed attention at observation age {age}s");
        }
    }

    // A home gone quiet: its crew's readings stop being current once, at the moment
    // HOME_HEARD_WITHIN after it was last heard, and hearing from it again restores them.
    #[tokio::test(start_paused = true)]
    async fn a_quiet_homes_agents_become_unobservable_once_at_its_deadline() {
        use flotilla_resources::Clock as _;
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let named = named_host("feta-node-id", "feta");
        // The daemon's clock, which the test moves: the deadline is judged against it.
        let clock = Arc::new(ManualClock(std::sync::Mutex::new(flotilla_resources::clock::now())));
        let (mut aggregator, _engine) = with_convoy_engine(
            Aggregator::new(state.clone(), HostName::new("kiwi"), event_tx)
                .with_hosts([named])
                .with_clock(Arc::clone(&clock) as Arc<dyn flotilla_resources::Clock>),
        );
        let mut convoy = convoy_with_vessel("convoy-a").await;
        let status = convoy.status.as_mut().expect("convoy status");
        status.placement_decision = Some(placed_on("feta"));
        status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels[0]
            .crew
            .push(CrewSpec::builder().role("coder".to_string()).source(CrewSource::Tool { command: "codex".to_string() }).build());
        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;
        let now = clock.now();
        let heard = now - agent_activity::HOME_HEARD_WITHIN + chrono::Duration::milliseconds(200);
        home_heard(&mut aggregator, "feta-node-id", heard).await;
        let name = "terminal-convoy-a-implement-coder";
        agent_reports(&mut aggregator, Some("feta-node-id"), name, flotilla_protocol::AgentActivity::Idle, now).await;
        let session = crew_session(name, "coder", "convoy-a", "implement");
        read_crews(&mut aggregator, vec![], vec![session_at("feta-node-id", session)]).await;
        let before = state.result_set().await;
        assert_eq!(before.rows.as_convoys().expect("convoy rows")[0].surface_state, SurfaceState::Available);
        assert!(!aggregator.salience_facts_at(now).attention.is_empty());
        assert_eq!(aggregator.next_home_stale_delay(now), Some(Duration::from_millis(200)));

        clock.advance(aggregator.next_home_stale_delay(clock.now()).expect("stale wake") + Duration::from_millis(5));
        assert_eq!(aggregator.next_home_stale_delay(clock.now()), None, "a home already stale schedules no wake");
        aggregator.rebuild_local_projection().await;
        let stale = state.result_set().await;
        let convoy = &stale.rows.as_convoys().expect("convoy rows")[0];
        assert_eq!(convoy.vessels[0].surface_state, SurfaceState::Working, "an unobservable agent is not available");
        let agent = convoy.vessels[0].crew[0].agent_session.as_ref().expect("the row still shows the reading");
        assert!(agent.stale);
        assert_eq!(agent.activity, Some(flotilla_protocol::AgentActivity::Idle));
        assert!(aggregator.salience_facts_at(clock.now()).attention.is_empty());
        assert_eq!(stale.seq, before.seq + 1);
        aggregator.rebuild_local_projection().await;
        assert_eq!(state.result_set().await.seq, stale.seq, "going stale is reported once");

        // Heard from again: current, and a keepalive while current changes nothing.
        home_heard(&mut aggregator, "feta-node-id", clock.now()).await;
        let restored = state.result_set().await;
        assert_eq!(restored.rows.as_convoys().expect("convoy rows")[0].surface_state, SurfaceState::Available);
        assert!(!restored.rows.as_convoys().expect("convoy rows")[0].vessels[0].crew[0].agent_session.as_ref().expect("reading").stale);
        home_heard(&mut aggregator, "feta-node-id", clock.now()).await;
        assert_eq!(state.result_set().await.seq, restored.seq);
    }

    /// A wall clock a test sets.
    struct ManualClock(std::sync::Mutex<chrono::DateTime<Utc>>);

    impl ManualClock {
        fn advance(&self, by: Duration) {
            let mut now = self.0.lock().expect("clock");
            *now += chrono::Duration::from_std(by).expect("duration");
        }
    }

    impl flotilla_resources::Clock for ManualClock {
        fn now(&self) -> chrono::DateTime<Utc> {
            *self.0.lock().expect("clock")
        }
    }

    #[tokio::test(start_paused = true)]
    async fn same_named_local_session_does_not_make_remote_replica_attachable() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let (mut aggregator, _engine) = with_convoy_engine(
            Aggregator::new(state.clone(), HostName::new("kiwi"), event_tx).with_hosts([named_host("feta-node-id", "feta")]),
        );
        let mut convoy = convoy_with_vessel("convoy-a").await;
        convoy.status.as_mut().expect("convoy status").placement_decision = Some(placed_on("feta"));
        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;

        let session_name = "terminal-convoy-a-implement-coder";
        let local_session = crew_session(session_name, "observer", "convoy-a", "implement");

        // The replica's own session has no endpoint observed yet; the local one has.
        let mut remote_session = crew_session(session_name, "observer", "convoy-a", "implement");
        remote_session.launch.facts = None;

        read_crews(&mut aggregator, vec![], vec![local_session, session_at("feta-node-id", remote_session)]).await;

        let result = state.result_set().await;
        let vessel = &result.rows.as_convoys().expect("convoy rows")[0].vessels[0];
        assert_eq!(vessel.host, HostName::new("feta"));
        assert_eq!(vessel.materialize, None);
    }

    #[tokio::test(start_paused = true)]
    async fn replicated_convoy_appears_origin_tagged_in_fleet_awareness() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let (mut aggregator, _engine) = with_convoy_engine(
            Aggregator::new(state.clone(), HostName::new("kiwi"), event_tx).with_hosts([named_host("feta-node-id", "feta")]),
        );
        let now = flotilla_resources::clock::now();
        aggregator
            .replace_replica_convoys(vec![ReadResourceObject {
                object: convoy_with_vessel("feta-convoy").await,
                provenance: ResourceProvenance::Replica {
                    origin_root: flotilla_protocol::NodeId::new("feta-node-id"),
                    last_synced_at: now,
                },
            }])
            .await;

        let result = state
            .awareness_result_set(&None, flotilla_protocol::AwarenessGrouping::Convoy, flotilla_protocol::AwarenessLimit::default())
            .await;
        let rows = result.rows.as_awareness().expect("awareness rows");
        let convoy = rows
            .iter()
            .flat_map(|node| &node.entries)
            .find(|entry| entry.kind == flotilla_protocol::AwarenessKind::Convoy && entry.label == "feta-convoy")
            .expect("remote convoy awareness entry");
        assert_eq!(convoy.refs[0].host, Some(HostName::new("feta")));
        assert!(
            state.local_result_set().await.rows.as_convoys().expect("local convoy rows").is_empty(),
            "a replica must not be re-exported as this root's local fleet contribution"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn remote_homed_idle_governor_remains_in_project_awareness() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let (mut aggregator, _engine) = with_convoy_engine(
            Aggregator::new(state.clone(), HostName::new("kiwi"), event_tx).with_hosts([named_host("udder-node-id", "udder")]),
        );
        let now = flotilla_resources::clock::now();
        let provenance = ResourceProvenance::Replica { origin_root: flotilla_protocol::NodeId::new("udder-node-id"), last_synced_at: now };
        let mut convoy = convoy_with_vessel("governor-andamento-01234567").await;
        convoy.spec.role = "governor".to_string();
        convoy.spec.project_ref = "andamento".to_string();
        aggregator.replace_replica_convoys(vec![ReadResourceObject { object: convoy, provenance }]).await;

        let session = crew_session("terminal-governor-implement-coder", "observer", "governor-andamento-01234567", "implement");

        home_heard(&mut aggregator, "udder-node-id", now).await;
        agent_reports(
            &mut aggregator,
            Some("udder-node-id"),
            "terminal-governor-implement-coder",
            flotilla_protocol::AgentActivity::Idle,
            now,
        )
        .await;
        read_crews(&mut aggregator, vec![], vec![session_at("udder-node-id", session)]).await;

        let facts = aggregator.salience_facts_at(now);
        assert_eq!(facts.attention.len(), 1, "replica provenance must resolve both resources to udder");
        assert_eq!(facts.attention[0].activity, flotilla_protocol::AgentActivity::Idle);
        let result = state
            .awareness_result_set(
                &Some(QueryScope::new("flotilla", "andamento")),
                flotilla_protocol::AwarenessGrouping::Project,
                Default::default(),
            )
            .await;
        let nodes = result.rows.as_awareness().expect("awareness rows");
        let node = nodes.iter().find(|node| node.scope.as_ref() == Some(&QueryScope::new("flotilla", "andamento"))).expect("project group");
        assert!(
            node.entries.iter().any(|entry| {
                entry.kind == flotilla_protocol::AwarenessKind::Convoy
                    && entry.id == "convoy/flotilla/governor-andamento-01234567"
                    && entry.label == "governor"
            }),
            "an idle standing convoy remains an awareness entry"
        );
        assert!(node.entries.iter().any(|entry| {
            entry.kind == flotilla_protocol::AwarenessKind::Vessel && entry.id == "vessel/flotilla/governor-andamento-01234567/implement"
        }));
    }

    #[tokio::test(start_paused = true)]
    async fn subscribed_fleet_awareness_emits_when_project_catalog_changes() {
        let state = AggregatorProjectionState::new();
        let (event_tx, mut event_rx) = broadcast::channel(8);
        let mut aggregator = Aggregator::new(state.clone(), HostName::new("local"), event_tx);
        let query = QueryId::Awareness {
            scope: None,
            grouping: flotilla_protocol::AwarenessGrouping::Project,
            limit: flotilla_protocol::AwarenessLimit::default(),
        };
        state.replace_subscriber(Uuid::new_v4(), &[flotilla_protocol::QueryCursor { query: query.clone(), since: None }]);

        aggregator.apply_project_event(local_read_event(WatchEvent::Added(project_object("widgets").await))).await;

        let result_set = timeout(Duration::from_secs(1), async {
            loop {
                let event = event_rx.recv().await.expect("aggregator event");
                if let DaemonEvent::ResultSet(result_set) = event {
                    if result_set.query() == query {
                        break result_set;
                    }
                }
            }
        })
        .await
        .expect("project catalog change should publish fleet awareness");
        assert_eq!(result_set.rows.as_awareness().expect("awareness rows")[0].label, "widgets");
    }

    // The run lists every source before it publishes: a launch admitted on the engine and a
    // Project declared there are both in the first sets its subscribers are sent.
    #[tokio::test]
    async fn run_bootstraps_engine_convoys_and_subscribed_fleet_awareness() {
        let home = EngineHome::open("kiwi-root");
        let launch = home
            .admit(
                "convoy-a",
                ConvoySpec::builder().workflow_ref("scratch".to_string()).project_ref("widgets".to_string()).build(),
                flotilla_engine_convoys_testkit::single_agent("coder"),
            )
            .await;
        home.keyed::<Project>().apply("flotilla", ApplyMeta::named("widgets"), project_spec("widgets")).await.expect("declare project");

        let state = AggregatorProjectionState::new();
        let awareness_query = QueryId::Awareness {
            scope: None,
            grouping: flotilla_protocol::AwarenessGrouping::Project,
            limit: flotilla_protocol::AwarenessLimit::default(),
        };
        state.replace_subscriber(Uuid::new_v4(), &[flotilla_protocol::QueryCursor { query: awareness_query.clone(), since: None }]);
        let (event_tx, mut event_rx) = broadcast::channel(8);
        let aggregator = engine_aggregator(state.clone(), &home, event_tx);
        let run = tokio::spawn(aggregator.run(namespace_resolvers(&home)));

        let (convoy, awareness) = timeout(Duration::from_secs(5), async {
            let mut convoy = None;
            let mut awareness = None;
            while convoy.is_none() || awareness.is_none() {
                let DaemonEvent::ResultSet(result) = event_rx.recv().await.expect("aggregator bootstrap event") else { continue };
                if result.query() == (QueryId::Convoys { scope: None }) {
                    convoy = result.rows.as_convoys().expect("convoy rows").first().cloned();
                } else if result.query() == awareness_query {
                    awareness = Some(result);
                }
            }
            (convoy.expect("the launch"), awareness.expect("fleet awareness"))
        })
        .await
        .expect("aggregator bootstrap should publish convoy and fleet awareness result sets");
        assert_eq!(convoy.name, launch);
        assert!(awareness.rows.as_awareness().expect("awareness rows").iter().any(|node| node.label == "widgets"));

        assert!(!run.is_finished(), "the resource watches remain live");
        run.abort();
        let _ = run.await;
    }

    // Deltas computed while bootstrapping are withheld, so a subscriber that
    // took its snapshot before they landed catches up from the full sets
    // published when bootstrap ends.
    #[tokio::test(start_paused = true)]
    async fn subscriber_joining_during_bootstrap_receives_every_materialized_family() {
        let home = EngineHome::open("kiwi-root");
        home.keyed::<ConvoyEnsure>()
            .apply("flotilla", ApplyMeta::named("ensure-governor"), convoy_ensure_spec("governor"))
            .await
            .expect("declare standing role");
        home.keyed::<Project>().apply("flotilla", ApplyMeta::named("widgets"), project_spec("widgets")).await.expect("declare project");

        let state = AggregatorProjectionState::new();
        let roles_query = QueryId::StandingRoles { scope: None };
        let projects_query = QueryId::ProjectRepositories { scope: None };
        let joined_roles = state.result_set_for(&roles_query).await.expect("standing roles snapshot");
        let joined_projects = state.result_set_for(&projects_query).await.expect("project repositories snapshot");
        assert!(joined_roles.rows.as_standing_roles().expect("standing role rows").is_empty());
        assert!(joined_projects.rows.as_project_repositories().expect("project rows").is_empty());

        let (event_tx, mut event_rx) = broadcast::channel(64);
        let run = tokio::spawn(engine_aggregator(state.clone(), &home, event_tx).run(namespace_resolvers(&home)));

        timeout(Duration::from_secs(5), async {
            let (mut role, mut project) = (false, false);
            while !(role && project) {
                let DaemonEvent::ResultSet(set) = event_rx.recv().await.expect("aggregator bootstrap event") else { continue };
                if let Some(rows) = set.rows.as_standing_roles() {
                    role |= rows.iter().any(|row| row.role == "governor");
                }
                if let Some(rows) = set.rows.as_project_repositories() {
                    project |= rows.iter().any(|row| row.resource.name == "widgets");
                }
            }
        })
        .await
        .expect("bootstrap end publishes the standing role and project rows the joined subscriber missed");

        run.abort();
        let _ = run.await;
    }

    // A role another home declares is seeded under that home, as its events name it (#3108): when
    // its home deletes it, the role is withdrawn here too.
    #[tokio::test(start_paused = true)]
    async fn a_role_another_home_declares_is_withdrawn_when_that_home_deletes_it() {
        let home = EngineHome::open("kiwi-root");
        let feta = home.engine.other_home("feta-root");
        let ensure = convoy_ensure_object("governor").await;
        feta.definition::<ConvoyEnsure>(&ensure.metadata.name, &ensure.spec).await;
        home.engine.receive(&feta);

        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(64);
        let run = tokio::spawn(engine_aggregator(state.clone(), &home, event_tx).run(namespace_resolvers(&home)));
        let roles = |state: AggregatorProjectionState| async move {
            let set = state.result_set_for(&QueryId::StandingRoles { scope: None }).await.expect("standing roles");
            set.rows.as_standing_roles().expect("standing role rows").iter().map(|row| row.role.clone()).collect::<Vec<_>>()
        };
        timeout(Duration::from_secs(5), async {
            while roles(state.clone()).await != ["governor"] {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("feta's role is declared here");

        feta.delete_definition::<ConvoyEnsure>(&ensure.metadata.name).await;
        flotilla_provisioning_testkit::replicate_home_tail(feta.service(), feta.home(), home.service());
        timeout(Duration::from_secs(5), async {
            while !roles(state.clone()).await.is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("feta's deletion withdraws its role here");

        run.abort();
        let _ = run.await;
    }

    /// An aggregator on `home`'s engine, reading its convoys and lifecycles as the daemon's does.
    fn engine_aggregator(state: AggregatorProjectionState, home: &EngineHome, event_tx: broadcast::Sender<DaemonEvent>) -> Aggregator {
        Aggregator::new(state, HostName::new("kiwi"), event_tx)
            .with_convoy_engine(home.convoys.path(), "flotilla")
            .with_lifecycle_reads(Arc::clone(home.convoys.reads()))
    }

    /// The Aggregator's sources over `reads`, as the daemon hands them.
    fn namespace_resolvers(reads: &flotilla_read_surface::ResourceReads) -> AggregatorResolvers {
        fn view<R: Resource>(reads: &flotilla_read_surface::ResourceReads) -> Box<dyn AggregatorReplicaWatchSource<R>> {
            Box::new(reads.of::<R>().expect("a served kind").view("flotilla"))
        }
        AggregatorResolvers::builder()
            .durable_convoys(view(reads))
            .durable_convoy_ensures(view(reads))
            .durable_projects(view(reads))
            .durable_repositories(view(reads))
            .durable_hosts(view(reads))
            .build()
    }

    #[tokio::test(start_paused = true)]
    async fn project_repository_query_follows_definition_without_activity() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let mut aggregator = Aggregator::new(state.clone(), HostName::new("local"), event_tx);
        let query = QueryId::ProjectRepositories { scope: None };
        assert!(state.result_set_for(&query).await.expect("query").rows.is_empty());

        let repository = repository_object("https://github.com/flotilla-org/remote-only").await;
        let repository_key = repository.spec.key();
        let expected_slug = repository.spec.catalog_slug();
        let mut project = project_object("widgets").await;
        project.spec.repositories = vec![
            flotilla_resources::ProjectRepositorySpec::builder().repo(repository_key).subpath("src".to_owned()).build(),
            flotilla_resources::ProjectRepositorySpec::builder().repo(RepositoryKey("repo-b".into())).build(),
        ];
        aggregator.apply_project_event(local_read_event(WatchEvent::Added(project.clone()))).await;
        let rows = state.result_set_for(&query).await.expect("query").rows.as_project_repositories().expect("rows").to_vec();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].repositories.len(), 2);
        assert_eq!(rows[0].repositories[0].subpath.as_deref(), Some("src"));
        assert_eq!(rows[0].repositories[0].slug, None, "membership exists before repository definition");

        aggregator.apply_repository_event(WatchEvent::Added(repository.clone())).await;
        let rows = state.result_set_for(&query).await.expect("query").rows.as_project_repositories().expect("rows").to_vec();
        assert_eq!(rows[0].repositories[0].slug.as_deref(), Some(expected_slug.as_str()));

        aggregator.apply_repository_event(WatchEvent::Deleted(repository)).await;
        let rows = state.result_set_for(&query).await.expect("query").rows.as_project_repositories().expect("rows").to_vec();
        assert_eq!(rows[0].repositories[0].slug, None, "slug retracts when repository definition disappears");

        project.spec.repositories.clear();
        aggregator.apply_project_event(local_read_event(WatchEvent::Modified(project.clone()))).await;
        let rows = state.result_set_for(&query).await.expect("query").rows.as_project_repositories().expect("rows").to_vec();
        assert_eq!(rows.len(), 1, "known-empty Project retains its row");
        assert!(rows[0].repositories.is_empty());

        aggregator.apply_project_event(local_read_event(WatchEvent::Deleted(project))).await;
        assert!(state.result_set_for(&query).await.expect("query").rows.is_empty());
    }

    async fn convoy_ensure_object(role: &str) -> ResourceObject<ConvoyEnsure> {
        stored(InputMeta::builder().name(format!("ensure-{role}")).build(), convoy_ensure_spec(role), None)
    }

    fn convoy_ensure_spec(role: &str) -> flotilla_resources::ConvoyEnsureSpec {
        flotilla_resources::ConvoyEnsureSpec::builder()
            .project_ref("widgets".to_string())
            .role(role.to_string())
            .workflow_ref("govern".to_string())
            .repositories(Vec::new())
            .presents_as("fleet".to_string())
            .build()
    }

    /// The object `meta` names in `flotilla` as a store hands it out, with `spec` and `status`.
    fn stored<T: Resource>(meta: InputMeta, spec: T::Spec, status: Option<T::Status>) -> ResourceObject<T> {
        ResourceObject {
            metadata: ObjectMeta {
                name: meta.name,
                namespace: "flotilla".to_string(),
                resource_version: "1".to_string(),
                labels: meta.labels,
                annotations: meta.annotations,
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: flotilla_resources::clock::now(),
                merge: None,
            },
            spec,
            status,
        }
    }

    /// Reads whatever reading a test sets, for any role.
    #[derive(Default)]
    struct ScriptedStandingRoles(std::sync::Mutex<Option<crate::ports::StandingRoleReading>>);

    #[async_trait]
    impl crate::ports::StandingRoles for ScriptedStandingRoles {
        async fn reading(&self, _: &str, project: &str, role: &str) -> Result<crate::ports::StandingRoleReading, String> {
            assert_eq!((project, role), ("widgets", "governor"), "the role is asked for by its project and name");
            self.0.lock().expect("scripted reading").clone().ok_or_else(|| "the controller is not reading".to_string())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn standing_roles_show_the_reading_their_generations_give_and_unknown_until_it_reads() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let roles = Arc::new(ScriptedStandingRoles::default());
        let (mut aggregator, _engine) =
            with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx).with_standing_roles(roles.clone()));
        let query = QueryId::StandingRoles { scope: None };

        // Every root may hold a copy of the declaration; none carries the role's state.
        for provenance in [
            ResourceProvenance::Replica {
                origin_root: flotilla_protocol::NodeId::new("feta-node-id"),
                last_synced_at: flotilla_resources::clock::now(),
            },
            ResourceProvenance::Local,
        ] {
            let object = convoy_ensure_object("governor").await;
            aggregator.apply_convoy_ensure_event(ReadWatchEvent::Added(ReadResourceObject { object, provenance })).await;
        }
        let set = state.result_set_for(&query).await.expect("standing roles result set");
        let rows = set.rows.as_standing_roles().expect("standing role rows");
        assert_eq!(rows.len(), 1, "copies of one declaration fold onto one role");
        assert_eq!(rows[0].role, "governor");
        assert_eq!(rows[0].project_ref, "widgets");
        assert_eq!(rows[0].presents_as.as_deref(), Some("fleet"));
        assert_eq!(
            rows[0].state_unknown.as_deref(),
            Some("the controller is not reading"),
            "a role that did not read is unknown, with why"
        );
        assert_eq!(rows[0].hold, None);

        // A generation's change re-reads its role.
        *roles.0.lock().expect("scripted reading") = Some(crate::ports::StandingRoleReading {
            convoy_ref: Some("convoy-a".to_string()),
            hold: Some(StandingRoleHold::RestartLimit),
            strikes: 3,
            next_attempt: None,
            last_failure: Some("ensured convoy entered a terminal failure phase".to_string()),
        });
        let mut convoy = convoy_with_vessel("convoy-a").await;
        convoy.metadata.annotations.insert(ENSURED_FROM_ANNOTATION.to_string(), "ensure-governor".to_string());
        // A standing convoy is a launch of its ensure's role, which the engine reads it by.
        convoy.spec.role = "governor".to_string();
        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;
        let convoys = state.result_set().await;
        let row = convoys.rows.as_convoys().expect("convoy rows").first().expect("convoy row");
        assert_eq!(row.ensured_from.as_deref(), Some("ensure-governor"));
        let set = state.result_set_for(&query).await.expect("standing roles result set");
        let rows = set.rows.as_standing_roles().expect("standing role rows");
        assert_eq!(rows[0].state_unknown, None);
        assert_eq!(rows[0].convoy_ref.as_deref(), Some("convoy-a"));
        assert_eq!(rows[0].hold, Some(StandingRoleHold::RestartLimit));
        assert_eq!(rows[0].strikes, 3);
        assert_eq!(rows[0].last_failure.as_deref(), Some("ensured convoy entered a terminal failure phase"));

        for provenance in [
            ResourceProvenance::Local,
            ResourceProvenance::Replica {
                origin_root: flotilla_protocol::NodeId::new("feta-node-id"),
                last_synced_at: flotilla_resources::clock::now(),
            },
        ] {
            let tombstone = flotilla_resources::ResourceTombstone {
                name: "ensure-governor".to_string(),
                namespace: "flotilla".to_string(),
                resource_version: "2".to_string(),
                annotations: BTreeMap::new(),
            };
            aggregator.apply_convoy_ensure_event(ReadWatchEvent::DeletedByName { tombstone, provenance }).await;
        }
        let set = state.result_set_for(&query).await.expect("standing roles result set");
        assert!(set.rows.is_empty(), "a removed declaration retracts its role");
    }

    #[tokio::test(start_paused = true)]
    async fn convoy_projection_carries_dispatching_principal_ref() {
        let principal = PrincipalRef::implicit_for_namespace("people");
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(4);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        let mut convoy = convoy_with_vessel("convoy-a").await;
        convoy.spec.dispatching_principal_ref = principal.clone();

        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;

        let result_set = state.result_set().await;
        let row = result_set.rows.as_convoys().expect("convoy rows").first().expect("convoy row");
        assert_eq!(row.dispatching_principal_ref, principal);
    }

    #[tokio::test(start_paused = true)]
    async fn awareness_salience_recomputes_on_agent_activity_and_open_attention_changes() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(16);
        let attentions = Arc::new(SetAttentions::default());
        let (mut aggregator, _engine) = with_convoy_engine(
            Aggregator::new(state.clone(), HostName::new("local"), event_tx).with_attentions(attentions.clone(), "flotilla"),
        );
        let query = QueryId::Awareness {
            scope: None,
            grouping: flotilla_protocol::AwarenessGrouping::Convoy,
            limit: flotilla_protocol::AwarenessLimit::default(),
        };
        state.replace_subscriber(Uuid::new_v4(), &[flotilla_protocol::QueryCursor { query: query.clone(), since: None }]);
        aggregator.apply_convoy_event(WatchEvent::Added(convoy_with_vessel("convoy-a").await)).await;

        let now = flotilla_resources::clock::now();
        let session = crew_session("terminal-convoy-a-implement", "observer", "convoy-a", "implement");

        agent_reports(&mut aggregator, None, "terminal-convoy-a-implement", flotilla_protocol::AgentActivity::NeedsInput, now).await;
        read_crews(&mut aggregator, vec![], vec![session]).await;
        assert_eq!(awareness_vessel_salience(&state, &query).await, flotilla_protocol::Salience::Attention);

        let credential = open_attention(
            Sender::Capabilities,
            AttentionSubject::Vessel { convoy: "convoy-a".into(), vessel: "implement".into() },
            "github-app: refresh failed",
        );
        attentions.set(vec![credential.clone()]);
        aggregator.refresh_attentions().await;
        assert_eq!(awareness_vessel_salience(&state, &query).await, flotilla_protocol::Salience::Attention);

        let hold = OpenAttention {
            raised_at: now - HOLD_ESCALATES_AFTER,
            ..open_attention(Sender::Standing, AttentionSubject::convoy("convoy-a"), "held")
        };
        attentions.set(vec![credential, hold]);
        aggregator.refresh_attentions().await;
        assert_eq!(
            awareness_entry_salience(&state, &query, flotilla_protocol::AwarenessKind::Convoy).await,
            flotilla_protocol::Salience::Urgent
        );

        attentions.set(Vec::new());
        aggregator.refresh_attentions().await;
        assert_eq!(
            awareness_entry_salience(&state, &query, flotilla_protocol::AwarenessKind::Convoy).await,
            flotilla_protocol::Salience::None
        );
        assert_eq!(awareness_vessel_salience(&state, &query).await, flotilla_protocol::Salience::Attention);

        let working_at = now + chrono::Duration::seconds(2);
        agent_reports(&mut aggregator, None, "terminal-convoy-a-implement", flotilla_protocol::AgentActivity::Working, working_at).await;
        let (salience, as_of) = awareness_vessel_salience_and_time(&state, &query).await;
        assert_eq!(salience, flotilla_protocol::Salience::Info);
        assert_eq!(as_of, working_at);

        // A vessel's attention raises that vessel, not only its convoy.
        attentions.set(vec![open_attention(
            Sender::Capabilities,
            AttentionSubject::Vessel { convoy: "convoy-a".into(), vessel: "implement".into() },
            "github-app: refresh failed",
        )]);
        aggregator.refresh_attentions().await;
        assert_eq!(awareness_vessel_salience(&state, &query).await, flotilla_protocol::Salience::Attention);
    }

    async fn awareness_vessel_salience(state: &AggregatorProjectionState, query: &QueryId) -> flotilla_protocol::Salience {
        awareness_vessel_salience_and_time(state, query).await.0
    }

    async fn awareness_entry_salience(
        state: &AggregatorProjectionState,
        query: &QueryId,
        kind: flotilla_protocol::AwarenessKind,
    ) -> flotilla_protocol::Salience {
        let result = state.result_set_for(query).await.expect("awareness result set");
        let node = result.rows.as_awareness().expect("awareness rows").first().expect("convoy node");
        node.entries.iter().find(|entry| entry.kind == kind).expect("entry").salience
    }

    fn open_attention(sender: Sender, subject: AttentionSubject, reason: &str) -> OpenAttention {
        OpenAttention { sender, subject, reason: reason.into(), raised_at: flotilla_resources::clock::now() }
    }

    /// The open attentions a test sets: the aggregator's reads of them, not their writers', are under test.
    #[derive(Default)]
    struct SetAttentions(std::sync::Mutex<Vec<OpenAttention>>);

    impl SetAttentions {
        fn set(&self, open: Vec<OpenAttention>) {
            *self.0.lock().expect("attentions") = open;
        }
    }

    #[async_trait]
    impl Attentions for SetAttentions {
        async fn raise(&self, _: &str, _: &flotilla_resources::attentions::Attention) -> Result<(), String> {
            Err("the test sets attentions".into())
        }
        async fn clear(&self, _: &str, _: Sender, _: &AttentionSubject) -> Result<(), String> {
            Err("the test sets attentions".into())
        }
        async fn open(&self, _: &str, from: Option<Sender>, scope: Option<&AttentionSubject>) -> Result<Vec<OpenAttention>, String> {
            Ok(self
                .0
                .lock()
                .expect("attentions")
                .iter()
                .filter(|open| from.is_none_or(|from| from == open.sender) && scope.is_none_or(|scope| open.subject.within(scope)))
                .cloned()
                .collect())
        }
        async fn acknowledged(
            &self,
            _: &str,
            _: Sender,
            _: &AttentionSubject,
            _: chrono::DateTime<chrono::Utc>,
        ) -> Result<Option<String>, String> {
            Ok(None)
        }
    }

    async fn awareness_vessel_salience_and_time(
        state: &AggregatorProjectionState,
        query: &QueryId,
    ) -> (flotilla_protocol::Salience, chrono::DateTime<Utc>) {
        let result = state.result_set_for(query).await.expect("awareness result set");
        let node = result.rows.as_awareness().expect("awareness rows").first().expect("convoy node");
        let vessel = node.entries.iter().find(|entry| entry.kind == flotilla_protocol::AwarenessKind::Vessel).expect("vessel entry");
        (vessel.salience, vessel.as_of)
    }

    struct ScriptedSource<T: Resource> {
        lists: Mutex<VecDeque<ResourceList<T>>>,
        watches: Mutex<VecDeque<Result<WatchStream<T>, ResourceError>>>,
        list_calls: AtomicUsize,
        watch_calls: AtomicUsize,
    }

    impl<T: Resource> ScriptedSource<T> {
        fn new(lists: Vec<ResourceList<T>>, watches: Vec<Result<WatchStream<T>, ResourceError>>) -> Self {
            Self {
                lists: Mutex::new(lists.into()),
                watches: Mutex::new(watches.into()),
                list_calls: AtomicUsize::new(0),
                watch_calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl<T: Resource> AggregatorWatchSource<T> for ScriptedSource<T> {
        async fn list(&self) -> Result<ResourceList<T>, ResourceError> {
            self.list_calls.fetch_add(1, Ordering::SeqCst);
            self.lists.lock().await.pop_front().ok_or_else(|| ResourceError::other("scripted list exhausted"))
        }

        async fn watch(&self, _start: WatchStart) -> Result<WatchStream<T>, ResourceError> {
            self.watch_calls.fetch_add(1, Ordering::SeqCst);
            self.watches.lock().await.pop_front().ok_or_else(|| ResourceError::other("scripted watch exhausted"))?
        }
    }

    #[async_trait]
    impl<T: Resource> AggregatorReplicaWatchSource<T> for ScriptedSource<T> {
        async fn list_and_watch(
            &self,
        ) -> Result<(ReadResourceList<T>, BoxStream<'static, Result<ReadWatchEvent<T>, ResourceError>>), ResourceError> {
            let listed = AggregatorWatchSource::list(self).await?;
            let watch = AggregatorWatchSource::watch(self, WatchStart::resuming_from(&listed)).await?;
            let items =
                listed.items.into_iter().map(|object| ReadResourceObject { object, provenance: ResourceProvenance::Local }).collect();
            Ok((ReadResourceList { items }, watch.map(|event| event.map(local_read_event)).boxed()))
        }
    }

    /// The Host record `host`'s daemon writes about itself, running as node `node`.
    fn named_host(node: &str, host: &str) -> ResourceObject<flotilla_resources::Host> {
        let node = flotilla_protocol::NodeInfo::new(flotilla_protocol::NodeId::new(node), host);
        let description = flotilla_protocol::HostSummary {
            environment_id: flotilla_protocol::EnvironmentId::host(flotilla_protocol::qualified_path::HostId::new(host)),
            host_name: Some(HostName::new(host)),
            node,
            system: Default::default(),
            inventory: Default::default(),
            providers: Vec::new(),
            environments: Vec::new(),
        };
        flotilla_provisioning_testkit::object::<flotilla_resources::Host>(
            host,
            flotilla_resources::HostSpec { display_name: host.into(), ..Default::default() },
            flotilla_resources::HostStatus { description: Some(description), ..Default::default() },
        )
    }

    fn pending_watch<T: Resource>() -> WatchStream<T> {
        WatchStream::new(None, Box::pin(stream::pending()))
    }

    fn watch_events<T: Resource>(events: Vec<WatchEvent<T>>) -> WatchStream<T> {
        WatchStream::new(None, Box::pin(stream::iter(events.into_iter().map(Ok)).chain(stream::pending())))
    }

    fn expiring_watch<T: Resource>() -> WatchStream<T> {
        WatchStream::new(
            None,
            Box::pin(stream::once(async {
                Err::<WatchEvent<T>, _>(ResourceError::WatchExpired {
                    requested_version: "1".to_string(),
                    compacted_through: Some("2".to_string()),
                    reason: "events through 2 were compacted".to_string(),
                })
            })),
        )
    }

    fn failing_watch<T: Resource>(message: &'static str) -> WatchStream<T> {
        WatchStream::new(None, Box::pin(stream::once(async move { Err::<WatchEvent<T>, _>(ResourceError::other(message)) })))
    }

    fn empty_list<T: Resource>() -> ResourceList<T> {
        ResourceList { items: Vec::new(), resource_version: "2".to_string(), generation: None }
    }

    async fn run_with_test_sources(
        aggregator: Aggregator,
        durable_convoys: &dyn AggregatorReplicaWatchSource<Convoy>,
    ) -> Result<(), ResourceError> {
        let durable_projects = ScriptedSource::<Project>::new(vec![empty_list()], vec![Ok(pending_watch())]);
        let durable_convoy_ensures = ScriptedSource::<ConvoyEnsure>::new(vec![empty_list()], vec![Ok(pending_watch())]);
        let durable_repositories = ScriptedSource::<Repository>::new(vec![empty_list()], vec![Ok(pending_watch())]);
        let durable_hosts = ScriptedSource::<flotilla_resources::Host>::new(vec![empty_list()], vec![Ok(pending_watch())]);
        let sources = AggregatorSourceRefs::builder()
            .durable_convoys(durable_convoys)
            .durable_projects(&durable_projects)
            .durable_convoy_ensures(&durable_convoy_ensures)
            .durable_repositories(&durable_repositories)
            .durable_hosts(&durable_hosts)
            .build();
        aggregator.run_with_sources(sources).await
    }

    // One 30 KB replica event must copy a bounded number of bodies even with
    // hundreds of unrelated replicas. The real event and projection path runs.
    #[tokio::test(start_paused = true)]
    async fn replica_convoy_event_work_measurement() {
        let state = AggregatorProjectionState::new();
        let (tx, _) = broadcast::channel(1024);
        let (mut aggregator, _engine) =
            with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), tx).with_hosts([named_host("remote", "remote")]));
        let mut records = Vec::new();
        for index in 0..320 {
            let mut object = convoy_object(&format!("remote-{index}")).await;
            object.spec.instruction = Some("x".repeat(30_000));
            object.status.get_or_insert_with(Default::default).message = Some("progress-00".into());
            records.push(ReadResourceObject {
                object,
                provenance: ResourceProvenance::Replica {
                    origin_root: flotilla_protocol::NodeId::new("remote"),
                    last_synced_at: flotilla_resources::clock::now(),
                },
            });
        }
        aggregator.replace_replica_convoys(records.clone()).await;
        let before = aggregator.copied_convoys.load(std::sync::atomic::Ordering::Relaxed);
        let summarized = aggregator.summarized_convoys.load(std::sync::atomic::Ordering::Relaxed);
        for index in 0..20 {
            let mut event = records[0].clone();
            event.object.status.as_mut().unwrap().message = Some(format!("progress-{index:02}"));
            aggregator.apply_replica_convoy_event(ReadWatchEvent::Modified(event)).await;
        }
        let result = state.result_set().await;
        let rows = result.rows.as_convoys().unwrap();
        assert_eq!(rows.len(), 320);
        assert!(rows.iter().find(|row| row.resource.name == "remote-0").unwrap().message.as_ref().unwrap().ends_with("19"));
        let copied = aggregator.copied_convoys.load(std::sync::atomic::Ordering::Relaxed) - before;
        eprintln!("replica aggregator: bodies/event={}", copied / 20);
        assert_eq!(copied, 0, "ordinary events share previous/current bodies");
        assert_eq!(
            aggregator.summarized_convoys.load(std::sync::atomic::Ordering::Relaxed) - summarized,
            20,
            "summarize only the event key"
        );
    }

    // Behaviour: rows from an origin no Host names wait for one, and progress meanwhile projects
    // nothing. The Host naming it projects them with their latest state, and later progress
    // events return to one-key work.
    #[tokio::test(start_paused = true)]
    async fn rows_from_an_origin_appear_once_a_host_names_it() {
        let state = AggregatorProjectionState::new();
        let (tx, _) = broadcast::channel(32);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), tx));
        let origin = flotilla_protocol::NodeId::new("first-root");
        let mut first = ReadResourceObject {
            object: convoy_with_vessel("buffered").await,
            provenance: ResourceProvenance::Replica { origin_root: origin.clone(), last_synced_at: flotilla_resources::clock::now() },
        };
        aggregator.replace_replica_convoys(vec![first.clone()]).await;
        assert!(state.result_set().await.rows.as_convoys().unwrap().is_empty());
        let copied = aggregator.copied_convoys.load(Ordering::Relaxed);
        first.object.status.as_mut().unwrap().work.get_mut("implement").unwrap().phase = ResourceWorkPhase::Running;
        for _ in 0..3 {
            aggregator.apply_replica_convoy_event(ReadWatchEvent::Modified(first.clone())).await;
        }
        assert_eq!(aggregator.copied_convoys.load(Ordering::Relaxed), copied);

        let host = ReadResourceObject {
            object: named_host("first-root", "first-host"),
            provenance: ResourceProvenance::Replica { origin_root: origin, last_synced_at: flotilla_resources::clock::now() },
        };
        assert!(aggregator.apply_host_event(ReadWatchEvent::Added(host)), "a Host naming a node changes the hosts");
        aggregator.hosts_changed().await.expect("rows projected");
        let result = state.result_set().await;
        let rows = result.rows.as_convoys().unwrap();
        let buffered = rows.iter().find(|row| row.resource.name == "buffered").expect("the buffered row");
        assert_eq!(buffered.resource.host, Some(HostName::new("first-host")));
        assert_eq!(buffered.vessels[0].phase, WorkPhase::Running, "the latest state, not the first buffered one");

        let copied = aggregator.copied_convoys.load(Ordering::Relaxed);
        let summarized = aggregator.summarized_convoys.load(Ordering::Relaxed);
        let mut changed = first;
        changed.object.status.as_mut().unwrap().work.get_mut("implement").unwrap().phase = ResourceWorkPhase::Failed;
        aggregator.apply_replica_convoy_event(ReadWatchEvent::Modified(changed)).await;
        assert_eq!(aggregator.copied_convoys.load(Ordering::Relaxed), copied);
        assert_eq!(aggregator.summarized_convoys.load(Ordering::Relaxed), summarized + 1);
        let result = state.result_set().await;
        assert_eq!(
            result.rows.as_convoys().unwrap().iter().find(|row| row.resource.name == "buffered").unwrap().vessels[0].phase,
            WorkPhase::Failed,
            "same-key events refresh changed nested child state"
        );
    }

    async fn convoy_object(name: &str) -> ResourceObject<Convoy> {
        stored(
            InputMeta::builder().name(name.to_string()).build(),
            ConvoySpec::builder().workflow_ref("scratch".to_string()).project_ref("flotilla".to_string()).build(),
            None,
        )
    }

    async fn project_object(name: &str) -> ResourceObject<Project> {
        stored(InputMeta::builder().name(name.to_string()).build(), project_spec(name), None)
    }

    fn project_spec(name: &str) -> ProjectSpec {
        ProjectSpec::builder().display_name(name.to_string()).default_workflow_ref("scratch".to_string()).repositories(Vec::new()).build()
    }

    async fn convoy_with_branch(name: &str) -> ResourceObject<Convoy> {
        stored(
            InputMeta::builder().name(name.to_string()).build(),
            ConvoySpec::builder()
                .workflow_ref("scratch".to_string())
                .project_ref("flotilla".to_string())
                .r#ref("feat/convoy".to_string())
                .repositories(vec![ConvoyRepositorySpec::builder()
                    .url("https://github.com/flotilla-org/flotilla".to_string())
                    .repo_ref(RepositoryKey("repo_flotilla".into()))
                    .source_ref("main".to_string())
                    .target_ref("main".to_string())
                    .workspace_slug("flotilla".to_string())
                    .subpaths(Vec::new())
                    .build()])
                .build(),
            None,
        )
    }

    pub(super) async fn convoy_with_vessel(name: &str) -> ResourceObject<Convoy> {
        let status = ConvoyStatus {
            phase: ResourceConvoyPhase::Active,
            workflow_snapshot: Some(WorkflowSnapshot {
                cascade: None,
                stall_nudges: Default::default(),
                supervision: None,
                exit: None,
                turn_delivery: Default::default(),
                vessels: vec![VesselRequirement::builder().name("implement".to_string()).crew(Vec::new()).build()],
            }),
            work: BTreeMap::from([("implement".to_string(), WorkState::builder().phase(ResourceWorkPhase::Ready).build())]),
            ..Default::default()
        };
        stored(
            InputMeta::builder().name(name.to_string()).build(),
            ConvoySpec::builder().workflow_ref("scratch".to_string()).project_ref("flotilla".to_string()).build(),
            Some(status),
        )
    }

    /// Work `work`'s launch in `convoy` at this home, being realised.
    fn vessel_read(convoy: &str, work: &str) -> VesselRead {
        let launch = VesselRecord {
            name: format!("{convoy}-{work}#1"),
            home: OWN_HOME.into(),
            convoy: convoy.into(),
            convoy_home: OWN_HOME.into(),
            launch_of: format!("{convoy}-{work}"),
            host: "local".into(),
            requested_at: flotilla_store_testkit::fixed_now(),
            since: flotilla_store_testkit::fixed_now(),
            reading: LifecycleReading::InProgress,
            realisation: Some(LeaseRealisation::HostDirect),
        };
        VesselRead {
            launch,
            here: true,
            convoy: None,
            convoy_over: false,
            phase: VesselPhase::Provisioning,
            interrupted: BTreeMap::new(),
            message: None,
            environment: None,
            checkouts: BTreeMap::new(),
            degraded: BTreeMap::new(),
            limits: None,
        }
    }

    /// `vessel` as another home holds it.
    fn vessel_at(home: &str, mut vessel: VesselRead) -> VesselRead {
        vessel.launch.home = home.into();
        vessel.here = false;
        vessel
    }

    /// Running session `name` at this home, held for no vessel; its AgentSession is named by its launch.
    fn session_read(name: &str) -> TerminalRead {
        let launch = TerminalRecord {
            name: test_launch(name),
            home: OWN_HOME.into(),
            environment: "local".into(),
            environment_home: OWN_HOME.into(),
            vessel: None,
            role: "observer".into(),
            pool: "cleat".into(),
            cwd: "/repo".into(),
            env: BTreeMap::new(),
            source: TerminalLaunchSource::Tool { command: "bash".into() },
            requested_at: flotilla_store_testkit::fixed_now(),
            since: flotilla_store_testkit::fixed_now(),
            reading: LifecycleReading::Ready { identity: name.into() },
            facts: Some(TerminalLaunchFacts { endpoint: Some(("/run/cleat".into(), "default".into())), agent: None, build_jobs: None }),
            agent_session: Some(test_launch(name)),
        };
        TerminalRead { launch, here: true, holder: None, observation: TerminalObservation::default(), environment_unavailable: None }
    }

    /// Running session `name` of `role` in work `work` of `convoy`, at this home.
    fn crew_session(name: &str, role: &str, convoy: &str, work: &str) -> TerminalRead {
        let mut session = session_read(name);
        let holder = vessel_read(convoy, work).launch;
        session.launch.role = role.into();
        session.launch.vessel = Some(holder.name.clone());
        session.holder = Some(holder);
        session
    }

    /// `session` as another home holds it.
    fn session_at(home: &str, mut session: TerminalRead) -> TerminalRead {
        session.launch.home = home.into();
        session.here = false;
        if let Some(holder) = &mut session.holder {
            holder.home = home.into();
        }
        session
    }

    /// `aggregator` reads `vessels` and `sessions` as all the crews there are of their convoys, and
    /// projects them.
    async fn read_crews(aggregator: &mut Aggregator, vessels: Vec<VesselRead>, sessions: Vec<TerminalRead>) {
        let convoys: BTreeSet<String> = vessels
            .iter()
            .map(|vessel| vessel.launch.convoy.clone())
            .chain(sessions.iter().filter_map(|session| session.convoy().map(str::to_owned)))
            .collect();
        aggregator.crews.replace_convoys(&convoys, vessels, sessions);
        aggregator.project_crews(convoys).await;
    }

    // The catalogue keeps a repository while any home holds a copy of it: it is listed from
    // another home's copy alone, and goes only when the last copy does.
    #[tokio::test(start_paused = true)]
    async fn repository_catalog_reads_replicas_and_retains_other_origins_after_deletion() {
        let repository = repository_object("https://github.com/flotilla-org/remote-only").await;
        let key = repository.spec.key();
        let local = ReadResourceObject { object: repository.clone(), provenance: ResourceProvenance::Local };
        let replica = ReadResourceObject {
            object: repository,
            provenance: ResourceProvenance::Replica {
                origin_root: flotilla_protocol::NodeId::new("feta-root"),
                last_synced_at: flotilla_resources::clock::now(),
            },
        };
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let mut aggregator = Aggregator::new(state, HostName::new("kiwi"), event_tx);
        let _events = aggregator.recover_repository_watch(&Listing(vec![replica.clone()])).await.expect("merge-view watch");
        assert!(aggregator.repository_labels().contains_key(&key), "replica-only repositories appear in the catalogue");

        aggregator.apply_repository_read_event(ReadWatchEvent::Added(local.clone())).await;
        aggregator.apply_repository_read_event(ReadWatchEvent::Deleted(replica.clone())).await;
        assert!(aggregator.repository_labels().contains_key(&key), "removing a replica retains the local observation");

        aggregator.apply_repository_read_event(ReadWatchEvent::Added(replica.clone())).await;
        aggregator.apply_repository_read_event(ReadWatchEvent::Deleted(local)).await;
        assert!(aggregator.repository_labels().contains_key(&key), "removing the local observation retains the replica");

        aggregator.apply_repository_read_event(ReadWatchEvent::Deleted(replica)).await;
        assert!(!aggregator.repository_labels().contains_key(&key));
    }

    /// A source listing the given copies, every home's, and then no change.
    struct Listing(Vec<ReadResourceObject<Repository>>);

    #[async_trait]
    impl AggregatorReplicaWatchSource<Repository> for Listing {
        async fn list_and_watch(
            &self,
        ) -> Result<(ReadResourceList<Repository>, BoxStream<'static, Result<ReadWatchEvent<Repository>, ResourceError>>), ResourceError>
        {
            Ok((ReadResourceList { items: self.0.clone() }, stream::pending().boxed()))
        }
    }

    async fn repository_object(url: &str) -> ResourceObject<Repository> {
        let spec = RepositorySpec::remote(url).expect("valid repository URL");
        stored(InputMeta::builder().name(spec.key().to_string()).build(), spec, None)
    }

    /// Launch `#1` of `checkout`, adopted by the engine at `home` and ready.
    fn adopted_record(home: &str, checkout: &ResourceObject<Checkout>) -> flotilla_resources::checkout_records::CheckoutLaunch {
        flotilla_resources::checkout_records::CheckoutLaunch {
            name: format!("{}#1", checkout.metadata.name),
            home: home.to_owned(),
            spec: checkout.spec.clone(),
            holder: None,
            requested_at: chrono::DateTime::UNIX_EPOCH,
            reading: flotilla_protocol::LifecycleReading::Ready { identity: String::new() },
            degraded: None,
            waiting: None,
            integration: (),
        }
    }

    /// Holds `records` as the engine's adopted checkouts, `home` being this one, as a checkout
    /// change rereads them.
    async fn hold_engine_checkouts(
        aggregator: &mut Aggregator,
        home: &str,
        records: Vec<flotilla_resources::checkout_records::CheckoutLaunch>,
    ) {
        aggregator.engine_checkout_home = Some(home.to_owned());
        aggregator.engine_checkouts = records;
        aggregator.refresh_origin_hosts();
        aggregator.rebuild_checkout_rows().await.expect("checkout rows");
    }

    /// Holds `checkouts` as this host's discovered checkouts in `flotilla`, as a refresh replaces them.
    async fn discover_checkouts(aggregator: &mut Aggregator, checkouts: &[ResourceObject<Checkout>]) {
        aggregator.discovered_namespace = "flotilla".to_owned();
        let mut found = BTreeMap::<RepositoryKey, Vec<DiscoveredCheckout>>::new();
        for checkout in checkouts {
            let CheckoutSpec::Observed(spec) = &checkout.spec else { panic!("a discovered checkout is observed") };
            found.entry(spec.repo_ref.clone()).or_default().push(DiscoveredCheckout {
                name: checkout.metadata.name.clone(),
                repo_slug: spec.repo_ref.to_string(),
                spec: spec.clone(),
            });
        }
        for (repository, found) in found {
            aggregator.discovered_checkouts.replace(&repository, found);
        }
        aggregator.discovered_checkouts_changed().await.expect("checkout rows");
    }

    async fn checkout_object(name: &str, path: &str, repo_ref: RepositoryKey) -> ResourceObject<Checkout> {
        stored(
            InputMeta::builder().name(name.to_string()).build(),
            CheckoutSpec::Observed(ObservedCheckoutSpec {
                r#ref: "main".to_string(),
                path: path.to_string(),
                repo_ref,
                host_ref: "local".to_string(),
                is_main: true,
            }),
            None,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn convoy_projection_presents_role_identity_instead_of_record_name() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(1);
        let aggregator = Aggregator::new(state, HostName::new("local"), event_tx);
        let mut convoy = convoy_with_branch("convoy-0123456789abcdef").await;
        convoy.spec.role = "governor".to_string();
        convoy.spec.generation = 3;
        convoy.spec.project_ref = "andamento".to_string();
        let reference = ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", "convoy-0123456789abcdef");

        let row = aggregator.summarize(&reference, HostName::new("local"), &convoy);

        assert_eq!(row.name, "governor");
        assert_eq!(row.generation, 3);
        assert_eq!(row.project_ref, "andamento");
        assert_eq!(row.resource.name, "convoy-0123456789abcdef");
    }

    #[tokio::test(start_paused = true)]
    async fn convoy_repo_fact_comes_from_single_repository_knowledge() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(1);
        let mut aggregator = Aggregator::new(state, HostName::new("local"), event_tx);
        let repository = repository_object("https://github.com/flotilla-org/flotilla").await;
        let repository_key = repository.spec.key();
        aggregator.apply_repository_event(WatchEvent::Added(repository)).await;
        let mut convoy = convoy_with_branch("dialect").await;
        convoy.spec.repositories[0].repo_ref = repository_key;
        let reference = ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", "dialect");

        let row = aggregator.summarize(&reference, HostName::new("local"), &convoy);

        assert_eq!(row.repo, Some(flotilla_protocol::RepoKey("flotilla-org/flotilla".to_string())));
    }

    #[tokio::test(start_paused = true)]
    async fn checkout_for_missing_convoy_is_an_attention_condition() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(1);
        let mut aggregator = Aggregator::new(state.clone(), HostName::new("local"), event_tx);
        let repository = repository_object("https://github.com/flotilla-org/flotilla").await;
        let checkout = checkout_object("orphan", "/work/orphan", repository.spec.key()).await;
        aggregator.apply_repository_event(WatchEvent::Added(repository)).await;

        // The engine adopted it for a convoy launch this host does not know.
        let mut record = adopted_record("local-home", &checkout);
        record.holder = Some(flotilla_resources::checkout_records::CheckoutHolder::Convoy("missing-convoy#1".to_owned()));
        aggregator.engine_namespace = "flotilla".to_owned();
        hold_engine_checkouts(&mut aggregator, "local-home", vec![record]).await;

        let result = state.result_set_for(&QueryId::Checkouts { scope: None }).await.expect("checkout result set");
        let row = &result.rows.as_checkouts().expect("checkout rows")[0];
        assert!(row.needs_attention);
        assert!(
            row.attention_reason.as_deref().is_some_and(|reason| reason.contains("orphan") && reason.contains("missing-convoy")),
            "attention must identify the checkout and missing convoy: {:?}",
            row.attention_reason
        );

        let convoy = convoy_object("missing-convoy").await;
        aggregator.apply_convoy_event(WatchEvent::Added(convoy.clone())).await;

        let result = state.result_set_for(&QueryId::Checkouts { scope: None }).await.expect("checkout result set after convoy appears");
        let row = &result.rows.as_checkouts().expect("checkout rows")[0];
        assert!(!row.needs_attention);
        assert_eq!(row.attention_reason, None);

        let mut deleting_convoy = convoy;
        deleting_convoy.metadata.deletion_timestamp = Some(flotilla_resources::clock::now());
        aggregator.apply_convoy_event(WatchEvent::Modified(deleting_convoy)).await;

        let result = state.result_set_for(&QueryId::Checkouts { scope: None }).await.expect("checkout result set during convoy teardown");
        let row = &result.rows.as_checkouts().expect("checkout rows")[0];
        assert!(!row.needs_attention, "a checkout is not orphaned while its convoy is soft-deleting");
        assert_eq!(row.attention_reason, None);
    }

    #[tokio::test(start_paused = true)]
    async fn failed_convoy_remains_projected_until_reaping_finishes() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(1);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        let mut convoy = convoy_object("failed-convoy").await;
        convoy.status = Some(ConvoyStatus {
            phase: ResourceConvoyPhase::Failed,
            message: Some("acceptance criteria not met".to_string()),
            ..Default::default()
        });
        aggregator.apply_convoy_event(WatchEvent::Added(convoy.clone())).await;

        convoy.metadata.deletion_timestamp = Some(flotilla_resources::clock::now());
        aggregator.apply_convoy_event(WatchEvent::Modified(convoy.clone())).await;

        let result = state.result_set().await;
        let rows = result.rows.as_convoys().expect("convoy rows");
        assert!(
            matches!(rows, [row] if row.name == "failed-convoy" && row.phase == Some(ConvoyPhase::Failed)),
            "a terminal convoy must remain visible while its finalizers reap child resources: {rows:?}"
        );

        aggregator.apply_convoy_event(WatchEvent::Deleted(convoy)).await;

        let result = state.result_set().await;
        assert!(result.rows.as_convoys().expect("convoy rows").is_empty(), "a reaped convoy must leave the projection");
    }

    #[tokio::test(start_paused = true)]
    async fn reclaim_refusal_attention_marks_convoy_for_attention_with_reason() {
        let state = AggregatorProjectionState::new();
        let (event_tx, mut event_rx) = broadcast::channel(8);
        let attentions = Arc::new(SetAttentions::default());
        let (mut aggregator, _engine) = with_convoy_engine(
            Aggregator::new(state.clone(), HostName::new("local"), event_tx).with_attentions(attentions.clone(), "flotilla"),
        );
        let convoy = convoy_object("stuck-reclaim").await;
        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;
        let awareness_query =
            QueryId::Awareness { scope: None, grouping: flotilla_protocol::AwarenessGrouping::Convoy, limit: Default::default() };
        state.replace_subscriber(Uuid::new_v4(), &[flotilla_protocol::QueryCursor { query: awareness_query.clone(), since: None }]);
        let reason = "checkout checkout-orphan: Pushed=False (1 unpushed commit)";
        attentions.set(vec![open_attention(Sender::Teardown, AttentionSubject::convoy("stuck-reclaim"), reason)]);
        aggregator.refresh_attentions().await;

        timeout(Duration::from_secs(1), async {
            loop {
                let event = event_rx.recv().await.expect("aggregator event");
                if matches!(event, DaemonEvent::ResultSet(result_set) if result_set.query() == awareness_query) {
                    break;
                }
            }
        })
        .await
        .expect("reclaim refusal demand should publish fleet awareness");

        let result = state.result_set().await;
        let row = &result.rows.as_convoys().expect("convoy rows")[0];
        assert!(row.surface_state.needs_attention());
        assert_eq!(row.message.as_deref(), Some(reason));
    }

    #[tokio::test(start_paused = true)]
    async fn awareness_repository_groups_exclude_observed_checkouts() {
        // #1758 deliberately removes repository-keyed pseudo-groups created
        // solely from observed checkouts.
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(16);
        let mut aggregator = Aggregator::new(state.clone(), HostName::new("local"), event_tx);
        let repositories = [
            ("flotilla", "/work/flotilla", repository_object("https://github.com/flotilla-org/flotilla").await),
            ("flotilla-widgets", "/work/flotilla-widgets", repository_object("https://github.com/flotilla-org/widgets").await),
            ("acme-widgets", "/work/acme-widgets", repository_object("https://gitlab.com/acme/widgets").await),
        ];

        for (_, _, repository) in &repositories {
            aggregator.apply_repository_event(WatchEvent::Added(repository.clone())).await;
        }
        let mut checkouts = Vec::new();
        for (name, path, repository) in repositories {
            checkouts.push(checkout_object(name, path, repository.spec.key()).await);
        }
        discover_checkouts(&mut aggregator, &checkouts).await;

        let result = state.awareness_result_set(&None, flotilla_protocol::AwarenessGrouping::Project, Default::default()).await;
        assert!(result.rows.as_awareness().expect("awareness rows").is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn fleet_awareness_excludes_other_hosts_checkout_repository_groups() {
        // Other hosts' adopted checkouts' repositories are observation inputs, not real
        // Projects, so they must not create awareness tree nodes.
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(16);
        let named = [named_host("github-host", "github-host"), named_host("gitlab-host", "gitlab-host")];
        let mut aggregator = Aggregator::new(state.clone(), HostName::new("receiver"), event_tx).with_hosts(named);
        let mut adopted = Vec::new();
        for (host, url) in [("github-host", "https://github.com/acme/widgets"), ("gitlab-host", "https://gitlab.com/acme/widgets")] {
            let repository = repository_object(url).await;
            let key = repository.spec.key();
            aggregator.apply_repository_event(WatchEvent::Added(repository)).await;
            adopted.push(adopted_record(host, &checkout_object(host, &format!("/work/{host}"), key).await));
        }
        hold_engine_checkouts(&mut aggregator, "receiver", adopted).await;
        assert_eq!(
            state.result_set_for(&QueryId::Checkouts { scope: None }).await.expect("checkouts").rows.as_checkouts().expect("rows").len(),
            2
        );

        let result = state.awareness_result_set(&None, flotilla_protocol::AwarenessGrouping::Project, Default::default()).await;
        let mut labels = result.rows.as_awareness().expect("awareness rows").iter().map(|node| node.label.as_str()).collect::<Vec<_>>();
        labels.sort_unstable();

        assert!(labels.is_empty());
    }

    // #2775: a burst is one delivery boundary even with many presentation clients.
    #[tokio::test(start_paused = true)]
    async fn convoy_subscription_burst_load_is_coalesced() {
        let state = AggregatorProjectionState::new();
        let queries = (0..32)
            .map(|index| QueryId::Convoys { scope: Some(QueryScope::new("flotilla", format!("project-{index}"))) })
            .collect::<Vec<_>>();
        for _ in 0..2 {
            state.replace_subscriber(
                Uuid::new_v4(),
                &queries.iter().map(|query| flotilla_protocol::QueryCursor { query: query.clone(), since: None }).collect::<Vec<_>>(),
            );
        }
        let mut initial = Vec::new();
        for index in 0..512 {
            let mut convoy = convoy_with_branch(&format!("work-{index}")).await;
            convoy.spec.project_ref = format!("project-{}", index % 32);
            initial.push(convoy);
        }
        let events = (0..100)
            .map(|index| {
                let mut convoy = initial[0].clone();
                convoy.status.get_or_insert_with(Default::default).message = Some(format!("progress-{index}"));
                WatchEvent::Modified(convoy)
            })
            .collect();
        let durable_convoys = ScriptedSource::new(
            vec![ResourceList { items: initial, resource_version: "1".into(), generation: None }],
            vec![Ok(watch_events(events))],
        );
        let (tx, mut rx) = broadcast::channel(1024);
        let (aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), tx));
        let run = run_with_test_sources(aggregator, &durable_convoys);
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => panic!("aggregator stopped: {result:?}"),
            () = async {
                recv_query_event(&mut rx, QueryId::Convoys { scope: None }, "initial load").await;
                for query in &queries { state.result_set_for(query).await.expect("initial scoped snapshot"); }
                let delta = recv_query_event(&mut rx, QueryId::Convoys { scope: None }, "burst delivery").await;
                let DaemonEvent::ResultDelta(delta) = delta else { panic!("burst delta") };
                let QueryChanges::Convoys { changed, .. } = &delta.changes else { panic!("convoy changes") };
                assert_eq!(changed.len(), 1);
                assert_eq!(changed[0].message.as_deref(), Some("progress-99"));
                assert_eq!(delta.seq, 2, "100 updates must produce one projection rebuild");
                let scoped = recv_query_event(&mut rx, queries[0].clone(), "affected scope").await;
                let DaemonEvent::ResultSet(scoped) = scoped else { panic!("scoped snapshot") };
                assert_eq!(scoped.seq, 2);
                assert_eq!(scoped.rows.len(), 16);
            } => {}
        }
    }

    #[tokio::test(start_paused = true)]
    async fn convoy_row_insert_and_removal_update_global_and_scoped_queries() {
        let state = AggregatorProjectionState::new();
        let scoped_query = QueryId::Convoys { scope: Some(QueryScope::new("flotilla", "roadmap")) };
        state.replace_subscriber(Uuid::new_v4(), &[flotilla_protocol::QueryCursor { query: scoped_query.clone(), since: None }]);
        let (event_tx, mut event_rx) = broadcast::channel(8);
        let mut convoy = convoy_with_branch("convoy-a").await;
        convoy.spec.project_ref = "roadmap".into();
        let mut unrelated_convoy = convoy_with_branch("convoy-b").await;
        unrelated_convoy.spec.project_ref = "other".into();
        let mut deleting_convoy = convoy.clone();
        deleting_convoy.metadata.deletion_timestamp = Some(flotilla_resources::clock::now());
        let durable_convoys = ScriptedSource::new(
            vec![empty_list()],
            vec![Ok(WatchStream::new(
                None,
                Box::pin(
                    stream::iter(vec![
                        WatchEvent::Added(convoy),
                        WatchEvent::Added(unrelated_convoy),
                        WatchEvent::Modified(deleting_convoy.clone()),
                        WatchEvent::Deleted(deleting_convoy),
                    ])
                    .then(|event| async move {
                        // Distinct lifecycle observations need separate delivery windows;
                        // an insert and delete inside one burst intentionally coalesce.
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        Ok(event)
                    })
                    .chain(stream::pending()),
                ),
            ))],
        );
        let (aggregator, _engine) = with_convoy_engine(Aggregator::new(state, HostName::new("local"), event_tx));
        let run = run_with_test_sources(aggregator, &durable_convoys);
        tokio::pin!(run);

        tokio::select! {
            result = &mut run => panic!("aggregator stopped before row lifecycle events: {result:?}"),
            () = async {
                let initial = recv_query_event(&mut event_rx, QueryId::Convoys { scope: None }, "initial convoy result set").await;
                let DaemonEvent::ResultSet(initial) = initial else { panic!("expected initial result set") };
                assert!(initial.rows.is_empty());

                let inserted = recv_query_event(&mut event_rx, QueryId::Convoys { scope: None }, "convoy insert delta").await;
                let DaemonEvent::ResultDelta(inserted) = inserted else { panic!("expected insert delta") };
                let QueryChanges::Convoys { changed, removed, .. } = &inserted.changes else { panic!("expected convoy changes") };
                assert_eq!(changed.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), vec!["convoy-a"]);
                assert!(removed.is_empty());

                let scoped = recv_query_event(&mut event_rx, scoped_query.clone(), "scoped convoy insert result set").await;
                let DaemonEvent::ResultSet(scoped) = scoped else { panic!("expected scoped result set") };
                assert_eq!(scoped.rows.as_convoys().expect("scoped convoy rows")[0].name, "convoy-a");

                let unrelated =
                    recv_query_event(&mut event_rx, QueryId::Convoys { scope: None }, "unrelated convoy insert delta").await;
                let DaemonEvent::ResultDelta(unrelated) = unrelated else { panic!("expected unrelated insert delta") };
                let QueryChanges::Convoys { changed, removed, .. } = &unrelated.changes else { panic!("expected convoy changes") };
                assert_eq!(changed.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), vec!["convoy-b"]);
                assert!(removed.is_empty());

                let removed = recv_query_event(&mut event_rx, QueryId::Convoys { scope: None }, "convoy removal delta").await;
                let DaemonEvent::ResultDelta(removed) = removed else { panic!("expected removal delta") };
                let QueryChanges::Convoys { changed, removed, .. } = &removed.changes else { panic!("expected convoy changes") };
                assert!(changed.is_empty());
                assert_eq!(
                    removed.iter().map(|resource| resource.name.as_str()).collect::<Vec<_>>(),
                    vec!["convoy-a"]
                );

                let scoped = recv_query_event(&mut event_rx, scoped_query, "scoped convoy removal result set").await;
                let DaemonEvent::ResultSet(scoped) = scoped else { panic!("expected scoped result set") };
                assert!(scoped.rows.is_empty());
            } => {}
        }
    }

    #[tokio::test(start_paused = true)]
    async fn soft_deleting_convoy_remains_in_rows_and_salience() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(4);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        let now = flotilla_resources::clock::now();
        let mut convoy = convoy_with_work().convoy_phase(ResourceConvoyPhase::Landed).work_phase(ResourceWorkPhase::Complete).call();
        convoy.metadata.deletion_timestamp = Some(now);
        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;

        let session = crew_session("terminal-convoy-a-implement", "observer", "convoy-a", "implement");

        agent_reports(&mut aggregator, None, "terminal-convoy-a-implement", flotilla_protocol::AgentActivity::Idle, now).await;
        read_crews(&mut aggregator, vec![], vec![session]).await;

        let result = state.result_set().await;
        assert_eq!(result.rows.as_convoys().expect("convoy rows")[0].name, "convoy-a");
        assert_eq!(aggregator.salience_facts_at(now).attention[0].activity, flotilla_protocol::AgentActivity::Idle);
    }

    fn convoy_names(rows: &Rows) -> Vec<&str> {
        rows.as_convoys().expect("convoy rows").iter().map(|row| row.name.as_str()).collect()
    }

    async fn recv_query_event(event_rx: &mut broadcast::Receiver<DaemonEvent>, query: QueryId, timeout_message: &str) -> DaemonEvent {
        loop {
            let event = timeout(Duration::from_secs(1), event_rx.recv())
                .await
                .unwrap_or_else(|_| panic!("{timeout_message}"))
                .expect("aggregator event");
            let matches_query = match &event {
                DaemonEvent::ResultSet(result_set) => result_set.query() == query,
                DaemonEvent::ResultDelta(delta) => delta.query() == query,
                _ => false,
            };
            if matches_query {
                return event;
            }
        }
    }

    #[bon::builder]
    fn convoy_with_work(convoy_phase: ResourceConvoyPhase, work_phase: Option<ResourceWorkPhase>) -> ResourceObject<Convoy> {
        let definition = VesselRequirement::builder().name("implement".to_string()).crew(Vec::new()).build();
        let work = work_phase.map(|phase| ("implement".to_string(), WorkState::builder().phase(phase).build())).into_iter().collect();
        ResourceObject {
            metadata: ObjectMeta {
                name: "convoy-a".to_string(),
                namespace: "flotilla".to_string(),
                resource_version: "1".to_string(),
                labels: BTreeMap::new(),
                annotations: BTreeMap::new(),
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: flotilla_resources::clock::now(),
                merge: None,
            },
            spec: ConvoySpec::builder().workflow_ref("scratch".to_string()).project_ref("flotilla".to_string()).build(),
            status: Some(ConvoyStatus {
                phase: convoy_phase,
                workflow_snapshot: Some(WorkflowSnapshot {
                    cascade: None,
                    stall_nudges: Default::default(),
                    supervision: None,
                    exit: None,
                    turn_delivery: Default::default(),
                    vessels: vec![definition],
                }),
                work,
                // Admitted on the engine: its checkouts are held for this launch.
                engine_launch: Some("convoy-a#1".to_string()),
                ..Default::default()
            }),
        }
    }

    async fn create_placement_record<T: Resource>(spec: T::Spec) -> ResourceObject<T> {
        stored(InputMeta::builder().name("actual-kind".into()).build(), spec, None)
    }

    // A vessel's row carries the execution kind of the fulfilment kind its convoy pinned, whichever
    // home holds the vessel and whichever holds that record, and none once the record is gone or two
    // homes other than the vessel's hold one of its name.
    #[tokio::test(start_paused = true)]
    async fn a_vessel_shows_the_execution_kind_its_convoy_pinned() {
        for (realisation, expected) in [
            (FulfilmentRealisation::HostDirect, EnvironmentKind::Direct),
            (FulfilmentRealisation::DockerPerVessel { image: None }, EnvironmentKind::Provisioned),
        ] {
            let spec = flotilla_resources::FulfilmentKindSpec::builder()
                .host_ref("local".into())
                .pool("arbitrary-instance".into())
                .realisation(realisation)
                .build();
            let mut kind = create_placement_record::<FulfilmentKind>(spec).await;
            kind.metadata.name = "pinned".into();
            let replica = |origin: &str| ResourceProvenance::Replica {
                origin_root: flotilla_protocol::NodeId::new(origin),
                last_synced_at: flotilla_store_testkit::fixed_now(),
            };
            for (remote, provenance) in [
                (false, ResourceProvenance::Local),
                (true, ResourceProvenance::Local),
                (true, replica("remote-origin")),
                (false, replica("remote-origin")),
            ] {
                let context = format!("remote={remote}, record={provenance:?}, expected={expected:?}");
                let (events, _) = broadcast::channel(8);
                let mut aggregator = Aggregator::new(AggregatorProjectionState::new(), HostName::new("local"), events);
                aggregator.origin_hosts.insert(flotilla_protocol::NodeId::new("remote-origin"), HostName::new("local"));
                let vessel = vessel_read("convoy-a", "implement");
                aggregator.crews.replace(vec![if remote { vessel_at("remote-origin", vessel) } else { vessel }], Vec::new());
                let mut convoy = convoy_with_vessel("convoy-a").await;
                convoy.spec.placement_policy = Some("pinned".into());
                let status = convoy.status.as_ref().expect("status");
                let definition = status.workflow_snapshot.as_ref().expect("snapshot").vessels[0].clone();
                let reference = ResourceRef::new("flotilla/v1", "Convoy", "flotilla", "convoy-a").on_host(HostName::new("local"));
                let shown = |aggregator: &Aggregator| {
                    aggregator.summarize_vessel(&reference, &convoy, &definition, &Ok(BTreeMap::new())).environment_kind
                };
                assert_eq!(shown(&aggregator), None, "{context}");
                let record = ReadResourceObject { object: kind.clone(), provenance };
                apply_readiness_event(&mut aggregator.fulfilment_kinds, ReadWatchEvent::Added(record.clone()));
                assert_eq!(shown(&aggregator), Some(expected), "{context}");
                apply_readiness_event(&mut aggregator.fulfilment_kinds, ReadWatchEvent::Deleted(record));
                assert_eq!(shown(&aggregator), None, "{context}");
                for origin in ["other-a", "other-b"] {
                    let record = ReadResourceObject { object: kind.clone(), provenance: replica(origin) };
                    apply_readiness_event(&mut aggregator.fulfilment_kinds, ReadWatchEvent::Added(record));
                }
                assert_eq!(shown(&aggregator), None, "{context}: either could be the one pinned");
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn landing_reason_only_describes_landing_phases() {
        for phase in [ResourceConvoyPhase::Active, ResourceConvoyPhase::Landing, ResourceConvoyPhase::Landed] {
            let mut convoy = convoy_with_work().convoy_phase(phase).call();
            convoy.status.as_mut().expect("status").landing_entry = Some(flotilla_resources::LandingEntry {
                entered_at: flotilla_resources::clock::now(),
                claims: vec![flotilla_resources::LandingClaim::builder()
                    .vessel("work".into())
                    .role("coder".into())
                    .completed_while_crew_active(false)
                    .build()],
                event_emitted: true,
            });
            let state = AggregatorProjectionState::new();
            let (tx, _rx) = broadcast::channel(1);
            let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), tx));
            aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;
            let result = state.result_set().await;
            let reason = &result.rows.as_convoys().expect("convoys")[0].landing_reason;
            assert_eq!(reason.is_some(), matches!(phase, ResourceConvoyPhase::Landing | ResourceConvoyPhase::Landed));
            if let Some(reason) = reason {
                assert!(reason.ends_with(": coder complete"));
            }
        }
    }

    /// The decision admission freezes on a convoy it places on `host`.
    fn placed_on(host: &str) -> flotilla_protocol::PlacementDecision {
        flotilla_protocol::PlacementDecision::builder()
            .kind("placement".into())
            .target_host(flotilla_protocol::PlacementTargetHost {
                reference: flotilla_protocol::CanonicalHostId::resolved(host),
                display_name: host.into(),
            })
            .build()
    }

    async fn emitted_vessel(convoy: ResourceObject<Convoy>) -> VesselRow {
        let state = AggregatorProjectionState::new();
        let (tx, mut rx) = broadcast::channel(1);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state, HostName::new("local"), tx));

        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;

        let DaemonEvent::ResultSet(result_set) = rx.recv().await.expect("initial result set") else {
            panic!("expected result set");
        };
        let rows = result_set.rows.as_convoys().expect("convoy rows");
        let convoy = rows.first().expect("convoy row");
        convoy.vessels.first().expect("vessel row").clone()
    }

    // Environment loss is recoverable and blocked, never provisioning or failed.
    // Both a local and another home's vessel show the cause before the convoy's
    // asynchronous work roll-up has caught up.
    #[test]
    fn lost_vessel_readiness_is_recoverable_and_explains_the_cause() {
        for remote in [false, true] {
            for phase in [ResourceWorkPhase::Running, ResourceWorkPhase::Interrupted] {
                let convoy = convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).work_phase(phase).call();
                let (events, _) = broadcast::channel(128);
                let mut aggregator = Aggregator::new(AggregatorProjectionState::new(), HostName::new("kiwi"), events);
                aggregator.origin_hosts.insert(flotilla_protocol::NodeId::new("remote-origin"), HostName::new("kiwi"));
                let reason = "lost, recoverable: container gone; rehydration is not available yet (#2872)";
                let mut vessel = vessel_read(&convoy.metadata.name, "implement");
                vessel.launch.reading = LifecycleReading::Lost { reason: Some(reason.into()) };
                vessel.phase = VesselPhase::Lost;
                aggregator.crews.replace(vec![if remote { vessel_at("remote-origin", vessel) } else { vessel }], Vec::new());
                let status = convoy.status.as_ref().expect("status");
                let definition = &status.workflow_snapshot.as_ref().expect("snapshot").vessels[0];
                let reference =
                    ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", &convoy.metadata.name).on_host(HostName::new("kiwi"));
                let row = aggregator.summarize_vessel(&reference, &convoy, definition, &Ok(BTreeMap::new()));
                assert_eq!(row.readiness.state, ReadinessState::Blocked);
                assert_eq!(row.readiness.blockers[0].phase, "Lost");
                assert_eq!(row.readiness.blockers[0].reason, reason);
                assert_eq!(row.surface_state, SurfaceState::NeedsYou);
                assert_eq!(row.message.as_deref(), Some(reason));
            }
        }
    }

    // #1961: live checkout evidence distinguishes waiting, blocked retries and
    // confirmed failure. Recovery and replayed updates must clear old reasons.
    #[hegel::test]
    fn provisioning_readiness_tracks_current_checkout_evidence(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Includes ordinary tasks and standing governors, repeats, failure,
        // retry, success, empty status and deletion, in arbitrary order.
        let governor = tc.draw(gs::booleans());
        let remote = tc.draw(gs::booleans());
        let operations = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(10)))
            .map(|_| tc.draw(gs::integers::<usize>().min_value(0).max_value(6)))
            .collect::<Vec<_>>();
        tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime").block_on(async {
            let mut convoy = convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).work_phase(ResourceWorkPhase::Ready).call();
            if governor {
                convoy.spec.role = "governor".into();
            }
            let (events, _) = broadcast::channel(128);
            let reads = Arc::new(ScriptedReadings::default());
            let mut aggregator =
                Aggregator::new(AggregatorProjectionState::new(), HostName::new("kiwi"), events).with_lifecycle_reads(reads.clone());
            let host = HostName::new(if remote { "feta" } else { "kiwi" });
            if remote {
                aggregator.origin_hosts.insert(flotilla_protocol::NodeId::new("remote-origin"), host.clone());
            }
            convoy.status.as_mut().expect("status").placement_decision = Some(placed_on(host.as_str()));
            let home = if remote { "remote-origin" } else { OWN_HOME };
            // A worktree the engine holds for the convoy at the vessel's home: its clone's retries
            // are the engine's reading of the clone, read at the checkout's home whether the
            // checkout is local or replicated (#3108).
            let spec = CheckoutSpec::Worktree(
                flotilla_resources::CheckoutWorktreeSpec::builder()
                    .repo_ref(RepositoryKey("repo".into()))
                    .env_ref("local".into())
                    .r#ref("main".into())
                    .target_path("/work/ops".into())
                    .clone_ref("ops-clone".into())
                    .build(),
            );
            reads.checkouts.lock().expect("checkouts").insert("checkout-a".into(), (home.into(), spec));
            let reference =
                ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", &convoy.metadata.name).on_host(HostName::new("kiwi"));
            for op in operations.into_iter().chain([1, 3, 6]) {
                let expected = match op {
                    0 => ReadinessState::Provisioning,
                    1 => ReadinessState::Blocked,
                    2 => ReadinessState::Failed,
                    3 | 6 => ReadinessState::Ready,
                    _ => ReadinessState::Provisioning,
                };
                let cause = "Forgejo authentication refused".to_owned();
                // The checkout's own reading: given up with the cause, realised, or still being
                // made; deleted (5) it is held no more.
                let checkout = match op {
                    2 => Some(LifecycleReading::GaveUp { cause: cause.clone() }),
                    3 | 6 => Some(LifecycleReading::Ready { identity: "/work/ops".into() }),
                    5 => None,
                    _ => Some(LifecycleReading::InProgress),
                };
                reads.set(crate::ports::ProvisioningKind::Checkout, "checkout-a", checkout);
                let reading = match op {
                    1 | 6 => Some(LifecycleReading::Retrying { failures: 1, next: flotilla_store_testkit::fixed_now(), cause }),
                    2 => Some(LifecycleReading::GaveUp { cause }),
                    3 => Some(LifecycleReading::Ready { identity: "/work/ops".into() }),
                    4 => None,
                    _ => Some(LifecycleReading::InProgress),
                };
                reads.set(crate::ports::ProvisioningKind::Clone, "ops-clone", reading);
                let mut vessel = vessel_read(&convoy.metadata.name, "implement");
                let mut sessions = Vec::new();
                if op == 3 || op == 6 {
                    vessel.phase = VesselPhase::Ready;
                    vessel.launch.reading = LifecycleReading::Ready { identity: "env".into() };
                    sessions.push(crew_session("terminal-ops-coder", "coder", &convoy.metadata.name, "implement"));
                }
                if remote {
                    vessel = vessel_at(home, vessel);
                    sessions = sessions.into_iter().map(|session| session_at(home, session)).collect();
                }
                aggregator.crews.replace(vec![vessel], sessions);
                aggregator.read_engine_checkouts();
                let row = aggregator.summarize(&reference, HostName::new("local"), &convoy);
                assert_eq!(row.phase, Some(ConvoyPhase::Active), "readiness must not rewrite lifecycle");
                assert_eq!(row.readiness().state, expected, "operation {op}");
                if op == 1 || op == 2 {
                    assert!(row.readiness().explanation().contains("Forgejo authentication refused"));
                    assert!(row.vessels[0].materialize.is_none());
                }
                if op == 3 || op == 6 {
                    assert!(row.readiness().blockers.is_empty(), "recovery clears all blockers");
                    assert_eq!(row.vessels[0].materialize.as_deref(), Some("terminal-ops-coder"));
                }
            }
        });
    }

    /// Readings scripted per resource, recording each keyed read: the kind, name and origin.
    #[derive(Default)]
    struct ScriptedReadings {
        errors: std::sync::Mutex<HashMap<(crate::ports::ProvisioningKind, String), String>>,
        readings: std::sync::Mutex<HashMap<(crate::ports::ProvisioningKind, String), flotilla_protocol::LifecycleReading>>,
        reads: std::sync::Mutex<Vec<(crate::ports::ProvisioningKind, String, Option<String>)>>,
        /// The home and spec of each checkout the engine holds: its reading is scripted as a
        /// [`crate::ports::ProvisioningKind::Checkout`] reading.
        checkouts: std::sync::Mutex<BTreeMap<String, (String, CheckoutSpec)>>,
    }

    impl ScriptedReadings {
        fn set(&self, kind: crate::ports::ProvisioningKind, name: &str, reading: Option<flotilla_protocol::LifecycleReading>) {
            let mut readings = self.readings.lock().expect("script");
            match reading {
                Some(reading) => readings.insert((kind, name.to_owned()), reading),
                None => readings.remove(&(kind, name.to_owned())),
            };
        }
    }

    impl crate::ports::LifecycleReads for ScriptedReadings {
        fn home(&self) -> Result<&str, String> {
            Err("scripted readings read no engine".into())
        }
        fn joins(&self) -> Result<&flotilla_resources::held_joins::HeldJoins, String> {
            Err("scripted readings read no engine".into())
        }
        fn reading(
            &self,
            kind: crate::ports::ProvisioningKind,
            name: &str,
            origin: Option<&str>,
        ) -> Option<flotilla_protocol::LifecycleReading> {
            self.reads.lock().expect("reads").push((kind, name.to_owned(), origin.map(str::to_owned)));
            self.readings.lock().expect("script").get(&(kind, name.to_owned())).cloned()
        }
        fn try_reading(
            &self,
            kind: crate::ports::ProvisioningKind,
            name: &str,
            origin: Option<&str>,
        ) -> Result<Option<flotilla_protocol::LifecycleReading>, String> {
            // Fault injection at the keyed storage read boundary.
            match self.errors.lock().expect("errors").get(&(kind, name.to_owned())).cloned() {
                Some(error) => Err(error),
                None => Ok(self.reading(kind, name, origin)),
            }
        }
        fn clones(&self) -> Result<&dyn flotilla_resources::clone_records::CloneRecords, String> {
            Ok(self)
        }
        fn checkouts(&self) -> Result<&dyn flotilla_resources::checkout_records::CheckoutRecords, String> {
            Ok(self)
        }
    }

    /// The checkouts held for the convoys the fixtures make (launch `convoy-a#1`): each scripted
    /// checkout with a reading, as its first launch at its home. A scripted read error fails the
    /// whole read.
    impl flotilla_resources::checkout_records::CheckoutRecords for ScriptedReadings {
        fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode> {
            Vec::new()
        }

        fn get(&self, _: &str, _: Option<&str>) -> Result<Option<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            Err("readiness reads checkouts by holder".into())
        }
        fn held(
            &self,
            holder: &flotilla_resources::checkout_records::CheckoutHolder,
        ) -> Result<Vec<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            let held = self.launches(flotilla_resources::checkout_records::Launches::Held(holder))?;
            Ok(held.into_iter().map(|launch| launch.with_integration(None)).collect())
        }
        fn launches(
            &self,
            which: flotilla_resources::checkout_records::Launches<'_>,
        ) -> Result<Vec<flotilla_resources::checkout_records::CheckoutLaunch>, String> {
            use crate::ports::{LifecycleReads as _, ProvisioningKind};
            use flotilla_resources::checkout_records::Launches;
            match which {
                Launches::Held(_) | Launches::Every => {}
                Launches::Here => return Ok(Vec::new()),
                Launches::Named { .. } => return Err("readiness reads checkouts by holder".into()),
            }
            let checkouts = self.checkouts.lock().expect("checkouts").clone();
            let mut held = Vec::new();
            for (name, (home, spec)) in checkouts {
                if let Some(reading) = self.try_reading(ProvisioningKind::Checkout, &name, Some(&home))? {
                    held.push(flotilla_resources::checkout_records::CheckoutLaunch {
                        name: format!("{name}#1"),
                        home,
                        spec,
                        holder: Some(flotilla_resources::checkout_records::CheckoutHolder::Convoy("convoy-a#1".into())),
                        requested_at: chrono::DateTime::UNIX_EPOCH,
                        reading,
                        degraded: None,
                        waiting: None,
                        integration: (),
                    });
                }
            }
            Ok(held)
        }
        fn of_repository(&self, _: &RepositoryKey) -> Result<Vec<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            Ok(Vec::new())
        }
        fn in_environment(&self, _: &str, _: Option<&str>) -> Result<Vec<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            Ok(Vec::new())
        }
        fn here(&self) -> Result<Vec<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            Ok(Vec::new())
        }
        fn home(&self) -> &str {
            "home"
        }
        fn every(&self) -> Result<Vec<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            self.held(&flotilla_resources::checkout_records::CheckoutHolder::Convoy(String::new()))
        }
        fn request(
            &self,
            _: &str,
            _: &CheckoutSpec,
            _: Option<&flotilla_resources::checkout_records::CheckoutHolder>,
        ) -> Result<String, String> {
            Err("readiness requests no checkout".into())
        }
        fn inspected(&self, _: &str, _: flotilla_resources::checkout_records::Inspection) -> Result<bool, String> {
            Err("readiness inspects no checkout".into())
        }
        fn inspection_failed(&self, _: &str) -> Result<(), String> {
            Err("readiness inspects no checkout".into())
        }
    }

    /// Clones read by key from the same script as [`crate::ports::ProvisioningKind::Clone`].
    impl flotilla_resources::clone_records::CloneRecords for ScriptedReadings {
        fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode> {
            Vec::new()
        }

        fn get(&self, name: &str, home: Option<&str>) -> Result<Option<flotilla_resources::clone_records::CloneRecord>, String> {
            use crate::ports::LifecycleReads as _;
            let reading = self.try_reading(crate::ports::ProvisioningKind::Clone, name, home)?;
            Ok(reading.map(|reading| flotilla_resources::clone_records::CloneRecord {
                name: format!("{name}#1"),
                home: home.unwrap_or("kiwi").to_owned(),
                spec: flotilla_resources::CloneSpec::builder()
                    .repo_ref(RepositoryKey("repo".into()))
                    .url("https://forgejo.test/ops".into())
                    .env_ref("local".into())
                    .path("/work/ops".into())
                    .build(),
                discovered: false,
                requested_at: chrono::DateTime::UNIX_EPOCH,
                reading,
                refused: false,
                default_branch: None,
            }))
        }
        fn of_repository(&self, _: &RepositoryKey) -> Result<Vec<flotilla_resources::clone_records::CloneRecord>, String> {
            Ok(Vec::new())
        }
        fn here(&self) -> Result<Vec<flotilla_resources::clone_records::CloneRecord>, String> {
            Ok(Vec::new())
        }
        fn every(&self) -> Result<Vec<flotilla_resources::clone_records::CloneRecord>, String> {
            Ok(Vec::new())
        }
        fn request(&self, _: &flotilla_resources::RepositorySpec, _: &flotilla_resources::CloneSpec, _: bool) -> Result<String, String> {
            Err("readiness requests no clone".into())
        }
        fn renew(&self, _: &str) -> Result<flotilla_resources::clone_records::CloneRenewal, String> {
            Err("readiness renews no clone".into())
        }
    }

    /// A convoy with a provisioning vessel on `host` (a replica's when `remote`), and a checkout
    /// `checkout-a` the engine holds for it at the vessel's home, made as a worktree of the clone
    /// `ops-clone` when `clone` is set; `reads` scripts both readings (#3108).
    async fn engine_readiness_fixture(
        remote: bool,
        clone: bool,
        reads: Arc<ScriptedReadings>,
    ) -> (Aggregator, ResourceRef, ResourceObject<Convoy>) {
        let mut convoy = convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).work_phase(ResourceWorkPhase::Ready).call();
        let (events, _) = broadcast::channel(128);
        let mut aggregator =
            Aggregator::new(AggregatorProjectionState::new(), HostName::new("kiwi"), events).with_lifecycle_reads(reads.clone());
        let host = HostName::new(if remote { "feta" } else { "kiwi" });
        if remote {
            aggregator.origin_hosts.insert(flotilla_protocol::NodeId::new("remote-origin"), host.clone());
        }
        convoy.status.as_mut().expect("status").placement_decision = Some(placed_on(host.as_str()));
        let vessel = vessel_read(&convoy.metadata.name, "implement");
        aggregator.crews.replace(vec![if remote { vessel_at("remote-origin", vessel) } else { vessel }], Vec::new());
        let mut checkout = checkout_object("checkout-a", "/work/repo", RepositoryKey("repo".into())).await;
        if clone {
            checkout.spec = CheckoutSpec::Worktree(
                flotilla_resources::CheckoutWorktreeSpec::builder()
                    .repo_ref(RepositoryKey("repo".into()))
                    .env_ref("local".into())
                    .r#ref("main".into())
                    .target_path("/work/ops".into())
                    .clone_ref("ops-clone".into())
                    .build(),
            );
        }
        let home = if remote { "remote-origin" } else { OWN_HOME };
        reads.checkouts.lock().expect("checkouts").insert("checkout-a".into(), (home.into(), checkout.spec));
        let reference = ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", &convoy.metadata.name).on_host(HostName::new("kiwi"));
        (aggregator, reference, convoy)
    }

    /// The readiness state, and each checkout and clone blocker's resource name and reason.
    fn readiness_blockers(
        aggregator: &mut Aggregator,
        reference: &ResourceRef,
        convoy: &ResourceObject<Convoy>,
    ) -> (flotilla_protocol::result_set::ReadinessState, Vec<(String, String)>) {
        // The scripted readings changed without a commit: read them as a rescan does.
        aggregator.read_engine_checkouts();
        let row = aggregator.summarize(reference, HostName::new("local"), convoy);
        let readiness = row.readiness().clone();
        let provisioning =
            |blocker: &&flotilla_protocol::result_set::ReadinessBlocker| matches!(blocker.resource.kind.as_str(), "Checkout" | "Clone");
        (
            readiness.state,
            readiness.blockers.iter().filter(provisioning).map(|blocker| (blocker.resource.name.clone(), blocker.reason.clone())).collect(),
        )
    }

    // Behaviour (#3629 layer 4, #3108): the engine's reading of a checkout it holds for the convoy
    // at the vessel's home (a replica's origin root) decides its readiness; one held at another
    // home is not the vessel's, and a read that fails blocks the vessel.
    #[tokio::test(start_paused = true)]
    async fn engine_readings_decide_checkout_readiness() {
        use flotilla_protocol::{result_set::ReadinessState, LifecycleReading};

        use crate::ports::ProvisioningKind::Checkout as Kind;
        let reads = Arc::new(ScriptedReadings::default());
        let (mut aggregator, reference, convoy) = engine_readiness_fixture(true, false, reads.clone()).await;
        let mut checkout = |reading| {
            reads.set(Kind, "checkout-a", reading);
            readiness_blockers(&mut aggregator, &reference, &convoy)
        };
        let blocker = |reason: &str| vec![("checkout-a".to_owned(), reason.to_owned())];

        assert!(checkout(None).1.is_empty(), "nothing held: no checkout blocks");
        assert_eq!(
            checkout(Some(LifecycleReading::GaveUp { cause: "branch conflicts".into() })),
            (ReadinessState::Failed, blocker("branch conflicts"))
        );
        let (state, blockers) = checkout(Some(LifecycleReading::Retrying {
            failures: 2,
            next: chrono::DateTime::UNIX_EPOCH,
            cause: "worktree add failed".into(),
        }));
        assert_eq!(state, ReadinessState::Blocked);
        assert!(blockers[0].1.starts_with("worktree add failed (2 failed"));
        assert_eq!(checkout(Some(LifecycleReading::InProgress)), (ReadinessState::Provisioning, blocker("being realised")));
        assert_eq!(checkout(Some(LifecycleReading::Lost { reason: None })), (ReadinessState::Failed, blocker("observed absent")));
        assert!(checkout(Some(LifecycleReading::Ready { identity: "/work/repo".into() })).1.is_empty());
        // Held at another home, it is not the remote vessel's checkout.
        reads.checkouts.lock().expect("checkouts").get_mut("checkout-a").expect("scripted").0 = "kiwi".into();
        assert!(checkout(Some(LifecycleReading::InProgress)).1.is_empty(), "another home's checkout is not the vessel's");
        // The held checkouts' read fails: the vessel is blocked on its checkouts, with the reason.
        reads.errors.lock().expect("errors").insert((Kind, "checkout-a".into()), "checkout store unavailable".into());
        aggregator.read_engine_checkouts();
        let row = aggregator.summarize(&reference, HostName::new("local"), &convoy);
        assert_eq!(row.readiness().state, ReadinessState::Blocked);
        assert!(row.readiness().explanation().contains("checkout store unavailable"), "{}", row.readiness().explanation());
    }

    // Behaviour (#3629 layer 4, #3731 review, #3108): a worktree's clone is read from the engine
    // too, at its checkout's home (here, for a local checkout); it blocks the vessel beside its
    // checkout.
    #[tokio::test(start_paused = true)]
    async fn engine_readings_decide_clone_readiness() {
        use flotilla_protocol::{result_set::ReadinessState, LifecycleReading};

        use crate::ports::ProvisioningKind;
        let reads = Arc::new(ScriptedReadings::default());
        let (mut aggregator, reference, convoy) = engine_readiness_fixture(false, true, reads.clone()).await;
        reads.set(ProvisioningKind::Checkout, "checkout-a", Some(LifecycleReading::InProgress));
        reads.set(ProvisioningKind::Clone, "ops-clone", Some(LifecycleReading::GaveUp { cause: "repository not found".into() }));
        let (state, blockers) = readiness_blockers(&mut aggregator, &reference, &convoy);
        assert_eq!(state, ReadinessState::Failed);
        assert_eq!(
            blockers,
            vec![("ops-clone".to_owned(), "repository not found".to_owned()), ("checkout-a".to_owned(), "being realised".to_owned())]
        );
        reads.set(ProvisioningKind::Clone, "ops-clone", Some(LifecycleReading::Ready { identity: "/work/ops".into() }));
        assert_eq!(
            readiness_blockers(&mut aggregator, &reference, &convoy),
            (ReadinessState::Provisioning, vec![("checkout-a".to_owned(), "being realised".to_owned())])
        );
        reads.errors.lock().expect("errors").insert((ProvisioningKind::Clone, "ops-clone".into()), "decided store unavailable".into());
        assert_eq!(
            readiness_blockers(&mut aggregator, &reference, &convoy),
            (ReadinessState::Blocked, vec![("ops-clone".into(), "decided store unavailable".into())])
        );
        let reads = reads.reads.lock().expect("reads").clone();
        assert!(reads.contains(&(ProvisioningKind::Clone, "ops-clone".into(), Some(OWN_HOME.into()))), "{reads:?}");
    }

    // Behaviour (#3108): a change to a checkout held for one convoy projects only that convoy, and
    // reads the engine as much at 16 convoys as at 2.
    #[tokio::test(start_paused = true)]
    async fn a_checkouts_change_reads_the_engine_flat_as_convoys_grow() {
        use flotilla_resources::lifecycle_reads::RecordChange;
        use flotilla_store::load_metrics::{measure, ReadCounts};

        /// Every engine read made, whatever its shape, and the records they decoded.
        fn reads(counts: &ReadCounts) -> (u64, u64) {
            counts
                .values()
                .fold((0, 0), |(reads, decoded), kind| (reads + kind.keyed + kind.index + kind.whole_kind, decoded + kind.decoded))
        }
        let spec = |name: &str| {
            CheckoutSpec::Observed(ObservedCheckoutSpec {
                r#ref: "main".into(),
                path: format!("/work/{name}"),
                repo_ref: RepositoryKey("repo".into()),
                host_ref: "local".into(),
                is_main: false,
            })
        };
        let mut costs = Vec::new();
        for convoys in [2, 16] {
            let engine = flotilla_provisioning_testkit::CheckoutFixture::at(OWN_HOME);
            let (events, _) = broadcast::channel(1024);
            let (mut aggregator, _convoys) = with_convoy_engine(
                Aggregator::new(AggregatorProjectionState::new(), HostName::new("local"), events)
                    .with_lifecycle_reads(engine.reads.clone()),
            );
            for index in 0..convoys {
                let name = format!("convoy-{index}");
                let mut convoy = convoy_with_vessel(&name).await;
                let launch = engine.open_convoy(&name);
                engine.put_ready(&format!("checkout-{index}"), &spec(&name), Some(&engine.holder(&name)));
                convoy.status.as_mut().expect("status").engine_launch = Some(launch);
                aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;
            }
            aggregator.read_engine_checkouts();
            let summarized = aggregator.summarized_convoys.load(Ordering::Relaxed);

            let launch = engine.request("checkout-more", &spec("more"), Some(&engine.holder("convoy-1")));
            let change = RecordChange::Changed { name: launch, home: OWN_HOME.into() };
            let (changed, checkout_reads) = measure(aggregator.engine_checkout_changed(change)).await;
            changed.expect("checkout change applied");
            assert_eq!(aggregator.summarized_convoys.load(Ordering::Relaxed) - summarized, 1, "only the holder's convoy is projected");
            let holder = aggregator.convoys.values().find(|convoy| convoy.object.metadata.name == "convoy-1").expect("convoy-1");
            assert_eq!(aggregator.held_checkouts(&holder.object).expect("held").len(), 2, "the new checkout is held in memory");
            costs.push(reads(&checkout_reads));
        }
        assert_eq!(costs[0], costs[1], "engine reads for one change at 2 and at 16 convoys");
    }

    /// The crew changes `home`'s engine tells of from now on. A follower started before the views
    /// hold a write is told of it, however long ago it was made, so they take every write first.
    async fn followed(home: &EngineHome) -> BoxStream<'static, CrewChange> {
        home.views_caught_up().await;
        let (engine, service) = (&home.engine.engine, || Arc::clone(home.service()));
        engine.terminals.terminals.follow(service()).expect("follow sessions");
        engine.environments.environments.follow(service()).expect("follow environments");
        engine.vessels.vessels.follow(service()).expect("follow vessels");
        crew_changes::changes(Arc::clone(home.convoys.reads()))
    }

    /// Applies the crew changes `changes` tells of until it falls quiet, and returns how many convoys were
    /// projected and what the engine read for it.
    async fn follow(aggregator: &mut Aggregator, changes: &mut BoxStream<'static, CrewChange>) -> (usize, ReadCounts) {
        let mut told = Vec::new();
        while let Ok(change) = timeout(Duration::from_millis(50), changes.next()).await {
            told.push(change.expect("the engine is open"));
        }
        assert!(!told.is_empty(), "nothing was told");
        let before = aggregator.summarized_convoys.load(Ordering::Relaxed);
        let ((), reads) = measure(aggregator.crews_changed(told)).await;
        (aggregator.summarized_convoys.load(Ordering::Relaxed) - before, reads)
    }

    // Behaviour (stale needs_you on landed convoys): a crew session's change, a change in the
    // environment it runs in, its vessel's end and the fulfilment kind placing its vessel each
    // project only the convoy they touch, and read the engine as much at 16 convoys as at 2, so a
    // busy fleet's convoy events are not queued behind whole projections. A released vessel ended
    // on purpose and needs no one, though its convoy's end is yet to be told.
    #[tokio::test(start_paused = true)]
    async fn a_convoys_own_inputs_project_it_alone() {
        let mut costs = Vec::new();
        for convoys in [2, 16] {
            let home = EngineHome::open(OWN_HOME);
            let engine = &home.engine.engine;
            let mut admissions = home.convoys.reads().convoys().expect("convoys").changes();
            let state = AggregatorProjectionState::new();
            let (events, _) = broadcast::channel(1024);
            let mut aggregator = engine_aggregator(state.clone(), &home, events);
            let mut crewed = Vec::new();
            for index in 0..convoys {
                let spec = ConvoySpec::builder()
                    .workflow_ref("scratch".to_string())
                    .project_ref("flotilla".to_string())
                    .placement_policy(format!("kind-{index}"))
                    .build();
                let convoy = home.admit(&format!("convoy-{index}"), spec, flotilla_engine_convoys_testkit::single_agent("coder")).await;
                aggregator.apply_convoy_event(WatchEvent::Added(home.convoy(&convoy).await)).await;
                let vessel = engine.vessels.request(&convoy, "work", "local");
                let environment = format!("env-{index}");
                let spec = EnvironmentSpec {
                    host_direct: Some(HostDirectEnvironmentSpec { host_ref: "local".into(), repo_default_dir: "/repos".into() }),
                    ..Default::default()
                };
                engine.environments.request(&environment, &spec, Some(&vessel));
                engine.environments.ready(&environment, "container", LaunchFacts::default());
                engine.vessels.ready(&vessel, &environment);
                let session = engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", &environment));
                crewed.push((convoy, vessel, environment, session));
            }
            aggregator.reread_every_crew().await;
            // The home follows its convoys from its opening: the last admission is told before the
            // test follows them, or it would count with the change under test (#5351).
            let (last, ..) = crewed.last().expect("a convoy");
            while !matches!(admissions.recv().await.expect("the convoys' changes"), RecordChange::Changed { name, .. } if name == *last) {}
            let mut changes = followed(&home).await;
            let (convoy, vessel, environment, session) = &crewed[0];
            let row = || async {
                let result = state.result_set().await;
                let rows = result.rows.as_convoys().expect("convoy rows").to_vec();
                rows.into_iter().find(|row| &row.name == convoy).expect("the convoy's row").vessels.remove(0)
            };
            assert_eq!(row().await.crew[0].model, None);

            let facts = TerminalLaunchFacts {
                agent: Some(AgentLaunch {
                    adapter: "codex".into(),
                    model: Some("gpt-6.1-sol".into()),
                    stance: "contained".into(),
                    home: None,
                    version: None,
                }),
                ..Default::default()
            };
            engine.terminals.ready(session, "pool-session", &facts);
            let (projected, session_reads) = follow(&mut aggregator, &mut changes).await;
            assert_eq!(projected, 1, "a session's change projects its convoy alone");
            assert_eq!(row().await.crew[0].model.as_deref(), Some("gpt-6.1-sol"));

            engine.environments.lose(environment, "container gone");
            let (projected, environment_reads) = follow(&mut aggregator, &mut changes).await;
            assert_eq!(projected, 1, "an environment's change projects the convoy crewed in it alone");
            let message = row().await.message.expect("the crew's condition");
            assert!(message.contains("container gone"), "{message}");

            let spec = flotilla_resources::FulfilmentKindSpec::builder()
                .host_ref("local".into())
                .pool("test".into())
                .realisation(FulfilmentRealisation::HostDirect)
                .build();
            let mut kind = create_placement_record::<FulfilmentKind>(spec).await;
            kind.metadata.name = "kind-0".into();
            let before = aggregator.summarized_convoys.load(Ordering::Relaxed);
            let kind = ReadWatchEvent::Added(ReadResourceObject { object: kind, provenance: ResourceProvenance::Local });
            let ((), kind_reads) = measure(aggregator.fulfilment_kind_changed(kind)).await;
            let projected = aggregator.summarized_convoys.load(Ordering::Relaxed) - before;
            assert_eq!(projected, 1, "a fulfilment kind's change projects the convoy it places alone");
            assert_eq!(row().await.environment_kind, Some(EnvironmentKind::Direct));

            engine.terminals.release(session);
            engine.vessels.step(vessel, VesselStep::Released);
            let (projected, vessel_reads) = follow(&mut aggregator, &mut changes).await;
            assert_eq!(projected, 1, "a vessel's end projects its convoy alone");
            let released = row().await;
            assert_eq!(released.vessel_resource, None);
            assert_ne!(released.surface_state, SurfaceState::NeedsYou);
            costs.push((session_reads, environment_reads, kind_reads, vessel_reads));
        }
        assert_eq!(costs[0], costs[1], "engine reads for one change at 2 and at 16 convoys");
    }

    // A session of no crew is listed as the engine tells of it: while it runs, and no longer.
    #[tokio::test(start_paused = true)]
    async fn a_session_of_no_crew_is_listed_while_it_runs() {
        let home = EngineHome::open(OWN_HOME);
        let terminals = &home.engine.engine.terminals;
        let state = AggregatorProjectionState::new();
        let (events, _) = broadcast::channel(16);
        let mut aggregator = engine_aggregator(state.clone(), &home, events);
        let mut changes = followed(&home).await;
        let listed = || async {
            let result = state.independents_result_set(&None).await;
            result.rows.as_independents().expect("independent rows").iter().map(|row| row.name.clone()).collect::<Vec<_>>()
        };

        let mut request = TerminalsFixture::agent("none", "shell", "env");
        request.session = "scratch".into();
        request.vessel = None;
        let launch = terminals.request(&request);
        follow(&mut aggregator, &mut changes).await;
        assert!(listed().await.is_empty(), "it is not running yet");
        terminals.ready(&launch, "pool-session", &TerminalLaunchFacts::default());
        follow(&mut aggregator, &mut changes).await;
        assert_eq!(listed().await, ["scratch"]);
        terminals.exited(&launch, "exit 0");
        follow(&mut aggregator, &mut changes).await;
        assert!(listed().await.is_empty(), "it stopped");
    }

    // A vessel that is not ready says how far it is and why, in its launch's own words where it has
    // any; an interrupted one names its stopped roles.
    #[test]
    fn a_vessel_that_is_not_ready_says_why() {
        let retrying =
            LifecycleReading::Retrying { failures: 1, next: flotilla_store_testkit::fixed_now(), cause: "provider is busy".into() };
        let retried = retrying.reason().expect("a retrying launch's reason");
        let ready = || LifecycleReading::Ready { identity: "env".into() };
        for (reading, phase, interrupted, state, reason) in [
            (LifecycleReading::InProgress, VesselPhase::Provisioning, None, ReadinessState::Provisioning, "being realised"),
            (retrying, VesselPhase::Provisioning, None, ReadinessState::Provisioning, retried.as_str()),
            (
                LifecycleReading::Failed { reason: String::new() },
                VesselPhase::Failed,
                None,
                ReadinessState::Failed,
                "failed (no reason recorded)",
            ),
            (LifecycleReading::Failed { reason: "失敗".into() }, VesselPhase::Failed, None, ReadinessState::Failed, "失敗"),
            (LifecycleReading::GaveUp { cause: "refused".into() }, VesselPhase::Failed, None, ReadinessState::Failed, "refused"),
            // Its tries spent and no give-up written yet: a restart between the two leaves it so.
            (
                LifecycleReading::Exhausted { cause: "provider refused".into() },
                VesselPhase::Failed,
                None,
                ReadinessState::Failed,
                "provider refused (attempts spent)",
            ),
            (
                LifecycleReading::Lost { reason: Some("observed absent".into()) },
                VesselPhase::Lost,
                None,
                ReadinessState::Blocked,
                "observed absent",
            ),
            (ready(), VesselPhase::Interrupted, Some("coder"), ReadinessState::Provisioning, "crew roles are interrupted: coder"),
        ] {
            let convoy = convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).work_phase(ResourceWorkPhase::Running).call();
            let status = convoy.status.as_ref().expect("status");
            let definition = &status.workflow_snapshot.as_ref().expect("snapshot").vessels[0];
            let (events, _) = broadcast::channel(8);
            let mut aggregator = Aggregator::new(AggregatorProjectionState::new(), HostName::new("host"), events);
            let mut vessel = vessel_read(&convoy.metadata.name, "implement");
            vessel.launch.reading = reading;
            vessel.phase = phase;
            vessel.interrupted = interrupted.map(|role: &str| (role.to_owned(), "stopped".to_owned())).into_iter().collect();
            aggregator.crews.replace(vec![vessel], Vec::new());
            let reference =
                ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", &convoy.metadata.name).on_host(HostName::new("host"));
            let work = status.work.get(&definition.name);
            let (readiness, _) =
                aggregator.vessel_readiness(&reference, definition, work, None, &HostName::new("host"), &Ok(BTreeMap::new()));
            assert_eq!(readiness.state, state, "{reason}");
            assert_eq!(readiness.blockers.len(), 1, "{reason}");
            assert_eq!(readiness.blockers[0].phase, format!("{phase:?}"));
            assert_eq!(readiness.blockers[0].reason, reason);
        }
    }

    // #1961: Active plus pending agent work must remain provisioning, even
    // when the workflow has reached Running. Dormant handoff roles are excluded.
    #[tokio::test(start_paused = true)]
    async fn pending_agent_readiness_clears_when_crew_starts() {
        use flotilla_protocol::result_set::ReadinessState;
        use flotilla_resources::{CrewWorkPhase, CrewWorkState, Selector};
        let mut convoy = convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).work_phase(ResourceWorkPhase::Running).call();
        let status = convoy.status.as_mut().expect("status");
        for role in ["coder", "reviewer"] {
            status.workflow_snapshot.as_mut().expect("snapshot").vessels[0].crew.push(
                CrewSpec::builder()
                    .role(role.into())
                    .source(CrewSource::Agent { selector: Selector::for_capability("code"), prompt: None, brief_template: None })
                    .build(),
            );
        }
        let row = emitted_vessel(convoy.clone()).await;
        assert_eq!(row.readiness.state, ReadinessState::Provisioning);
        assert!(row.readiness.explanation().contains("coder has not started"));
        assert!(!row.readiness.explanation().contains("reviewer"));
        convoy
            .status
            .as_mut()
            .expect("status")
            .crew_work
            .insert("implement".into(), BTreeMap::from([("coder".into(), CrewWorkState::builder().phase(CrewWorkPhase::Working).build())]));
        let row = emitted_vessel(convoy).await;
        assert_eq!(row.readiness.state, ReadinessState::Ready);
        assert!(row.readiness.blockers.is_empty());
    }

    // Terminal convoys report no working crew surface, with or without a
    // frozen workflow or stale crew phases from previous-generation records.
    #[tokio::test(start_paused = true)]
    async fn terminal_convoy_has_no_working_crew_surface() {
        use flotilla_resources::{CrewWorkPhase, CrewWorkState};
        for convoy_phase in [ResourceConvoyPhase::Abandoned, ResourceConvoyPhase::Landed, ResourceConvoyPhase::Failed] {
            for snapshot in [false, true] {
                for phase in [CrewWorkPhase::Pending, CrewWorkPhase::Working, CrewWorkPhase::Stalled, CrewWorkPhase::Interrupted] {
                    let state = AggregatorProjectionState::new();
                    let (event_tx, _) = broadcast::channel(8);
                    let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
                    let mut convoy = convoy_with_work().convoy_phase(convoy_phase).work_phase(ResourceWorkPhase::Abandoned).call();
                    let status = convoy.status.as_mut().unwrap();
                    if !snapshot {
                        status.workflow_snapshot = None;
                    }
                    status
                        .crew_work
                        .insert("implement".into(), BTreeMap::from([("coder".into(), CrewWorkState::builder().phase(phase).build())]));
                    if snapshot {
                        let session = crew_session("terminal-abandoned-coder", "coder", &convoy.metadata.name, "implement");
                        agent_reports(
                            &mut aggregator,
                            None,
                            "terminal-abandoned-coder",
                            flotilla_protocol::AgentActivity::Working,
                            flotilla_resources::clock::now(),
                        )
                        .await;
                        aggregator.crews.replace(Vec::new(), vec![session]);
                    }
                    aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;
                    let result = state.result_set().await;
                    let row = &result.rows.as_convoys().unwrap()[0];
                    assert_eq!(row.phase, Some(super::convoy_phase(convoy_phase)));
                    assert_eq!(row.surface_state, SurfaceState::Available);
                    assert!(row.vessels.iter().all(|vessel| vessel.surface_state == SurfaceState::Available));
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn terminal_work_is_not_completable() {
        for phase in [ResourceWorkPhase::Complete, ResourceWorkPhase::Failed, ResourceWorkPhase::Cancelled] {
            let vessel = emitted_vessel(convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).work_phase(phase).call()).await;

            assert!(!vessel.complete_work, "{phase:?} work must not expose the completion override");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn work_missing_from_status_is_not_completable() {
        let vessel = emitted_vessel(convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).call()).await;

        assert!(!vessel.complete_work);
    }

    // A vessel row's launch facts are its Vessel's: the stances, image and environment it runs
    // with, and the limits it was configured with.
    #[tokio::test(start_paused = true)]
    async fn vessel_rows_read_launch_facts_from_their_vessel() {
        let (events, _) = broadcast::channel(16);
        let mut aggregator = Aggregator::new(AggregatorProjectionState::new(), HostName::new("kiwi"), events);
        let mut convoy = convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).work_phase(ResourceWorkPhase::Running).call();
        let status = convoy.status.as_mut().expect("convoy status");
        let definition = &mut status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels[0];
        definition
            .crew
            .push(CrewSpec::builder().role("coder".to_string()).source(CrewSource::Tool { command: "cargo test".to_string() }).build());
        let definition = definition.clone();
        let limits =
            flotilla_protocol::ConfiguredResourceLimits { cpus: Some(4), cpu_shares: None, build_jobs: Some(2), linker_threads: Some(4) };
        let mut vessel = vessel_read(&convoy.metadata.name, "implement");
        vessel.launch.reading = LifecycleReading::Ready { identity: "env-work".into() };
        vessel.phase = VesselPhase::Ready;
        vessel.limits = Some(limits.clone());
        vessel.environment = Some(EnvironmentRecord {
            name: "env-work".into(),
            home: OWN_HOME.into(),
            spec: EnvironmentSpec::default(),
            vessel: Some(vessel.name().to_owned()),
            requested_at: flotilla_store_testkit::fixed_now(),
            reading: LifecycleReading::Ready { identity: "container".into() },
            launch: Some(LaunchFacts {
                image_ref: Some("registry.example/crew:latest".into()),
                local_image_id: Some("sha256:test-image".into()),
                registry_digest: Some("sha256:registry".into()),
                ..Default::default()
            }),
            power: None,
        });
        aggregator.crews.replace(vec![vessel], Vec::new());
        let resource = ResourceRef::new("flotilla/v1", "Convoy", "flotilla", &convoy.metadata.name).on_host(HostName::new("kiwi"));
        let row = aggregator.summarize_vessel(&resource, &convoy, &definition, &Ok(BTreeMap::new()));

        assert_eq!(row.requested_stance.as_deref(), Some("contained"));
        assert_eq!(row.effective_stance.as_deref(), Some("contained"));
        assert_eq!(row.image_ref.as_deref(), Some("registry.example/crew:latest"));
        assert_eq!(row.local_image_id.as_deref(), Some("sha256:test-image"));
        assert_eq!(row.registry_digest.as_deref(), Some("sha256:registry"));
        assert_eq!(row.environment_ref.as_deref(), Some("env-work"));
        assert_eq!(row.configured_limits, Some(limits));
        assert_eq!(row.crew[0].requested_stance.as_deref(), Some("contained"));
        assert_eq!(row.crew[0].effective_stance.as_deref(), Some("contained"));
    }

    // #2650: launch facts come from the matching observed session, including
    // replicas; a configured launch model may remain unknown.
    #[tokio::test(start_paused = true)]
    async fn vessel_crew_launch_facts_follow_session_provenance() {
        for remote in [false, true] {
            for model in [None, Some("gpt-6.1-sol".to_string())] {
                let state = AggregatorProjectionState::new();
                let (events, _) = broadcast::channel(16);
                let mut aggregator =
                    Aggregator::new(state, HostName::new("kiwi"), events).with_hosts([named_host("remote-placement", "feta")]);
                let host = HostName::new(if remote { "feta" } else { "kiwi" });
                aggregator.origin_hosts.insert(flotilla_protocol::NodeId::new("remote-placement"), HostName::new("feta"));
                let mut convoy = convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).work_phase(ResourceWorkPhase::Running).call();
                let status = convoy.status.as_mut().expect("convoy status");
                let definition = &mut status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels[0];
                definition
                    .crew
                    .push(CrewSpec::builder().role("coder".to_string()).source(CrewSource::Tool { command: "codex".to_string() }).build());
                let definition = definition.clone();
                status.placement_decision = Some(placed_on(host.as_str()));
                let mut session = crew_session("terminal-placement-coder", "coder", &convoy.metadata.name, "implement");
                session.launch.facts.as_mut().expect("a running session's facts").agent = Some(AgentLaunch {
                    adapter: "codex".into(),
                    model: model.clone(),
                    stance: "contained".into(),
                    home: None,
                    version: None,
                });
                let session = if remote { session_at("remote-placement", session) } else { session };
                aggregator.crews.replace(Vec::new(), vec![session]);
                let resource = ResourceRef::new("flotilla/v1", "Convoy", "flotilla", &convoy.metadata.name).on_host(HostName::new("kiwi"));
                let row = aggregator.summarize_vessel(&resource, &convoy, &definition, &Ok(BTreeMap::new()));
                assert_eq!(row.crew[0].adapter.as_deref(), Some("codex"));
                assert_eq!(row.crew[0].model, model);
                assert_eq!(row.crew[0].session.as_deref(), Some(format!("{host}/terminal-placement-coder").as_str()));
            }
        }
    }

    // #4021: a vessel on an SSH host is acted on by the Host's
    // declared owning daemon, which writes every record about it. Joins use
    // that daemon; the machine the vessel runs on is information only.
    #[tokio::test(start_paused = true)]
    async fn vessel_on_ssh_host_joins_records_through_its_owning_daemon() {
        use flotilla_protocol::{CanonicalHostId, PlacementDecision, PlacementTargetHost};
        use flotilla_resources::{HostConnection, HostSpec};
        // A drydock cloud sandbox (Daytona) is placed on its controller's
        // daemon Host, which the same mapping resolves to itself.
        for (target, machine) in [("host-b1", "b1"), ("host-udder", "udder")] {
            let (events, _) = broadcast::channel(128);
            let (mut aggregator, _convoys) = with_convoy_engine(
                Aggregator::new(AggregatorProjectionState::new(), HostName::new("kiwi"), events)
                    .with_hosts([named_host("udder-node", "udder")]),
            );
            let origin = flotilla_protocol::NodeId::new("udder-node");
            aggregator.origin_hosts.insert(origin.clone(), HostName::new("udder"));
            let provenance = ResourceProvenance::Replica { origin_root: origin, last_synced_at: flotilla_resources::clock::now() };
            for (name, display_name, connection) in [
                ("host-udder", "udder", HostConnection::Daemon),
                ("host-b1", "b1", HostConnection::SshHost { owning_daemon: "host-udder".into(), destination: "b1.lan".into() }),
            ] {
                let host = stored(
                    InputMeta::builder().name(name.into()).build(),
                    HostSpec { display_name: display_name.into(), connection, ..Default::default() },
                    None,
                );
                assert!(
                    aggregator.apply_host_event(ReadWatchEvent::Added(ReadResourceObject { object: host, provenance: provenance.clone() }))
                );
            }

            let mut convoy = convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).work_phase(ResourceWorkPhase::Running).call();
            let status = convoy.status.as_mut().expect("convoy status");
            status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels[0]
                .crew
                .push(CrewSpec::builder().role("coder".to_string()).source(CrewSource::Tool { command: "codex".to_string() }).build());
            let decision = PlacementDecision::builder()
                .kind("b1".into())
                .target_host(PlacementTargetHost { reference: CanonicalHostId::resolved(target), display_name: machine.into() })
                .build();
            status.placement_decision = Some(decision);

            let vessel = vessel_at("udder-node", vessel_read(&convoy.metadata.name, "implement"));
            let session = crew_session("terminal-ssh-coder", "coder", &convoy.metadata.name, "implement");
            home_heard(&mut aggregator, "udder-node", flotilla_resources::clock::now()).await;
            agent_reports(
                &mut aggregator,
                Some("udder-node"),
                "terminal-ssh-coder",
                flotilla_protocol::AgentActivity::Working,
                flotilla_resources::clock::now(),
            )
            .await;
            read_crews(&mut aggregator, vec![vessel], vec![session_at("udder-node", session)]).await;
            aggregator.apply_convoy_event(WatchEvent::Added(convoy.clone())).await;
            let status = convoy.status.as_ref().expect("convoy status");
            let row = aggregator.summarize_vessel(
                &aggregator.convoy_ref("flotilla", &convoy.metadata.name),
                &convoy,
                &status.workflow_snapshot.as_ref().expect("workflow snapshot").vessels[0],
                &Ok(BTreeMap::new()),
            );

            assert_eq!(row.host, HostName::new("udder"));
            assert_eq!(row.carried_by, Some(HostName::new(machine)));
            assert_eq!(row.materialize.as_deref(), Some("terminal-ssh-coder"));
            assert_eq!(row.crew[0].session.as_deref(), Some("udder/terminal-ssh-coder"));
            assert_eq!(row.surface_state, SurfaceState::Working);
            assert_eq!(row.readiness.state, ReadinessState::Provisioning);
            assert_eq!(row.readiness.blockers[0].resource.host, Some(HostName::new("udder")));
            assert!(aggregator.salience_facts().attention.iter().any(|fact| fact.target == row.resource));
        }
    }

    // #4021: Host heartbeats do not reproject vessel rows; a change to the
    // declared authority (display name, connection) or a removal does.
    #[tokio::test(start_paused = true)]
    async fn host_events_report_authority_changes_only() {
        use flotilla_resources::{HostConnection, HostSpec, HostStatus};
        let (events, _) = broadcast::channel(8);
        let mut aggregator = Aggregator::new(AggregatorProjectionState::new(), HostName::new("kiwi"), events);
        let read = |object| ReadResourceObject { object, provenance: ResourceProvenance::Local };
        let mut host = stored(
            InputMeta::builder().name("host-b1".into()).build(),
            HostSpec {
                display_name: "b1".into(),
                connection: HostConnection::SshHost { owning_daemon: "host-udder".into(), destination: "b1.lan".into() },
                ..Default::default()
            },
            None,
        );
        assert!(aggregator.apply_host_event(ReadWatchEvent::Added(read(host.clone()))));

        host.status = Some(HostStatus { heartbeat_at: Some(flotilla_resources::clock::now()), ..Default::default() });
        assert!(!aggregator.apply_host_event(ReadWatchEvent::Modified(read(host.clone()))), "heartbeat");

        host.spec.connection = HostConnection::SshHost { owning_daemon: "host-feta".into(), destination: "b1.lan".into() };
        assert!(aggregator.apply_host_event(ReadWatchEvent::Modified(read(host.clone()))), "new owning daemon");
        assert_eq!(aggregator.acting_daemon("host-b1"), Some(HostName::new("host-feta")));

        assert!(aggregator.apply_host_event(ReadWatchEvent::Deleted(read(host))));
        assert_eq!(aggregator.acting_daemon("host-b1"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn non_terminal_work_is_completable() {
        for phase in [ResourceWorkPhase::Pending, ResourceWorkPhase::Ready, ResourceWorkPhase::Launching, ResourceWorkPhase::Running] {
            let vessel = emitted_vessel(convoy_with_work().convoy_phase(ResourceConvoyPhase::Active).work_phase(phase).call()).await;

            assert!(vessel.complete_work, "{phase:?} work must expose the completion override");
        }
    }

    // #742: each origin retains its checkout rows independently. Replayed
    // updates and deletes cannot remove a same-named checkout on another host.
    #[hegel::test]
    fn checkout_replica_events_preserve_origin_identity(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Two colliding origins; short sequences include repeated adds, edits,
        // deletes, and empty remote views. The local row always survives.
        let operations = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(12)))
            .map(|_| {
                (tc.draw(gs::integers::<usize>().min_value(0).max_value(1)), tc.draw(gs::integers::<usize>().min_value(0).max_value(2)))
            })
            .collect::<Vec<_>>();
        tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime").block_on(async {
            let state = AggregatorProjectionState::new();
            let (event_tx, _) = broadcast::channel(128);
            let named = [named_host("origin-0", "remote-0"), named_host("origin-1", "remote-1")];
            let mut aggregator = Aggregator::new(state.clone(), HostName::new("local"), event_tx).with_hosts(named);
            let object = checkout_object("same-name", "/srv/widgets", RepositoryKey("widgets".into())).await;
            discover_checkouts(&mut aggregator, std::slice::from_ref(&object)).await;
            let mut expected = [None, None];
            for (origin, op) in operations {
                let branch = format!("branch-{op}");
                expected[origin] = (op != 2).then_some(branch);
                let adopted = expected
                    .iter()
                    .enumerate()
                    .filter_map(|(origin, branch)| {
                        let mut updated = object.clone();
                        if let CheckoutSpec::Observed(spec) = &mut updated.spec {
                            spec.r#ref = branch.clone()?;
                        }
                        Some(adopted_record(&format!("origin-{origin}"), &updated))
                    })
                    .collect();
                hold_engine_checkouts(&mut aggregator, "local-home", adopted).await;
                let set = state.result_set_for(&QueryId::Checkouts { scope: None }).await.expect("checkout query");
                let rows = set.rows.as_checkouts().expect("checkout rows");
                assert_eq!(rows.len(), 1 + expected.iter().filter(|entry| entry.is_some()).count());
                assert!(rows.iter().any(|row| row.host == HostName::new("local") && row.branch == "main"));
                for (origin, branch) in expected.iter().enumerate() {
                    let row = rows.iter().find(|row| row.host == HostName::new(format!("remote-{origin}")));
                    assert_eq!(row.map(|row| &row.branch), branch.as_ref());
                }
                assert!(rows.iter().all(|row| row.resource.host.as_ref() == Some(&row.host)));
            }
        });
    }

    #[tokio::test(start_paused = true)]
    async fn restart_relist_removes_local_rows_missing_from_stores() {
        let home = EngineHome::open("kiwi-root");
        let state = AggregatorProjectionState::new();
        let stale_ref = ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", "deleted-during-outage");
        state.write().await.local_rows.insert(
            stale_ref.clone(),
            ConvoyRow::builder()
                .home(HostName::new("local"))
                .resource(stale_ref)
                .name("deleted-during-outage")
                .workflow_ref("scratch")
                .project_ref("flotilla")
                .phase(ConvoyPhase::Active)
                .build(),
        );
        let (event_tx, mut event_rx) = broadcast::channel(8);

        let task = tokio::spawn(engine_aggregator(state.clone(), &home, event_tx).run(namespace_resolvers(&home)));

        let DaemonEvent::ResultSet(result_set) =
            tokio::time::timeout(Duration::from_secs(1), event_rx.recv()).await.expect("relist timeout").expect("relist snapshot")
        else {
            panic!("expected relist result set");
        };
        assert!(result_set.rows.is_empty());
        assert!(state.result_set().await.rows.is_empty());
        assert!(!task.is_finished(), "the watch remains live after bootstrap");
        task.abort();
        let _ = task.await;
    }

    #[tokio::test(start_paused = true)]
    async fn expired_convoy_watch_relists_its_source_and_removes_missed_deletion() {
        let stale = convoy_object("deleted-while-watch-expired").await;
        let durable_convoys = Arc::new(ScriptedSource::new(
            vec![ResourceList { items: vec![stale], resource_version: "1".to_string(), generation: None }, empty_list()],
            vec![Ok(expiring_watch()), Ok(pending_watch())],
        ));
        let state = AggregatorProjectionState::new();
        let (event_tx, mut event_rx) = broadcast::channel(8);

        let run_durable_convoys = Arc::clone(&durable_convoys);
        let run_state = state.clone();
        let (aggregator, _engine) = with_convoy_engine(Aggregator::new(run_state, HostName::new("local"), event_tx));
        let task = tokio::spawn(async move { run_with_test_sources(aggregator, run_durable_convoys.as_ref()).await });

        let initial = recv_query_event(&mut event_rx, QueryId::Convoys { scope: None }, "initial result set timeout").await;
        let DaemonEvent::ResultSet(initial) = initial else { panic!("expected initial result set") };
        assert_eq!(convoy_names(&initial.rows), vec!["deleted-while-watch-expired"]);

        let removal = recv_query_event(&mut event_rx, QueryId::Convoys { scope: None }, "relist delta timeout").await;
        let DaemonEvent::ResultDelta(removal) = removal else { panic!("expected relist delta") };
        let removed = removal.changes.removed_resources().expect("convoy removals");
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].name, "deleted-while-watch-expired");
        assert!(state.result_set().await.rows.is_empty());
        assert_eq!(durable_convoys.list_calls.load(Ordering::SeqCst), 2);
        assert_eq!(durable_convoys.watch_calls.load(Ordering::SeqCst), 2);
        assert!(!task.is_finished(), "aggregator should remain alive after in-place relist");

        task.abort();
        let _ = task.await;
    }

    #[tokio::test(start_paused = true)]
    async fn expiry_between_list_and_watch_relists_before_publishing_source_snapshot() {
        let stale = convoy_object("deleted-before-watch-started").await;
        let durable_convoys = Arc::new(ScriptedSource::new(
            vec![ResourceList { items: vec![stale], resource_version: "1".to_string(), generation: None }, empty_list()],
            vec![
                Err(ResourceError::WatchExpired {
                    requested_version: "1".to_string(),
                    compacted_through: Some("2".to_string()),
                    reason: "events through 2 were compacted".to_string(),
                }),
                Ok(pending_watch()),
            ],
        ));
        let state = AggregatorProjectionState::new();
        let (event_tx, mut event_rx) = broadcast::channel(8);

        let run_durable_convoys = Arc::clone(&durable_convoys);
        let run_state = state.clone();
        let task = tokio::spawn(async move {
            run_with_test_sources(Aggregator::new(run_state, HostName::new("local"), event_tx), run_durable_convoys.as_ref()).await
        });

        let initial = recv_query_event(&mut event_rx, QueryId::Convoys { scope: None }, "initial result set timeout").await;
        let DaemonEvent::ResultSet(initial) = initial else { panic!("expected initial result set") };
        assert!(initial.rows.is_empty(), "failed watch attempt must not publish its stale list");
        assert!(state.result_set().await.rows.is_empty());
        assert_eq!(durable_convoys.list_calls.load(Ordering::SeqCst), 2);
        assert_eq!(durable_convoys.watch_calls.load(Ordering::SeqCst), 2);
        assert!(!task.is_finished(), "aggregator should remain alive after startup relist");

        task.abort();
        let _ = task.await;
    }

    #[tokio::test(start_paused = true)]
    async fn non_expiry_watch_error_still_exits_aggregator() {
        let durable_convoys = ScriptedSource::<Convoy>::new(vec![empty_list()], vec![Ok(failing_watch("convoy watch failed"))]);
        let state = AggregatorProjectionState::new();
        let (event_tx, _event_rx) = broadcast::channel(8);

        let result = timeout(
            Duration::from_secs(1),
            run_with_test_sources(Aggregator::new(state, HostName::new("local"), event_tx), &durable_convoys),
        )
        .await
        .expect("aggregator should return the watch error")
        .expect_err("non-expiry watch error should reach supervision");

        assert_eq!(result, ResourceError::other("convoy watch failed"));
    }

    #[test]
    fn terminal_convoy_without_workflow_snapshot_is_not_initializing() {
        let status =
            ConvoyStatus { phase: ResourceConvoyPhase::Failed, message: Some("missing input 'topic'".into()), ..Default::default() };

        assert!(!convoy_is_initializing(Some(&status)));
    }

    // Behaviour: an aggregator whose engine serves no checkout records does not start; it
    // returns why, rather than never following them.
    #[tokio::test(start_paused = true)]
    async fn an_aggregator_without_the_engines_records_refuses_to_run() {
        let home = EngineHome::open("kiwi-root");
        let (tx, _rx) = broadcast::channel(16);
        let aggregator = Aggregator::new(AggregatorProjectionState::new(), HostName::new("local"), tx)
            .with_lifecycle_reads(Arc::new(crate::ports::NoLifecycleReads));
        let error = aggregator.run(namespace_resolvers(&home)).await.expect_err("no engine records");
        assert!(error.to_string().contains("checkout records are not served without the engine"), "{error}");
    }

    // Behaviour: a convoy whose engine read fails is published as unreadable with the read's
    // error, in place of its last row.
    #[tokio::test(start_paused = true)]
    async fn a_convoy_the_engine_cannot_read_shows_why() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let (mut aggregator, _engine) = with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        let mut convoy = convoy_with_vessel("standing").await;
        aggregator.apply_convoy_event(WatchEvent::Added(convoy.clone())).await;
        let result = state.result_set().await;
        let rows = result.rows.as_convoys().expect("convoys");
        assert_eq!(rows[0].unreadable, None, "{rows:?}");

        // A standing convoy with no recorded ensure role has no engine name to read it by.
        convoy.metadata.annotations.insert(ENSURED_FROM_ANNOTATION.to_owned(), "standing".to_owned());
        aggregator.apply_convoy_event(WatchEvent::Modified(convoy)).await;
        let result = state.result_set().await;
        let rows = result.rows.as_convoys().expect("convoys");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].unreadable.as_deref(), Some("standing convoy `standing` has no recorded ensure role"), "{rows:?}");
        assert_eq!(rows[0].phase, None, "{rows:?}");
    }
}

#[cfg(test)]
mod project_parent_tests {
    use flotilla_resources::{FleetDesignation, FleetDesignationSpec, ProjectSpec};
    use flotilla_store::kind_ports::ApplyMeta;

    use super::*;

    // #2718: a fleet designation watch projects implicit parents, and an
    // explicit intermediate Project is published using the shared resolver.
    #[tokio::test(start_paused = true)]
    async fn designation_watch_rebuilds_project_parents() {
        let engine = flotilla_provisioning_testkit::EngineReads::open("kiwi-root");
        for (name, parent) in [("root", None), ("group", None), ("child", Some("group"))] {
            engine
                .keyed::<Project>()
                .apply(
                    "flotilla",
                    ApplyMeta::named(name),
                    ProjectSpec::builder()
                        .display_name(name.into())
                        .default_workflow_ref("work".into())
                        .maybe_parent(parent.map(str::to_string))
                        .build(),
                )
                .await
                .expect("project");
        }
        engine
            .keyed::<FleetDesignation>()
            .apply(
                "flotilla",
                ApplyMeta::named("fleet"),
                FleetDesignationSpec {
                    fleet: None,
                    project: "root".into(),
                    image_cache: None,
                    homes: vec!["0".repeat(64)],
                    people: Vec::new(),
                },
            )
            .await
            .expect("designation");
        let state = AggregatorProjectionState::new();
        let (tx, _) = broadcast::channel(32);
        let mut aggregator = Aggregator::new(state.clone(), HostName::new("local"), tx);
        let _project_watch =
            aggregator.recover_project_watch(&engine.of::<Project>().expect("projects served").view("flotilla")).await.expect("projects");
        let _fleet_watch = aggregator
            .recover_fleet_designation_watch(&engine.of::<FleetDesignation>().expect("designations served").view("flotilla"))
            .await
            .expect("designation watch");
        let query = QueryId::ProjectRepositories { scope: None };
        let set = state.result_set_for(&query).await.expect("result set");
        let rows = set.rows.as_project_repositories().expect("rows");
        let root = rows.iter().find(|row| row.resource.name == "root").expect("root");
        let group = rows.iter().find(|row| row.resource.name == "group").expect("group");
        let child = rows.iter().find(|row| row.resource.name == "child").expect("child");
        assert!(root.parent.is_none());
        assert_eq!(group.parent.as_ref().map(|parent| parent.name.as_str()), Some("root"));
        assert_eq!(child.parent.as_ref().map(|parent| parent.name.as_str()), Some("group"));
    }
}

#[cfg(test)]
mod hold_attention_tests {

    use super::*;

    fn refusal_delivery(attention: &flotilla_resources::ConvoyAttention) -> flotilla_resources::TurnDeliveryStatus {
        use flotilla_resources::{TurnDeliveryEpisode, TurnDeliveryOutcome, TurnDeliveryStatus};
        let now = attention.raised_at;
        TurnDeliveryStatus {
            hold: Some(attention.clone()),
            episodes: (0..3)
                .map(|revision| {
                    TurnDeliveryEpisode::builder()
                        .subject_revision(revision.to_string())
                        .evidence_at(now)
                        .judged_claim_at(now)
                        .outcome(TurnDeliveryOutcome::Refused {
                            reason: "three consecutive refusals".into(),
                            refused_at: now,
                            hold_executed: true,
                        })
                        .build()
                })
                .collect(),
            ..Default::default()
        }
    }

    // #3079: terminal rows ignore delivery attention while preserving unrelated
    // attention and durable refusal history. Exhaust all terminal and non-terminal phases,
    // and shared delivery/unrelated/empty attention slots.
    #[tokio::test(start_paused = true)]
    async fn terminal_delivery_attention_projection() {
        use flotilla_resources::ConvoyAttention;
        for phase in [
            ResourceConvoyPhase::Landed,
            ResourceConvoyPhase::Failed,
            ResourceConvoyPhase::Abandoned,
            ResourceConvoyPhase::Pending,
            ResourceConvoyPhase::Active,
            ResourceConvoyPhase::Interrupted,
            ResourceConvoyPhase::Landing,
        ] {
            for source in [
                None,
                Some("actionable-review"),
                Some(ConvoyAttention::QUEUED_TURN_SOURCE),
                Some(ConvoyAttention::MISSING_TURN_HOOK_SOURCE),
                Some("settlement"),
            ] {
                let state = AggregatorProjectionState::new();
                let (event_tx, _) = broadcast::channel(8);
                let (mut aggregator, _engine) =
                    super::tests::with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
                let mut convoy = super::tests::convoy_with_vessel("held").await;
                let status = convoy.status.as_mut().expect("status");
                status.phase = phase;
                let now = flotilla_resources::clock::now();
                let attention =
                    ConvoyAttention { source: "actionable-review".into(), reason: "three consecutive refusals".into(), raised_at: now };
                status.attention = source.map(|source| ConvoyAttention { source: source.into(), ..attention.clone() });
                let delivery = refusal_delivery(&attention);
                status.turn_deliveries.insert("actionable-review".into(), delivery.clone());
                aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;
                let result = state.result_set().await;
                let row = &result.rows.as_convoys().expect("convoys")[0];
                assert_eq!(
                    row.surface_state == SurfaceState::NeedsYou,
                    !phase.is_terminal() || source == Some("settlement"),
                    "{phase:?}, source={source:?}"
                );
                assert_eq!(row.phase, Some(convoy_phase(phase)));
                if phase.is_terminal() && source != Some("settlement") {
                    assert!(row.message.is_none(), "stale delivery reason must not label the terminal row");
                }
                let stored = aggregator.convoys.values().next().expect("convoy");
                assert_eq!(stored.object.status.as_ref().unwrap().turn_deliveries["actionable-review"], delivery);
            }
        }
    }

    // #2758: persistent holds remain in attention views even if an unrelated
    // reconciler clears the shared attention slot; the reason survives too.
    #[tokio::test(start_paused = true)]
    async fn persisted_hold_survives_attention_slot_clear() {
        let state = AggregatorProjectionState::new();
        let (event_tx, _) = broadcast::channel(8);
        let (mut aggregator, _engine) = super::tests::with_convoy_engine(Aggregator::new(state.clone(), HostName::new("local"), event_tx));
        let mut convoy = super::tests::convoy_with_vessel("held").await;
        let status = convoy.status.as_mut().expect("status");
        status.attention = None;
        status.turn_deliveries.insert(
            "checks-settled".into(),
            flotilla_resources::TurnDeliveryStatus {
                hold: Some(flotilla_resources::ConvoyAttention {
                    source: "checks-settled".into(),
                    reason: "episode limit".into(),
                    raised_at: flotilla_resources::clock::now(),
                }),
                ..Default::default()
            },
        );
        aggregator.apply_convoy_event(WatchEvent::Added(convoy)).await;
        let result = state.result_set().await;
        let row = result.rows.as_convoys().expect("convoys").iter().find(|row| row.name == "held").expect("held row");
        assert_eq!(row.surface_state, SurfaceState::NeedsYou);
        assert_eq!(row.message.as_deref(), Some("episode limit"));
    }
}
