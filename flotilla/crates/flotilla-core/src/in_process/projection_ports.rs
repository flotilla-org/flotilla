use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_change_request::observation::ChangeRequestKey;
use flotilla_discovery::environment_manager::EnvironmentManager;
use flotilla_issue_tracker::IssueProvider;
use flotilla_projections::{ports::EnvironmentSummaries, read_projections::LeafSubscriptionRead, IssueMaterializationResolver};
use flotilla_protocol::{EnvironmentId, EnvironmentInfo, EnvironmentStatus, IssueSource, LifecycleReading, QueryScope, ToolInventory};
use flotilla_provider_runtime::ObservationError;
use flotilla_resources::crew_sessions::CrewSession;
use flotilla_resources::{
    lifecycle_reads::LifecycleReads, normalize_issue_source, LeafFiringRecord, LeafSubscriptionRow, ResolvedIssueSourceBinding,
    VesselPowerState,
};

use super::InProcessDaemon;
use flotilla_crew::leaf_engine::LeafSubscriptionTable;

#[async_trait]
impl IssueMaterializationResolver for InProcessDaemon {
    async fn resolve_issue_sources(&self, scope: &QueryScope) -> Result<Vec<ResolvedIssueSourceBinding>, String> {
        self.resolve_issue_source_bindings(scope).await
    }

    async fn issue_provider_for(&self, source: &IssueSource) -> Result<Arc<dyn IssueProvider>, String> {
        self.issue_provider_for_source(source).await
    }

    async fn forge_root(&self, source: &IssueSource) -> Result<Option<String>, String> {
        // A normalised service with no scheme is a forge's id; any other is its service URL.
        let service = normalize_issue_source(source).service;
        let forge = if service.contains("://") { self.forges.at_service_url(&service).await? } else { self.forges.forge(&service).await? };
        Ok(forge.map(|forge| forge.https_url.trim_end_matches('/').to_owned()))
    }
}

/// The environments registered at this host, each as its record here says it is.
pub(super) struct ProjectionEnvironmentSummaries<'a> {
    pub manager: &'a EnvironmentManager,
    pub lifecycles: &'a dyn LifecycleReads,
}

impl ProjectionEnvironmentSummaries<'_> {
    fn recorded_status(&self, environment: &EnvironmentId) -> EnvironmentStatus {
        let standing = self.lifecycles.environments().and_then(|environments| environments.standing(environment.as_str()));
        let (reading, power) = match standing {
            Ok(Some(standing)) => standing,
            Ok(None) => return EnvironmentStatus::Unknown("this host holds no record of it".into()),
            Err(error) => return EnvironmentStatus::Unknown(error),
        };
        match reading {
            LifecycleReading::Ready { .. } if power.is_some_and(|power| power.state == VesselPowerState::Suspended) => {
                EnvironmentStatus::Stopped
            }
            LifecycleReading::Ready { .. } => EnvironmentStatus::Running,
            LifecycleReading::InProgress | LifecycleReading::Retrying { .. } => EnvironmentStatus::Starting,
            LifecycleReading::Released | LifecycleReading::Lost { .. } => EnvironmentStatus::Stopped,
            LifecycleReading::Failed { reason: cause } | LifecycleReading::Exhausted { cause } | LifecycleReading::GaveUp { cause } => {
                EnvironmentStatus::Failed(cause)
            }
        }
    }
}

impl EnvironmentSummaries for ProjectionEnvironmentSummaries<'_> {
    fn local_inventory(&self) -> ToolInventory {
        crate::convert::inventory_from_bag(&self.manager.local_environment_bag())
    }
    fn host_summary_environments(&self) -> Vec<EnvironmentInfo> {
        self.manager.host_summary_environments(&|environment| self.recorded_status(environment))
    }
    fn visible_environments(&self) -> Vec<EnvironmentInfo> {
        self.manager.visible_environments(&|environment| self.recorded_status(environment))
    }
}

/// Read projections' view of the crew service's shared leaf subscription table.
pub(super) struct LeafSubscriptionDiagnostics(pub LeafSubscriptionTable);

#[async_trait]
impl LeafSubscriptionRead for LeafSubscriptionDiagnostics {
    fn change_request_stale_after(&self) -> Duration {
        self.0.change_request_stale_after()
    }

    async fn change_request_observation_error(&self, subject: &ChangeRequestKey) -> Option<ObservationError> {
        self.0.change_request_observation_error(subject).await
    }

    async fn diagnostics(&self) -> Vec<(LeafSubscriptionRow, Vec<LeafFiringRecord>)> {
        self.0.diagnostics().await
    }
}

impl InProcessDaemon {
    pub(super) fn environment_summaries(&self) -> ProjectionEnvironmentSummaries<'_> {
        ProjectionEnvironmentSummaries { manager: &self.environment_manager, lifecycles: self.lifecycle_reads.as_ref() }
    }
}

impl EnvironmentSummaries for InProcessDaemon {
    fn local_inventory(&self) -> ToolInventory {
        self.environment_summaries().local_inventory()
    }
    fn host_summary_environments(&self) -> Vec<EnvironmentInfo> {
        self.environment_summaries().host_summary_environments()
    }
    fn visible_environments(&self) -> Vec<EnvironmentInfo> {
        self.environment_summaries().visible_environments()
    }
}

/// Receiver evidence, and the Messages on the engine path.
pub(super) struct MessageReceivers(pub(super) Arc<flotilla_engine_messages::MessagePrimitives>);
#[async_trait]
impl flotilla_projections::read_projections::MessageReceiverLoader for MessageReceivers {
    async fn load(
        &self,
        namespace: &str,
        convoys: Vec<flotilla_resources::convoy_reads::ConvoyRead>,
        sessions: Vec<CrewSession>,
        receivers: &[String],
        named: &[(String, String)],
    ) -> Result<Box<dyn flotilla_projections::read_projections::MessageReceiverRead>, String> {
        let primitives = &self.0;
        // No message reads in the old shape until the fleet is designated.
        let messages = if primitives.delivery_wait(namespace).await?.is_some() {
            Some(Vec::new())
        } else {
            Some(primitives.seat_messages(namespace, receivers, named).await.map_err(|e| e.to_string())?)
        };
        Ok(Box::new(MessageReceiverEvidence::of(convoys, sessions, messages)))
    }
}
pub(super) struct MessageReceiverEvidence {
    receivers: flotilla_messaging::MessageReceiverSnapshot,
    sessions: Arc<Vec<CrewSession>>,
    messages: Option<Vec<flotilla_resources::ReadResourceObject<flotilla_resources::Message>>>,
}
impl MessageReceiverEvidence {
    pub(super) fn of(
        convoys: Vec<flotilla_resources::convoy_reads::ConvoyRead>,
        sessions: Vec<CrewSession>,
        messages: Option<Vec<flotilla_resources::ReadResourceObject<flotilla_resources::Message>>>,
    ) -> Self {
        let sessions = Arc::new(sessions);
        let convoys = Arc::new(convoys.into_iter().map(Arc::new).collect());
        let receivers = flotilla_messaging::MessageReceiverSnapshot::from_shared_observations(convoys, Arc::clone(&sessions));
        Self { receivers, sessions, messages }
    }
}
impl flotilla_projections::read_projections::MessageReceiverRead for MessageReceiverEvidence {
    fn sessions(&self) -> &[CrewSession] {
        &self.sessions
    }
    fn may_address_convoy(&self, address: &str, project: &str, convoy: &str) -> bool {
        self.receivers.may_address_convoy(address, project, convoy)
    }
    fn resolve(&self, address: &str) -> Result<Option<CrewSession>, String> {
        self.receivers.resolve(address).map_err(|e| e.to_string())
    }
    fn messages(&self) -> Option<&[flotilla_resources::ReadResourceObject<flotilla_resources::Message>]> {
        self.messages.as_deref()
    }
}

/// The decided store's AgentSessions (#3108): this home's and every followed home's replicas,
/// followed through the store's commits.
#[async_trait]
impl flotilla_projections::ports::AgentSessions for InProcessDaemon {
    async fn follow(&self) -> Result<flotilla_projections::ports::AgentSessionFollow, String> {
        agent_sessions::follow(self.decided_store()).await
    }
}

pub use agent_sessions::DecidedAgentSessions;

/// Provisioning readings whose AgentSessions and Convoys are the daemon's own.
pub(super) struct DecidedReads {
    pub(super) reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
    pub(super) agent_sessions: DecidedAgentSessions,
    pub(super) convoys: Arc<flotilla_engine_convoys::convoy_records::EngineConvoyRecords>,
}

impl flotilla_resources::lifecycle_reads::LifecycleReads for DecidedReads {
    fn home(&self) -> Result<&str, String> {
        self.reads.home()
    }

    fn try_reading(
        &self,
        kind: flotilla_resources::lifecycle_reads::ProvisioningKind,
        name: &str,
        origin: Option<&str>,
    ) -> Result<Option<flotilla_protocol::LifecycleReading>, String> {
        self.reads.try_reading(kind, name, origin)
    }

    fn unreadable(&self, kinds: &[flotilla_schema::KindCode]) -> Result<Vec<flotilla_resources::unreadable::UnreadableRecord>, String> {
        self.reads.unreadable(kinds)
    }

    fn environments(&self) -> Result<&dyn flotilla_resources::environment_records::EnvironmentRecords, String> {
        self.reads.environments()
    }

    fn clones(&self) -> Result<&dyn flotilla_resources::clone_records::CloneRecords, String> {
        self.reads.clones()
    }

    fn image_builds(&self) -> Result<&dyn flotilla_resources::image_build_records::ImageBuildRecords, String> {
        self.reads.image_builds()
    }

    fn checkouts(&self) -> Result<&dyn flotilla_resources::checkout_records::CheckoutRecords, String> {
        self.reads.checkouts()
    }

    fn agent_sessions(&self) -> Result<&dyn flotilla_resources::agent_activity::AgentSessionReads, String> {
        Ok(&self.agent_sessions)
    }

    fn terminals(
        &self,
        why: flotilla_resources::lifecycle_reads::TerminalsOnly,
    ) -> Result<&dyn flotilla_resources::terminal_records::TerminalRecords, String> {
        self.reads.terminals(why)
    }

    fn feeders(&self) -> Result<&dyn flotilla_resources::feeder_records::FeederRecords, String> {
        self.reads.feeders()
    }

    fn vessels(&self) -> Result<&dyn flotilla_resources::vessel_records::VesselRecords, String> {
        self.reads.vessels()
    }

    fn convoys(&self) -> Result<&dyn flotilla_resources::convoy_records::ConvoyRecords, String> {
        Ok(&*self.convoys)
    }

    fn joins(&self) -> Result<&flotilla_resources::held_joins::HeldJoins, String> {
        self.reads.joins()
    }

    fn deliveries(&self) -> Result<&flotilla_resources::launch_observations::DeliveryObservations, String> {
        self.reads.deliveries()
    }
}

pub(super) mod agent_sessions {
    use std::{collections::BTreeMap, sync::Arc};

    use chrono::{DateTime, Utc};
    use flotilla_engine_store::follow::Followed;
    use flotilla_engine_store::views::{ViewRead, Views};
    use flotilla_engine_store::watch::EngineWatch;
    use flotilla_engine_store::{store::StoreError, stream::Service};
    use flotilla_projections::ports::{AgentSessionFollow, AgentSessionKey, AgentSessionUpdate};
    use flotilla_protocol::{AgentActivity, AgentSessionEnd, AgentSessionReading, NodeId};
    use flotilla_resources::agent_activity::{
        home_current, home_stale_at, AgentActivityView, AgentSessionChange, AgentSessionReads, ProgressFacts,
    };
    use flotilla_schema::Kind;
    use flotilla_schema::Kind as StoredKind;
    use flotilla_state_machines::{
        machines::agent_session::{Activity, AgentSession, EndReason},
        Resource,
    };
    use futures::StreamExt;

    const CODE: flotilla_schema::KindCode = <Resource<AgentSession> as StoredKind>::CODE;

    pub(super) async fn follow(service: Arc<Service>) -> Result<AgentSessionFollow, String> {
        let home = NodeId::new(service.home());
        // Started first: a write landing before the read below still reaches the stream.
        let watch = EngineWatch::start_hearing(Arc::clone(&service), [CODE]).map_err(|error| error.to_string())?;
        let views = Views::of(&service.store()).map_err(|error| error.to_string())?;
        let read = views.read().map_err(|error| error.to_string())?;
        let held = read
            .homes()
            .flat_map(|home| {
                scan(&read, home).into_iter().map(move |(name, reading)| (AgentSessionKey { home: NodeId::new(home), name }, reading))
            })
            .collect();
        let heard = heard_from(&service);
        let held_heard = heard.iter().map(|(home, at)| (home.clone(), *at)).collect();
        // A commit that hears from another home wakes the watch, a keepalive-only round
        // included, so each home's heard time is read again then: one wake per keepalive, and no
        // timer.
        let updates = futures::stream::unfold((watch, views, service, heard), |(mut watch, views, service, mut last)| async move {
            loop {
                watch.woken().await;
                let followed = watch.take();
                let mut found = match views.read() {
                    Ok(read) => updates(&read, followed),
                    Err(error) => {
                        tracing::warn!(%error, "the AgentSession follow could not read the views; it reads again at the next write");
                        Vec::new()
                    }
                };
                for (home, at) in heard_from(&service) {
                    if last.get(&home) != Some(&at) {
                        last.insert(home.clone(), at);
                        found.push(AgentSessionUpdate::Heard { home, at });
                    }
                }
                if !found.is_empty() {
                    return Some((futures::stream::iter(found), (watch, views, service, last)));
                }
            }
        })
        .flatten()
        .boxed();
        Ok(AgentSessionFollow { home, held, heard: held_heard, updates })
    }

    /// When this store last heard from each other home it follows: the home time its latest
    /// applied keepalive carried. A home never heard from is left out.
    pub(in crate::in_process) fn heard_from(service: &Service) -> BTreeMap<NodeId, DateTime<Utc>> {
        service
            .homes()
            .into_iter()
            .filter(|home| home != service.home())
            .filter_map(|home| {
                let at = service.watermark(&home).ok()?.applied_through.to_datetime()?;
                (at > DateTime::<Utc>::UNIX_EPOCH).then(|| (NodeId::new(&home), at))
            })
            .collect()
    }

    /// Keyed reads of the decided store's AgentSessions, with whether each one's home is current
    /// by the daemon's clock.
    pub struct DecidedAgentSessions {
        service: Arc<Service>,
        clock: Arc<dyn flotilla_resources::Clock>,
        progress: Arc<ProgressFacts>,
    }

    impl DecidedAgentSessions {
        /// Reads `service`'s AgentSessions, joined with what this daemon has seen of its own
        /// sessions' progress.
        pub fn new(service: Arc<Service>, clock: Arc<dyn flotilla_resources::Clock>, progress: Arc<ProgressFacts>) -> Self {
            Self { service, clock, progress }
        }
    }

    impl AgentSessionReads for DecidedAgentSessions {
        fn read(&self, name: &str, origin: Option<&str>) -> Result<Option<AgentActivityView>, String> {
            let own = self.service.home();
            let home = origin.unwrap_or(own);
            let read =
                Views::of(&self.service.store()).and_then(|views| views.read()).map_err(|error| format!("AgentSession/{name}: {error}"))?;
            let reading = load(&read, name, home).map_err(|error| error.to_string())?;
            let (current, stale_at) = if home == own {
                (true, None)
            } else {
                let heard = self.service.watermark(home).map_err(|error| error.to_string())?.applied_through.to_datetime();
                let heard = heard.filter(|at| *at > DateTime::<Utc>::UNIX_EPOCH);
                let current = home_current(heard, self.clock.now());
                (current, heard.filter(|_| current).map(home_stale_at))
            };
            let progress = (home == own).then(|| self.progress.get(name));
            Ok(reading.map(|reading| AgentActivityView { reading, current, stale_at, progress }))
        }

        fn changes(&self) -> Result<futures::stream::BoxStream<'static, AgentSessionChange>, String> {
            // Woken by keepalives too: a home heard from again is a change to its readings.
            let watch = EngineWatch::start_hearing(Arc::clone(&self.service), [CODE]).map_err(|error| error.to_string())?;
            let heard = heard_from(&self.service);
            let changes = futures::stream::unfold((watch, Arc::clone(&self.service), heard), |(mut watch, service, mut last)| async move {
                loop {
                    let own = service.home().to_owned();
                    watch.woken().await;
                    let mut found = session_changes(&own, watch.take());
                    for (home, at) in heard_from(&service) {
                        if last.get(&home) != Some(&at) {
                            found.push(AgentSessionChange::Heard { origin: home.as_str().to_owned() });
                            last.insert(home, at);
                        }
                    }
                    if !found.is_empty() {
                        return Some((futures::stream::iter(found), (watch, service, last)));
                    }
                }
            });
            Ok(changes.flatten().boxed())
        }
    }

    /// What one pass over the log tells a reader of some sessions, without reading them.
    fn session_changes(own: &str, followed: Vec<Followed>) -> Vec<AgentSessionChange> {
        followed
            .into_iter()
            .map(|followed| match followed {
                Followed::Changed(identity) => {
                    AgentSessionChange::Changed { origin: (identity.home != own).then_some(identity.home), name: identity.name }
                }
                Followed::Rescan(_) => AgentSessionChange::Rescanned,
            })
            .collect()
    }

    /// What one pass over the log found, in log order: written sessions as they are now, and
    /// a home's whole set where it must be reread.
    fn updates(read: &ViewRead, followed: Vec<Followed>) -> Vec<AgentSessionUpdate> {
        let mut updates = Vec::new();
        let mut changed = Vec::new();
        for followed in followed {
            match followed {
                Followed::Changed(identity) => {
                    // One this build cannot decode has no reading to show; a reader by name is refused.
                    let reading = load(read, &identity.name, &identity.home).ok().flatten();
                    changed.push((AgentSessionKey { home: NodeId::new(&identity.home), name: identity.name }, reading));
                }
                Followed::Rescan(home) => {
                    if !changed.is_empty() {
                        updates.push(AgentSessionUpdate::Changed(std::mem::take(&mut changed)));
                    }
                    let sessions = scan(read, &home);
                    updates.push(AgentSessionUpdate::Home { home: NodeId::new(&home), sessions });
                }
            }
        }
        if !changed.is_empty() {
            updates.push(AgentSessionUpdate::Changed(changed));
        }
        updates
    }

    fn load(read: &ViewRead, name: &str, home: &str) -> Result<Option<AgentSessionReading>, StoreError> {
        Ok(read.get::<Resource<AgentSession>>(name, home)?.map(|session| reading(&session)))
    }

    /// Every session at `home` that reads, each decoded for its reading and let go.
    fn scan(read: &ViewRead, home: &str) -> Vec<(String, AgentSessionReading)> {
        let names = read.names(<Resource<AgentSession> as Kind>::CODE, "", home);
        names.filter_map(|name| Some((name.to_owned(), load(read, name, home).ok().flatten()?))).collect()
    }

    fn reading(session: &Resource<AgentSession>) -> AgentSessionReading {
        let state = session.state();
        let observation = state.observation();
        AgentSessionReading {
            ended: state.end_reason().map(|reason| match reason {
                EndReason::Completed => AgentSessionEnd::Completed,
                EndReason::Lost => AgentSessionEnd::Lost,
            }),
            activity: observation.as_ref().map(|observation| match observation.activity {
                Activity::Working => AgentActivity::Working,
                Activity::NeedsInput => AgentActivity::NeedsInput,
                Activity::Idle => AgentActivity::Idle,
                Activity::Interrupted => AgentActivity::Interrupted,
            }),
            activity_since: observation.as_ref().and_then(|observation| observation.activity_since.to_datetime()),
            stop_notice: observation.as_ref().and_then(|observation| observation.stop.as_ref()).map(|stop| stop.text.to_string()),
            stop_resets_at: observation
                .as_ref()
                .and_then(|observation| observation.stop.as_ref()?.resets_at)
                .and_then(|at| at.to_datetime()),
            activity_cause: observation.map(|observation| observation.activity_cause.into()),
            stale: false,
        }
    }
}
