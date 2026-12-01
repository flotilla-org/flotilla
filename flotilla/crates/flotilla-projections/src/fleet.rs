//! Fleet views and health evidence from replicated resources.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use flotilla_protocol::{
    result_set::{ConvoyRow, ResultSet, Rows},
    CanonicalHostId, ChangeStreamPathStatus, ChangeStreamStatus, CredentialAttention, CredentialAttentionSeverity, FleetListRow,
    FleetObservationAgreement, FleetStaleness, HostName, NodeId, PeerConnectionState,
};
use flotilla_resources::canonical_placement_host_ref_from_sources;
use flotilla_resources::checkout_records::latest_launches;
use flotilla_resources::LifecycleAuthority;
use flotilla_resources::{
    crew_attention, Host as ResourceHost, HostStatus as ResourceHostStatus, ReadResourceObject, ResourceProvenance,
    TerminalSession as ResourceTerminalSession, TerminalSessionPhase as ResourceTerminalSessionPhase, CONVOY_LABEL, ROLE_LABEL,
    VESSEL_LABEL,
};
use flotilla_store::ResourceBackend;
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

pub struct ReplicatedHostReport {
    pub host_id: String,
    /// When this host's home last completed a change-stream round here; `None` until it has.
    pub followed_at: Option<DateTime<Utc>>,
    pub status: Option<ResourceHostStatus>,
}

/// Each peer host's self-report, from the home most recently followed when several name it.
pub async fn replicated_host_reports(
    sources: &[ReadResourceObject<ResourceHost>],
    host_registry: &HostRegistry,
    configured_by_node: &HashMap<NodeId, HostName>,
    streams: &HashMap<NodeId, ChangeStreamStatus>,
) -> HashMap<HostName, ReplicatedHostReport> {
    let mut reports = HashMap::<HostName, ReplicatedHostReport>::new();
    for source in sources {
        let ResourceProvenance::Replica { origin_root, .. } = &source.provenance else { continue };
        if !is_host_self_report(source, host_registry).await {
            continue;
        }
        let Some(host) = host_registry.host_name_for_node(origin_root).await.or_else(|| configured_by_node.get(origin_root).cloned())
        else {
            continue;
        };
        let followed_at = streams.get(origin_root).and_then(|stream| stream.followed_at);
        if reports.get(&host).is_some_and(|existing| {
            existing.followed_at > followed_at || (existing.followed_at == followed_at && existing.host_id <= source.object.metadata.name)
        }) {
            continue;
        }
        reports.insert(
            host,
            ReplicatedHostReport { host_id: source.object.metadata.name.clone(), followed_at, status: source.object.status.clone() },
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

/// One home's committed watermark here and each path following it, keyed by the peer passing
/// it on (`None` for the home itself).
#[derive(Default)]
struct HomeStreams {
    watermark: u64,
    paths: BTreeMap<Option<NodeId>, ChangeStreamPathStatus>,
}

impl HomeStreams {
    /// A path fails when its last round failed, or when its rounds stopped: a path whose follower
    /// ended ages out. A path still on its first round is neither followed nor failing. The home
    /// is failing only when every path is, and then reports why each one is.
    fn status(&self, now: DateTime<Utc>) -> ChangeStreamStatus {
        let paths = self.paths.values().cloned().collect::<Vec<_>>();
        let why = |path: &ChangeStreamPathStatus| match (&path.last_error, path.followed_at) {
            (Some(error), _) => Some(error.clone()),
            (None, Some(at)) if !replica_sync_is_fresh(at, now) => Some(format!("no round since {}", at.format("%Y-%m-%d %H:%M:%S UTC"))),
            (None, _) => None,
        };
        let (last_error, consecutive_failures) = if paths.is_empty() || paths.iter().any(|path| why(path).is_none()) {
            (None, 0)
        } else {
            let error = match paths.as_slice() {
                [only] => why(only).unwrap_or_default(),
                _ => paths
                    .iter()
                    .map(|path| {
                        let route = path.via.as_ref().map_or_else(|| "direct".to_owned(), |via| format!("via {via}"));
                        format!("{route}: {}", why(path).unwrap_or_default())
                    })
                    .collect::<Vec<_>>()
                    .join("; "),
            };
            (Some(error), paths.iter().map(|path| path.consecutive_failures).min().unwrap_or_default())
        };
        ChangeStreamStatus {
            watermark: self.watermark,
            followed_at: paths.iter().filter_map(|path| path.followed_at).max(),
            last_error,
            consecutive_failures,
            paths,
        }
    }
}

pub struct FleetService {
    aggregator_projection_state: AggregatorProjectionState,
    host_name: HostName,
    canonical_local_host_id: Option<CanonicalHostId>,
    change_streams: std::sync::RwLock<HashMap<NodeId, HomeStreams>>,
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
        for (peer, state) in self.change_streams(now) {
            // A home whose rounds only aged is stale, which its last round already says; a failure
            // is a round that errored on every path.
            if state.paths.iter().any(|path| path.last_error.is_none()) {
                continue;
            }
            if let Some(error) = state.last_error {
                failures.entry(peer).or_default().insert(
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

    /// Records a round of `home`'s log followed directly, or through `via` when a peer passes it on.
    pub fn report_change_stream(&self, home: &NodeId, via: Option<&NodeId>, update: ChangeStreamUpdate) {
        let mut streams = self.change_streams.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = streams.entry(home.clone()).or_default();
        let path = state
            .paths
            .entry(via.cloned())
            .or_insert_with(|| ChangeStreamPathStatus { via: via.cloned(), ..ChangeStreamPathStatus::default() });
        match update {
            ChangeStreamUpdate::Progress(watermark) => state.watermark = watermark,
            ChangeStreamUpdate::Healthy { watermark, at } => {
                state.watermark = watermark;
                path.followed_at = Some(at);
                path.last_error = None;
                path.consecutive_failures = 0;
            }
            ChangeStreamUpdate::Failure { watermark, message } => {
                if let Some(watermark) = watermark {
                    state.watermark = watermark;
                }
                path.last_error = Some(message);
                path.consecutive_failures = path.consecutive_failures.saturating_add(1);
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

    /// Project an explicit request inventory. Selection and storage reads belong
    /// to the caller; the same row/provenance logic serves scoped and full views.
    pub async fn rows_with_backend(
        &self,
        backend: &ResourceBackend,
        namespace: &str,
        host_registry: &HostRegistry,
        lifecycles: &dyn crate::ports::LifecycleReads,
    ) -> Result<Vec<FleetListRow>, String> {
        let now = flotilla_resources::clock::now();
        let streams = self.change_streams(now);

        let session_list =
            backend.including_replicas::<ResourceTerminalSession>(namespace).list().await.map_err(|err| err.to_string())?.items;
        let host_sources = backend.including_replicas::<ResourceHost>(namespace).list().await.map_err(|err| err.to_string())?;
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
        let environment_map = environment_hosts(lifecycles, session_list.iter().map(|session| session.object.spec.env_ref.as_str()))?;
        // The Aggregator maintains this catalog from watch events. Health polls
        // consume projected rows, never stored Convoy bodies or frozen workflows.
        let convoy_addresses = result_sets
            .iter()
            .filter_map(|set| set.rows.as_convoys())
            .flatten()
            .map(|convoy| {
                let role = convoy.address_role.as_deref().unwrap_or(&convoy.name);
                let address = format!("{role} @ {}", convoy.project_ref);
                (convoy.resource.name.clone(), address)
            })
            .collect::<HashMap<_, _>>();
        // A crewed convoy's checkout authority, from the checkouts the engine holds for it: adopted
        // when it holds an adopted one, else managed (#3108).
        let crewed = session_list.iter().filter_map(|session| session.object.metadata.labels.get(CONVOY_LABEL)).collect::<HashSet<_>>();
        let mut authority_by_convoy = HashMap::new();
        if !crewed.is_empty() {
            let checkouts = lifecycles.checkouts()?;
            for source in
                backend.including_replicas::<flotilla_resources::Convoy>(namespace).list().await.map_err(|err| err.to_string())?.items
            {
                let convoy = source.object;
                if !crewed.contains(&convoy.metadata.name) {
                    continue;
                }
                let Some(holder) = flotilla_resources::convoy::engine::checkout_holder(&convoy) else { continue };
                let held = latest_launches(checkouts.held(&holder)?);
                let authority = if held.values().any(|checkout| matches!(checkout.spec, flotilla_resources::CheckoutSpec::Observed(_))) {
                    Some(LifecycleAuthority::Adopted)
                } else {
                    (!held.is_empty()).then_some(LifecycleAuthority::Managed)
                };
                if let Some(authority) = authority {
                    authority_by_convoy.insert(convoy.metadata.name.clone(), Some(authority.as_label_value().to_string()));
                }
            }
        }

        let mut rows = Vec::new();
        for session_source in session_list {
            let session = session_source.object;
            let remote_origin = match &session_source.provenance {
                ResourceProvenance::Local => None,
                ResourceProvenance::Replica { origin_root, .. } => Some(origin_root),
            };
            let labels = &session.metadata.labels;
            let convoy = labels.get(CONVOY_LABEL).cloned().unwrap_or_else(|| "-".to_string());
            let task = labels.get(VESSEL_LABEL).cloned();
            let role = labels.get(ROLE_LABEL).cloned().unwrap_or_else(|| session.spec.role.clone());
            let crew = match task.as_ref() {
                Some(task) => format!("{task}/{role}"),
                None => role.clone(),
            };
            let origin = remote_origin.map(NodeId::as_str);
            let launch = flotilla_resources::terminal_records::agent_session_of(&session);
            let agent = match launch.map(|launch| lifecycles.agent_sessions().and_then(|reads| reads.read(launch, origin))).transpose() {
                Ok(agent) => agent.flatten(),
                Err(error) => {
                    debug!(session = %session.metadata.name, %error, "fleet row shows no agent activity");
                    None
                }
            };
            let attention = crew_attention(session.status.as_ref(), agent.as_ref());
            let convoy_key = (session.metadata.namespace.clone(), convoy.clone());
            let host = if let Some(origin_root) = remote_origin {
                // The origin may arrive before its host summary. Wait for the mapping instead of exposing a phantom host.
                let Some(host) = host_registry.host_name_for_node(origin_root).await else {
                    debug!(origin = %origin_root, session = %session.metadata.name, "omitting fleet row until host origin is mapped");
                    continue;
                };
                host
            } else if let Some(host_ref) = environment_map.get(&session.spec.env_ref).map(String::as_str) {
                canonical_placement_host_ref_from_sources(&host_sources.items, host_ref).ok().flatten().map_or_else(
                    || {
                        if self.canonical_local_host_id.clone().is_some_and(|local| local.as_str() == host_ref) {
                            self.host_name.clone()
                        } else {
                            HostName::new(host_ref)
                        }
                    },
                    |target| self.host_name_for_canonical_ref(&target.reference),
                )
            } else {
                self.host_name.clone()
            };
            rows.push(
                FleetListRow::builder()
                    .convoy(convoy_addresses.get(&convoy).cloned().unwrap_or_else(|| convoy.clone()))
                    .maybe_convoy_ref((convoy != "-").then_some(convoy.clone()))
                    .vessel(session.spec.env_ref.clone())
                    .maybe_authority(authority_by_convoy.get(&convoy).cloned().flatten())
                    .crew(crew)
                    .crew_state(session_status_label(session.status.as_ref().map(|status| status.phase)))
                    .surface_state(surface_by_convoy.get(&convoy_key).copied().unwrap_or_default())
                    .maybe_attention(attention)
                    .host(host)
                    .maybe_placement_decision(placement_by_convoy.get(&convoy_key).cloned())
                    .namespace(session.metadata.namespace.clone())
                    .session(session.metadata.name.clone())
                    .staleness(match remote_origin {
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
                (
                    (convoy.resource.namespace.clone(), convoy.resource.name.clone()),
                    (convoy.subjects.clone(), convoy.landing_reason.clone(), convoy.home.clone()),
                )
            })
            .collect::<HashMap<_, _>>();
        for row in &mut rows {
            if let Some(convoy_ref) = &row.convoy_ref {
                if let Some((subjects, reason, home)) = context_by_convoy.get(&(row.namespace.clone(), convoy_ref.clone())) {
                    row.subjects = subjects.clone();
                    row.landing_reason = reason.clone();
                    row.convoy_home = Some(home.clone());
                }
            }
        }
        {
            let reports = replicated_host_reports(&host_sources.items, host_registry, &HashMap::new(), &streams).await;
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

pub fn session_status_label(phase: Option<ResourceTerminalSessionPhase>) -> String {
    match phase {
        Some(ResourceTerminalSessionPhase::Starting) | None => "starting".to_string(),
        Some(ResourceTerminalSessionPhase::Running) => "running".to_string(),
        Some(ResourceTerminalSessionPhase::Lost) => "lost".to_string(),
        Some(ResourceTerminalSessionPhase::Stopped) => "stopped".to_string(),
        Some(ResourceTerminalSessionPhase::Failed) => "failed".to_string(),
    }
}

pub fn accumulate_fleet_health_counts(counts: &mut HashMap<HostName, (usize, HashSet<String>)>, rows: &[FleetListRow]) {
    for row in rows {
        let (crew_count, convoys) = counts.entry(row.host.clone()).or_default();
        if row.crew != "-" {
            *crew_count += 1;
        }
        if row.convoy != "-" {
            convoys.insert(row.convoy.clone());
        }
    }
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

pub fn fleet_observation_agreement(
    link: &PeerConnectionState,
    heartbeat_at: Option<DateTime<Utc>>,
    heartbeat_fresh: bool,
    daemon_generation: Option<&str>,
    is_local: bool,
) -> FleetObservationAgreement {
    if is_local {
        return FleetObservationAgreement::Agree;
    }
    let link_disagrees = match link {
        PeerConnectionState::Connected => !heartbeat_fresh,
        PeerConnectionState::Disconnected | PeerConnectionState::Rejected { .. } => heartbeat_fresh,
        PeerConnectionState::Connecting | PeerConnectionState::Reconnecting => false,
    };
    if link_disagrees {
        FleetObservationAgreement::Disagree
    } else if heartbeat_at.is_none()
        || matches!(link, PeerConnectionState::Connecting | PeerConnectionState::Reconnecting)
        || daemon_generation.is_none()
    {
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
            let display = format!("{} @ {}", row.name, row.project_ref);
            rows.push(
                FleetListRow::builder()
                    .convoy(display)
                    .convoy_ref(row.resource.name.clone())
                    .vessel("-")
                    .crew("-")
                    .crew_state(convoy_state_label(row))
                    .maybe_landing_reason(row.landing_reason.clone())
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

/// The host each of `names` runs on, for those the engine holds and that run on a host.
pub(crate) fn environment_hosts<'a>(
    lifecycles: &dyn crate::ports::LifecycleReads,
    names: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, String>, String> {
    let names = names.into_iter().collect::<std::collections::BTreeSet<_>>();
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let environments = lifecycles.environments()?;
    let mut hosts = HashMap::new();
    for name in names {
        if let Some(host) = environments.find(name)?.as_ref().and_then(|environment| environment_host_ref(&environment.spec)) {
            hosts.insert(name.to_owned(), host.to_owned());
        }
    }
    Ok(hosts)
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{ConvoyPhase, CrewAttention, ResourceRef};
    use flotilla_resources::TerminalSessionStatus;

    use super::*;

    // A held turn shows the crew as unconfirmed whether or not its agent has reported; a
    // stopped session shows none.
    #[test]
    fn crew_attention_keeps_monitoring_distinct_from_lifecycle_state() {
        let now = flotilla_store_testkit::fixed_now();
        let mut status = TerminalSessionStatus { phase: ResourceTerminalSessionPhase::Running, ..Default::default() };
        assert_eq!(crew_attention(Some(&status), None), None);

        status.delivery_unconfirmed_since = Some(now);
        assert_eq!(crew_attention(Some(&status), None), Some(CrewAttention::DeliveryUnconfirmed));

        status.phase = ResourceTerminalSessionPhase::Stopped;
        assert_eq!(crew_attention(Some(&status), None), None);
    }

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
            .landing_reason("landed: coder complete (#2973) after merged-unclaimed")
            .phase(ConvoyPhase::Landed)
            .build();
        let result_sets = vec![ResultSet { seq: 1, rows: Rows::Convoys { scope: None, rows: vec![convoy] }, state: Default::default() }];

        let mut merged_rows = Vec::new();
        append_crewless_convoy_rows(&mut merged_rows, "flotilla", &result_sets, &local, FleetStaleness::Local);
        assert_eq!(merged_rows.len(), 1);
        assert_eq!(merged_rows[0].host, remote);
        // The retained convoy row carries its trigger after the crew is gone.
        assert_eq!(merged_rows[0].landing_reason.as_deref(), Some("landed: coder complete (#2973) after merged-unclaimed"));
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
        assert_eq!(
            fleet_observation_agreement(&PeerConnectionState::Connected, Some(now), true, Some("a"), false),
            FleetObservationAgreement::Agree
        );
        assert_eq!(
            fleet_observation_agreement(&PeerConnectionState::Disconnected, Some(now), true, Some("a"), false),
            FleetObservationAgreement::Disagree
        );
        assert_eq!(
            fleet_observation_agreement(&PeerConnectionState::Connecting, Some(now), true, Some("a"), false),
            FleetObservationAgreement::Unknown
        );
        assert_eq!(
            fleet_observation_agreement(&PeerConnectionState::Disconnected, Some(now), true, Some("a"), true),
            FleetObservationAgreement::Agree
        );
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
