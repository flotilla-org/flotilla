//! Read-side query projections over resource state and explicit runtime inputs.

use crate::ports::EnvironmentSummaries;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_change_request::observation::ChangeRequestKey;
use flotilla_charter::ops_entry::DECLARATION_STALE_AFTER;
use flotilla_config::ConfigStore;
use flotilla_manifest::{
    keys::{
        KEY_CHANGE_REQUEST_CHECKS, KEY_CHANGE_REQUEST_CHECKS_OBSERVED_AT, KEY_CHANGE_REQUEST_MERGEABLE,
        KEY_CHANGE_REQUEST_MERGEABLE_OBSERVED_AT, KEY_CHANGE_REQUEST_READINESS, KEY_CHANGE_REQUEST_REVIEW_ACTIONABLE_AT_HEAD,
        KEY_CHANGE_REQUEST_REVIEW_ACTIONABLE_AT_HEAD_OBSERVED_AT, KEY_CHANGE_REQUEST_REVIEW_DECISION,
        KEY_CHANGE_REQUEST_REVIEW_DECISION_OBSERVED_AT, KEY_CHANGE_REQUEST_STATE, KEY_CHANGE_REQUEST_STATE_OBSERVED_AT,
    },
    projection::{change_request_facts, evaluate_change_request_readiness},
    wire::MetadataValue,
};
use flotilla_protocol::{
    commands::{ExplainedDischarge, ExplainedEndedVessel, ExplainedSubjectFact, ExplainedSubjectObservation},
    ConvoyExplanation, DeclarationAttentionKind, DeclarationAttentionRow, DispatchQueueResponse, DispatchQueueRow, DispatchReadinessGap,
    EnvironmentId, ExplainedArtifact, ExplainedChangeRequest, ExplainedCheckout, ExplainedClone, ExplainedCrewDelivery,
    ExplainedDecisionLedger, ExplainedHold, ExplainedLeafFiring, ExplainedSettlement, ExplainedSubscription, ExplainedUnclaimedWork,
    ExplainedUnfollowedChangeRequest, ExplainedUnmetExpectation, FleetHealthResponse, FleetHostRow, FleetHostStaleness, FleetListResponse,
    FleetListRow, FleetReplicaStatus, FleetStaleness, FulfilmentHarness, FulfilmentListResponse, FulfilmentModel, FulfilmentRow,
    HostListResponse, HostName, HostProvidersResponse, HostStatusResponse, HostSummary, NodeId, ProjectListEntry, ProjectListRepository,
    ProjectListResponse, ResourceRef, Subject, SubjectKind, ViewAddress,
};
use flotilla_provider_runtime::ObservationError;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::attentions::{self, Attentions, Sender};
use flotilla_resources::resolve_project_issue_sources_from_inventory;
use flotilla_resources::{
    address::{leaf_address, leaf_record_name, record_name},
    bound_change_request_address, convoy_subject_rows, evaluate_landing_settlement, expected_change_request_leaves, expected_checkout_refs,
    repository_display_labels, ChangeRequestStatus, Clock, ConditionValue, Convoy as ResourceConvoy, ConvoyStatus, CrewWorkPhase, Forge,
    FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, Host as ResourceHost, HostStatus as ResourceHostStatus,
    IssueSourceResolution, IssueSourceUnavailable, Project, ReadResourceList, ReadResourceObject, Repository, RepositoryKey,
    ResourceObject, ResourceProvenance, SettlementMode, TerminalAttentionState, TerminalSession as ResourceTerminalSession,
    TerminalSessionPhase as ResourceTerminalSessionPhase, TerminalSessionSource, Vessel, WorkPhase as ResourceWorkPhase, WorkflowTemplate,
    CONVOY_LABEL, HEARTBEAT_READY_TTL_SECS, ROLE_LABEL, VESSEL_LABEL,
};
use flotilla_store::{
    kind_ports::{KindKeyed, KindListed},
    occupancy::OccupancyReads,
    CascadeCatalog, StoreQuery, ViewSnapshot,
};
use tracing::warn;

use crate::resource_explain::{checkout_provenance, explain_judgement, explained_provenance, observed_freshness};
use crate::{
    fleet::{
        accumulate_fleet_health_counts, fleet_observation_agreement, format_resource_replication_failures, host_credential_attention,
        join_replica_errors, message_controller_failure, replica_sync_is_fresh, replicated_host_reports, FleetService,
        ResourceReplicationFailure,
    },
    host_registry::HostCounts,
};
use flotilla_resources::checkout_records::latest_launches;
use flotilla_resources::LANDING_EVIDENCE_TTL;
use flotilla_resources::{explain_unmet_expectation, LeafFiringRecord, LeafSubscriptionRow, LeafWatcher};
use flotilla_store as project_ops;

/// Read projections can inspect subscription evidence without changing subscriptions or delivery.
#[async_trait]
pub trait LeafSubscriptionRead: Send + Sync {
    fn change_request_stale_after(&self) -> Duration;
    async fn change_request_observation_error(&self, subject: &ChangeRequestKey) -> Option<ObservationError>;
    async fn diagnostics(&self) -> Vec<(LeafSubscriptionRow, Vec<LeafFiringRecord>)>;
}

/// Immutable receiver evidence gathered from one request snapshot.
pub trait MessageReceiverRead: Send + Sync {
    fn terminals(&self) -> &[ReadResourceObject<ResourceTerminalSession>];
    fn may_address_convoy(&self, address: &str, project: &str, convoy: &str) -> bool;
    fn resolve(&self, address: &str) -> Result<Option<ReadResourceObject<ResourceTerminalSession>>, String>;
    /// The Messages in the old shape when they live on the engine (#3317):
    /// the local replica's, every home's. None reads the old store.
    fn messages(&self) -> Option<&[ReadResourceObject<flotilla_resources::Message>]> {
        None
    }
}

/// Resolve receiver evidence through the messaging resolver at the composition boundary, from
/// the convoys and terminals the request already read.
/// On the engine path the evidence carries the messages to `receivers` (old addresses) and each
/// `named` (receiver, record) message, read through the inboxes' indexes and by key.
#[async_trait]
pub trait MessageReceiverLoader: Send + Sync {
    async fn load(
        &self,
        namespace: &str,
        convoys: Vec<ReadResourceObject<ResourceConvoy>>,
        terminals: Vec<ReadResourceObject<ResourceTerminalSession>>,
        receivers: &[String],
        named: &[(String, String)],
    ) -> Result<Box<dyn MessageReceiverRead>, String>;
}

/// The kinds read projections list and query: the live records' ports, or a request snapshot's.
#[derive(Clone)]
pub struct ProjectionReads {
    pub convoys: Arc<dyn KindListed<ResourceConvoy>>,
    pub terminals: Arc<dyn KindListed<ResourceTerminalSession>>,
    pub hosts: Arc<dyn KindListed<ResourceHost>>,
    pub fulfilment_kinds: Arc<dyn KindListed<FulfilmentKind>>,
    pub vessels: Arc<dyn KindListed<Vessel>>,
    pub templates: Arc<dyn KindListed<WorkflowTemplate>>,
    pub projects: Arc<dyn KindListed<Project>>,
    pub fleet_designations: Arc<dyn KindListed<flotilla_resources::FleetDesignation>>,
    pub crew_defaults: Arc<dyn KindListed<flotilla_resources::CrewDefaults>>,
    pub repositories: Arc<dyn KindListed<Repository>>,
    pub forges: Arc<dyn KindListed<Forge>>,
    pub change_requests: Arc<dyn KindListed<flotilla_resources::ChangeRequest>>,
    pub messages: Arc<dyn KindListed<flotilla_resources::Message>>,
    pub artifacts: Arc<dyn KindListed<flotilla_resources::Artifact>>,
    pub access_deliveries: Arc<dyn KindListed<flotilla_resources::AccessDelivery>>,
}

/// What serves each kind's listed port.
trait ListedSource {
    fn port<R: flotilla_resources::Resource>(&self) -> Arc<dyn KindListed<R>>;
}

impl ListedSource for ResourceReads {
    fn port<R: flotilla_resources::Resource>(&self) -> Arc<dyn KindListed<R>> {
        self.listed::<R>()
    }
}

impl ListedSource for ViewSnapshot {
    fn port<R: flotilla_resources::Resource>(&self) -> Arc<dyn KindListed<R>> {
        self.listed::<R>()
    }
}

impl ProjectionReads {
    /// The live records, through the read surface.
    pub fn live(reads: &ResourceReads) -> Self {
        Self::over(reads)
    }

    /// What a request snapshot holds.
    pub fn snapshot(snapshot: &ViewSnapshot) -> Self {
        Self::over(snapshot)
    }

    fn over(source: &impl ListedSource) -> Self {
        Self {
            convoys: source.port(),
            terminals: source.port(),
            hosts: source.port(),
            fulfilment_kinds: source.port(),
            vessels: source.port(),
            templates: source.port(),
            projects: source.port(),
            fleet_designations: source.port(),
            crew_defaults: source.port(),
            repositories: source.port(),
            forges: source.port(),
            change_requests: source.port(),
            messages: source.port(),
            artifacts: source.port(),
            access_deliveries: source.port(),
        }
    }

    fn occupancy(&self) -> OccupancyReads {
        OccupancyReads { convoys: Arc::clone(&self.convoys), vessels: Arc::clone(&self.vessels), templates: Arc::clone(&self.templates) }
    }

    fn cascade(&self) -> CascadeCatalog {
        CascadeCatalog {
            projects: Arc::clone(&self.projects),
            designations: Arc::clone(&self.fleet_designations) as Arc<dyn KindKeyed<_>>,
            crew_defaults: Arc::clone(&self.crew_defaults),
        }
    }
}

/// `name`'s definition, or none where none is declared.
async fn definition<R: flotilla_resources::Resource>(
    records: &dyn KindKeyed<R>,
    namespace: &str,
    name: &str,
) -> Result<Option<ResourceObject<R>>, String> {
    match records.get(namespace, name).await {
        Ok(object) => Ok(Some(object)),
        Err(flotilla_resources::ResourceError::NotFound { .. }) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// How long a launch that failed stays in the fleet list after it was admitted, once it has
/// retired (#4840).
const FAILED_LAUNCH_SHOWN_FOR: chrono::Duration = chrono::Duration::hours(24);

/// Projects resource and fleet state supplied by the daemon and FleetService.
/// Host refresh stays with the daemon; FleetService gathers local and replica rows.
pub struct ReadProjections<'a> {
    pub reads: ProjectionReads,
    pub message_receivers: &'a dyn MessageReceiverLoader,
    pub config: &'a ConfigStore,
    pub host_registry: &'a crate::host_registry::HostRegistry,
    pub environment_manager: &'a dyn EnvironmentSummaries,
    pub host_name: &'a HostName,
    pub node_id: &'a NodeId,
    pub clock: &'a Arc<dyn Clock>,
    pub leaf_subscriptions: &'a dyn LeafSubscriptionRead,
    pub fleet: &'a FleetService,
    /// The engine's provisioning readings (#3629 layer 4).
    pub lifecycles: &'a dyn crate::ports::LifecycleReads,
    /// The engine's Convoys: explanations show the engine's promises (#3587 layer 8).
    pub convoy_engine: &'a flotilla_resources::convoy::engine::EngineConvoyPath,
    /// The account kinds' records.
    pub accounts: &'a dyn flotilla_resources::account_access::AccountRecords,
    /// The ManifestRoots (#3824 layer 2c).
    pub manifest_roots: &'a dyn flotilla_resources::manifest_roots::ManifestRoots,
    /// The attentions.
    pub attentions: Arc<dyn Attentions>,
    /// Where each launch's decision document is kept (#5047).
    pub decisions: Arc<dyn flotilla_resources::decision_documents::DecisionDocuments>,
    /// The change requests the forge observers found on repository branches, once installed.
    pub change_request_branches: Option<&'a dyn flotilla_resources::engine_records::ChangeRequestBranches>,
}

impl ReadProjections<'_> {
    /// The open change requests the forge observers recorded on `convoy`'s branch that are not
    /// among those `followed`, by record name, each with why (#5193).
    async fn unfollowed_change_requests(
        &self,
        convoy: &ResourceObject<ResourceConvoy>,
        forges: &[flotilla_resources::ForgeSpec],
        followed: &BTreeSet<String>,
    ) -> Result<Vec<ExplainedUnfollowedChangeRequest>, String> {
        let (Some(branches), Some(branch)) = (self.change_request_branches, convoy.spec.r#ref.as_deref()) else { return Ok(Vec::new()) };
        let status = convoy.status.as_ref();
        let unlinked = status
            .iter()
            .flat_map(|status| &status.unlinked_subjects)
            .filter_map(|subject| {
                flotilla_resources::address::subject_address(subject, forges).ok().and_then(|address| record_name(&address))
            })
            .collect::<BTreeSet<_>>();
        let mut open = BTreeMap::new();
        for repository in &convoy.spec.repositories {
            // A remote no Forge names has no observer, so no record.
            let Some((service, scope)) = flotilla_resources::address::repository_address(&repository.url, forges)
                .ok()
                .and_then(|address| flotilla_resources::address::stored_service_scope(&address))
            else {
                continue;
            };
            for found in branches.on_branch(&service, &scope, branch).await? {
                let is_open = matches!(
                    found.state,
                    Some(flotilla_resources::ObservedChangeRequestState::Open | flotilla_resources::ObservedChangeRequestState::Draft)
                );
                // Another home's copy may lag behind one that has seen it close.
                open.entry(found.name).and_modify(|open| *open &= is_open).or_insert(is_open);
            }
        }
        Ok(open
            .into_iter()
            .filter(|(name, open)| *open && !followed.contains(name))
            .map(|(name, _)| {
                let reason = if unlinked.contains(&name) {
                    "it was unlinked from the convoy"
                } else if status.is_some_and(|status| status.phase.is_terminal()) {
                    "the convoy has ended"
                } else {
                    "it is not linked to the convoy; `flotilla convoy link` or submitting it follows it"
                };
                ExplainedUnfollowedChangeRequest { name, branch: branch.to_owned(), reason: reason.to_owned() }
            })
            .collect())
    }

    /// What this home last observed of the runtime of each of `convoy`'s works, by work: of its
    /// newest launch whose environment this home observed. A home holds what it observed in
    /// memory, so another home's works show nothing here, and a lost launch's last observation
    /// shows until its replacement is observed.
    fn environment_observations(
        &self,
        convoy: &ResourceObject<ResourceConvoy>,
    ) -> BTreeMap<String, flotilla_protocol::EnvironmentRuntimeObservation> {
        let observed = || -> Result<_, String> {
            let environments = self.lifecycles.environments()?;
            let mut launches = self.lifecycles.vessels()?.of_convoy(&convoy.metadata.name)?;
            launches.sort_by_key(|launch| std::cmp::Reverse((launch.requested_at, launch.launch_number())));
            let mut observed = BTreeMap::new();
            for launch in launches {
                if observed.contains_key(launch.work()) {
                    continue;
                }
                let held = match launch.environment() {
                    Some(environment) => vec![environment.to_owned()],
                    None => environments.held(&launch.name)?.into_iter().map(|environment| environment.name).collect(),
                };
                if let Some(observation) = held.iter().find_map(|environment| environments.observations().get(environment)) {
                    observed.insert(launch.work().to_owned(), observation);
                }
            }
            Ok(observed)
        };
        observed().unwrap_or_else(|error| {
            tracing::debug!(convoy = %convoy.metadata.name, %error, "the convoy's environment observations could not be read");
            BTreeMap::new()
        })
    }

    /// Read local and replicated convoy conditions in `namespace`.
    pub async fn crew_stalls(
        reads: &ProjectionReads,
        attentions: &dyn Attentions,
        namespace: &str,
        full: bool,
        now: DateTime<Utc>,
    ) -> Result<flotilla_protocol::CrewStallsResponse, String> {
        let mut rows = Vec::new();
        // A home's stall note stays at its home (#3108). Another host sees an operator-rung
        // stall as the stall judge's open attention about the convoy's role, and a lower rung
        // as the seat's open stall record, which the replicated convoy reads as a stalled crew.
        let mut raised: BTreeMap<String, BTreeMap<String, DateTime<Utc>>> = BTreeMap::new();
        for attention in attentions.open(namespace, Some(Sender::StallJudge), None).await? {
            if let attentions::Subject::ConvoyRole { convoy, role } = attention.subject {
                raised.entry(convoy).or_default().insert(role, attention.raised_at);
            }
        }
        let mut stalled = vec![
            StoreQuery { field_prefixes: BTreeMap::from([("status.stalled".into(), "{".into())]), ..Default::default() },
            StoreQuery { fields: BTreeMap::from([("status.crew_work.*.*.phase".into(), "Stalled".into())]), ..Default::default() },
        ];
        if !raised.is_empty() {
            stalled.push(StoreQuery::names(raised.keys().cloned(), false));
        }
        let convoys = reads
            .convoys
            .query(
                namespace,
                &StoreQuery {
                    field_values: BTreeMap::from([(
                        "status.phase".into(),
                        ["Pending", "Active", "Interrupted", "Landing"].map(str::to_string).into(),
                    )]),
                    any_of: Some(stalled),
                    include_replicas: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| error.to_string())?;
        let projects = reads.projects.definitions(namespace).await.map_err(|error| error.to_string())?;
        let artifacts = reads
            .artifacts
            .query(
                namespace,
                &StoreQuery {
                    field_values: BTreeMap::from([(
                        "spec.convoy".into(),
                        convoys.iter().map(|source| source.object.metadata.name.clone()).collect(),
                    )]),
                    include_replicas: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| error.to_string())?;
        for source in convoys {
            let convoy = source.object;
            let Some(status) = convoy.status.as_ref() else { continue };
            let mut obligations = BTreeMap::new();
            for stall in &status.stalls {
                let mut seats = stall
                    .leaves
                    .iter()
                    .filter_map(|leaf| {
                        let flotilla_protocol::LeafAddress::Work { work, .. } = &leaf.address else { return None };
                        let role = leaf.field_path.strip_prefix(".crew.")?.strip_suffix(".phase")?;
                        Some((Some(work.clone()), role.to_string()))
                    })
                    .collect::<Vec<_>>();
                if seats.is_empty() {
                    if let Some(flotilla_resources::LeafMaker::Actor { vessel, role }) = &stall.maker {
                        seats.push((Some(vessel.clone()), role.clone()));
                    }
                }
                // A visible stall must not disappear merely because its maker or
                // leaves do not identify a crew actor (for example a controller wait).
                if seats.is_empty() {
                    seats.push((None, String::new()));
                }
                for seat in seats {
                    obligations.insert(seat, Some(stall));
                }
            }
            // A seat can read Stalled from its stall record with no condition noted here.
            // Keep every stalled crew row; absent per-obligation metadata stays unknown.
            for (vessel, crew) in &status.crew_work {
                for (role, state) in crew {
                    if state.phase == CrewWorkPhase::Stalled {
                        obligations.entry((Some(vessel.clone()), role.clone())).or_insert(None);
                    }
                }
            }
            // An operator-rung attention names the convoy and role, not the vessel: it joins the
            // role's stalled crews, or stands as its own row.
            let operator = match source.provenance {
                ResourceProvenance::Replica { .. } => raised.remove(&convoy.metadata.name).unwrap_or_default(),
                ResourceProvenance::Local => BTreeMap::new(),
            };
            for role in operator.keys() {
                if !obligations.keys().any(|(_, held)| held == role) {
                    obligations.insert((None, role.clone()), None);
                }
            }
            let project_display_name = projects
                .iter()
                .find(|project| project.metadata.name == convoy.spec.project_ref)
                .map(|project| project.spec.display_name.clone());
            for ((vessel, role), stall) in obligations {
                // With no stall noted here, the seat's view holds what its stall record carries.
                let crew = vessel.as_ref().and_then(|vessel| status.crew_work.get(vessel)).and_then(|crew| crew.get(&role));
                let evidence = stall.map(|stall| stall.evidence.clone()).or_else(|| crew.and_then(|state| state.message.clone()));
                let reason = stall.map_or(crew.and_then(|state| state.stall_reason), |stall| stall.reason);
                let proposed_disposition =
                    stall.map_or(crew.and_then(|state| state.stall_proposed_disposition), |stall| stall.proposed_disposition);
                let group = serde_json::to_string(&(
                    reason,
                    stall.and_then(|stall| stall.cause.as_ref()),
                    evidence.as_ref().map(|evidence| evidence.split_whitespace().collect::<Vec<_>>().join(" ")),
                ))
                .map_err(|error| error.to_string())?;
                let rung = stall
                    .map(|stall| stall.rung)
                    .or_else(|| operator.contains_key(&role).then_some(flotilla_resources::StallRung::Operator));
                let raised_at = operator.get(&role).copied();
                let supervisor = stall
                    .and_then(|stall| stall.supervisor.as_ref())
                    .map(|supervisor| format!("{}/{}/{}", supervisor.convoy, supervisor.vessel, supervisor.role));
                let absence = match (&supervisor, stall) {
                    (Some(_), _) => None,
                    (None, Some(_)) => evidence.clone(),
                    (None, None) if rung.is_some() => None,
                    (None, None) => Some("no current stall condition recorded for this obligation".into()),
                };
                rows.push(
                    flotilla_protocol::CrewStallRow::builder()
                        .namespace(namespace.to_owned())
                        .project(convoy.spec.project_ref.clone())
                        .maybe_project_display_name(project_display_name.clone())
                        .convoy(convoy.metadata.name.clone())
                        .convoy_display_name(if convoy.spec.role.is_empty() {
                            convoy.metadata.name.clone()
                        } else {
                            format!("{} #{}", convoy.spec.role, convoy.spec.generation)
                        })
                        .maybe_vessel(vessel)
                        .role(role)
                        .maybe_rung(rung)
                        .maybe_supervisor(supervisor)
                        .maybe_supervisor_absence_reason(absence)
                        .maybe_began_at(stall.map(|stall| stall.began_at))
                        .maybe_age_seconds(stall.map(|stall| now.signed_duration_since(stall.began_at).num_seconds().max(0) as u64))
                        .maybe_raised_at(raised_at)
                        .maybe_proposed_disposition(proposed_disposition)
                        .maybe_evidence(evidence)
                        .cause_group(group)
                        .shared_cause_count(1)
                        .artifacts(
                            artifacts
                                .iter()
                                .filter(|artifact| artifact.object.spec.convoy == convoy.metadata.name)
                                .map(|artifact| format!("artifact/{namespace}/{}", artifact.object.metadata.name))
                                .collect(),
                        )
                        .build(),
                );
            }
        }
        let mut counts = BTreeMap::new();
        for row in &rows {
            *counts.entry(row.cause_group.clone()).or_insert(0) += 1;
        }
        for row in &mut rows {
            row.shared_cause_count = counts[&row.cause_group];
        }
        rows.sort_by(|left, right| {
            (&left.namespace, &left.project, &left.convoy, &left.vessel, &left.role).cmp(&(
                &right.namespace,
                &right.project,
                &right.convoy,
                &right.vessel,
                &right.role,
            ))
        });
        Ok(flotilla_protocol::CrewStallsResponse { observed_at: now, full, rows })
    }

    pub async fn list_hosts(&self, counts: &HashMap<EnvironmentId, HostCounts>) -> Result<HostListResponse, String> {
        Ok(self.host_registry.list_hosts(counts).await)
    }

    /// The issues ready to dispatch, refused when any selected Project's readiness is unavailable.
    pub async fn dispatch_queue(
        projects: &dyn KindListed<Project>,
        namespace: &str,
        project_filter: Option<&str>,
        observed_at: DateTime<Utc>,
    ) -> Result<DispatchQueueResponse, String> {
        let queue = Self::readable_dispatch_queue(projects, namespace, project_filter, observed_at).await?;
        match queue.unavailable.first() {
            Some(gap) => Err(gap.to_string()),
            None => Ok(queue),
        }
    }

    /// The issues ready to dispatch in every selected Project whose readiness can be read, and
    /// the reason for each whose readiness cannot.
    async fn readable_dispatch_queue(
        projects: &dyn KindListed<Project>,
        namespace: &str,
        project_filter: Option<&str>,
        observed_at: DateTime<Utc>,
    ) -> Result<DispatchQueueResponse, String> {
        let projects = match project_filter {
            Some(name) => definition(projects, namespace, name).await?.into_iter().collect(),
            // The unscoped queue displays every Project's dispatch entries.
            None => project_ops::read_definition_catalog::<Project>(projects, namespace).await?,
        };
        let mut entries = Vec::new();
        let mut unavailable = Vec::new();
        for project in projects {
            if project_filter.is_some_and(|filter| filter != project.metadata.name) {
                continue;
            }
            let Some(status) = project.status else { continue };
            if let Some(reason) = status.dispatch_queue_error {
                unavailable.push(DispatchReadinessGap { project: Some(project.metadata.name), reason });
                continue;
            }
            let attention = status.dispatch_queue_attention.is_some();
            for entry in status.dispatch_queue {
                entries.push(
                    DispatchQueueRow::builder()
                        .namespace(project.metadata.namespace.clone())
                        .project(project.metadata.name.clone())
                        .issue(entry.issue)
                        .title(entry.title)
                        .ready_observed_at(entry.ready_observed_at)
                        .age_seconds(observed_at.signed_duration_since(entry.ready_observed_at).num_seconds().max(0) as u64)
                        .attention(attention)
                        .maybe_score(entry.score.clone())
                        .provenance(entry.provenance)
                        .build(),
                );
            }
        }
        entries.sort_by(flotilla_protocol::compare_dispatch_rows);
        Ok(DispatchQueueResponse { observed_at, entries, unavailable })
    }

    pub async fn fulfilment_list(&self, namespace: &str) -> Result<FulfilmentListResponse, String> {
        // Every host is read: a kind joins its host by name below, and the decided store's Host
        // records answer no query relating them to another kind.
        let hosts = self
            .reads
            .hosts
            .query(namespace, &StoreQuery { include_replicas: true, ..Default::default() })
            .await
            .map_err(|error| error.to_string())?;
        let mut facts_by_host = BTreeMap::<String, ResourceHostStatus>::new();
        let mut host_specs = BTreeMap::<String, flotilla_resources::HostSpec>::new();
        for host in hosts {
            host_specs.insert(host.object.metadata.name.clone(), host.object.spec.clone());
            if let Some(status) = host.object.status {
                facts_by_host
                    .entry(host.object.metadata.name)
                    .and_modify(|current| {
                        if current.heartbeat_at < status.heartbeat_at {
                            *current = status.clone();
                        }
                    })
                    .or_insert(status);
            }
        }
        // The fulfilment listing displays every kind, with joined host facts.
        let kinds = self
            .reads
            .fulfilment_kinds
            .query(namespace, &StoreQuery { include_replicas: true, ..Default::default() })
            .await
            .map_err(|error| error.to_string())?;
        // Free slots are judged, not stored: a capped host's cap less what it holds, as admission
        // counts it.
        let host_of = |spec: &FulfilmentKindSpec| match &spec.realisation {
            // A drydock kind names no host: it places on the one driving its drydockd, if one does.
            FulfilmentRealisation::Drydock { drydock, .. } => {
                let statuses = facts_by_host.iter().map(|(name, status)| (name.as_str(), status));
                flotilla_resources::drydock_driver(statuses, drydock).unwrap_or_else(|_| spec.host_ref.clone())
            }
            _ => spec.host_ref.clone(),
        };
        let capped = kinds
            .iter()
            .map(|kind| (host_of(&kind.object.spec), &kind.object.spec.realisation))
            .filter(|(host, realisation)| host_specs.get(host).is_some_and(|host| host.vessel_cap(realisation).is_some()))
            .map(|(host, _)| host)
            .collect::<std::collections::BTreeSet<_>>();
        let occupancies = flotilla_store::occupancy::host_occupancies(&self.reads.occupancy(), namespace, &capped).await?;
        let mut rows = BTreeMap::new();
        for kind in kinds {
            let kind = kind.object;
            if kind.metadata.deletion_timestamp.is_some() {
                continue;
            }
            let host_ref = host_of(&kind.spec);
            let facts = facts_by_host.get(&host_ref).and_then(|status| status.fulfilment_facts.get(&kind.metadata.name));
            let max_vessels = host_specs.get(&host_ref).and_then(|host| host.vessel_cap(&kind.spec.realisation));
            let free_vessel_slots = match max_vessels {
                Some(cap) => Some(occupancies.get(&host_ref).map_or(cap, |occupancy| occupancy.free_slots(cap))),
                None => facts.and_then(|facts| facts.free_vessel_slots),
            };
            let grants = kind.spec.grants.iter().map(|grant| grant.0.clone()).collect();
            let harnesses = facts
                .map(|facts| {
                    facts
                        .harnesses
                        .iter()
                        .map(|(name, harness)| {
                            let models = harness
                                .models
                                .iter()
                                // Historical requests used a different login;
                                // never project them as current model access.
                                .filter(|(_, model)| model.source != flotilla_resources::ModelFactSource::Probe)
                                .map(|(name, model)| {
                                    (
                                        name.clone(),
                                        FulfilmentModel {
                                            usable: model.usable,
                                            source: match model.source {
                                                flotilla_resources::ModelFactSource::Probe => "probe",
                                                flotilla_resources::ModelFactSource::Declaration => "declaration",
                                            }
                                            .to_string(),
                                        },
                                    )
                                })
                                .collect();
                            (name.clone(), FulfilmentHarness { version: harness.version.clone(), models })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let row = FulfilmentRow {
                name: kind.metadata.name.clone(),
                host_ref,
                pool: kind.spec.pool,
                realisation: match kind.spec.realisation {
                    FulfilmentRealisation::DockerPerVessel { .. } => "docker_per_vessel",
                    FulfilmentRealisation::HostDirect => "host_direct",
                    FulfilmentRealisation::Drydock { .. } => "drydock",
                    FulfilmentRealisation::RetiredCloudSandbox => "retired_cloud_sandbox",
                }
                .to_string(),
                grants,
                harnesses,
                toolchains: facts.map(|facts| facts.toolchains.clone()).unwrap_or_default(),
                gui_session_logged_in: facts.map(|facts| facts.gui_session_logged_in),
                free_vessel_slots,
                max_vessels,
                image: facts.and_then(|facts| facts.image.as_ref().map(|image| image.image_ref.clone())),
            };
            rows.insert((row.host_ref.clone(), row.name.clone()), row);
        }
        Ok(FulfilmentListResponse { kinds: rows.into_values().collect() })
    }

    pub async fn fleet_health(
        &self,
        namespace: &str,
        host_list: HostListResponse,
        fleet_rows: Vec<FleetListRow>,
        local_host_id: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<FleetHealthResponse, String> {
        let fulfilments = self.fulfilment_list(namespace).await?;
        self.fleet_health_with(namespace, host_list, fleet_rows, fulfilments, local_host_id, now).await
    }

    /// Fleet health over `fulfilments`, listed by the caller from records that serve every
    /// kind their free slots are counted from.
    async fn fleet_health_with(
        &self,
        namespace: &str,
        host_list: HostListResponse,
        fleet_rows: Vec<FleetListRow>,
        fulfilments: FulfilmentListResponse,
        local_host_id: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<FleetHealthResponse, String> {
        let mut host_rows = BTreeMap::<HostName, (bool, bool)>::new();
        for entry in host_list.hosts {
            let row = host_rows.entry(entry.host_name).or_default();
            row.0 |= entry.is_local;
            row.1 |= entry.linked;
        }
        host_rows.entry(self.host_name.clone()).or_insert((true, true));

        let mut statuses = HashMap::<HostName, ResourceHostStatus>::new();
        let mut host_syncs = HashMap::<HostName, DateTime<Utc>>::new();
        let mut host_refs = HashMap::<String, HostName>::new();
        if let Some(host_id) = &local_host_id {
            host_refs.insert(host_id.clone(), self.host_name.clone());
        }
        let resource_hosts = self
            .reads
            .hosts
            .query(namespace, &StoreQuery { include_replicas: true, ..Default::default() })
            .await
            .map_err(|error| error.to_string())?;
        for source in &resource_hosts {
            if matches!(source.provenance, ResourceProvenance::Local)
                && local_host_id.as_deref() == Some(source.object.metadata.name.as_str())
            {
                host_refs.insert(source.object.metadata.name.clone(), self.host_name.clone());
                if let Some(status) = &source.object.status {
                    statuses.insert(self.host_name.clone(), status.clone());
                }
            }
        }
        // All fleet views select the most recently followed self-report when multiple origins name one host.
        let streams = self.fleet.change_streams(now);
        for (host, report) in replicated_host_reports(&resource_hosts, self.host_registry, &streams).await {
            host_refs.insert(report.host_id, host.clone());
            if let Some(followed_at) = report.followed_at {
                host_syncs.insert(host.clone(), followed_at);
            }
            if let Some(status) = report.status {
                statuses.entry(host).or_insert(status);
            }
        }

        let mut manifest_needs_by_host = HashMap::<HostName, usize>::new();
        let mut manifest_reasons_by_host = HashMap::<HostName, Vec<String>>::new();
        for root in self.manifest_roots.roots(namespace).await? {
            let Some(host) = host_refs.get(&root.spec.host) else { continue };
            if let Some(stall) = root.status.stalled.as_ref() {
                manifest_reasons_by_host.entry(host.clone()).or_default().push(format!("ManifestRoot/{}: {}", root.name, stall.evidence));
            }
            if root
                .status
                .stalled
                .as_ref()
                .is_some_and(|stalled| stalled.maker.is_none() || stalled.rung == flotilla_resources::StallRung::Operator)
            {
                *manifest_needs_by_host.entry(host.clone()).or_default() += 1;
            }
        }

        let mut fulfilments_by_host = HashMap::<HostName, Vec<FulfilmentRow>>::new();
        for kind in fulfilments.kinds {
            if let Some(host_name) = host_refs.get(&kind.host_ref) {
                fulfilments_by_host.entry(host_name.clone()).or_default().push(kind);
            }
        }
        let warning_window_days =
            self.config.load_daemon_config().map_err(|error| format!("read daemon config: {error}"))?.credentials.warning_window_days;
        let credential_warning_window = chrono::Duration::days(i64::from(warning_window_days));
        let mut rows = {
            let mut counts = HashMap::<HostName, (usize, HashSet<String>)>::new();
            accumulate_fleet_health_counts(&mut counts, &fleet_rows);
            let mut surface_by_convoy = HashMap::new();
            for row in &fleet_rows {
                let Some(convoy) = &row.convoy_ref else { continue };
                surface_by_convoy
                    .entry((row.host.clone(), convoy.clone()))
                    .and_modify(|state: &mut flotilla_protocol::result_set::SurfaceState| {
                        if row.surface_state.needs_attention()
                            || (matches!(row.surface_state, flotilla_protocol::result_set::SurfaceState::StalledHandled { .. })
                                && !state.needs_attention())
                        {
                            *state = row.surface_state;
                        }
                    })
                    .or_insert(row.surface_state);
            }
            let mut rows = Vec::with_capacity(host_rows.len());
            for (host, (is_local, linked)) in host_rows {
                let status = statuses.get(&host);
                let last_sync = host_syncs.get(&host).copied();
                let heartbeat_at = status.and_then(|status| status.heartbeat_at);
                let heartbeat_fresh =
                    heartbeat_at.is_some_and(|at| now.signed_duration_since(at).num_seconds() <= HEARTBEAT_READY_TTL_SECS);
                let replica_fresh = is_local || last_sync.is_some_and(|at| replica_sync_is_fresh(at, now));
                let daemon_generation = status.and_then(|status| status.daemon_generation.clone());
                let replica_generation = daemon_generation.clone();
                let staleness = if heartbeat_fresh && replica_fresh {
                    FleetHostStaleness::Current
                } else if heartbeat_at.is_some() || last_sync.is_some() {
                    FleetHostStaleness::Stale
                } else {
                    FleetHostStaleness::Unknown
                };
                let observation_agreement =
                    fleet_observation_agreement(linked, heartbeat_at, heartbeat_fresh, daemon_generation.as_deref(), is_local);
                let (crew_count, convoys) = counts.remove(&host).unwrap_or_default();
                let surface_states = flotilla_protocol::FleetSurfaceCounts {
                    available: surface_by_convoy
                        .iter()
                        .filter(|((row_host, _), state)| {
                            row_host == &host && **state == flotilla_protocol::result_set::SurfaceState::Available
                        })
                        .count(),
                    stalled_handled: surface_by_convoy
                        .iter()
                        .filter(|((row_host, _), state)| {
                            row_host == &host && matches!(state, flotilla_protocol::result_set::SurfaceState::StalledHandled { .. })
                        })
                        .count(),
                    needs_you: surface_by_convoy
                        .iter()
                        .filter(|((row_host, _), state)| row_host == &host && state.needs_attention())
                        .count()
                        + manifest_needs_by_host.get(&host).copied().unwrap_or_default()
                        + usize::from(status.and_then(message_controller_failure).is_some()),
                };
                let mut degraded_conditions: Vec<String> = status
                    .into_iter()
                    .flat_map(|status| status.conditions.iter())
                    .filter(|condition| condition.value == ConditionValue::False)
                    .map(|condition| format!("{}: {}", condition.condition_type, condition.message))
                    .collect();
                degraded_conditions.extend(manifest_reasons_by_host.remove(&host).unwrap_or_default());
                let credential_attention =
                    status.map(|status| host_credential_attention(status, now, credential_warning_window)).unwrap_or_default();

                rows.push(
                    FleetHostRow::builder()
                        .fulfilments(fulfilments_by_host.remove(&host).unwrap_or_default())
                        .host(host)
                        .is_local(is_local)
                        .linked(linked)
                        .maybe_daemon_generation(daemon_generation)
                        .maybe_interface_versions(status.and_then(|status| status.interface_versions.clone()))
                        .maybe_heartbeat_at(heartbeat_at)
                        .maybe_replica_last_sync(if is_local { Some(now) } else { last_sync })
                        .maybe_replica_generation(replica_generation)
                        .crew_count(crew_count)
                        .convoy_count(convoys.len())
                        .surface_states(surface_states)
                        .sleep_inhibition(status.map(|status| status.sleep_inhibition.clone()).unwrap_or_default())
                        .staleness(staleness)
                        .observation_agreement(observation_agreement)
                        .degraded_conditions(degraded_conditions)
                        .credential_attention(credential_attention)
                        .build(),
                );
            }
            rows
        };
        rows.sort_by(|left, right| right.is_local.cmp(&left.is_local).then_with(|| left.host.cmp(&right.host)));
        // The hosts are listed whatever happened to readiness.
        let observed_at = flotilla_resources::clock::now();
        let dispatch_queue =
            Self::readable_dispatch_queue(&*self.reads.projects, namespace, None, observed_at).await.unwrap_or_else(|reason| {
                DispatchQueueResponse {
                    observed_at,
                    entries: Vec::new(),
                    unavailable: vec![DispatchReadinessGap { project: None, reason }],
                }
            });
        Ok(FleetHealthResponse { hosts: rows, dispatch_queue, forge_budgets: Vec::new() })
    }

    pub async fn list_projects(reads: &ProjectionReads, namespace: &str, now: DateTime<Utc>) -> Result<ProjectListResponse, String> {
        // This listing displays every Project; reuse its complete inventory for
        // hierarchy inspection instead of reading the definitions a second time.
        let projects = project_ops::read_definition_catalog::<Project>(&*reads.projects, namespace).await?;
        let fleet = reads.cascade().sources().fleet(namespace).await.map_err(|error| error.to_string())?;
        let hierarchy = flotilla_resources::ProjectHierarchy::from_declared(
            projects.iter().map(|project| (project.metadata.name.clone(), project.spec.parent.clone())).collect(),
            fleet,
        );
        let repositories = reads
            .repositories
            .query(
                namespace,
                &StoreQuery::names(
                    projects.iter().flat_map(|project| project.spec.repositories.iter().map(|repository| repository.repo.to_string())),
                    true,
                ),
            )
            .await
            .map_err(|error| error.to_string())?;
        let mut inventory = BTreeMap::new();
        // Query order preserves local-before-replica point-read precedence.
        for source in repositories {
            inventory.entry(source.object.metadata.name.clone()).or_insert(Ok(source.object));
        }
        let repositories = inventory
            .iter()
            .filter_map(|(name, repository)| repository.as_ref().ok().map(|repository| (RepositoryKey(name.clone()), repository.clone())))
            .collect::<Vec<_>>();
        let repository_slugs = repository_display_labels(repositories.iter().map(|(key, repository)| (key, &repository.spec)));

        let mut entries = Vec::new();
        for project in projects {
            let issue_sources = match resolve_project_issue_sources_from_inventory(&inventory, &project.spec) {
                IssueSourceResolution::Available { bindings } => bindings.into_iter().map(|binding| binding.source).collect(),
                IssueSourceResolution::Unavailable(IssueSourceUnavailable::NoIssueSource) => Vec::new(),
                IssueSourceResolution::Unavailable(error) => {
                    warn!(project = %project.metadata.name, ?error, "could not resolve project issue sources");
                    Vec::new()
                }
            };
            let conflicts = project.metadata.merge.as_ref().map(|merge| merge.conflicts.keys().cloned().collect()).unwrap_or_default();
            let mut project_repositories = BTreeMap::<RepositoryKey, BTreeSet<String>>::new();
            for repository in project.spec.repositories {
                let subpaths = repository.all_subpaths();
                project_repositories.entry(repository.repo).or_default().extend(subpaths);
            }
            let repositories = project_repositories
                .into_iter()
                .map(|(key, subpaths)| ProjectListRepository {
                    slug: repository_slugs.get(&key).cloned(),
                    key,
                    subpaths: subpaths.into_iter().collect(),
                })
                .collect::<Vec<_>>();
            entries.push(
                ProjectListEntry::builder()
                    .is_fleet(hierarchy.fleet() == Some(project.metadata.name.as_str()))
                    .maybe_parent(hierarchy.parent(&project.metadata.name).map_err(|error| error.to_string())?.map(str::to_string))
                    .maybe_declaration_refused(
                        project
                            .status
                            .as_ref()
                            .and_then(|status| status.declaration_refused.as_ref())
                            .map(|refusal| refusal.message.clone()),
                    )
                    .declaration_stale(
                        project
                            .status
                            .as_ref()
                            .and_then(|status| status.declaration_refused.as_ref())
                            .is_some_and(|refusal| now - refusal.since >= DECLARATION_STALE_AFTER),
                    )
                    .namespace(project.metadata.namespace.clone())
                    .name(project.metadata.name.clone())
                    .display_name(project.spec.display_name)
                    .address(ViewAddress::Project { namespace: project.metadata.namespace, name: project.metadata.name })
                    .repositories(repositories)
                    .issue_sources(issue_sources)
                    .default_workflow_ref(project.spec.default_workflow_ref)
                    .conflicts(conflicts)
                    .build(),
            );
        }
        entries.sort_by(|left, right| (&left.namespace, &left.name).cmp(&(&right.namespace, &right.name)));
        Ok(ProjectListResponse { projects: entries })
    }

    pub async fn host_statuses(&self, namespace: &str) -> Result<BTreeMap<String, ResourceHostStatus>, String> {
        // Refresh projects every visible host status, including cached self-origin
        // authors, so this genuinely requires the complete host catalog once.
        let hosts = self
            .reads
            .hosts
            .query(namespace, &StoreQuery { include_replicas: true, suppress_self_origin: false, ..Default::default() })
            .await
            .map_err(|error| error.to_string())?;
        let mut statuses = BTreeMap::<String, ResourceHostStatus>::new();
        for source in hosts {
            let host = source.object;
            if host.metadata.deletion_timestamp.is_some() {
                continue;
            }
            if let Some(status) = host.status {
                statuses
                    .entry(host.metadata.name)
                    .and_modify(|current| {
                        if current.heartbeat_at < status.heartbeat_at {
                            *current = status.clone();
                        }
                    })
                    .or_insert(status);
            }
        }
        Ok(statuses)
    }

    pub async fn get_host_status(
        &self,
        environment_id: &EnvironmentId,
        counts: &HashMap<EnvironmentId, HostCounts>,
        local_summary: &HostSummary,
    ) -> Result<HostStatusResponse, String> {
        let mut response = self.host_registry.get_host_status(environment_id, counts).await?;
        // The engine's Host record keeps only the architecture of a description, so the stored
        // environments, inventory and providers are always empty; the answering daemon reads its own live.
        if environment_id == &local_summary.environment_id {
            response.visible_environments = self.environment_manager.visible_environments().await;
            if let Some(summary) = response.summary.as_mut() {
                summary.inventory = local_summary.inventory.clone();
                summary.providers = local_summary.providers.clone();
            }
        }
        response.change_stream = if &response.node.node_id == self.node_id {
            self.fleet.serving()
        } else {
            self.fleet.change_streams(self.clock.now()).remove(&response.node.node_id)
        };
        Ok(response)
    }

    pub async fn get_host_providers(
        &self,
        environment_id: &EnvironmentId,
        counts: &HashMap<EnvironmentId, HostCounts>,
        local_summary: &HostSummary,
    ) -> Result<HostProvidersResponse, String> {
        let mut response = self.host_registry.get_host_providers(environment_id, counts).await?;
        // The engine's Host record keeps only the architecture of a description, so the stored
        // environments, inventory and providers are always empty; the answering daemon reads its own live.
        if environment_id == &local_summary.environment_id {
            response.visible_environments = self.environment_manager.visible_environments().await;
            response.summary.inventory = local_summary.inventory.clone();
            response.summary.providers = local_summary.providers.clone();
        }
        Ok(response)
    }

    pub async fn fleet_list(&self, namespace: &str, mut rows: Vec<FleetListRow>, now: DateTime<Utc>) -> Result<FleetListResponse, String> {
        let mut replicas = Vec::new();
        let host_sources = self
            .reads
            .hosts
            .query(namespace, &StoreQuery { include_replicas: true, ..Default::default() })
            .await
            .map_err(|error| error.to_string())?;
        let streams = self.fleet.change_streams(now);
        let replicated_hosts = replicated_host_reports(&host_sources, self.host_registry, &streams)
            .await
            .into_iter()
            .map(|(host, report)| (host, (report.followed_at, report.status.and_then(|status| status.daemon_generation))))
            .collect::<HashMap<_, _>>();
        let failures = self.fleet.replication_failures(now);
        let mut replication_failures_by_host = HashMap::<HostName, Vec<ResourceReplicationFailure>>::new();
        for (peer, peer_failures) in failures {
            let host = self.host_registry.host_name_for_node(&peer).await.unwrap_or_else(|| HostName::new(peer.as_str()));
            replication_failures_by_host
                .entry(host)
                .or_default()
                .extend(peer_failures.into_iter().map(|(kind, message)| ResourceReplicationFailure { kind, message }));
        }
        for (host, (last_sync, generation)) in replicated_hosts {
            let replication_error =
                replication_failures_by_host.remove(&host).and_then(|failures| format_resource_replication_failures(&failures));
            let message = match last_sync {
                Some(_) => replication_error,
                None => join_replica_errors(Some("change stream not followed yet"), replication_error.as_deref()),
            };
            replicas.push(FleetReplicaStatus {
                change_stream: None,
                host,
                reachable: last_sync.is_some_and(|last_sync| replica_sync_is_fresh(last_sync, now)) && message.is_none(),
                last_sync,
                generation,
                message,
            });
        }
        for (host, failures) in replication_failures_by_host {
            replicas.push(FleetReplicaStatus {
                change_stream: None,
                host,
                reachable: false,
                last_sync: None,
                generation: None,
                message: format_resource_replication_failures(&failures),
            });
        }

        for (peer, state) in streams {
            let host = self.host_registry.host_name_for_node(&peer).await.unwrap_or_else(|| HostName::new(peer.as_str()));
            // Health alone does not establish replica inventory or reachability.
            // Unmatched healthy homes retain resident health without creating a row.
            if let Some(replica) = replicas.iter_mut().find(|replica| replica.host == host) {
                replica.change_stream = Some(state);
            }
        }

        for row in &mut rows {
            if let Some(replica) = replicas.iter().find(|replica| replica.host == row.host && !replica.reachable) {
                let message = replica.message.clone().unwrap_or_else(|| "replica sync is stale".to_string());
                row.staleness = FleetStaleness::Unreachable { last_sync: replica.last_sync, message };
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
        replicas.sort_by(|left, right| left.host.as_str().cmp(right.host.as_str()));
        let mut declaration_attention = Vec::new();
        for project in self.reads.projects.definitions(namespace).await.map_err(|error| error.to_string())? {
            let Some(refused) = project.status.as_ref().and_then(|status| status.declaration_refused.as_ref()) else { continue };
            let mut message = refused.message.clone();
            if now - refused.since >= DECLARATION_STALE_AFTER {
                message.push_str(" (stale)");
            }
            declaration_attention.push(DeclarationAttentionRow {
                resource: flotilla_protocol::ResourceRef::new("flotilla.work/v1", "Project", namespace, &project.metadata.name),
                condition: DeclarationAttentionKind::DeclarationRefused,
                message,
            });
        }
        for open in self.attentions.open(namespace, Some(Sender::Standing), None).await? {
            let (Sender::Standing, attentions::Subject::StandingRole { project, role }) = (open.sender, &open.subject) else { continue };
            declaration_attention.push(DeclarationAttentionRow {
                resource: flotilla_protocol::ResourceRef::new("flotilla.work/v1", "Project", namespace, project)
                    .subresource(format!("roles/{role}")),
                condition: DeclarationAttentionKind::ConfigDrift,
                message: open.reason,
            });
        }
        declaration_attention.sort_by(|left, right| {
            (&left.resource.namespace, &left.resource.kind, &left.resource.name).cmp(&(
                &right.resource.namespace,
                &right.resource.kind,
                &right.resource.name,
            ))
        });
        let hierarchy = self.reads.cascade().hierarchy_for_inspection(namespace).await.map_err(|error| error.to_string())?;
        let fleet_project = hierarchy.fleet().map(|name| ResourceRef::new("flotilla.work/v1", "Project", namespace, name));
        Ok(FleetListResponse { fleet_project, rows, replicas, declaration_attention })
    }

    /// Select scope before any fleet bodies are read. Cross-kind joins inspect
    /// declared indexes, so discovering a crew's project does not require a
    /// second TerminalSession or Convoy read.
    pub async fn fleet_request(
        &self,
        namespace: &str,
        project: Option<&str>,
        crew_id: Option<&str>,
        convoy: Option<&str>,
    ) -> Result<FleetListResponse, String> {
        let (snapshot, selected_project, matching) = self.fleet_inventory(namespace, project, crew_id, convoy).await?;
        let reads = ProjectionReads::snapshot(&snapshot);
        let rows = self.fleet.rows(&reads, namespace, self.host_registry, self.lifecycles).await?;
        let now = self.clock.now();
        let mut fleet = self.with_reads(reads).fleet_list(namespace, rows, now).await?;
        if let Some(selected_project) = &selected_project {
            fleet.rows.retain(|row| row.convoy_ref.as_ref().is_some_and(|reference| matching.contains(reference)));
            fleet.declaration_attention.retain(|row| &row.resource.name == selected_project);
            fleet.replicas.clear();
        }
        // The whole fleet's list, which reads every convoy already, tells the failed launches; a
        // scoped list reads only its scope's.
        if selected_project.is_none() {
            self.append_failed_launches(namespace, now, &mut fleet.rows).await?;
        }
        Ok(fleet)
    }

    /// A row for each launch admitted within [`FAILED_LAUNCH_SHOWN_FOR`] that ended failed and
    /// that no other row shows (#4840): a convoy that failed
    /// at launch retires as soon as nothing holds it, and would otherwise leave the list with no
    /// word of why.
    async fn append_failed_launches(&self, namespace: &str, now: DateTime<Utc>, rows: &mut Vec<FleetListRow>) -> Result<(), String> {
        let since = now - FAILED_LAUNCH_SHOWN_FOR;
        let shown = rows.iter().filter_map(|row| row.convoy_ref.clone()).collect::<BTreeSet<_>>();
        let mut failed = self.lifecycles.convoys()?.failed_since(since)?;
        failed.retain(|record| !shown.contains(&record.name));
        failed.sort_by(|left, right| (&left.project, left.role(), &left.name).cmp(&(&right.project, right.role(), &right.name)));
        for record in failed {
            let host = if record.home == self.node_id.as_str() {
                self.host_name.clone()
            } else {
                self.host_registry
                    .host_name_for_node(&NodeId::new(record.home.clone()))
                    .await
                    .unwrap_or_else(|| HostName::new(&record.home))
            };
            rows.push(
                FleetListRow::builder()
                    .convoy(format!("{} @ {}", record.role(), record.project))
                    .convoy_ref(record.name.clone())
                    .vessel("-")
                    .crew("-")
                    .crew_state(format!("failed: {}", record.failure().unwrap_or_default()))
                    .host(host)
                    .namespace(namespace)
                    .staleness(FleetStaleness::Local)
                    .build(),
            );
        }
        Ok(())
    }

    /// These projections over `reads`, a request snapshot's.
    pub fn with_reads(&self, reads: ProjectionReads) -> ReadProjections<'_> {
        ReadProjections {
            reads,
            message_receivers: self.message_receivers,
            config: self.config,
            host_registry: self.host_registry,
            environment_manager: self.environment_manager,
            host_name: self.host_name,
            node_id: self.node_id,
            clock: self.clock,
            leaf_subscriptions: self.leaf_subscriptions,
            fleet: self.fleet,
            lifecycles: self.lifecycles,
            convoy_engine: self.convoy_engine,
            accounts: self.accounts,
            manifest_roots: self.manifest_roots,
            attentions: Arc::clone(&self.attentions),
            decisions: Arc::clone(&self.decisions),
            change_request_branches: self.change_request_branches,
        }
    }

    pub async fn fleet_health_request(
        &self,
        namespace: &str,
        host_list: HostListResponse,
        local_host_id: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<FleetHealthResponse, String> {
        // Free vessel slots count the convoys and vessels a capped host holds. The engine serves
        // those, so they are read from the live records, never the snapshot below, which holds
        // only what the rows are drawn from.
        let fulfilments = self.fulfilment_list(namespace).await?;
        let mut snapshot = project_ops::RequestSnapshot::new(self.node_id.clone(), namespace);
        let sessions = self
            .reads
            .terminals
            .query(namespace, &StoreQuery { include_replicas: true, ..Default::default() })
            .await
            .map_err(|error| error.to_string())?;
        // Only the crewed convoys, whose checkouts' authority the rows name: health reads no
        // other Convoy body.
        let crewed =
            sessions.iter().filter_map(|session| session.object.metadata.labels.get(CONVOY_LABEL).cloned()).collect::<BTreeSet<_>>();
        let convoys = if crewed.is_empty() {
            Vec::new()
        } else {
            self.reads.convoys.query(namespace, &StoreQuery::names(crewed, true)).await.map_err(|error| error.to_string())?
        };
        snapshot.insert(ReadResourceList { items: sessions })?;
        snapshot.insert(ReadResourceList { items: convoys })?;
        snapshot.copy(&*self.reads.hosts).await?;
        snapshot.copy(&*self.reads.projects).await?;
        snapshot.copy(&*self.reads.fleet_designations).await?;
        let snapshot = snapshot.finish();
        let reads = ProjectionReads::snapshot(&snapshot);
        let rows = self.fleet.rows(&reads, namespace, self.host_registry, self.lifecycles).await?;
        self.with_reads(reads).fleet_health_with(namespace, host_list, rows, fulfilments, local_host_id, now).await
    }

    pub async fn fleet_inventory(
        &self,
        namespace: &str,
        project: Option<&str>,
        crew_id: Option<&str>,
        convoy: Option<&str>,
    ) -> Result<(ViewSnapshot, Option<String>, BTreeSet<String>), String> {
        use flotilla_resources::FLEET_DESIGNATION_NAME;
        let scoped = project.is_some() || crew_id.is_some() || convoy.is_some();
        let (scope, context) = if !scoped {
            // Every convoy participates in the full fleet address catalog.
            (StoreQuery { include_replicas: true, ..Default::default() }, None)
        } else if let Some(project) = project {
            (
                StoreQuery {
                    fields: BTreeMap::from([("spec.project_ref".into(), project.into())]),
                    include_replicas: true,
                    ..Default::default()
                },
                None,
            )
        } else {
            let context = if let Some(crew_id) = crew_id {
                // The engine serves terminal sessions, so the crew's convoy is found from its
                // session first: no store relation joins them.
                let crew_sessions = self
                    .reads
                    .terminals
                    .query(
                        namespace,
                        &StoreQuery {
                            fields: BTreeMap::from([("status.crew.id".into(), crew_id.into())]),
                            include_replicas: true,
                            ..Default::default()
                        },
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                let convoys = crew_sessions.into_iter().filter_map(|source| match source.object.spec.source {
                    TerminalSessionSource::Agent { context, .. } => Some(context.convoy),
                    TerminalSessionSource::Tool { .. } => None,
                });
                StoreQuery::names(convoys, true)
            } else {
                StoreQuery::names([convoy.ok_or("scope requires a convoy")?.to_string()], true)
            };
            (
                StoreQuery { include_replicas: true, ..StoreQuery::related("spec.project_ref", "spec.project_ref", context.clone()) },
                Some(context),
            )
        };
        let convoy_query = match context.as_ref() {
            Some(context) => {
                StoreQuery { any_of: Some(vec![context.clone(), scope.clone()]), include_replicas: true, ..Default::default() }
            }
            None => scope.clone(),
        };
        let convoys = self.reads.convoys.query(namespace, &convoy_query).await.map_err(|error| error.to_string())?;
        let mut terminal_query = if scoped {
            // The engine serves terminal sessions, so a session is selected by its convoy's name:
            // no store relation joins them. Its scope's convoys are among those just read.
            StoreQuery {
                field_values: BTreeMap::from([(
                    "metadata.labels.\"flotilla.work/convoy\"".into(),
                    convoys.iter().map(|source| source.object.metadata.name.clone()).collect(),
                )]),
                include_replicas: true,
                ..Default::default()
            }
        } else {
            StoreQuery::default()
        };
        if !scoped {
            // A full fleet lists every local and replicated session.
            terminal_query = StoreQuery { include_replicas: true, ..Default::default() };
        } else if project.is_none() {
            if let Some(crew_id) = crew_id {
                terminal_query = StoreQuery {
                    any_of: Some(vec![
                        terminal_query,
                        StoreQuery { fields: BTreeMap::from([("status.crew.id".into(), crew_id.into())]), ..Default::default() },
                    ]),
                    include_replicas: true,
                    ..Default::default()
                };
            }
        }
        let sessions = self.reads.terminals.query(namespace, &terminal_query).await.map_err(|error| error.to_string())?;
        let context_convoy = if !scoped || project.is_some() {
            None
        } else if let Some(crew_id) = crew_id {
            let session = sessions
                .iter()
                .find(|source| source.object.status.as_ref().and_then(|status| status.crew.as_ref()).is_some_and(|crew| crew.id == crew_id))
                .ok_or_else(|| format!("unknown FLOTILLA_CREW_ID `{crew_id}`"))?;
            match &session.object.spec.source {
                TerminalSessionSource::Agent { context, .. } => Some(context.convoy.clone()),
                TerminalSessionSource::Tool { .. } => return Err(format!("crew identity `{crew_id}` belongs to a non-agent process")),
            }
        } else {
            convoy.map(str::to_string)
        };
        let selected_project = match project {
            _ if !scoped => None,
            Some(project) => Some(project.to_string()),
            None => {
                let name = context_convoy.expect("scope has context");
                Some(
                    convoys
                        .iter()
                        .find(|source| source.object.metadata.name == name)
                        .ok_or_else(|| format!("crew convoy `{name}` not found"))?
                        .object
                        .spec
                        .project_ref
                        .clone(),
                )
            }
        };
        let matching = convoys
            .iter()
            .filter(|source| selected_project.as_deref().is_none_or(|project| source.object.spec.project_ref == project))
            .map(|source| source.object.metadata.name.clone())
            .collect::<BTreeSet<_>>();
        let mut host_names =
            crate::fleet::environment_hosts(self.lifecycles, sessions.iter().map(|source| source.object.spec.env_ref.as_str()))?
                .into_values()
                .collect::<BTreeSet<_>>();
        let summary = self.host_registry.local_host_summary().await;
        if let Some(host) = summary.environment_id.host_id() {
            host_names.insert(host.to_string());
        }
        for origin in sessions
            .iter()
            .filter_map(|source| match &source.provenance {
                ResourceProvenance::Replica { origin_root, .. } => Some(origin_root),
                _ => None,
            })
            .collect::<BTreeSet<_>>()
        {
            if let Some(environment) = self.host_registry.environment_id_for_node(origin).await {
                if let Some(host) = environment.host_id() {
                    host_names.insert(host.to_string());
                }
            }
        }
        let hosts = self
            .reads
            .hosts
            .query(
                namespace,
                &if scoped {
                    StoreQuery { suppress_self_origin: false, ..StoreQuery::names(host_names, true) }
                } else {
                    // Every visible host contributes to full fleet replica reports.
                    StoreQuery { include_replicas: true, suppress_self_origin: false, ..Default::default() }
                },
            )
            .await
            .map_err(|error| error.to_string())?;
        // The graph is also the fleet-designation projection's complete catalog.
        let projects = project_ops::read_definition_catalog::<Project>(&*self.reads.projects, namespace).await?;
        let fleet = definition(&*self.reads.fleet_designations, namespace, FLEET_DESIGNATION_NAME).await?;
        let mut snapshot = project_ops::RequestSnapshot::new(self.node_id.clone(), namespace);
        snapshot.insert(ReadResourceList { items: sessions })?;
        snapshot.insert(ReadResourceList { items: convoys })?;
        snapshot.insert(ReadResourceList { items: hosts })?;
        snapshot.insert_definitions(projects)?;
        snapshot.insert_definitions(fleet.into_iter().collect())?;
        Ok((snapshot.finish(), selected_project, matching))
    }

    pub async fn explain_convoy(&self, namespace: &str, name: &str) -> Result<ConvoyExplanation, String> {
        self.explain_convoy_with_resource(namespace, name).await.map(|(explanation, _)| explanation)
    }

    /// Keep the resolved, engine-viewed resource available for explanation enrichment.
    pub async fn explain_convoy_with_resource(
        &self,
        namespace: &str,
        name: &str,
    ) -> Result<(ConvoyExplanation, ResourceObject<ResourceConvoy>), String> {
        // The one convoy lookup (#4272): the address's role in its project, or its record. A plain
        // name names its role in the one project holding it, a retired launch's included (run 3 F6).
        let typed = flotilla_store::ConvoyName::parse(name);
        let project = typed.placed(&*self.reads.convoys, namespace).await?;
        let convoy_name = flotilla_store::ConvoyName { project: project.as_deref(), name: typed.name };
        // The candidate identities: the role's live holders through its index, or every holder
        // where none is live; `ConvoyName::select` owns the role, record and ambiguity rules.
        let mut convoy_sources = ReadResourceList { items: convoy_name.candidates(&*self.reads.convoys, namespace).await? };
        // A retired record leaves the indexed selection; it still reads by name.
        if convoy_name.select(&convoy_sources.items)?.is_none() {
            convoy_sources.items.extend(convoy_name.named_copies(&*self.reads.convoys, namespace).await?);
        }
        // A plain name whose launches have all retired names its newest one.
        if convoy_name.select(&convoy_sources.items)?.is_none() {
            convoy_sources.items.extend(convoy_name.newest_launch(&*self.reads.convoys, namespace).await?);
        }
        let convoy_source = convoy_name.select(&convoy_sources.items)?.ok_or_else(|| format!("no convoy matches `{convoy_name}`"))?.clone();
        // The live generations of the standing role the convoy was ensured from, read through the
        // launch index by the role's project and launch name, so the receiver evidence can tell
        // whether it is that role's current generation.
        let labels = &convoy_source.object.metadata.labels;
        if let (Some(ensure), Some(project), Some(launch_of)) = (
            convoy_source.object.metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION),
            labels.get(flotilla_resources::labels::PROJECT_LABEL),
            labels.get(flotilla_resources::labels::LAUNCH_OF_LABEL),
        ) {
            let mut generations = flotilla_store::live_convoys_query();
            generations.fields =
                BTreeMap::from([(format!("metadata.annotations.\"{}\"", flotilla_resources::ENSURED_FROM_ANNOTATION), ensure.clone())]);
            generations.labels = BTreeMap::from([
                (flotilla_resources::labels::PROJECT_LABEL.to_owned(), project.clone()),
                (flotilla_resources::labels::LAUNCH_OF_LABEL.to_owned(), launch_of.clone()),
            ]);
            let read = self.reads.convoys.query(namespace, &generations).await.map_err(|error| error.to_string())?;
            convoy_sources.items.extend(read);
        }
        let convoy_source = &convoy_source;
        // With the engine holding the convoy, the promises explained are the engine's (#3587 layer 8),
        // with what its log records of them.
        let convoy = flotilla_resources::convoy::engine::recorded_read(self.convoy_engine, convoy_source)?;
        let launches = standing_launches(self.convoy_engine, convoy_source, &convoy)?;
        // What holds the launch from retiring, read at its home where the engine holds it (#3108).
        let held_by = match convoy.status.as_ref().and_then(|status| status.engine_launch.as_ref()) {
            Some(launch) => {
                let home = match &convoy_source.provenance {
                    ResourceProvenance::Local => None,
                    ResourceProvenance::Replica { origin_root, .. } => Some(origin_root.as_str()),
                };
                self.lifecycles.convoys()?.holds(launch, home)?.map(explained_holds)
            }
            None => None,
        };
        let (receivers, project, receiver_aliases) = convoy_receiver_evidence(
            self.message_receivers,
            &*self.reads.terminals,
            &*self.reads.projects,
            namespace,
            &convoy_sources.items,
            &convoy,
        )
        .await?;
        let repositories = self
            .reads
            .repositories
            .query(
                namespace,
                &StoreQuery::names(
                    convoy.spec.repositories.iter().map(|repository| repository.repo_ref.to_string()).chain(
                        project.iter().flat_map(|project| project.spec.repositories.iter().map(|repository| repository.repo.to_string())),
                    ),
                    true,
                ),
            )
            .await
            .map_err(|error| error.to_string())?;
        let forge_names = repositories
            .iter()
            .filter_map(|source| match source.object.spec.identity() {
                flotilla_resources::RepositoryIdentity::Forge { forge_ref, .. } => Some(forge_ref.clone()),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        let mut forges = Vec::new();
        for name in &forge_names {
            forges.extend(definition(&*self.reads.forges, namespace, name).await?.map(|forge| forge.spec));
        }
        let repository_specs = repositories.iter().map(|record| (record.object.spec.key(), &record.object.spec)).collect::<HashMap<_, _>>();
        let reference_context = flotilla_resources::convoy_reference_context(
            &convoy.spec.repositories,
            Some(&convoy.spec.project_ref),
            project.as_ref().map(|project| &project.spec),
            &forges,
            |key| repository_specs.get(key).copied(),
        );
        let subjects = convoy_subject_rows(&convoy, &reference_context);
        let change_request_stale_after = self.leaf_subscriptions.change_request_stale_after();

        // The convoy's checkouts as the engine holds them, across homes (#3108).
        let selected_checkouts = match flotilla_resources::convoy::engine::checkout_holder(&convoy) {
            Some(holder) => self.lifecycles.checkouts()?.held(&holder).map(latest_launches)?,
            None => BTreeMap::new(),
        };
        // Its vessel launches, ended or not: their ends discharge an unread checkout.
        let launch_vessels = match &convoy.status {
            Some(status) if status.engine_launch.is_some() => self.lifecycles.vessels()?.of_convoy(&convoy.metadata.name)?,
            _ => Vec::new(),
        };
        let vessel_sources = self
            .reads
            .vessels
            .query(namespace, &StoreQuery::labels(&BTreeMap::from([(CONVOY_LABEL.into(), convoy.metadata.name.clone())]), true, true))
            .await
            .map_err(|error| error.to_string())?;
        let selected_vessels = flotilla_resources::select_convoy_children(&convoy, &vessel_sources);
        let expected = expected_checkout_refs(&convoy, selected_checkouts.keys().map(String::as_str));
        // A worktree's clone is read at the checkout's home, which also holds the clone.
        let checkout_clones = expected
            .iter()
            .map(|checkout_name| match selected_checkouts.get(checkout_name).map(|checkout| (&checkout.spec, checkout.home.as_str())) {
                Some((flotilla_resources::CheckoutSpec::Worktree(spec), home)) => Ok(self
                    .lifecycles
                    .clones()?
                    .get(&spec.clone_ref, Some(home))?
                    .map(|clone| ExplainedClone { name: clone.name, reading: clone.reading })),
                _ => Ok(None),
            })
            .collect::<Result<Vec<_>, String>>()?;

        let change_request_sources = self
            .reads
            .change_requests
            .query(
                namespace,
                &StoreQuery {
                    any_of: Some(
                        subjects
                            .iter()
                            .filter(|row| row.subject.kind == SubjectKind::ChangeRequest)
                            .map(|row| StoreQuery {
                                fields: BTreeMap::from([
                                    ("spec.service".into(), row.subject.source.service.clone()),
                                    ("spec.scope".into(), row.subject.source.scope.clone()),
                                    ("spec.number".into(), row.subject.id.clone()),
                                ]),
                                ..Default::default()
                            })
                            .chain(std::iter::once(StoreQuery::names(
                                expected_change_request_leaves(&convoy, &forges)
                                    .map_err(|error| error.to_string())?
                                    .iter()
                                    .filter_map(|leaf| leaf_record_name(&leaf.address, &forges).ok()),
                                true,
                            )))
                            .collect(),
                    ),
                    include_replicas: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| error.to_string())?;
        // Evidence is aged against a clock read after every read of it: a value confirmed as it
        // is read must not appear to come from the future.
        // A checkout's failing release, as teardown's open attention about it at its home tells it.
        let holds: BTreeMap<(String, String), ExplainedHold> = self
            .attentions
            .open(namespace, Some(Sender::Teardown), None)
            .await?
            .into_iter()
            .filter_map(|open| match open.subject {
                attentions::Subject::Checkout { host, checkout } => {
                    Some(((host, checkout), ExplainedHold { reason: open.reason, since: open.raised_at }))
                }
                _ => None,
            })
            .collect();
        let now = self.clock.now();
        let checkouts = expected
            .iter()
            .zip(checkout_clones)
            .map(|(checkout_name, clone)| {
                let selected = selected_checkouts.get(checkout_name);
                let held = selected.and_then(|checkout| holds.get(&(checkout.home.clone(), checkout_name.clone())).cloned());
                let integration = selected.and_then(|checkout| checkout.integration.as_ref());
                let explain = |value: fn(&flotilla_resources::checkout_records::Inspection) -> (Option<bool>, &Vec<String>)| {
                    integration.map(|integration| {
                        let (judged, details) = value(&integration.inspection);
                        explain_judgement(judged, details, integration, now, LANDING_EVIDENCE_TTL)
                    })
                };
                ExplainedCheckout {
                    name: checkout_name.clone(),
                    observed: selected.is_some(),
                    provenance: selected.map(|checkout| checkout_provenance(checkout, self.node_id)),
                    clean: explain(|inspection| (inspection.clean, &inspection.clean_details)),
                    pushed: explain(|inspection| (inspection.pushed, &inspection.pushed_details)),
                    landed: explain(|inspection| (inspection.landed, &inspection.landed_details)),
                    lifecycle: selected.map(|checkout| checkout.reading.clone()),
                    clone,
                    held,
                }
            })
            .collect::<Vec<_>>();
        let selected_change_requests =
            flotilla_resources::select_change_request_sources(change_request_sources.iter().map(|source| (&source.object, source)));
        let change_request_objects = selected_change_requests
            .values()
            .filter_map(|(object, _)| Some((spec_record_name(&object.spec, &forges)?, object.clone())))
            .collect::<BTreeMap<_, _>>();
        // Match the shared catalog: any landed convoy that declared or linked a subject makes a
        // merged request closed, even when the convoy being explained is still live. Convoys that
        // linked one are read through the subject index; those that declared one, which only
        // their admission holds, through the project's launches that ended.
        let convoys = self.lifecycles.convoys()?;
        let mut linked_names = BTreeSet::new();
        for row in &subjects {
            let Ok(address) = flotilla_resources::address::subject_address(&row.subject, &forges) else { continue };
            linked_names.extend(convoys.linked_to(&address)?.records.into_iter().map(|record| record.name));
        }
        if !subjects.is_empty() {
            let declared = convoys.of_project(&convoy.spec.project_ref)?.records.into_iter().filter(|record| {
                record.ended.is_some()
                    && record.admission.subjects.iter().any(|declared| {
                        subjects.iter().any(|row| flotilla_resources::address::same_subject(&declared.subject, &row.subject, &forges))
                    })
            });
            linked_names.extend(declared.map(|record| record.name));
        }
        let linked = match linked_names.is_empty() {
            true => Vec::new(),
            false => {
                self.reads.convoys.query(namespace, &StoreQuery::names(linked_names, true)).await.map_err(|error| error.to_string())?
            }
        };
        let landed_subjects = convoy_sources
            .items
            .iter()
            .chain(&linked)
            .filter(|source| source.object.status.as_ref().is_some_and(|status| status.phase == flotilla_resources::ConvoyPhase::Landed))
            .flat_map(|source| convoy_subject_rows(&source.object, &reference_context))
            .map(|row| row.subject)
            .collect::<BTreeSet<_>>();
        let observations_by_subject = selected_change_requests
            .iter()
            .map(|(subject, (object, _))| (subject.clone(), object.status.as_ref()))
            .collect::<BTreeMap<_, _>>();
        let subject_observations = subjects
            .iter()
            .filter(|row| row.subject.kind == SubjectKind::ChangeRequest)
            .map(|row| {
                let status = observations_by_subject.get(&row.subject).copied().flatten();
                explain_subject_observation(&row.subject, status, landed_subjects.contains(&row.subject), now, change_request_stale_after)
            })
            .collect();
        let expected_change_request_leaves =
            expected_change_request_leaves(&convoy, &forges).map_err(|error| format!("derive expected change requests: {error}"))?;
        let expected_change_requests = expected_change_request_leaves
            .iter()
            .filter(|leaf| matches!(leaf.address, flotilla_protocol::LeafAddress::ChangeRequest { .. }))
            .filter_map(|leaf| leaf_record_name(&leaf.address, &forges).ok())
            .collect::<BTreeSet<_>>();
        let bound_name = bound_change_request_address(&convoy, &forges)
            .map_err(|error| format!("derive bound change request: {error}"))?
            .and_then(|address| record_name(&address));
        let mut observation_errors = BTreeMap::new();
        for leaf in expected_change_request_leaves {
            let Some(subject) =
                leaf_address(&leaf.address, &forges).ok().and_then(|address| ChangeRequestKey::new(namespace, address).ok())
            else {
                continue;
            };
            if let Some(error) = self.leaf_subscriptions.change_request_observation_error(&subject).await {
                observation_errors.insert(subject.record_name(), error.to_string());
            }
        }
        let change_requests = expected_change_requests
            .iter()
            .map(|record_name| {
                let selected = change_request_objects.get(record_name);
                let provenance = selected_change_requests
                    .values()
                    .find(|(object, _)| spec_record_name(&object.spec, &forges).as_ref() == Some(record_name))
                    .map(|(_, source)| explained_provenance(&source.provenance, self.node_id));
                let observed_at = selected.and_then(|source| source.status.as_ref()).map(|status| status.state.observed_at);
                ExplainedChangeRequest {
                    name: record_name.clone(),
                    bound: bound_name.as_ref() == Some(record_name),
                    observed: selected.is_some(),
                    provenance,
                    fields: selected.and_then(|source| serde_json::to_value(source).ok()),
                    observed_at: observed_at.map(|at| at.to_rfc3339()),
                    freshness: observed_freshness(observed_at, now, change_request_stale_after),
                    observation_error: observation_errors.get(record_name).cloned(),
                }
            })
            .collect::<Vec<_>>();

        let unfollowed_change_requests = self.unfollowed_change_requests(&convoy, &forges, &expected_change_requests).await?;

        let evaluation = evaluate_landing_settlement(
            &convoy,
            &selected_checkouts,
            &launch_vessels,
            &change_request_objects,
            &forges,
            change_request_stale_after,
            LANDING_EVIDENCE_TTL,
            now,
        );
        let discharged = evaluation
            .discharged
            .into_iter()
            .map(|discharge| ExplainedDischarge {
                expectation: explain_unmet_expectation(discharge.expectation),
                ended_vessels: discharge
                    .ended_vessels
                    .into_iter()
                    .map(|vessel| ExplainedEndedVessel {
                        launch: vessel.launch,
                        reading: vessel.reading,
                        reason: vessel.reason,
                        ended_at: vessel.ended_at.to_rfc3339(),
                    })
                    .collect(),
            })
            .collect();
        let mut unmet = evaluation.unmet.into_iter().map(explain_unmet_expectation).collect::<Vec<_>>();
        unmet.extend(observation_errors.iter().map(|(record, error)| ExplainedUnmetExpectation {
            reason: "observation_error".to_string(),
            subject: format!("change_request/{record}"),
            detail: error.clone(),
        }));
        let settlement = ExplainedSettlement {
            mode: match evaluation.mode {
                SettlementMode::NoExit => flotilla_protocol::commands::SETTLEMENT_MODE_STANDING,
                SettlementMode::ClaimExit => "claim_exit",
                SettlementMode::WorldTerminal => "world_terminal",
                SettlementMode::ObservedDigest => "observed_digest",
            }
            .to_string(),
            satisfied: evaluation.satisfied,
            disposition: convoy.status.as_ref().and_then(|status| status.disposition.clone()),
            unmet,
            discharged,
        };

        let subscriptions = self
            .leaf_subscriptions
            .diagnostics()
            .await
            .into_iter()
            .filter(|(row, _)| matches!(&row.watcher, LeafWatcher::ReconcilerWake { convoy } | LeafWatcher::TurnDelivery { convoy, .. } if convoy == name))
            .map(|(row, firings)| ExplainedSubscription {
                id: row.id,
                watcher: match row.watcher {
                    LeafWatcher::WaitCaller { .. } => "wait_caller",
                    LeafWatcher::ReconcilerWake { .. } => "reconciler_wake",
                    LeafWatcher::TurnDelivery { .. } => "turn_delivery",
                }
                .to_string(),
                leaves: row.leaves,
                last_leaf_firings: firings
                    .into_iter()
                    .map(|firing| ExplainedLeafFiring { leaf: firing.leaf, value: firing.value, fired_at: firing.fired_at.to_rfc3339() })
                    .collect(),
            })
            .collect();

        let observed_sessions = receivers.terminals();
        let unclaimed_work = explained_unclaimed_work(convoy.status.as_ref(), observed_sessions, name);
        let selected_sessions = flotilla_resources::select_convoy_children(&convoy, observed_sessions);
        // Each queued turn's Message: its delivery evidence says whether the turn arrived.
        let mut queued_messages = BTreeMap::new();
        for message_id in
            convoy.status.iter().flat_map(|status| &status.turn_deliveries).flat_map(|(_, delivery)| &delivery.episodes).filter_map(
                |episode| match &episode.outcome {
                    flotilla_resources::TurnDeliveryOutcome::Queued { message_id, .. } => Some(message_id),
                    _ => None,
                },
            )
        {
            let message = match receivers.messages() {
                Some(messages) => {
                    messages.iter().find(|message| message.object.metadata.name == *message_id).map(|message| message.object.clone())
                }
                None => match self.reads.messages.get_read(namespace, message_id).await {
                    Ok(message) => Some(message.object),
                    Err(flotilla_resources::ResourceError::NotFound { .. }) => None,
                    Err(error) => return Err(error.to_string()),
                },
            };
            if let Some(message) = message {
                queued_messages.insert(message_id.clone(), message);
            }
        }
        let queued_turns = convoy
            .status
            .as_ref()
            .into_iter()
            .flat_map(|status| &status.turn_deliveries)
            .flat_map(|(source, delivery)| {
                delivery.episodes.iter().filter_map(|episode| {
                    let flotilla_resources::TurnDeliveryOutcome::Queued { rung, queued_at, vessel, role, message_id, .. } =
                        &episode.outcome
                    else {
                        return None;
                    };
                    let session = flotilla_resources::queued_turn_session(&selected_sessions, vessel, role);
                    let (confirmed, blocking_reason) = flotilla_resources::queued_turn_evidence(queued_messages.get(message_id), session);
                    // A receipt can arrive between health ticks; explain must not call it blocked.
                    if confirmed {
                        return None;
                    }
                    let age = now.signed_duration_since(*queued_at);
                    Some(flotilla_protocol::commands::ExplainedQueuedTurn {
                        source: source.clone(),
                        subject_revision: episode.subject_revision.clone(),
                        vessel: vessel.clone(),
                        role: role.clone(),
                        message_id: message_id.clone(),
                        rung: *rung,
                        queued_at: queued_at.to_rfc3339(),
                        age_seconds: age.num_seconds().max(0),
                        blocking_reason,
                        overdue: age > flotilla_resources::TurnDeliveryOutcome::QUEUED_BOUND,
                    })
                })
            })
            .collect();
        let mut crew_deliveries = observed_sessions
            .iter()
            .filter(|source| source.object.metadata.labels.get(CONVOY_LABEL).is_some_and(|convoy| convoy == name))
            .cloned()
            .map(|source| ExplainedCrewDelivery {
                terminal_condition: source.object.status.as_ref().and_then(crate::terminal_health::condition),
                // #3460, #4795: what keeps a turn from being typed: the screen, or its refusals.
                obstruction: source.object.status.as_ref().and_then(|status| {
                    let session = status.session_id.as_deref().unwrap_or(&source.object.metadata.name);
                    status.delivery_obstruction(session)
                }),
                session: source.object.metadata.name,
                role: source.object.spec.role,
                // ADR 0028's delivery ladder has not landed yet. Keep the
                // field explicit so recorded rungs appear without inventing
                // one from session liveness or message delivery.
                last_delivery_rung: None,
            })
            .collect::<Vec<_>>();
        crew_deliveries.sort_by(|left, right| left.session.cmp(&right.session));

        let pinned_workflow = self
            .reads
            .templates
            .get(namespace, flotilla_resources::pinned_workflow_ref(&convoy))
            .await
            .ok()
            .map(|object| ReadResourceObject { object, provenance: ResourceProvenance::Local });
        let role_vessels = convoy
            .status
            .as_ref()
            .and_then(|status| status.workflow_snapshot.as_ref())
            .map(|snapshot| snapshot.vessels.clone())
            .or_else(|| pinned_workflow.as_ref().map(|workflow| workflow.object.spec.vessels.clone()))
            .unwrap_or_default();

        let stores = self.config.load_daemon_config()?.blob_stores;
        let artifact_sources = self
            .reads
            .artifacts
            .query(
                namespace,
                &StoreQuery {
                    fields: BTreeMap::from([("spec.convoy".into(), convoy.metadata.name.clone())]),
                    include_replicas: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .filter(|item| item.object.spec.convoy == convoy.metadata.name)
            .collect::<Vec<_>>();
        let decision_ledgers = explained_decision_ledgers(&convoy.metadata.name, convoy.status.as_ref(), &artifact_sources);
        let mut artifacts = artifact_sources
            .into_iter()
            .map(|item| ExplainedArtifact {
                kind: item.object.spec.kind.clone(),
                address: format!("artifact/{}", item.object.metadata.name),
                view_url: flotilla_config::artifact_view_url(&item.object.spec, &stores),
            })
            .collect::<Vec<_>>();
        artifacts.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.address.cmp(&b.address)));

        let messages = message_views(&*self.reads.messages, namespace, receivers.as_ref(), Some(&convoy), &receiver_aliases).await?;
        let mut warnings: Vec<_> = convoy.spec.issues.iter().flat_map(|issue| issue.placement_needs().1).collect();
        let mut host_names = selected_vessels
            .values()
            .filter_map(|vessel| {
                vessel.status.as_ref()?.placement_decision.as_ref().map(|decision| decision.target_host.reference.to_string())
            })
            .collect::<BTreeSet<_>>();
        if let Some(decision) = convoy.status.as_ref().and_then(|status| status.placement_decision.as_ref()) {
            host_names.insert(decision.target_host.reference.to_string());
        }
        let home_environment = match &convoy_source.provenance {
            ResourceProvenance::Local => Some(self.host_registry.local_host_summary().await.environment_id),
            ResourceProvenance::Replica { origin_root, .. } => self.host_registry.environment_id_for_node(origin_root).await,
        };
        if let Some(host) = home_environment.as_ref().and_then(|environment| environment.host_id()) {
            host_names.insert(host.to_string());
        }
        // Sessions can predate placement evidence. Include their realized
        // environment hosts, without attributing an unrelated host's failure.
        host_names.extend(
            crate::fleet::environment_hosts(self.lifecycles, selected_sessions.values().map(|session| session.spec.env_ref.as_str()))?
                .into_values(),
        );
        warnings.extend(message_controller_warnings(&*self.reads.hosts, namespace, host_names).await?);
        warnings.sort();
        warnings.dedup();
        // A launch with no account binding and no agent draw keeps no document: nothing was drawn.
        let decisions = Some(explained_decisions(&*self.decisions, &convoy.metadata.name).await);
        let explanation = ConvoyExplanation {
            warnings,
            dispatch_scores: BTreeMap::new(),
            dispatch_score_error: None,
            degraded_checkouts: selected_vessels
                .values()
                .flat_map(|vessel| {
                    vessel.status.iter().flat_map(|status| {
                        status.degraded.iter().map(|(checkout, message)| (format!("{}/{checkout}", vessel.metadata.name), message.clone()))
                    })
                })
                .collect(),
            naming: convoy.status.as_ref().and_then(|status| status.naming.clone()),
            landing_entry: convoy
                .status
                .as_ref()
                .and_then(|status| status.landing_entry.as_ref())
                .map(|entry| serde_json::to_value(entry).expect("serialize landing entry")),
            promises: convoy
                .status
                .as_ref()
                .into_iter()
                .flat_map(|status| status.promises.values())
                .flat_map(BTreeMap::values)
                .flatten()
                .map(|promise| serde_json::to_value(promise).expect("serialize promise"))
                .collect(),
            landing_settlement: convoy
                .status
                .as_ref()
                .and_then(|status| status.landing_settlement.as_ref())
                .map(|evidence| serde_json::to_value(evidence).expect("serialize landing settlement")),
            holds: convoy
                .status
                .as_ref()
                .into_iter()
                .flat_map(|status| status.turn_delivery_holds())
                .map(|hold| flotilla_protocol::commands::ExplainedTurnDeliveryHold {
                    source: hold.source,
                    reason: hold.reason,
                    raised_at: hold.raised_at.to_rfc3339(),
                })
                .collect(),
            cascade: convoy
                .status
                .as_ref()
                .and_then(|status| status.workflow_snapshot.as_ref())
                .and_then(|workflow| workflow.cascade.as_deref())
                .or_else(|| pinned_workflow.as_ref().and_then(|workflow| workflow.object.spec.cascade.as_deref()))
                .map(|cascade| serde_json::to_value(cascade).expect("serialize cascade")),
            features: convoy
                .spec
                .features
                .iter()
                .map(|feature| flotilla_protocol::ExplainedFeature {
                    name: feature.name.clone(),
                    source: feature.source.as_str().to_owned(),
                })
                .collect(),
            launches,
            messages,
            environment_observations: self.environment_observations(&convoy),
            skills: convoy
                .status
                .as_ref()
                .and_then(|status| status.workflow_snapshot.as_ref())
                .map(|workflow| {
                    workflow
                        .vessels
                        .iter()
                        .flat_map(|vessel| {
                            vessel.crew.iter().map(move |crew| {
                                (
                                    format!("{}/{}", vessel.name, crew.role),
                                    serde_json::to_value(&crew.skills).expect("serialize skill explanation"),
                                )
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            namespace: namespace.to_string(),
            convoy: name.to_string(),
            role: convoy.spec.role.clone(),
            phase: convoy.status.as_ref().map_or_else(|| "Unknown".to_string(), |status| format!("{:?}", status.phase)),
            role_needs: role_vessels
                .iter()
                .flat_map(|vessel| vessel.crew.iter().map(move |crew| (format!("{}/{}", vessel.name, crew.role), crew)))
                .map(|(role, crew)| (role, crew.needs.iter().map(ToString::to_string).collect()))
                .collect(),
            allocation: pinned_workflow
                .as_ref()
                .into_iter()
                .flat_map(|workflow| &workflow.object.spec.allocation)
                .map(|decision| flotilla_protocol::commands::ExplainedAllocation {
                    vessel: decision.vessel.clone(),
                    roles: decision.roles.clone(),
                    reason: decision.reason.clone(),
                    crossed_handoffs: decision.crossed_handoffs.clone(),
                })
                .collect(),
            placement: convoy.status.as_ref().and_then(|status| status.placement_decision.clone()),
            vessel_placements: convoy
                .metadata
                .annotations
                .get(flotilla_resources::VESSEL_PLACEMENTS_ANNOTATION)
                .and_then(|encoded| serde_json::from_str::<BTreeMap<String, flotilla_resources::VesselPlacementPin>>(encoded).ok())
                .unwrap_or_default()
                .into_iter()
                .map(|(vessel, pin)| (vessel, pin.decision))
                .collect(),
            stalls: convoy
                .status
                .iter()
                .flat_map(|status| &status.stalls)
                .filter_map(|condition| serde_json::to_value(condition).ok())
                .collect(),
            message: convoy.status.as_ref().and_then(|status| status.message.clone()),
            held_by,
            evidence_ttl_seconds: LANDING_EVIDENCE_TTL.as_secs(),
            change_request_stale_after_seconds: change_request_stale_after.as_secs(),
            checkouts,
            subjects,
            subject_observations,
            change_requests,
            unfollowed_change_requests,
            subscriptions,
            crew_deliveries,
            queued_turns,
            unclaimed_work,
            decision_ledgers,
            artifacts,
            settlement,
            account_bindings: account_binding_evidence(self.accounts, namespace, &convoy.metadata.name, decisions.as_ref()).await?,
            decisions,
            access_deliveries: access_delivery_evidence(&*self.reads.access_deliveries, self.lifecycles, namespace, &convoy.metadata.name)
                .await?,
        };
        Ok((explanation, convoy))
    }
}

pub fn explained_unclaimed_work(
    status: Option<&ConvoyStatus>,
    sessions: &[ReadResourceObject<ResourceTerminalSession>],
    convoy_name: &str,
) -> Vec<ExplainedUnclaimedWork> {
    let Some(status) = status.filter(|status| !status.phase.is_terminal()) else { return Vec::new() };
    status
        .crew_work
        .iter()
        .flat_map(|(vessel, crew)| {
            crew.iter().filter_map(move |(role, state)| {
                if state.phase != CrewWorkPhase::Working {
                    return None;
                }
                let session = sessions.iter().find(|source| {
                    let labels = &source.object.metadata.labels;
                    labels.get(CONVOY_LABEL).is_some_and(|value| value == convoy_name)
                        && labels.get(VESSEL_LABEL).is_some_and(|value| value == vessel)
                        && labels.get(ROLE_LABEL).is_some_and(|value| value == role)
                });
                let evidence = if status.work.get(vessel).is_some_and(|work| work.phase == ResourceWorkPhase::Complete) {
                    "work_complete"
                } else if session.is_some_and(|source| {
                    source.object.status.as_ref().is_some_and(|status| status.phase == ResourceTerminalSessionPhase::Stopped)
                }) {
                    "session_stopped"
                } else if session.is_some_and(|source| {
                    source.object.status.as_ref().is_some_and(|status| {
                        status.attention.as_ref().is_some_and(|attention| attention.state == TerminalAttentionState::Idle)
                    })
                }) {
                    "turn_idle"
                } else {
                    return None;
                };
                Some(ExplainedUnclaimedWork { vessel: vessel.clone(), role: role.clone(), evidence: evidence.to_string() })
            })
        })
        .collect()
}

pub fn explained_decision_ledgers(
    convoy_name: &str,
    status: Option<&ConvoyStatus>,
    artifacts: &[ReadResourceObject<flotilla_resources::Artifact>],
) -> Vec<ExplainedDecisionLedger> {
    status
        .into_iter()
        .flat_map(|status| &status.crew_work)
        .flat_map(|(vessel, crew)| {
            crew.iter().flat_map(move |(role, claim)| {
                let mut ledgers = claim
                    .superseded_claims
                    .iter()
                    .map(|superseded| ExplainedDecisionLedger {
                        vessel: vessel.clone(),
                        role: role.clone(),
                        claimed_at: Some(superseded.claimed_at.to_rfc3339()),
                        // The mutable artifact key describes the current turn, not this historical claim.
                        artifact_address: None,
                        projection_missing: false,
                        projection_error: None,
                        comment_url: superseded.decision_ledger_ref.clone(),
                        missing: superseded.decision_ledger_ref.is_none(),
                        completed_while_crew_active: superseded.completed_while_crew_active,
                        message: superseded.message.clone(),
                        superseded: true,
                    })
                    .collect::<Vec<_>>();
                if matches!(claim.phase, CrewWorkPhase::Done | CrewWorkPhase::HandedBack) {
                    let name =
                        flotilla_resources::address::artifact_slot_record_name(convoy_name, role, "decision-ledger", convoy_name).ok();
                    let artifact = artifacts
                        .iter()
                        .filter(|source| name.as_ref() == Some(&source.object.metadata.name))
                        .min_by_key(|source| !matches!(source.provenance, ResourceProvenance::Local))
                        .filter(|source| {
                            let artifact = &source.object.spec;
                            match claim.decision_ledger_digest.as_deref() {
                                Some(digest) => artifact.digest == digest,
                                // Legacy claims have no admitted digest. When a hand-back has dated
                                // evidence, exclude bodies recorded after its claim; undated records
                                // remain readable under the previous-generation compatibility contract.
                                None => {
                                    claim.phase != CrewWorkPhase::HandedBack
                                        || artifact.recorded_at.zip(claim.finished_at).is_none_or(|(recorded, claimed)| recorded <= claimed)
                                }
                            }
                        });
                    let comment_url = artifact
                        .and_then(|source| source.object.spec.summary.get("comment_url"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                        .or_else(|| claim.decision_ledger_ref.clone());
                    let projection_error = artifact
                        .and_then(|source| source.object.spec.summary.get("projection_error"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                    ledgers.push(ExplainedDecisionLedger {
                        vessel: vessel.clone(),
                        role: role.clone(),
                        claimed_at: claim.finished_at.map(|at| at.to_rfc3339()),
                        artifact_address: artifact.map(|source| format!("artifact/{}", source.object.metadata.name)),
                        projection_missing: false,
                        projection_error,
                        comment_url,
                        missing: artifact.is_none(),
                        completed_while_crew_active: claim.completed_while_crew_active,
                        message: claim.message.clone(),
                        superseded: false,
                    });
                }
                ledgers
            })
        })
        .collect()
}

pub fn explain_subject_observation(
    subject: &Subject,
    status: Option<&ChangeRequestStatus>,
    landed: bool,
    now: DateTime<Utc>,
    change_request_stale_after: Duration,
) -> ExplainedSubjectObservation {
    let facts = change_request_facts(status, landed).into_iter().collect::<BTreeMap<_, _>>();
    let text = |key| match facts.get(key) {
        Some(MetadataValue::Text(value)) => Some(value.clone()),
        Some(MetadataValue::Bool(value)) => Some(value.to_string()),
        _ => None,
    };
    let field = |key, time| {
        let observed_at = text(time);
        let at = observed_at.as_deref().and_then(|at| DateTime::parse_from_rfc3339(at).ok()).map(|at| at.with_timezone(&Utc));
        ExplainedSubjectFact { value: text(key), observed_at, freshness: observed_freshness(at, now, change_request_stale_after) }
    };
    // Unknown observations retain timestamps and count toward the oldest input age,
    // matching readiness's waiting state for incomplete evidence.
    let readiness_at = status.map(|status| evaluate_change_request_readiness(status, landed).observed_at);
    ExplainedSubjectObservation {
        subject: subject.clone(),
        state: field(KEY_CHANGE_REQUEST_STATE, KEY_CHANGE_REQUEST_STATE_OBSERVED_AT),
        checks: field(KEY_CHANGE_REQUEST_CHECKS, KEY_CHANGE_REQUEST_CHECKS_OBSERVED_AT),
        mergeable: field(KEY_CHANGE_REQUEST_MERGEABLE, KEY_CHANGE_REQUEST_MERGEABLE_OBSERVED_AT),
        review: field(KEY_CHANGE_REQUEST_REVIEW_DECISION, KEY_CHANGE_REQUEST_REVIEW_DECISION_OBSERVED_AT),
        review_actionable_at_head: field(
            KEY_CHANGE_REQUEST_REVIEW_ACTIONABLE_AT_HEAD,
            KEY_CHANGE_REQUEST_REVIEW_ACTIONABLE_AT_HEAD_OBSERVED_AT,
        ),
        readiness: ExplainedSubjectFact {
            value: text(KEY_CHANGE_REQUEST_READINESS),
            observed_at: readiness_at.map(|at| at.to_rfc3339()),
            freshness: observed_freshness(readiness_at, now, change_request_stale_after),
        },
    }
}

/// Gather only the receiver evidence that can affect this convoy: its terminals, and the
/// standing role it is the current generation of.
pub async fn convoy_receiver_evidence(
    loader: &dyn MessageReceiverLoader,
    terminals: &dyn KindListed<ResourceTerminalSession>,
    projects: &dyn KindKeyed<Project>,
    namespace: &str,
    convoys: &[ReadResourceObject<ResourceConvoy>],
    convoy: &ResourceObject<ResourceConvoy>,
) -> Result<(Box<dyn MessageReceiverRead>, Option<ResourceObject<Project>>, BTreeSet<String>), String> {
    let project_name = convoy.spec.project_ref.as_str();
    let target = StoreQuery::labels(&BTreeMap::from([(CONVOY_LABEL.into(), convoy.metadata.name.clone())]), true, true);
    let terminals = terminals.query(namespace, &target).await.map_err(|error| error.to_string())?;
    // The standing role this convoy is the current generation of: its project's role address is
    // an alias. `convoys` holds the role's live generations.
    let current = convoy.metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION).and_then(|ensure| {
        flotilla_store::open_standing_convoys(convoys.iter().map(|source| &source.object))
            .remove(ensure)
            .filter(|generation| generation.metadata.name == convoy.metadata.name)
    });
    let aliases = current.into_iter().map(|generation| format!("{project_name}/{}", generation.spec.role)).collect::<BTreeSet<_>>();
    let project = definition(projects, namespace, project_name).await?;
    // The messages this convoy's view reads: those to its crew seats and aliases, and the turns
    // its status names.
    let seats = flotilla_resources::convoy_crew_seats(convoy).into_iter().chain(aliases.iter().cloned()).collect::<Vec<_>>();
    let named = flotilla_resources::convoy_seat_turns(convoy);
    let receivers = loader.load(namespace, convoys.to_vec(), terminals, &seats, &named).await?;
    Ok((receivers, project, aliases))
}

/// What the access layer delivered for a convoy's crews (#3964): per access and place, the
/// home, each need's mechanism and digest, and a failed delivery's retry.
pub async fn access_delivery_evidence(
    access_deliveries: &dyn KindListed<flotilla_resources::AccessDelivery>,
    lifecycles: &dyn crate::ports::LifecycleReads,
    namespace: &str,
    convoy: &str,
) -> Result<Vec<flotilla_protocol::ExplainedAccessDelivery>, String> {
    let records = access_deliveries
        .query(
            namespace,
            &StoreQuery {
                labels: BTreeMap::from([(flotilla_resources::CONVOY_LABEL.to_string(), convoy.to_string())]),
                include_replicas: true,
                ..Default::default()
            },
        )
        .await
        .map_err(|error| format!("read access deliveries: {error}"))?;
    let environments = lifecycles.environments();
    let mut connections = BTreeMap::new();
    for record in &records {
        let place = &record.object.spec.place;
        if !connections.contains_key(place) {
            // A place whose Environment is gone reports no connection; one that does not read says why.
            let connection = match &environments {
                Ok(environments) => environments.find(place).map_err(|error| format!("read environment {place}: {error}")),
                Err(error) => Err(format!("read environment {place}: {error}")),
            }
            .map(|environment| {
                environment
                    .and_then(|environment| environment.launch)
                    .and_then(|launch| launch.provider_descriptor)
                    .and_then(|descriptor| descriptor.agent_connection)
            });
            connections.insert(place.clone(), connection);
        }
    }
    let mut explained = records
        .iter()
        .map(|record| {
            let spec = &record.object.spec;
            flotilla_protocol::ExplainedAccessDelivery {
                agent_connection: connections.get(&spec.place).cloned().and_then(Result::ok).flatten(),
                agent_connection_error: connections.get(&spec.place).and_then(|connection| connection.as_ref().err()).cloned(),
                access: spec.access.to_string(),
                place: spec.place.to_string(),
                harness: spec.harness.to_string(),
                home: spec.home.to_string(),
                needs: spec
                    .needs
                    .iter()
                    .map(|(need, delivered)| flotilla_protocol::ExplainedDeliveredNeed {
                        need: need.to_string(),
                        mechanism: delivered.mechanism.label().to_string(),
                        digest: delivered.digest.to_string(),
                    })
                    .collect(),
                retry: spec.retry.as_ref().map(|retry| flotilla_protocol::ExplainedDeliveryRetry {
                    need: retry.need.to_string(),
                    attempts: retry.attempts,
                    error: retry.error.to_string(),
                    next_at: retry.next_at.to_datetime().map(|at| at.to_rfc3339()).unwrap_or_default(),
                }),
            }
        })
        .collect::<Vec<_>>();
    explained.sort_by(|left, right| (&left.access, &left.place).cmp(&(&right.access, &right.place)));
    Ok(explained)
}

/// Launch `launch`'s decision document (#5047), or why it cannot be read: a missing document is
/// unavailable, never an empty one, so it is not read as "no other options".
pub async fn explained_decisions(
    documents: &dyn flotilla_resources::decision_documents::DecisionDocuments,
    launch: &str,
) -> flotilla_protocol::ExplainedDecisions {
    use flotilla_protocol::ExplainedDecisions;
    match documents.read(launch).await {
        Ok(Some(document)) => ExplainedDecisions::Kept { document: Box::new(document) },
        Ok(None) => ExplainedDecisions::Unavailable {
            launch: launch.to_owned(),
            reason: "no blob store holds its decision document: it was not written, or not yet".to_owned(),
        },
        Err(reason) => ExplainedDecisions::Unavailable { launch: launch.to_owned(), reason },
    }
}

/// Every account binding of a convoy's requesters, open and retired, with its provisions
/// (#3907): `convoy explain` shows the selected account, how it was chosen and where it is. The
/// candidates and exclusions are the launch's draw's, from its decision document (#5047) when it
/// was read.
/// The account draw in `document` that opened binding `binding` of `role`, if it is the document's:
/// a binding a roll retired, or one a rebind opened, was not part of the document's draw (#5047).
fn account_working_of<'a>(
    document: &'a flotilla_protocol::decisions::DecisionDocument,
    role: &str,
    binding: &str,
) -> Option<&'a flotilla_protocol::decisions::AccountWorking> {
    document.roles.get(role)?.accounts.iter().find(|working| working.binding.as_deref() == Some(binding))
}

pub async fn account_binding_evidence(
    accounts: &dyn flotilla_resources::account_access::AccountRecords,
    namespace: &str,
    convoy: &str,
    decisions: Option<&flotilla_protocol::ExplainedDecisions>,
) -> Result<Vec<flotilla_protocol::ExplainedAccountBinding>, String> {
    let document = match decisions {
        Some(flotilla_protocol::ExplainedDecisions::Kept { document }) => Some(&**document),
        _ => None,
    };
    use flotilla_resources::account_access::{requester_parts, BindingState, UpdateMode};
    let bindings = accounts.convoy_bindings(namespace, convoy, false).await?;
    if bindings.is_empty() {
        return Ok(Vec::new());
    }
    let names = bindings.iter().map(|binding| binding.name.clone()).collect::<Vec<_>>();
    let provisions = accounts.binding_provisions(namespace, &names, false).await?;
    let mut explained = Vec::new();
    for binding in bindings {
        let spec = &binding.spec;
        let role = requester_parts(&spec.requester).map(|(_, role)| role).unwrap_or_default();
        let drawn = document.and_then(|document| account_working_of(document, &role, &binding.name));
        let (state, delivered_until) = match &spec.state.value {
            BindingState::Open => ("open", None),
            BindingState::Closed { delivered_until, .. } => ("closed", delivered_until.as_ref()),
            BindingState::Revoked { delivered_until, .. } => ("revoked", delivered_until.as_ref()),
        };
        let mut binding_provisions = provisions
            .iter()
            .filter(|provision| provision.spec.binding.name == binding.name)
            .map(|provision| {
                let provision = &provision.spec;
                flotilla_protocol::ExplainedAccountProvision {
                    place: provision.place.clone(),
                    environment_kind: provision.environment_kind.clone(),
                    implementation: provision.plan.implementation.to_string(),
                    effective_access: provision.plan.effective_access.to_string(),
                    mechanism: provision.plan.mechanism.to_string(),
                    update_mode: match provision.plan.update_mode {
                        UpdateMode::Push => "push",
                        UpdateMode::Mechanism => "mechanism",
                        UpdateMode::Restart => "restart",
                    }
                    .to_string(),
                    home: provision.home.clone(),
                    delivered_epoch: provision.delivered.as_ref().map(|delivered| delivered.epoch.to_string()),
                    delivered_generation: provision.delivered.as_ref().map(|delivered| delivered.generation.to_string()),
                }
            })
            .collect::<Vec<_>>();
        binding_provisions.sort_by(|left, right| left.place.cmp(&right.place));
        explained.push(flotilla_protocol::ExplainedAccountBinding {
            binding: binding.name.clone(),
            role,
            requirement: spec.requirement.0.to_string(),
            credential: spec.credential.0.to_string(),
            account: spec.account.clone(),
            state: state.to_string(),
            reason: spec.state.value.reason().map(str::to_string),
            delivered_until: delivered_until.and_then(|at| at.to_datetime()).map(|at| at.to_rfc3339()),
            selection: spec.describe_selection(),
            candidates: drawn.map(|working| working.candidates.clone()).unwrap_or_default(),
            exclusions: drawn.map(|working| working.excluded.clone()).unwrap_or_default(),
            grants: spec.grants.keys().map(|name| name.0.to_string()).collect(),
            epochs: spec.epochs.iter().map(|row| row.record.epoch.to_string()).collect(),
            provisions: binding_provisions,
        });
    }
    explained.sort_by(|left, right| {
        (left.state != "open", &left.role, &left.binding).cmp(&(right.state != "open", &right.role, &right.binding))
    });
    Ok(explained)
}

/// Select the active inbox and receiver candidates before decoding; resolve
/// their holders purely against the request's shared evidence.
pub async fn message_views(
    messages: &dyn KindListed<flotilla_resources::Message>,
    namespace: &str,
    receivers: &dyn MessageReceiverRead,
    convoy: Option<&flotilla_resources::ResourceObject<ResourceConvoy>>,
    aliases: &BTreeSet<String>,
) -> Result<Vec<flotilla_protocol::query::CrewMessageView>, String> {
    let any_of = convoy
        .map(|convoy| {
            vec![
                StoreQuery {
                    field_prefixes: BTreeMap::from([(
                        "spec.receiver".into(),
                        flotilla_resources::crew_convoy_prefix(&convoy.spec.project_ref, &convoy.metadata.name),
                    )]),
                    ..Default::default()
                },
                StoreQuery {
                    field_values: BTreeMap::from([("spec.receiver".into(), aliases.clone().into_iter().collect())]),
                    ..Default::default()
                },
            ]
        })
        .unwrap_or_default();
    let mut records = match receivers.messages() {
        Some(messages) => messages
            .iter()
            .filter(|record| record.object.status.as_ref().is_none_or(|status| !status.phase.is_terminal()))
            .filter(|record| {
                convoy.is_none_or(|convoy| {
                    let prefix = flotilla_resources::crew_convoy_prefix(&convoy.spec.project_ref, &convoy.metadata.name);
                    record.object.spec.receiver.starts_with(&prefix) || aliases.contains(&record.object.spec.receiver)
                })
            })
            .cloned()
            .collect(),
        None => messages
            .query(
                namespace,
                &StoreQuery {
                    message: Some(flotilla_store::MessageQuery::active()),
                    any_of: (!any_of.is_empty()).then_some(any_of),
                    include_replicas: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| error.to_string())?,
    };
    if let Some(convoy) = convoy {
        records
            .retain(|record| receivers.may_address_convoy(&record.object.spec.receiver, &convoy.spec.project_ref, &convoy.metadata.name));
    }
    // An accepted sequence orders only its own home's messages, so it breaks a tie of creation
    // times only between messages of one home.
    records.sort_by_cached_key(|record| {
        let home = match &record.provenance {
            ResourceProvenance::Local => None,
            ResourceProvenance::Replica { origin_root, .. } => Some(origin_root.clone()),
        };
        (record.object.metadata.creation_timestamp, home, record.object.status.as_ref().and_then(|status| status.accepted_sequence))
    });
    let mut views = Vec::new();
    for source in records {
        let message = source.object;
        // A diagnostic view shows an unresolvable receiver beside the Message
        // instead of failing the whole read; delivery keeps refusing it (#3009).
        let (holder, receiver_error) = match receivers.resolve(&message.spec.receiver) {
            Ok(holder) => (holder, None),
            Err(error) => (None, Some(error)),
        };
        let current_receiver = holder.and_then(|holder| {
            let terminal = holder.object;
            let convoy = terminal.metadata.labels.get(flotilla_resources::CONVOY_LABEL)?;
            let vessel = terminal.metadata.labels.get(flotilla_resources::VESSEL_LABEL)?;
            Some(flotilla_resources::crew_role_address(message.spec.receiver.split('/').next()?, convoy, vessel, &terminal.spec.role))
        });
        if let Some(convoy) = convoy {
            let names_convoy = |address: &str| {
                flotilla_resources::parse_crew_role_address(address).is_some_and(|(_, name, _, _)| name == convoy.metadata.name)
            };
            // A standing role's alias names this convoy while it is the role's current generation,
            // which is how `aliases` was chosen; no terminal holds it.
            let is_direct = names_convoy(&message.spec.receiver) || aliases.contains(&message.spec.receiver);
            // An unresolvable receiver has no holder to confirm the convoy, so
            // keep it on the evidence `may_address_convoy` already required: a
            // four-part address naming this convoy, or a role declaration or
            // terminal claim pointing at it. Hiding it would hide the ambiguity.
            if !is_direct && receiver_error.is_none() && !current_receiver.as_deref().is_some_and(names_convoy) {
                continue;
            }
        }
        let status = message.status.unwrap_or_default();
        let receiver = status.resolved_receiver.as_ref();
        views.push(flotilla_protocol::query::CrewMessageView {
            current_receiver,
            receiver_error,
            name: message.metadata.name,
            sender: message.spec.sender,
            receiver: message.spec.receiver,
            relation: serde_json::to_value(message.spec.relation).expect("relation").as_str().expect("relation string").into(),
            phase: serde_json::to_value(status.phase).expect("phase").as_str().expect("phase string").into(),
            since: status.since.to_rfc3339(),
            reason: status.reason,
            subject: message.spec.subject.map(|subject| serde_json::to_value(subject).expect("subject")),
            expectation: serde_json::to_value(message.spec.expectation).expect("expectation"),
            crew_id: receiver.map(|receiver| receiver.crew_id.clone()),
            session: receiver.map(|receiver| receiver.session.clone()),
        });
    }
    Ok(views)
}

/// A standing convoy's crew launches as `convoy explain` lists them (#4957): its admission's
/// first launch of each work, then each relaunch in place its log records. None for a finite
/// convoy's.
fn standing_launches(
    engine: &flotilla_resources::convoy::engine::EngineConvoyPath,
    source: &ReadResourceObject<flotilla_resources::Convoy>,
    convoy: &ResourceObject<flotilla_resources::Convoy>,
) -> Result<Vec<flotilla_protocol::ExplainedLaunch>, String> {
    if !flotilla_resources::convoy::reconcile::is_ensured(convoy) {
        return Ok(Vec::new());
    }
    let home = match &source.provenance {
        ResourceProvenance::Replica { origin_root, .. } => Some(origin_root.as_str()),
        ResourceProvenance::Local => None,
    };
    let works = convoy.status.as_ref().and_then(|status| status.workflow_snapshot.as_ref()).map(|snapshot| &snapshot.vessels);
    let admitted = flotilla_protocol::ExplainedLaunch {
        launches: works.into_iter().flatten().map(|vessel| flotilla_resources::relaunches::launch_name(&vessel.name, 1)).collect(),
        at: convoy.metadata.creation_timestamp,
        why: "admitted".into(),
        reason: None,
    };
    let relaunches = engine.relaunches(&source.object, home)?.into_iter().map(|relaunch| flotilla_protocol::ExplainedLaunch {
        launches: relaunch.launches,
        at: relaunch.at,
        why: relaunch.cause.as_str().into(),
        reason: Some(relaunch.reason).filter(|reason| !reason.is_empty()),
    });
    Ok(std::iter::once(admitted).chain(relaunches).collect())
}

/// The record name a change-request record's spec addresses, resolving a
/// host-spelled service through `forges`.
fn explained_holds(holds: flotilla_resources::convoy_records::LaunchHolds) -> flotilla_protocol::commands::ExplainedHolds {
    use flotilla_protocol::commands::ExplainedHolds;
    use flotilla_resources::convoy_records::LaunchHolds;
    match holds {
        LaunchHolds::Open(holds) => ExplainedHolds::Open { holds: holds.into_iter().collect() },
        LaunchHolds::Ended(holds) => ExplainedHolds::Ended { holds: holds.into_iter().collect() },
        LaunchHolds::Retired => ExplainedHolds::Retired,
    }
}

fn spec_record_name(spec: &flotilla_resources::ChangeRequestSpec, forges: &[flotilla_resources::ForgeSpec]) -> Option<String> {
    spec.address(forges).ok().and_then(|address| record_name(&address))
}

/// Read only the hosts that can affect this convoy's inboxes.
async fn message_controller_warnings(
    hosts: &dyn KindListed<ResourceHost>,
    namespace: &str,
    names: BTreeSet<String>,
) -> Result<Vec<String>, String> {
    let sources = hosts.query(namespace, &StoreQuery::names(names, true)).await.map_err(|error| error.to_string())?;
    Ok(sources
        .into_iter()
        .filter_map(|host| {
            let condition = host.object.status.as_ref().and_then(message_controller_failure)?;
            Some(format!("host {}: {} ({}): {}", host.object.metadata.name, condition.condition_type, condition.reason, condition.message))
        })
        .collect())
}

#[cfg(test)]
mod message_health_tests {
    use super::*;

    // Explain names the stopped Message controller only on an affected host,
    // and clears the warning when that host's durable condition clears.
    #[tokio::test]
    async fn explanation_names_message_controller_exhaustion_and_recovery() {
        let engine = flotilla_provisioning_testkit::EngineReads::open("kiwi-root");
        let hosts = engine.listed::<ResourceHost>();
        let status = ResourceHostStatus {
            conditions: vec![flotilla_resources::HostCondition::builder()
                .condition_type("Controller/Message")
                .value(ConditionValue::False)
                .reason("RestartBudgetExhausted")
                .message("Message controller stopped after 10 failures")
                .observed_at(DateTime::from_timestamp(1_700_000_000, 0).unwrap())
                .blocks_forge_observation(false)
                .build()],
            ..Default::default()
        };
        engine.put_host_at_its_home("feta", &flotilla_resources::HostSpec::default(), Some(&status)).await;
        assert!(message_controller_warnings(&*hosts, "flotilla", ["other-host".into()].into()).await.unwrap().is_empty());
        let warnings = message_controller_warnings(&*hosts, "flotilla", ["feta".into()].into()).await.unwrap();
        assert_eq!(warnings, ["host feta: Controller/Message (RestartBudgetExhausted): Message controller stopped after 10 failures"]);
        engine.put_host_at_its_home("feta", &flotilla_resources::HostSpec::default(), Some(&ResourceHostStatus::default())).await;
        assert!(message_controller_warnings(&*hosts, "flotilla", ["feta".into()].into()).await.unwrap().is_empty());
    }
}

#[cfg(test)]
mod access_delivery_tests {
    use super::*;
    use flotilla_resources::{AccessDelivery, AccessDeliverySpec, InputMeta};

    // Behaviour: a delivery reads its place's connection.
    #[tokio::test]
    async fn a_delivery_reads_its_places_connection() {
        let engine = flotilla_provisioning_testkit::EngineReads::open("home");
        let deliveries = engine.listed::<AccessDelivery>();
        deliveries
            .create(
                "flotilla",
                &InputMeta::builder().name("access-1".into()).build(),
                AccessDeliverySpec {
                    access: "flotilla/convoy-a/work/coder".into(),
                    place: "env-work".into(),
                    harness: "claude-code".into(),
                    home: "/home/coder".into(),
                    needs: BTreeMap::new(),
                    retry: None,
                },
            )
            .await
            .expect("delivered");
        let lifecycles = engine.lifecycle();

        let found = access_delivery_evidence(&*deliveries, lifecycles.as_ref(), "flotilla", "convoy-a").await.expect("deliveries");
        assert_eq!((&found[0].agent_connection, &found[0].agent_connection_error), (&None, &None), "{found:?}");
    }
}

#[cfg(test)]
mod account_working_tests {
    use flotilla_protocol::decisions::{AccountWorking, DecisionDocument, RoleDecision, DECISION_FORMAT};

    use super::account_working_of;

    // Behaviour (#5047): explain lists a binding's candidates and exclusions only from the draw that
    // opened it. A binding of the same role and requirement that the document's draw did not open,
    // such as the one a roll retired or one a rebind opened, gets none, rather than another draw's.
    #[test]
    fn only_the_binding_a_draw_opened_takes_its_working() {
        let working = AccountWorking {
            requirement: "claude:subscription".into(),
            candidates: vec!["claude-a".into(), "claude-b".into()],
            excluded: [("claude-b".to_owned(), "at its usage limit".to_owned())].into(),
            drawn: Some("claude-a".into()),
            binding: Some("c1.coder.claude-subscription.200".into()),
            ..AccountWorking::default()
        };
        let role = RoleDecision { accounts: vec![working.clone()], ..RoleDecision::default() };
        let document = DecisionDocument {
            format: DECISION_FORMAT,
            launch: "c1".into(),
            decided_at: "2026-12-22T12:00:00Z".into(),
            weights_version: None,
            seed: 1,
            roles: [("coder".to_owned(), role)].into(),
        };
        assert_eq!(account_working_of(&document, "coder", "c1.coder.claude-subscription.200"), Some(&working));
        assert_eq!(account_working_of(&document, "coder", "c1.coder.claude-subscription.100"), None, "the binding the roll retired");
        assert_eq!(account_working_of(&document, "coder", "c1.coder.claude-subscription.300"), None, "a rebind's binding");
        assert_eq!(account_working_of(&document, "reviewer", "c1.coder.claude-subscription.200"), None);
    }
}
