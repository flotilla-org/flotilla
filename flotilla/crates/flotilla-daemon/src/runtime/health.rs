//! Runtime health and heartbeat conditions.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex as StdMutex, Weak},
    time::Duration,
};

use chrono::Utc;
use flotilla_core::in_process::{
    local_host::{AcceptedAdapters, AdapterAcceptance},
    InProcessDaemon,
};
use flotilla_projections::IssuePollingHealth;

use flotilla_credentials::CredentialStore;
use flotilla_protocol::HostSummary;
use flotilla_resources::clone_records;
use flotilla_resources::ResourceError;
use flotilla_resources::{
    ConditionValue, CredentialExpiry, Forge, FreeSpace, FulfilmentFacts, Host, HostCondition, HostStatus, HostStatusPatch, ResourceObject,
    AGENT_ADAPTERS_CAPABILITY, CAPABILITY_REGRESSION_CONDITION_TYPE, CREDENTIAL_EXPIRY_CAPABILITY, FLEET_HOMES_CONDITION_TYPE,
    FLEET_PEOPLE_CONDITION_TYPE, HELD_CREDENTIALS_CAPABILITY,
};
use flotilla_store::{kind_ports::KindKeyed, Listed};
use serde_json::json;
use tracing::{info, warn};

use super::discovery::LocalProvisioningProfile;
use super::local_host::LocalHostReads;
use super::seed::{ensure_host_exists, ensure_host_matches};
use super::tasks::{AGGREGATOR_CONTROLLER, RETENTION_CONDITION_TYPE, STANDING_CONDITION_TYPE};
use crate::{
    fleet_members::Unlisted, resource_limits::file_descriptor_pressure_condition, resource_manifest::manifest_root_name,
    supervisor::RestartBudgetExhausted,
};

/// The condition type of a forge credential that could not be read or minted, before its service.
const OBSERVATION_CREDENTIAL_CONDITION: &str = "ForgeObservationCredential/";
const FLEET_DESIGNATION_CONDITION_TYPE: &str = "Message/FleetDesignation";

#[derive(Debug, Clone)]
pub(super) struct DaemonHealthIdentity {
    pub(super) generation: Option<String>,
    pub(super) version: String,
    pub(super) started_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct RuntimeHealth {
    pub(super) failures: Arc<StdMutex<BTreeMap<String, HostCondition>>>,
    pub(super) restart_history_dir: Option<Arc<PathBuf>>,
    pub(super) issue_polling: IssuePollingHealth,
    pub(super) host_observations: HostObservations,
    /// Wakes the heartbeat to publish a condition straight away, before its next tick.
    pub(super) heartbeat_now: Arc<tokio::sync::Notify>,
    /// Told after each heartbeat, whether or not it published: a host's own figures (its free disk,
    /// which hosts it still hears from) are read again then.
    pub(super) heartbeats: Arc<tokio::sync::watch::Sender<()>>,
    /// What the heartbeat last published, and the Hosts it last listed.
    pub(super) heartbeat: Arc<tokio::sync::Mutex<HeartbeatMemory>>,
    /// Where the heartbeat publishes; the store's, unless a test counts the calls.
    pub(super) heartbeat_publish: HeartbeatPublish,
}

/// Latest periodic observations of the local Host that the heartbeat and the fulfilment probe
/// share. Host status is "latest value only" (WORKLOAD.md).
#[derive(Clone, Default)]
pub(super) struct HostObservations {
    provider_advertisements: Arc<tokio::sync::RwLock<Option<ProviderObservation>>>,
    fulfilment_facts: Arc<tokio::sync::RwLock<Option<BTreeMap<String, FulfilmentFacts>>>>,
    /// Resolves captured instances' purser scopes as each advertisement is read.
    purser: Arc<std::sync::OnceLock<Arc<super::purser::Purser>>>,
}

#[derive(Clone)]
struct ProviderObservation {
    at: tokio::time::Instant,
    providers: Vec<flotilla_protocol::provider::ProviderAdvertisement>,
}

impl std::fmt::Debug for HostObservations {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("HostObservations").finish_non_exhaustive()
    }
}

impl HostObservations {
    pub(super) async fn record_provider_advertisements(&self, providers: Vec<flotilla_protocol::provider::ProviderAdvertisement>) {
        *self.provider_advertisements.write().await = Some(ProviderObservation { at: tokio::time::Instant::now(), providers });
    }

    pub(super) fn set_purser(&self, purser: Arc<super::purser::Purser>) {
        let _ = self.purser.set(purser);
    }

    async fn provider_advertisements(&self) -> Option<Vec<flotilla_protocol::provider::ProviderAdvertisement>> {
        let mut providers = {
            let observed = self.provider_advertisements.read().await;
            let observation = observed.as_ref()?;
            let mut providers = observation.providers.clone();
            if observation.at.elapsed() >= Duration::from_secs(flotilla_resources::HEARTBEAT_READY_TTL_SECS as u64) {
                for provider in &mut providers {
                    provider.readiness =
                        flotilla_protocol::provider::ProviderReadiness::Unknown { reason: "provider readiness observation expired".into() };
                }
            }
            providers
        };
        // A scope that does not resolve now is the instance's unmet fact, which placement refuses on.
        for capture in providers.iter_mut().filter_map(|provider| provider.capture.as_mut()).filter(|capture| capture.unmet.is_none()) {
            capture.unmet = match self.purser.get() {
                Some(purser) => purser.resolve(&capture.purser).await.err().map(String::from),
                None => Some(format!("purser scope `{}` does not resolve: this daemon controls no purser", capture.purser)),
            };
        }
        Some(providers)
    }

    /// The facts most recently observed by this process, if any pass has completed.
    pub(super) async fn fulfilment_facts(&self) -> Option<BTreeMap<String, FulfilmentFacts>> {
        self.fulfilment_facts.read().await.clone()
    }

    pub(super) async fn record_fulfilment_facts(&self, facts: BTreeMap<String, FulfilmentFacts>) {
        *self.fulfilment_facts.write().await = Some(facts);
    }
}

impl RuntimeHealth {
    pub(super) fn report_capability_regression(&self, condition: HostCondition) {
        self.failures.lock().expect("runtime health lock poisoned").insert(condition.condition_type.clone(), condition);
    }

    fn clear_capability_regression(&self) {
        self.failures.lock().expect("runtime health lock poisoned").remove(CAPABILITY_REGRESSION_CONDITION_TYPE);
    }

    pub(super) fn with_restart_history_dir(mut self, path: PathBuf) -> Self {
        self.restart_history_dir = Some(Arc::new(path));
        self
    }

    pub(super) fn report_restart_budget_exhausted(&self, exhausted: RestartBudgetExhausted) {
        let condition_type = format!("Controller/{}", exhausted.controller);
        let condition = HostCondition::builder()
            .condition_type(condition_type.clone())
            .value(ConditionValue::False)
            .reason("RestartBudgetExhausted")
            .message(format!(
                "{} controller exhausted its budget after {} consecutive failures; retrying after long backoff: {}",
                exhausted.controller, exhausted.attempts, exhausted.error
            ))
            .observed_at(flotilla_resources::clock::now())
            // Only the aggregator schedules forge refresh; actuator-controller failure does not stop reads.
            .blocks_forge_observation(exhausted.controller == AGGREGATOR_CONTROLLER)
            .build();
        self.failures.lock().expect("runtime health lock poisoned").insert(condition_type, condition);
    }

    /// Names the FleetDesignation message delivery waits for, or clears the wait.
    pub(super) fn report_delivery_wait(&self, wait: Option<String>) {
        let mut failures = self.failures.lock().expect("runtime health lock poisoned");
        match wait {
            Some(message) => {
                if failures.get(FLEET_DESIGNATION_CONDITION_TYPE).is_some_and(|existing| existing.message == message) {
                    return;
                }
                failures.insert(
                    FLEET_DESIGNATION_CONDITION_TYPE.to_string(),
                    HostCondition::builder()
                        .condition_type(FLEET_DESIGNATION_CONDITION_TYPE)
                        .value(ConditionValue::False)
                        .reason("FleetDesignationUnavailable")
                        .message(message)
                        .observed_at(flotilla_resources::clock::now())
                        .blocks_readiness(false)
                        .blocks_forge_observation(false)
                        .build(),
                );
            }
            None => {
                failures.remove(FLEET_DESIGNATION_CONDITION_TYPE);
            }
        }
    }

    /// Says that the fleet lists no homes, so this host's front door is shut (#5372), or not this
    /// host, so nothing it publishes reaches the host itself (#5546), or clears it.
    pub(super) fn report_unlisted(&self, unlisted: Option<&Unlisted>) {
        let mut failures = self.failures.lock().expect("runtime health lock poisoned");
        match unlisted.map(|unlisted| (unlisted.reason(), unlisted.to_string())) {
            Some((_, message)) if failures.get(FLEET_HOMES_CONDITION_TYPE).is_some_and(|held| held.message == message) => return,
            Some((reason, message)) => {
                warn!(%message, "the fleet's designation leaves out what this host needs");
                let condition = HostCondition::builder()
                    .condition_type(FLEET_HOMES_CONDITION_TYPE)
                    .value(ConditionValue::False)
                    .reason(reason)
                    .message(message)
                    .observed_at(flotilla_resources::clock::now())
                    // This machine's own callers are served, and its vessels run.
                    .blocks_readiness(false)
                    .blocks_forge_observation(false)
                    .build();
                failures.insert(FLEET_HOMES_CONDITION_TYPE.to_string(), condition);
            }
            None if failures.remove(FLEET_HOMES_CONDITION_TYPE).is_none() => return,
            None => {}
        }
        drop(failures);
        self.heartbeat_now.notify_one();
    }

    /// Says which names of people, and where, nobody in the fleet answers to (#5370), or clears it.
    pub(super) fn report_unknown_people(&self, unknown: &[String]) {
        let mut failures = self.failures.lock().expect("runtime health lock poisoned");
        let message = unknown.join("; ");
        if failures.get(FLEET_PEOPLE_CONDITION_TYPE).map(|held| held.message.as_str()).unwrap_or_default() == message {
            return;
        }
        if unknown.is_empty() {
            failures.remove(FLEET_PEOPLE_CONDITION_TYPE);
        } else {
            warn!(%message, "a charter names someone who is not in the fleet");
            let condition = HostCondition::builder()
                .condition_type(FLEET_PEOPLE_CONDITION_TYPE)
                .value(ConditionValue::False)
                .reason("NobodyByThatName")
                .message(message)
                .observed_at(flotilla_resources::clock::now())
                .blocks_readiness(false)
                .blocks_forge_observation(false)
                .build();
            failures.insert(FLEET_PEOPLE_CONDITION_TYPE.to_string(), condition);
        }
        drop(failures);
        self.heartbeat_now.notify_one();
    }

    /// The archive's `Archive` condition (#3939): present while a bundle is overdue.
    pub(super) fn report_archive(&self, condition: Option<HostCondition>) {
        let mut failures = self.failures.lock().expect("runtime health lock poisoned");
        match condition {
            Some(condition) => {
                failures.insert(condition.condition_type.clone(), condition);
            }
            None => {
                failures.remove(super::archive::ARCHIVE_CONDITION);
            }
        }
    }

    /// Artifact retention's condition: present while its failures are past their retry limit.
    pub(super) fn report_retention(&self, failing: Option<String>) {
        let mut failures = self.failures.lock().expect("runtime health lock poisoned");
        match failing {
            Some(message) => {
                let condition = HostCondition::builder()
                    .condition_type(RETENTION_CONDITION_TYPE)
                    .value(ConditionValue::False)
                    .reason("RetentionFailing")
                    .message(message)
                    .observed_at(flotilla_resources::clock::now())
                    .blocks_readiness(false)
                    .blocks_forge_observation(false)
                    .build();
                failures.insert(RETENTION_CONDITION_TYPE.to_string(), condition);
            }
            None => {
                failures.remove(RETENTION_CONDITION_TYPE);
            }
        }
    }

    pub(super) fn report_standing_timeout(&self, timeout: Duration) {
        let condition = HostCondition::builder()
            .condition_type(STANDING_CONDITION_TYPE)
            .value(ConditionValue::False)
            .reason("ReconciliationPassTimedOut")
            .message(format!("standing convoy reconciliation exceeded its {timeout:?} pass timeout"))
            .observed_at(flotilla_resources::clock::now())
            // Admission scan backlog does not prevent existing forge reads.
            .blocks_forge_observation(false)
            .build();
        self.failures.lock().expect("runtime health lock poisoned").insert(STANDING_CONDITION_TYPE.to_string(), condition);
    }

    pub(super) fn clear_standing_timeout(&self) {
        self.failures.lock().expect("runtime health lock poisoned").remove(STANDING_CONDITION_TYPE);
    }

    pub(super) async fn conditions(&self) -> Vec<HostCondition> {
        let mut conditions = self.failures.lock().expect("runtime health lock poisoned").values().cloned().collect::<Vec<_>>();
        conditions.extend(self.issue_polling.condition());
        if let Some(state_dir) = self.restart_history_dir.clone() {
            let frequency =
                flotilla_provider_runtime::probe::blocking("restart history", flotilla_provider_runtime::probe::PROBE_TIMEOUT, move || {
                    crate::restart_history::recent_abnormal_restarts(state_dir.as_path(), flotilla_resources::clock::now())
                })
                .await;
            let condition = match frequency {
                Ok(frequency) if frequency.count > 0 => Some(
                    HostCondition::builder()
                        .condition_type("Daemon/AbnormalRestarts")
                        .value(ConditionValue::False)
                        .reason("AbnormalExitFrequency")
                        .message(format!(
                            "daemon restarted {}× after abnormal exits in {}m",
                            frequency.count,
                            frequency.window.as_secs() / 60
                        ))
                        .observed_at(flotilla_resources::clock::now())
                        .blocks_readiness(false)
                        // Historical restarts do not disable a currently live forge reader.
                        .blocks_forge_observation(false)
                        .build(),
                ),
                Ok(_) => None,
                Err(error) => Some(
                    HostCondition::builder()
                        .condition_type("Daemon/RestartTracking")
                        .value(ConditionValue::False)
                        .reason("RestartHistoryUnavailable")
                        .message(error)
                        .observed_at(flotilla_resources::clock::now())
                        // Restart-history diagnostics are independent of forge I/O.
                        .blocks_forge_observation(false)
                        .build(),
                ),
            };
            conditions.extend(condition);
        }
        conditions
    }
}

pub(super) struct AgentAdapterCapabilityAssessment {
    pub(super) baseline: BTreeSet<String>,
    pub(super) regression: Option<HostCondition>,
}

/// The adapters the host `status` describes is expected to have; none where it does not say.
fn expected_adapters(status: &HostStatus) -> Option<BTreeSet<String>> {
    match &status.agent_adapter_baseline {
        Some(baseline) => Some(baseline.clone()),
        None => status
            .agent_adapters()
            .inspect_err(|error| warn!(%error, "cannot compare agent adapter capabilities with previous daemon generation"))
            .ok(),
    }
}

pub(super) fn assess_agent_adapter_capabilities(
    previous: Option<&HostStatus>,
    current: &BTreeSet<String>,
    health: &DaemonHealthIdentity,
    host: &str,
) -> AgentAdapterCapabilityAssessment {
    let Some(previous) = previous else {
        return AgentAdapterCapabilityAssessment { baseline: current.clone(), regression: None };
    };
    let Some(baseline) = expected_adapters(previous) else {
        return AgentAdapterCapabilityAssessment { baseline: current.clone(), regression: None };
    };
    // The observed store's generation is minted per daemon process, so it alone tells a restart
    // from this daemon's own earlier heartbeat; the decided store keeps no start time.
    let same_daemon = match (&previous.daemon_generation, &health.generation) {
        (Some(previous), Some(current)) => previous == current,
        _ => previous.daemon_started_at == Some(health.started_at),
    };
    if same_daemon {
        return AgentAdapterCapabilityAssessment { baseline, regression: None };
    }
    let missing = baseline.difference(current).cloned().collect::<Vec<_>>();
    if missing.is_empty() {
        return AgentAdapterCapabilityAssessment { baseline: current.clone(), regression: None };
    }

    warn!(
        previous_generation = ?previous.daemon_generation,
        current_generation = ?health.generation,
        baseline_adapters = ?baseline,
        current_adapters = ?current,
        missing_adapters = ?missing,
        "host capabilities regressed across daemon restart"
    );
    let regression = Some(
        HostCondition::builder()
            .condition_type(CAPABILITY_REGRESSION_CONDITION_TYPE)
            .value(ConditionValue::False)
            .reason("AgentAdaptersMissing")
            .message(format!(
                "agent adapters this host had are missing: {}. Install them again and run `flotilla host {host} refresh`, or, if they \
                 were removed on purpose, `flotilla host {host} accept-adapters`",
                missing.join(", ")
            ))
            .observed_at(flotilla_resources::clock::now())
            // Placement judges the condition itself: a crew in an image brings its own agent.
            .blocks_readiness(false)
            // Missing agent adapters affect crew placement, not forge reads.
            .blocks_forge_observation(false)
            .build(),
    );
    AgentAdapterCapabilityAssessment { baseline, regression }
}

#[cfg(test)]
pub(super) fn test_health_identity() -> DaemonHealthIdentity {
    DaemonHealthIdentity {
        generation: Some("test-generation".to_string()),
        version: env!("CARGO_PKG_VERSION").to_string(),
        started_at: flotilla_resources::clock::now(),
    }
}

pub(super) async fn apply_host_heartbeat_with_credentials(
    daemon: &Arc<InProcessDaemon>,
    namespace: &str,
    profile: &LocalProvisioningProfile,
    credential_store: Option<&CredentialStore>,
    health: &DaemonHealthIdentity,
    runtime_health: &RuntimeHealth,
) -> Result<(), String> {
    beat(daemon, namespace, profile, credential_store, health, runtime_health, Expectation::Kept).await.map(drop)
}

/// The agent adapters a heartbeat holds the host to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expectation {
    /// Those it was held to before.
    Kept,
    /// Those it has now: an operator accepted them.
    Present,
}

/// Publishes one heartbeat, and answers the adapters an acceptance dropped.
async fn beat(
    daemon: &Arc<InProcessDaemon>,
    namespace: &str,
    profile: &LocalProvisioningProfile,
    credential_store: Option<&CredentialStore>,
    health: &DaemonHealthIdentity,
    runtime_health: &RuntimeHealth,
    expectation: Expectation,
) -> Result<BTreeSet<String>, String> {
    daemon.set_admission_free_space_path(PathBuf::from(&profile.repo_default_dir));
    let hosts = daemon.resource_reads().listed::<Host>();
    let mut memory = runtime_health.heartbeat.lock().await;
    // This daemon's own Host, listed again only once the Hosts moved: after bringing its own in
    // line with the profile, among other writes.
    let mut listed = memory.hosts.read(&*hosts, namespace).await.map_err(|err| err.to_string())?;
    let own = |host: &&ResourceObject<Host>| host.metadata.name == profile.host_id;
    let existing = listed.iter().find(own);
    let wrote = match existing {
        Some(_) => ensure_host_matches(&*hosts, namespace, existing, &profile.host_id, &profile.display_name, &profile.limits).await?,
        // One a listing leaves out may be held here and unreadable: read by name, it is refused.
        None => {
            ensure_host_exists(&*hosts, namespace, &profile.host_id, &profile.display_name, &profile.limits).await?;
            true
        }
    };
    if wrote {
        listed = memory.hosts.read(&*hosts, namespace).await.map_err(|err| err.to_string())?;
        // A Host made or remade holds none of what was published.
        memory.published = None;
    }
    let host = listed.iter().find(own).ok_or_else(|| format!("host {} is not held", profile.host_id))?;
    if host.status.is_none() {
        memory.published = None;
    }
    let current = &profile.available_agent_adapters;
    let adapter_assessment = match expectation {
        Expectation::Kept => assess_agent_adapter_capabilities(host.status.as_ref(), current, health, &profile.display_name),
        Expectation::Present => AgentAdapterCapabilityAssessment { baseline: current.clone(), regression: None },
    };
    let before = host.status.as_ref().filter(|_| expectation == Expectation::Present);
    let mut dropped = before.and_then(expected_adapters).unwrap_or_default();
    dropped.retain(|adapter| !adapter_assessment.baseline.contains(adapter));
    if let Some(condition) = adapter_assessment.regression {
        runtime_health.report_capability_regression(condition);
    } else if expectation == Expectation::Kept
        && !adapter_assessment.baseline.is_empty()
        && adapter_assessment.baseline.is_subset(&profile.available_agent_adapters)
    {
        // Every adapter expected here is back: a probe answered late, or the tool was installed.
        runtime_health.clear_capability_regression();
    }
    let summary = daemon.local_host_summary().await;
    let (held_credentials, credential_expiry) = match credential_store {
        Some(store) => (store.held_credentials().await?, store.credential_expiry().await),
        None => (BTreeSet::new(), BTreeMap::new()),
    };
    let (disk_free_bytes, disk_probe_error) = match daemon.admission().free_space_bytes().await {
        Ok(bytes) => (bytes, None),
        Err(error) => (None, Some(error)),
    };
    let free_space = FreeSpace { free_bytes: disk_free_bytes, floor_bytes: Some(daemon.admission().admission_free_space_floor_bytes()?) };
    let mut conditions = runtime_health.conditions().await;
    // Held in `runtime_health` until the acceptance is published, so one that fails changes nothing.
    conditions.retain(|condition| expectation == Expectation::Kept || condition.condition_type != CAPABILITY_REGRESSION_CONDITION_TYPE);
    conditions.extend(daemon.project_image_layer_conditions().await);
    conditions.extend(daemon.observation_credential_conditions().await);
    if let Some(error) = disk_probe_error {
        conditions.push(
            HostCondition::builder()
                .condition_type("Filesystem/AvailableSpace")
                .value(ConditionValue::False)
                .reason("ProbeFailed")
                .message(error)
                .observed_at(flotilla_resources::clock::now())
                // An admission free-space probe failure does not establish forge-read failure.
                .blocks_forge_observation(false)
                .build(),
        );
    }
    conditions.extend(file_descriptor_pressure_condition());
    conditions.extend((!profile.takes_crews).then(|| crews_closed_condition(&profile.display_name)));
    conditions.extend(daemon.generation_conditions().await);
    if let Some(condition) = daemon_forgejo_credential_condition(daemon, namespace).await {
        conditions.push(condition);
    }
    let reported = memory.published.as_ref().map_or(&[][..], |published| &published.conditions);
    if credentials_changed(host.status.as_ref(), &held_credentials, reported, &conditions) {
        retry_refused_clones(daemon).await;
    }
    let report = HeartbeatReport {
        description: summary,
        providers: runtime_health.host_observations.provider_advertisements().await,
        held_credentials,
        credential_expiry,
        agent_adapter_baseline: adapter_assessment.baseline,
        ready: !conditions.iter().any(HostCondition::blocks_readiness),
        daemon_generation: health.generation.clone(),
        free_space,
        conditions,
    };
    // Unchanged since the last publish: no patch is made, and nothing is read or written.
    if memory.published.as_ref().is_some_and(|published| published.same_as(&report)) {
        return Ok(dropped);
    }
    runtime_health
        .heartbeat_publish
        .0
        .publish(&*hosts, namespace, &profile.host_id, &report.patch(profile, daemon.clock().now()))
        .await
        .map_err(|err| err.to_string())?;
    if expectation == Expectation::Present {
        runtime_health.clear_capability_regression();
    }
    memory.published = Some(report);
    Ok(dropped)
}

/// This daemon's own host, whose expected agent adapters an operator can set to those it has.
#[derive(bon::Builder)]
pub(super) struct OwnAdapters {
    /// Weak: the daemon holds this.
    daemon: Weak<InProcessDaemon>,
    namespace: String,
    host: LocalHostReads,
    credential_store: Arc<CredentialStore>,
    health: DaemonHealthIdentity,
    runtime_health: RuntimeHealth,
}

#[async_trait::async_trait]
impl AdapterAcceptance for OwnAdapters {
    async fn accept_present(&self) -> Result<AcceptedAdapters, String> {
        let daemon = self.daemon.upgrade().ok_or("the daemon has stopped")?;
        let host = Arc::clone(&self.host.borrow());
        let (health, runtime_health) = (&self.health, &self.runtime_health);
        let store = Some(&*self.credential_store);
        let dropped = beat(&daemon, &self.namespace, &host.profile, store, health, runtime_health, Expectation::Present).await?;
        let expected = host.profile.available_agent_adapters.clone();
        info!(host = %host.profile.display_name, ?dropped, ?expected, "an operator accepted the host's present agent adapters");
        Ok(AcceptedAdapters { dropped, expected })
    }
}

/// Every home's admission reads this to say why the host's own kinds are not there.
fn crews_closed_condition(host: &str) -> HostCondition {
    HostCondition::builder()
        .condition_type(flotilla_resources::CREWS_CLOSED_CONDITION_TYPE)
        .value(ConditionValue::True)
        .reason("TakesNoCrews")
        .message(format!("host `{host}` takes no crews of its own: its daemon.toml sets `takes_crews = false`"))
        .observed_at(flotilla_resources::clock::now())
        .blocks_readiness(false)
        // Closing a host to crews leaves what it observes as it was.
        .blocks_forge_observation(false)
        .build()
}

/// Whether the host's credentials changed for the better: it holds one that `published`, its stored
/// status, does not, so a change made while the daemon was down counts too, or one that could not be
/// used now can. The second is judged against the conditions this process `reported` last: a process
/// that has not tried a credential yet reports no failure of it.
fn credentials_changed(
    published: Option<&HostStatus>,
    held: &BTreeSet<String>,
    reported: &[HostCondition],
    conditions: &[HostCondition],
) -> bool {
    let gained = published.and_then(|status| status.held_credentials().ok()).is_some_and(|before| !held.is_subset(&before));
    let failing = |conditions: &[HostCondition]| {
        conditions
            .iter()
            .map(|condition| condition.condition_type.clone())
            .filter(|condition| condition.starts_with(OBSERVATION_CREDENTIAL_CONDITION))
            .collect::<BTreeSet<_>>()
    };
    gained || !failing(reported).is_subset(&failing(conditions))
}

/// Requests the next launch of each clone here whose remote refused this host: its credentials
/// changed, so the refusal may no longer stand.
async fn retry_refused_clones(daemon: &Arc<InProcessDaemon>) {
    let reads = daemon.lifecycle_reads();
    let retried = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || -> Result<(), String> {
        let clones = reads.clones()?;
        for (clone, launch) in clone_records::newest_launches(clones.here()?) {
            if !launch.refused {
                continue;
            }
            if let Err(error) = clones.renew(&clone) {
                warn!(%clone, %error, "a refused clone could not be tried again on changed credentials");
            }
        }
        Ok(())
    }))
    .await
    .unwrap_or_else(|error| Err(error.to_string()));
    if let Err(error) = retried {
        warn!(%error, "refused clones could not be read to try them again on changed credentials");
    }
}

/// Where the heartbeat publishes its own Host's status.
#[async_trait::async_trait]
pub(super) trait HostStatusPublish: Send + Sync {
    async fn publish(&self, hosts: &dyn KindKeyed<Host>, namespace: &str, name: &str, patch: &HostStatusPatch)
        -> Result<(), ResourceError>;
}

/// Publishes through the store, which writes only an observation that changed.
struct StoreStatusPublish;

#[async_trait::async_trait]
impl HostStatusPublish for StoreStatusPublish {
    async fn publish(
        &self,
        hosts: &dyn KindKeyed<Host>,
        namespace: &str,
        name: &str,
        patch: &HostStatusPatch,
    ) -> Result<(), ResourceError> {
        flotilla_store::observe_status(hosts, namespace, name, patch).await
    }
}

#[derive(Clone)]
pub(super) struct HeartbeatPublish(pub(super) Arc<dyn HostStatusPublish>);

impl Default for HeartbeatPublish {
    fn default() -> Self {
        Self(Arc::new(StoreStatusPublish))
    }
}

impl std::fmt::Debug for HeartbeatPublish {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("HeartbeatPublish").finish_non_exhaustive()
    }
}

/// What the heartbeat keeps between its ticks.
#[derive(Default)]
pub(super) struct HeartbeatMemory {
    hosts: Listed<Host>,
    /// The report last published, which an unchanged tick does not publish again.
    published: Option<HeartbeatReport>,
}

impl std::fmt::Debug for HeartbeatMemory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("HeartbeatMemory").field("published", &self.published.is_some()).finish_non_exhaustive()
    }
}

/// What one heartbeat observes of this daemon's own host, compared with the last one published
/// before any patch is made of it.
#[derive(Debug, Clone)]
pub(super) struct HeartbeatReport {
    description: HostSummary,
    /// `None` until this process has probed its environment providers.
    providers: Option<Vec<flotilla_protocol::provider::ProviderAdvertisement>>,
    held_credentials: BTreeSet<String>,
    credential_expiry: BTreeMap<String, CredentialExpiry>,
    agent_adapter_baseline: BTreeSet<String>,
    ready: bool,
    daemon_generation: Option<String>,
    free_space: FreeSpace,
    conditions: Vec<HostCondition>,
}

impl HeartbeatReport {
    /// Whether `other` observes what this does: each condition's observation time aside.
    fn same_as(&self, other: &Self) -> bool {
        let Self {
            description,
            providers,
            held_credentials,
            credential_expiry,
            agent_adapter_baseline,
            ready,
            daemon_generation,
            free_space,
            conditions,
        } = self;
        *description == other.description
            && *providers == other.providers
            && *held_credentials == other.held_credentials
            && *credential_expiry == other.credential_expiry
            && *agent_adapter_baseline == other.agent_adapter_baseline
            && *ready == other.ready
            && *daemon_generation == other.daemon_generation
            // The figures change with every reading; only what the observation judges of them does.
            && free_space.below_floor() == other.free_space.below_floor()
            && conditions.len() == other.conditions.len()
            && conditions.iter().zip(&other.conditions).all(|(left, right)| left.same_observation(right))
    }

    fn patch(&self, profile: &LocalProvisioningProfile, heartbeat_at: chrono::DateTime<Utc>) -> HostStatusPatch {
        let mut capabilities = BTreeMap::from([
            (AGENT_ADAPTERS_CAPABILITY.to_string(), json!(profile.available_agent_adapters)),
            (HELD_CREDENTIALS_CAPABILITY.to_string(), json!(self.held_credentials)),
            (CREDENTIAL_EXPIRY_CAPABILITY.to_string(), json!(self.credential_expiry)),
        ]);
        if let Some(providers) = &self.providers {
            capabilities.insert(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.to_string(), json!(providers));
        }
        HostStatusPatch::Heartbeat {
            description: Some(Box::new(self.description.clone())),
            capabilities,
            agent_adapter_baseline: Some(self.agent_adapter_baseline.clone()),
            heartbeat_at,
            ready: self.ready,
            daemon_generation: self.daemon_generation.clone(),
            interface_versions: Some(flotilla_protocol::versions::ranges()),
            free_space: self.free_space,
            conditions: self.conditions.clone(),
        }
    }
}

/// Diagnose host-local intent against namespace-scoped declarations, never checkout observations.
/// Recompute on every heartbeat so late definitions and config edits clear the advisory.
pub(super) async fn daemon_forgejo_credential_condition(daemon: &Arc<InProcessDaemon>, namespace: &str) -> Option<HostCondition> {
    match resolve_daemon_forgejo_credential_condition(daemon, namespace).await {
        Ok(condition) => condition,
        Err(error) => {
            warn!(%error, %namespace, "could not diagnose daemon Forgejo credential mappings; retrying next heartbeat");
            None
        }
    }
}

pub(super) async fn resolve_daemon_forgejo_credential_condition(
    daemon: &Arc<InProcessDaemon>,
    namespace: &str,
) -> Result<Option<HostCondition>, String> {
    // Deliberately re-read config and scan current definitions on each heartbeat:
    // config corrections and new declarations must clear the advisory without restart.
    let config = daemon.config_store().load_daemon_config()?;
    if config.credentials.forgejo.is_empty() {
        return Ok(None);
    }
    let forges = daemon.resource_reads().listed::<Forge>();
    // A configured manifest source may not have completed even its first pass.
    // Its status is published only after the directory has been processed.
    if let Some(manifests) = &config.manifests {
        let name = manifest_root_name(&manifests.reconciler_root, &manifests.dir, &manifests.source);
        // A root's first pass leaves a revision or a source error behind.
        match daemon.manifest_roots().root(namespace, &name).await? {
            Some(root)
                if root.status.applied_revision.is_some() || root.status.source_error.is_some() || !root.status.documents.is_empty() => {}
            _ => return Ok(None),
        }
    }
    // Forge definitions arrive with each followed home's decided log: wait until this store has
    // committed a first round of every one of them.
    let decided = daemon.decided_store();
    for home in daemon.followed_homes() {
        if !decided.has_watermark(home.as_str()) {
            return Ok(None);
        }
    }
    // The decided store holds definitions without namespaces.
    let namespaces = BTreeSet::from([namespace.to_string()]);
    let mut declared = BTreeSet::new();
    for declared_namespace in &namespaces {
        let forges = forges.definitions(declared_namespace).await.map_err(|error| error.to_string())?;
        declared.extend(forges.into_iter().map(|forge| forge.spec.forge_id));
    }
    let unresolved = config.credentials.forgejo.keys().filter(|id| !declared.contains(*id)).map(|id| format!("`{id}`")).collect::<Vec<_>>();
    if unresolved.is_empty() {
        return Ok(None);
    }
    let namespace_context = namespaces.iter().map(|namespace| format!("`{namespace}`")).collect::<Vec<_>>().join(", ");
    Ok(Some(HostCondition::builder()
        .condition_type("DaemonForgejoCredentials")
        .value(ConditionValue::False)
        .reason("UnresolvedForgeMappings")
        .message(format!(
            "daemon.toml [credentials.forgejo] keys {} do not resolve to declared Forge resources in namespaces {namespace_context}; check the Forge IDs or declare the missing Forges",
            unresolved.join(", ")
        ))
        .observed_at(flotilla_resources::clock::now())
        .blocks_readiness(false)
        // An unresolved mapping is source-specific; providers report their own credential errors.
        .blocks_forge_observation(false)
        .build()))
}

#[cfg(test)]
mod provider_readiness_tests {
    use super::*;
    use flotilla_protocol::provider::{ProviderAdvertisement, ProviderReadiness};

    // Re-observation publishes credential loss, and an expired sample never
    // keeps a cloud instance ready. Generate both sides of the freshness boundary.
    #[hegel::test]
    fn refreshed_and_expired_provider_readiness_fails_closed(tc: hegel::TestCase) {
        let age = tc.draw(hegel::generators::integers::<u64>().min_value(59).max_value(61));
        tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap().block_on(async {
            let observations = HostObservations::default();
            let mut provider =
                ProviderAdvertisement { instance: "cloud".into(), readiness: ProviderReadiness::Ready, ..Default::default() };
            observations.record_provider_advertisements(vec![provider.clone()]).await;
            tokio::time::advance(Duration::from_secs(age)).await;
            let current = observations.provider_advertisements().await.unwrap();
            assert_eq!(current[0].readiness == ProviderReadiness::Ready, age < 60);
            provider.readiness = ProviderReadiness::MissingCredential { reason: "account token removed".into() };
            observations.record_provider_advertisements(vec![provider.clone()]).await;
            assert_eq!(observations.provider_advertisements().await.unwrap()[0].readiness, provider.readiness);
        });
    }
}
