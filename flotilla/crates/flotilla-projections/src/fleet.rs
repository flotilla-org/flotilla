//! Fleet views and health evidence from replicated resources.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use flotilla_protocol::{
    result_set::{ConvoyRow, ResultSet, Rows, SurfaceState},
    CanonicalHostId, ChangeStreamStatus, CredentialAttention, CredentialAttentionSeverity, FleetListRow, FleetObservationAgreement,
    FleetStaleness, HostName, NodeId,
};
use flotilla_resources::canonical_placement_host_ref_from_sources;
use flotilla_resources::checkout_records::{latest_launches, CheckoutHolder};
use flotilla_resources::LifecycleAuthority;
use flotilla_resources::{
    convoy_reads,
    crew_sessions::{self, CrewSession, CrewState},
    Host as ResourceHost, HostStatus as ResourceHostStatus, ReadResourceObject, ResourceProvenance,
};
use tracing::debug;

use crate::aggregator_projection::AggregatorProjectionState;
use crate::host_registry::HostRegistry;

pub const FLEET_REPLICA_FRESH_SECS: i64 = 90;

/// A stopped Message controller affects every receiver on this host.
/// Use the durable host condition for explain and fleet attention alike.
pub fn message_controller_failure(status: &ResourceHostStatus) -> Option<&flotilla_resources::HostCondition> {
    status.conditions.iter().find(|condition| {
        matches!(condition.condition_type.as_str(), "Controller/Message" | "ControllerLoop/Message")
            && condition.value == flotilla_resources::ConditionValue::False
    })
}

/// The controllers of the daemon `status` describes that have given up, each with its last error.
pub fn stopped_controllers(status: &ResourceHostStatus) -> Vec<String> {
    let stopped = |condition: &&flotilla_resources::HostCondition| {
        condition.reason == flotilla_resources::RESTART_BUDGET_EXHAUSTED && condition.value == flotilla_resources::ConditionValue::False
    };
    status.conditions.iter().filter(stopped).map(|condition| condition.message.clone()).collect()
}

pub fn replica_sync_is_fresh(last_sync: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now.signed_duration_since(last_sync).num_seconds() <= FLEET_REPLICA_FRESH_SECS
}

pub async fn is_host_self_report(source: &ReadResourceObject<ResourceHost>, host_registry: &HostRegistry) -> bool {
    let ResourceProvenance::Replica { origin_root, .. } = &source.provenance else { return false };
    host_registry
        .environment_id_for_node(origin_root)
        .await
        .and_then(|environment_id| environment_id.host_id().map(ToString::to_string))
        .is_some_and(|host_id| host_id == source.object.metadata.name)
}

pub struct ReplicatedHostReport<'a> {
    pub host_id: &'a str,
    /// When this host's home last completed a change-stream round here; `None` until it has.
    pub followed_at: Option<DateTime<Utc>>,
    pub status: Option<&'a ResourceHostStatus>,
}

/// Each peer host's self-report, from the home most recently followed when several name it.
pub async fn replicated_host_reports<'a>(
    sources: &'a [ReadResourceObject<ResourceHost>],
    host_registry: &HostRegistry,
    streams: &HashMap<NodeId, ChangeStreamStatus>,
) -> HashMap<HostName, ReplicatedHostReport<'a>> {
    let mut reports = HashMap::<HostName, ReplicatedHostReport<'a>>::new();
    for source in sources {
        let ResourceProvenance::Replica { origin_root, .. } = &source.provenance else { continue };
        if !is_host_self_report(source, host_registry).await {
            continue;
        }
        let Some(host) = host_registry.host_name_for_node(origin_root).await else { continue };
        let followed_at = streams.get(origin_root).and_then(|stream| stream.followed_at);
        if reports.get(&host).is_some_and(|existing| {
            existing.followed_at > followed_at
                || (existing.followed_at == followed_at && existing.host_id <= source.object.metadata.name.as_str())
        }) {
            continue;
        }
        reports.insert(
            host,
            ReplicatedHostReport { host_id: &source.object.metadata.name, followed_at, status: source.object.status.as_ref() },
        );
    }
    reports
}

/// A peer row's staleness from when its home was last followed here.
pub fn followed_staleness(followed_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> FleetStaleness {
    match followed_at {
        Some(last_sync) if replica_sync_is_fresh(last_sync, now) => FleetStaleness::Fresh { last_sync },
        Some(last_sync) => FleetStaleness::Stale { last_sync },
        None => FleetStaleness::Unreachable { last_sync: None, message: "change stream not followed yet".into() },
    }
}

#[derive(Debug, Clone)]
pub enum ChangeStreamUpdate {
    /// A source tail advanced, but does not prove its full snapshot is servable.
    Progress(u64),
    /// A complete follower round, or a source snapshot, clears prior failures.
    Healthy {
        watermark: u64,
        at: DateTime<Utc>,
    },
    Failure {
        watermark: Option<u64>,
        message: String,
    },
}

/// One home's committed watermark here and how its rounds go.
#[derive(Default)]
struct HomeStream {
    watermark: u64,
    followed_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    consecutive_failures: u64,
}

impl HomeStream {
    /// The home fails when its last round failed, or when its rounds stopped: a home whose
    /// follower ended ages out. A home still on its first round is neither followed nor failing.
    fn status(&self, now: DateTime<Utc>) -> ChangeStreamStatus {
        let last_error = match (&self.last_error, self.followed_at) {
            (Some(error), _) => Some(error.clone()),
            (None, Some(at)) if !replica_sync_is_fresh(at, now) => Some(format!("no round since {}", at.format("%Y-%m-%d %H:%M:%S UTC"))),
            (None, _) => None,
        };
        ChangeStreamStatus {
            watermark: self.watermark,
            followed_at: self.followed_at,
            consecutive_failures: if last_error.is_some() { self.consecutive_failures } else { 0 },
            last_error,
        }
    }
}

pub struct FleetService {
    aggregator_projection_state: AggregatorProjectionState,
    host_name: HostName,
    canonical_local_host_id: Option<CanonicalHostId>,
    change_streams: std::sync::RwLock<HashMap<NodeId, HomeStream>>,
    /// This host's own log as its followers are served it.
    serving: std::sync::RwLock<Option<ChangeStreamStatus>>,
}

impl FleetService {
    pub fn new(
        aggregator_projection_state: AggregatorProjectionState,
        host_name: HostName,
        canonical_local_host_id: Option<CanonicalHostId>,
    ) -> Self {
        Self {
            change_streams: Default::default(),
            serving: Default::default(),
            aggregator_projection_state,
            host_name,
            canonical_local_host_id,
        }
    }

    pub fn replication_failures(&self, now: DateTime<Utc>) -> HashMap<NodeId, BTreeMap<String, String>> {
        let mut failures = HashMap::<NodeId, BTreeMap<String, String>>::new();
        let streams = self.change_streams.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        for (peer, stream) in streams.iter() {
            // A home whose rounds only aged is stale, which its last round already says; a failure
            // is a round that errored.
            if stream.last_error.is_none() {
                continue;
            }
            let state = stream.status(now);
            if let Some(error) = state.last_error {
                failures.entry(peer.clone()).or_default().insert(
                    "change-stream".into(),
                    format!("watermark {}, {} consecutive failures: {error}", state.watermark, state.consecutive_failures),
                );
            }
        }
        failures
    }

    /// Each followed home's status as of `now`.
    pub fn change_streams(&self, now: DateTime<Utc>) -> HashMap<NodeId, ChangeStreamStatus> {
        let streams = self.change_streams.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        streams.iter().map(|(home, state)| (home.clone(), state.status(now))).collect()
    }

    pub fn serving(&self) -> Option<ChangeStreamStatus> {
        self.serving.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Records serving this host's own log: a snapshot served, its tail advancing, or a
    /// resource it cannot serve.
    pub fn report_serving(&self, update: ChangeStreamUpdate) {
        let mut serving = self.serving.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = serving.get_or_insert_with(ChangeStreamStatus::default);
        match update {
            ChangeStreamUpdate::Progress(watermark) => state.watermark = watermark,
            ChangeStreamUpdate::Healthy { watermark, at } => {
                state.watermark = watermark;
                state.followed_at = Some(at);
                state.last_error = None;
                state.consecutive_failures = 0;
            }
            ChangeStreamUpdate::Failure { watermark, message } => {
                if let Some(watermark) = watermark {
                    state.watermark = watermark;
                }
                state.last_error = Some(message);
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
            }
        }
    }

    /// Records a round of `home`'s log.
    pub fn report_change_stream(&self, home: &NodeId, update: ChangeStreamUpdate) {
        let mut streams = self.change_streams.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = streams.entry(home.clone()).or_default();
        match update {
            ChangeStreamUpdate::Progress(watermark) => state.watermark = watermark,
            ChangeStreamUpdate::Healthy { watermark, at } => {
                state.watermark = watermark;
                state.followed_at = Some(at);
                state.last_error = None;
                state.consecutive_failures = 0;
            }
            ChangeStreamUpdate::Failure { watermark, message } => {
                if let Some(watermark) = watermark {
                    state.watermark = watermark;
                }
                state.last_error = Some(message);
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
            }
        }
    }

    fn host_name_for_canonical_ref(&self, canonical_ref: &CanonicalHostId) -> HostName {
        if self.canonical_local_host_id.as_ref() == Some(canonical_ref) {
            self.host_name.clone()
        } else {
            HostName::new(canonical_ref.as_str())
        }
    }

    /// The host `session` runs on, `environments` naming each environment's; none while its origin is
    /// not mapped to one.
    async fn session_host(
        &self,
        session: &CrewSession,
        environments: &HashMap<String, String>,
        hosts: &[ReadResourceObject<ResourceHost>],
        host_registry: &HostRegistry,
    ) -> Option<HostName> {
        if let Some(origin) = session.origin().map(NodeId::new) {
            // The origin may arrive before its host summary. Wait for the mapping instead of exposing a phantom host.
            let host = host_registry.host_name_for_node(&origin).await;
            if host.is_none() {
                debug!(origin = %origin, session = %session.name(), "omitting fleet row until host origin is mapped");
            }
            return host;
        }
        let Some(host_ref) = environments.get(session.environment()).map(String::as_str) else { return Some(self.host_name.clone()) };
        let named = canonical_placement_host_ref_from_sources(hosts, host_ref).ok().flatten();
        Some(match named {
            Some(target) => self.host_name_for_canonical_ref(&target.reference),
            None if self.canonical_local_host_id.as_ref().is_some_and(|local| local.as_str() == host_ref) => self.host_name.clone(),
            None => HostName::new(host_ref),
        })
    }

    /// What each host's row of the fleet's health counts of its crews and convoys, read from the
    /// crew sessions and, in place, the convoys this home's projection holds.
    pub async fn work_by_host(
        &self,
        hosts: &[ReadResourceObject<ResourceHost>],
        namespace: &str,
        host_registry: &HostRegistry,
        lifecycles: &dyn crate::ports::LifecycleReads,
    ) -> Result<HashMap<HostName, HostWork>, String> {
        let sessions = crew_sessions::listed(lifecycles)?;
        let environments =
            environment_hosts(lifecycles, self.canonical_local_host_id.as_ref(), sessions.iter().map(|session| session.environment()))?;
        let mut crewed = Vec::with_capacity(sessions.len());
        for session in &sessions {
            if let Some(host) = self.session_host(session, &environments, hosts, host_registry).await {
                crewed.push((host, session.convoy()));
            }
        }
        let convoys = self.aggregator_projection_state.convoys().await;
        let convoys = || convoys.rows().filter(|row| row.resource.namespace == namespace);
        let by_name = convoys().map(|row| (row.resource.name.as_str(), row)).collect::<HashMap<_, _>>();
        let mut work = HashMap::<HostName, HostWork>::new();
        for (host, convoy) in &crewed {
            let work = work.entry(host.clone()).or_default();
            work.crews += 1;
            let Some(convoy) = convoy else { continue };
            let row = by_name.get(convoy);
            let label = row.map(|row| convoy_label(row.address_role.as_deref().unwrap_or(&row.name), row));
            work.count(convoy, label.unwrap_or_else(|| (*convoy).to_owned()), row.map(|row| row.surface_state).unwrap_or_default());
        }
        let crewed = crewed.iter().filter_map(|(_, convoy)| *convoy).collect::<HashSet<_>>();
        for row in convoys().filter(|row| !crewed.contains(row.resource.name.as_str())) {
            let host = row.resource.host.as_ref().unwrap_or(&self.host_name);
            work.entry(host.clone()).or_default().count(&row.resource.name, convoy_label(&row.name, row), row.surface_state);
        }
        Ok(work)
    }

    /// Project an explicit request inventory. Selection and storage reads belong
    /// to the caller, `sessions` among them; the same row/provenance logic serves scoped and full views.
    pub async fn rows(
        &self,
        reads: &crate::read_projections::ProjectionReads,
        sessions: &[CrewSession],
        namespace: &str,
        host_registry: &HostRegistry,
        lifecycles: &dyn crate::ports::LifecycleReads,
    ) -> Result<Vec<FleetListRow>, String> {
        let now = flotilla_resources::clock::now();
        let streams = self.change_streams(now);

        let host_sources = reads.hosts.listed(namespace).await.map_err(|err| err.to_string())?;
        let result_sets = vec![self.aggregator_projection_state.result_set().await];
        let placement_by_convoy = result_sets
            .iter()
            .filter_map(|result_set| result_set.rows.as_convoys())
            .flatten()
            .filter_map(|convoy| {
                convoy
                    .placement_decision
                    .clone()
                    .map(|decision| ((convoy.resource.namespace.clone(), convoy.resource.name.clone()), decision))
            })
            .collect::<HashMap<_, _>>();
        let surface_by_convoy = result_sets
            .iter()
            .filter_map(|result_set| result_set.rows.as_convoys())
            .flatten()
            .map(|convoy| ((convoy.resource.namespace.clone(), convoy.resource.name.clone()), convoy.surface_state))
            .collect::<HashMap<_, _>>();
        // The hosts the sessions' environments run on, from the engine's records.
        let environment_map =
            environment_hosts(lifecycles, self.canonical_local_host_id.as_ref(), sessions.iter().map(|session| session.environment()))?;
        // The Aggregator maintains this catalog from watch events. Health polls
        // consume projected rows, never stored Convoy bodies or frozen workflows.
        let convoy_addresses = result_sets
            .iter()
            .filter_map(|set| set.rows.as_convoys())
            .flatten()
            .map(|convoy| (convoy.resource.name.clone(), convoy_label(convoy.address_role.as_deref().unwrap_or(&convoy.name), convoy)))
            .collect::<HashMap<_, _>>();
        // A crewed convoy's checkout authority, from the checkouts the engine holds for it: adopted
        // when it holds an adopted one, else managed (#3108).
        let crewed = sessions.iter().filter_map(CrewSession::convoy).collect::<HashSet<_>>();
        let mut authority_by_convoy = HashMap::new();
        if !crewed.is_empty() {
            let checkouts = lifecycles.checkouts()?;
            for convoy in crewed {
                let holder = CheckoutHolder::named(convoy);
                let held = latest_launches(checkouts.held(&holder)?);
                let authority = if held.values().any(|checkout| matches!(checkout.spec, flotilla_resources::CheckoutSpec::Observed(_))) {
                    Some(LifecycleAuthority::Adopted)
                } else {
                    (!held.is_empty()).then_some(LifecycleAuthority::Managed)
                };
                if let Some(authority) = authority {
                    authority_by_convoy.insert(convoy.to_owned(), Some(authority.as_label_value().to_string()));
                }
            }
        }

        let mut rows = Vec::new();
        for session in sessions {
            let remote_origin = session.origin().map(NodeId::new);
            let convoy = session.convoy().unwrap_or("-").to_owned();
            let crew = match session.work() {
                Some(task) => format!("{task}/{}", session.role()),
                None => session.role().to_owned(),
            };
            let agent = crew_sessions::agent_view(lifecycles, session);
            let attention = session.attention(agent.as_ref());
            // This home's notes alone say it; another home's convoy has none here, and an ended one none.
            let read = convoy_reads::get(lifecycles, &convoy).ok().flatten();
            let waiting_for = session.work().and_then(|work| read?.notes.waiting_for(work, session.role()));
            let convoy_key = (namespace.to_owned(), convoy.clone());
            let Some(host) = self.session_host(session, &environment_map, &host_sources, host_registry).await else { continue };
            rows.push(
                FleetListRow::builder()
                    .convoy(convoy_addresses.get(&convoy).cloned().unwrap_or_else(|| convoy.clone()))
                    .maybe_convoy_ref((convoy != "-").then_some(convoy.clone()))
                    .vessel(session.environment().to_owned())
                    .maybe_authority(authority_by_convoy.get(&convoy).cloned().flatten())
                    .crew(crew)
                    .crew_state(session_status_label(session.state()))
                    .surface_state(surface_by_convoy.get(&convoy_key).copied().unwrap_or_default())
                    .maybe_attention(attention)
                    .maybe_waiting_for(waiting_for)
                    .host(host)
                    .maybe_placement_decision(placement_by_convoy.get(&convoy_key).cloned())
                    .namespace(namespace.to_owned())
                    .session(session.name().to_owned())
                    .staleness(match &remote_origin {
                        Some(origin_root) => followed_staleness(streams.get(origin_root).and_then(|stream| stream.followed_at), now),
                        None => FleetStaleness::Local,
                    })
                    .build(),
            );
        }
        append_crewless_convoy_rows(&mut rows, namespace, &result_sets, &self.host_name, FleetStaleness::Local);
        let context_by_convoy = result_sets
            .iter()
            .filter_map(|result_set| result_set.rows.as_convoys())
            .flatten()
            .map(|convoy| {
                ((convoy.resource.namespace.clone(), convoy.resource.name.clone()), (convoy.subjects.clone(), convoy.home.clone()))
            })
            .collect::<HashMap<_, _>>();
        for row in &mut rows {
            if let Some(convoy_ref) = &row.convoy_ref {
                if let Some((subjects, home)) = context_by_convoy.get(&(row.namespace.clone(), convoy_ref.clone())) {
                    row.subjects = subjects.clone();
                    row.convoy_home = Some(home.clone());
                }
            }
        }
        {
            let reports = replicated_host_reports(&host_sources, host_registry, &streams).await;
            for row in &mut rows {
                if row.host == self.host_name || !matches!(row.staleness, FleetStaleness::Local) {
                    continue;
                }
                if let Some(report) = reports.get(&row.host) {
                    row.staleness = followed_staleness(report.followed_at, now);
                }
            }
        }
        rows.sort_by(|left, right| {
            (&left.convoy, left.host.as_str(), &left.vessel, &left.crew).cmp(&(
                &right.convoy,
                right.host.as_str(),
                &right.vessel,
                &right.crew,
            ))
        });
        Ok(rows)
    }
}

pub fn session_status_label(state: CrewState) -> String {
    match state {
        CrewState::Starting => "starting",
        CrewState::Running => "running",
        CrewState::Lost => "lost",
        CrewState::Stopped => "stopped",
        CrewState::Failed => "failed",
    }
    .to_string()
}

/// The crews and convoys at work on one host.
#[derive(Debug, Default)]
pub struct HostWork {
    pub crews: usize,
    /// The convoys, by the label a listing shows: the launches of one role count once.
    pub convoys: HashSet<String>,
    /// How each convoy launch stands, by its record's name.
    pub surfaces: HashMap<String, SurfaceState>,
}

impl HostWork {
    fn count(&mut self, launch: &str, label: String, surface: SurfaceState) {
        self.convoys.insert(label);
        self.surfaces.entry(launch.to_owned()).or_insert(surface);
    }

    /// How many of the convoys stand as `is` says.
    pub fn standing(&self, is: impl Fn(&SurfaceState) -> bool) -> usize {
        self.surfaces.values().filter(|surface| is(surface)).count()
    }
}

/// What a listing calls the convoy of `row`, in its project, as `role`.
fn convoy_label(role: &str, row: &ConvoyRow) -> String {
    format!("{role} @ {}", row.project_ref)
}

/// One attention entry per expired or near-expiry credential scope on a host,
/// derived from the `credential_expiry` capability its heartbeat publishes.
pub fn host_credential_attention(
    status: &ResourceHostStatus,
    now: DateTime<Utc>,
    warning_window: chrono::Duration,
) -> Vec<CredentialAttention> {
    let Ok(expiry) = status.credential_expiry() else {
        return vec![CredentialAttention {
            severity: CredentialAttentionSeverity::Unreadable,
            message: "credential expiry capability is unreadable".to_string(),
        }];
    };
    let mut attention = Vec::new();
    for (scope, entry) in expiry {
        let label = if scope == flotilla_resources::AMBIENT_CLAUDE_CREDENTIAL_SCOPE {
            "ambient claude login".to_string()
        } else {
            format!("credential `{scope}`")
        };
        if let Some(expired_at) = entry.expired_at(now) {
            attention.push(CredentialAttention {
                severity: CredentialAttentionSeverity::Expired,
                message: format!("{label} expired on {}", expired_at.format("%Y-%m-%d")),
            });
        } else if let Some(expires_at) = entry.expires_within(now, warning_window) {
            attention.push(CredentialAttention {
                severity: CredentialAttentionSeverity::Expiring,
                message: format!("{label} expires on {}", expires_at.format("%Y-%m-%d")),
            });
        }
    }
    attention
}

/// Whether the link this host's Tender reports and the host's own heartbeat agree: a linked host
/// should be heartbeating, and an unlinked one should have fallen silent.
pub fn fleet_observation_agreement(
    linked: bool,
    heartbeat_at: Option<DateTime<Utc>>,
    heartbeat_fresh: bool,
    daemon_generation: Option<&str>,
    is_local: bool,
) -> FleetObservationAgreement {
    if is_local {
        FleetObservationAgreement::Agree
    } else if linked != heartbeat_fresh {
        FleetObservationAgreement::Disagree
    } else if heartbeat_at.is_none() || daemon_generation.is_none() {
        FleetObservationAgreement::Unknown
    } else {
        FleetObservationAgreement::Agree
    }
}

pub fn format_resource_replication_failures(failures: &[ResourceReplicationFailure]) -> Option<String> {
    if failures.is_empty() {
        return None;
    }
    Some(format!(
        "resource replication failed: {}",
        failures.iter().map(|failure| format!("{}: {}", failure.kind, failure.message)).collect::<Vec<_>>().join("; ")
    ))
}

pub fn join_replica_errors(first: Option<&str>, second: Option<&str>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first}; {second}")),
        (Some(message), None) | (None, Some(message)) => Some(message.to_string()),
        (None, None) => None,
    }
}

#[derive(Debug, Clone)]
pub struct ResourceReplicationFailure {
    pub kind: String,
    pub message: String,
}

fn convoy_state_label(row: &ConvoyRow) -> String {
    let Some(phase) = row.phase else {
        return format!("unreadable: {}", row.unreadable.as_deref().unwrap_or("no reason recorded"));
    };
    match row.message.as_deref().filter(|message| !message.trim().is_empty()) {
        Some(message) => format!("{phase}: {message}"),
        None => phase.to_string(),
    }
}

fn append_crewless_convoy_rows(
    rows: &mut Vec<FleetListRow>,
    target_namespace: &str,
    result_sets: &[ResultSet],
    host: &HostName,
    staleness: FleetStaleness,
) {
    let mut convoys_with_crew: HashSet<String> = rows.iter().filter_map(|row| row.convoy_ref.clone()).collect();
    for result_set in result_sets {
        let Rows::Convoys { rows: convoys, .. } = &result_set.rows else { continue };
        for row in convoys {
            if row.resource.namespace != target_namespace {
                continue;
            }
            if !convoys_with_crew.insert(row.resource.name.clone()) {
                continue;
            }
            let display = convoy_label(&row.name, row);
            rows.push(
                FleetListRow::builder()
                    .convoy(display)
                    .convoy_ref(row.resource.name.clone())
                    .vessel("-")
                    .crew("-")
                    .crew_state(convoy_state_label(row))
                    .promise_counts(row.promise_counts.clone())
                    .surface_state(row.surface_state)
                    .host(row.resource.host.clone().unwrap_or_else(|| host.clone()))
                    .maybe_placement_decision(row.placement_decision.clone())
                    .namespace(target_namespace)
                    .staleness(staleness.clone())
                    .build(),
            );
        }
    }
}

pub(crate) fn environment_host_ref(spec: &flotilla_resources::EnvironmentSpec) -> Option<&str> {
    spec.host_direct.as_ref().map(|spec| spec.host_ref.as_str()).or_else(|| spec.docker.as_ref().map(|spec| spec.host_ref.as_str()))
}

/// The host each of `names` runs on, for those the engine holds and that run on a host. One whose
/// provider is `here`'s runs there, whatever the rest of it says, so only the others are read whole.
pub(crate) fn environment_hosts<'a>(
    lifecycles: &dyn crate::ports::LifecycleReads,
    here: Option<&CanonicalHostId>,
    names: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, String>, String> {
    let names = names.into_iter().collect::<std::collections::BTreeSet<_>>();
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let environments = lifecycles.environments()?;
    let mut hosts = HashMap::new();
    for name in names {
        let provider = environments.provider_host(name)?;
        if let Some(here) = here.filter(|here| provider.as_deref() == Some(here.as_str())) {
            hosts.insert(name.to_owned(), here.to_string());
            continue;
        }
        if let Some(host) = environments.find(name)?.as_ref().and_then(|environment| environment_host_ref(&environment.spec)) {
            hosts.insert(name.to_owned(), host.to_owned());
        }
    }
    Ok(hosts)
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{ConvoyPhase, ResourceRef};

    use super::*;

    #[test]
    fn crewless_convoy_rows_preserve_resource_host() {
        let local = HostName::new("local");
        let remote = HostName::new("remote");
        let convoy = ConvoyRow::builder()
            .resource(ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", "convoy").on_host(remote.clone()))
            .home(remote.clone())
            .name("convoy".to_string())
            .workflow_ref("workflow".to_string())
            .project_ref("flotilla".to_string())
            .phase(ConvoyPhase::Landed)
            .build();
        let result_sets = vec![ResultSet { seq: 1, rows: Rows::Convoys { scope: None, rows: vec![convoy] }, state: Default::default() }];

        let mut merged_rows = Vec::new();
        append_crewless_convoy_rows(&mut merged_rows, "flotilla", &result_sets, &local, FleetStaleness::Local);
        assert_eq!(merged_rows.len(), 1);
        assert_eq!(merged_rows[0].host, remote);
    }

    #[test]
    fn an_unreadable_crewless_convoy_reads_as_unreadable_not_pending() {
        let convoy = ConvoyRow::builder()
            .resource(ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", "convoy"))
            .home(flotilla_protocol::HostName::new("local"))
            .name("convoy".to_string())
            .workflow_ref("workflow".to_string())
            .project_ref("flotilla".to_string())
            .unreadable("admission document does not decode")
            .build();
        let result_sets = vec![ResultSet { seq: 1, rows: Rows::Convoys { scope: None, rows: vec![convoy] }, state: Default::default() }];

        let mut merged_rows = Vec::new();
        append_crewless_convoy_rows(&mut merged_rows, "flotilla", &result_sets, &HostName::new("local"), FleetStaleness::Local);
        assert_eq!(merged_rows[0].crew_state, "unreadable: admission document does not decode");
    }

    #[test]
    fn agreement_distinguishes_disagreement_from_missing_evidence() {
        let now = flotilla_store_testkit::fixed_now();
        assert_eq!(fleet_observation_agreement(true, Some(now), true, Some("a"), false), FleetObservationAgreement::Agree);
        assert_eq!(fleet_observation_agreement(false, Some(now), true, Some("a"), false), FleetObservationAgreement::Disagree);
        assert_eq!(fleet_observation_agreement(true, Some(now), false, Some("a"), false), FleetObservationAgreement::Disagree);
        assert_eq!(fleet_observation_agreement(false, None, false, None, false), FleetObservationAgreement::Unknown);
        assert_eq!(fleet_observation_agreement(false, Some(now), true, Some("a"), true), FleetObservationAgreement::Agree);
    }
}

#[cfg(test)]
mod message_health_tests {
    use super::*;

    // Only an unhealthy Message controller raises this host-wide attention;
    // absent, healthy and unrelated controller conditions must not do so.
    #[test]
    fn message_controller_attention_tracks_durable_health() {
        use flotilla_resources::ConditionValue::{False, True};
        assert!(message_controller_failure(&ResourceHostStatus::default()).is_none());
        // Literal expectations cover both Message health producers, healthy
        // observations, and an unrelated unhealthy controller.
        for (condition_type, value, expected) in [
            ("Controller/Message", False, true),
            ("ControllerLoop/Message", False, true),
            ("Controller/Message", True, false),
            ("ControllerLoop/Message", True, false),
            ("Controller/Checkout", False, false),
            ("Controller/Checkout", True, false),
        ] {
            let status = ResourceHostStatus {
                conditions: vec![flotilla_resources::HostCondition::builder()
                    .condition_type(condition_type)
                    .value(value)
                    .reason("RestartBudgetExhausted")
                    .message("Message controller exhausted its restart budget")
                    .observed_at(DateTime::from_timestamp(1_700_000_000, 0).unwrap())
                    .blocks_forge_observation(false)
                    .build()],
                ..Default::default()
            };
            assert_eq!(message_controller_failure(&status).is_some(), expected);
            if let Some(condition) = message_controller_failure(&status) {
                assert_eq!(condition.message, "Message controller exhausted its restart budget");
                assert_eq!(condition.reason, "RestartBudgetExhausted");
            }
        }
    }
}
