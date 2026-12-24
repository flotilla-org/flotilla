use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use flotilla_admission::dispatch_missions::MissionBoard;
use flotilla_admission::dispatch_missions::MissionBoardIndex;
use flotilla_admission::dispatch_missions::MissionOccupancy;
use flotilla_admission::dispatch_missions::MissionSourceSnapshot;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::{
    issue_query::{IssueQuery, READY_ISSUE_LABEL},
    DispatchIssueFacts, Issue, IssueRef, IssueState, NodeId,
};
use flotilla_resources::unreadable;
use flotilla_resources::{
    convoy_reads::{self, ConvoyRead, ConvoyReads},
    convoy_records::UnreadableLaunch,
    lifecycle_reads::LifecycleReads,
    lifecycle_reads::RecordChange,
    pinned_workflow_ref, Clock, DispatchPolicy, DispatchQueueAttention, DispatchQueueEntry, Project, ProjectStatusPatch,
    ResolvedIssueSourceBinding, ResourceObject, SystemClock,
};
use flotilla_store::{
    apply_status_patch,
    kind_ports::KindListed,
    load_metrics::{DispatchWait, HistogramSnapshot, LatencyHistogram},
};
use tokio::sync::broadcast::{self, error::TryRecvError};
use tracing::{info, warn};

const ISSUE_PAGE_SIZE: usize = 100;
const DISPATCH_RECONCILER_PROVENANCE: &str = "dispatch-reconciler";

pub(crate) struct ProjectBoardInput {
    readiness: Result<Vec<Issue>, String>,
    boards: Vec<MissionSourceSnapshot>,
}
type ProjectBoards = BTreeMap<String, Result<ProjectBoardInput, String>>;
type ProjectConvoys = BTreeMap<String, Vec<Arc<ConvoyRead>>>;

#[derive(Default)]
struct MissionState {
    boards: MissionBoardIndex,
    convoys: BTreeMap<String, Arc<ConvoyRead>>,
    /// The launches that could not be read (#5339), by name.
    unread: BTreeMap<String, Vec<UnreadableLaunch>>,
    /// The convoys' record changes, by launch name, followed since the inventory was listed.
    watch: Option<broadcast::Receiver<RecordChange>>,
    occupancy: BTreeMap<String, Occupancy>,
    occupancy_rebuilds: usize,
    convoy_lists: usize,
}

struct Occupancy {
    board: Arc<MissionBoard>,
    policy: DispatchPolicy,
    counts: MissionOccupancy,
}

#[derive(Default)]
struct PassIssueReads {
    facts: BTreeMap<IssueRef, Result<DispatchIssueFacts, String>>,
    issues: BTreeMap<IssueRef, Result<Issue, String>>,
}

type DispatchHistogram = LatencyHistogram<DispatchWait>;

/// Time from ready to dispatch, by Project and workflow, for this process. Never evicted: both keys
/// are operator-authored names, a small set.
#[derive(Debug, Default)]
pub(crate) struct DispatchMetrics {
    time_from_ready: std::sync::Mutex<BTreeMap<(String, String), Arc<DispatchHistogram>>>,
}

impl DispatchMetrics {
    pub(crate) fn global() -> Arc<Self> {
        static METRICS: std::sync::OnceLock<Arc<DispatchMetrics>> = std::sync::OnceLock::new();
        Arc::clone(METRICS.get_or_init(Arc::default))
    }

    pub(crate) fn record(&self, project: &str, workflow: &str, time_from_ready: std::time::Duration) {
        let mut histograms = self.time_from_ready.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        histograms.entry((project.to_string(), workflow.to_string())).or_default().record(time_from_ready);
    }

    pub(crate) fn snapshot(&self) -> BTreeMap<(String, String), HistogramSnapshot> {
        let histograms = self.time_from_ready.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        histograms.iter().map(|(labels, histogram)| (labels.clone(), histogram.snapshot())).collect()
    }
}

#[async_trait]
pub(crate) trait DispatchIssueSource: Send + Sync {
    /// The boards of `projects`, observing `running`, the issues their live convoys run.
    async fn collect_boards(&self, projects: &[ResourceObject<Project>], running: BTreeSet<IssueRef>) -> Result<ProjectBoards, String>;
    async fn fetch_issue(&self, reference: &IssueRef) -> Result<Issue, String>;
    async fn dispatch_facts(&self, reference: &IssueRef) -> Result<DispatchIssueFacts, String>;
}

pub(crate) struct DaemonDispatchIssueSource {
    daemon: Arc<InProcessDaemon>,
}

impl DaemonDispatchIssueSource {
    pub(crate) fn new(daemon: Arc<InProcessDaemon>) -> Self {
        Self { daemon }
    }
}

#[async_trait]
impl DispatchIssueSource for DaemonDispatchIssueSource {
    async fn collect_boards(&self, projects: &[ResourceObject<Project>], running: BTreeSet<IssueRef>) -> Result<ProjectBoards, String> {
        let snapshot = self.daemon.collect_dispatch_board_inputs(projects, running).await?;
        let mut queries = BTreeMap::new();
        let mut providers = BTreeMap::new();
        let mut result = BTreeMap::new();
        for project in projects {
            let input = match &snapshot[&project.metadata.name] {
                Err(error) => Err(error.clone()),
                Ok((bindings, boards)) => {
                    let mut readiness = Ok(Vec::new());
                    if project.spec.dispatch_policy.as_ref().is_some_and(|policy| policy.enabled) {
                        for binding in bindings {
                            let query = ready_issue_query(binding);
                            let serialized = match serde_json::to_string(&query) {
                                Ok(serialized) => serialized,
                                Err(error) => {
                                    readiness = Err(error.to_string());
                                    break;
                                }
                            };
                            let key = (binding.source.clone(), serialized);
                            if !queries.contains_key(&key) {
                                if !providers.contains_key(&binding.source) {
                                    providers.insert(binding.source.clone(), self.daemon.issue_provider_for_source(&binding.source).await);
                                }
                                let items = match &providers[&binding.source] {
                                    Err(error) => Err(error.clone()),
                                    Ok(provider) => {
                                        let mut items = Vec::new();
                                        let mut page = 1;
                                        loop {
                                            match provider.query(&binding.source, &query, page, ISSUE_PAGE_SIZE).await {
                                                Err(error) => break Err(error),
                                                Ok(result) => {
                                                    items.extend(result.items);
                                                    if !result.has_more {
                                                        break Ok(items);
                                                    }
                                                    page += 1;
                                                }
                                            }
                                        }
                                    }
                                };
                                queries.insert(key.clone(), items);
                            }
                            match (&mut readiness, &queries[&key]) {
                                (Ok(items), Ok(observed)) => items.extend(observed.iter().cloned()),
                                (_, Err(error)) => {
                                    readiness = Err(error.clone());
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                    Ok(ProjectBoardInput { readiness, boards: boards.clone() })
                }
            };
            result.insert(project.metadata.name.clone(), input);
        }
        Ok(result)
    }
    async fn fetch_issue(&self, reference: &IssueRef) -> Result<Issue, String> {
        self.daemon.fetch_issue_by_ref(reference).await
    }
    async fn dispatch_facts(&self, reference: &IssueRef) -> Result<DispatchIssueFacts, String> {
        self.daemon.issue_provider_for_source(&reference.source).await?.dispatch_facts(reference).await
    }
}

fn ready_issue_query(binding: &ResolvedIssueSourceBinding) -> IssueQuery {
    IssueQuery {
        search: None,
        label: Some(READY_ISSUE_LABEL.to_string()),
        match_fields: binding.filter.match_fields.iter().map(|(field, value)| (field.clone(), value.to_values())).collect(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReconcilePass {
    pub queued: usize,
    pub blocked: usize,
    pub dispatches_observed: usize,
    pub project_errors: usize,
    /// When a queue goes stale and needs attention, if no change comes first.
    pub next_due: Option<DateTime<Utc>>,
}

pub(crate) struct DispatchReconciler {
    /// Every Project is read each pass.
    projects: Arc<dyn KindListed<Project>>,
    home: NodeId,
    namespace: String,
    issues: Arc<dyn DispatchIssueSource>,
    /// The convoys, listed once and then followed by name.
    reads: Arc<dyn LifecycleReads>,
    clock: Arc<dyn Clock>,
    mission: tokio::sync::Mutex<MissionState>,
    metrics: Arc<DispatchMetrics>,
}

impl DispatchReconciler {
    /// A reconciler for `namespace`'s Projects homed at `home`, reading the convoys through `reads`.
    pub(crate) fn new(
        projects: Arc<dyn KindListed<Project>>,
        home: NodeId,
        namespace: impl Into<String>,
        issues: Arc<dyn DispatchIssueSource>,
        reads: Arc<dyn LifecycleReads>,
    ) -> Self {
        let namespace = namespace.into();
        Self {
            projects,
            home,
            namespace,
            issues,
            reads,
            clock: Arc::new(SystemClock),
            mission: Default::default(),
            metrics: DispatchMetrics::global(),
        }
    }

    #[cfg(test)]
    fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    #[cfg(test)]
    fn with_metrics(mut self, metrics: Arc<DispatchMetrics>) -> Self {
        self.metrics = metrics;
        self
    }

    #[tracing::instrument(name = "dispatch_reconciler", skip_all)]
    pub(crate) async fn reconcile_once(&self) -> Result<ReconcilePass, String> {
        let projects = self.projects.local(&self.namespace).await.map_err(|error| error.to_string())?;
        let mut mission = self.mission.lock().await;
        let before = (mission.boards.rebuilds(), mission.boards.updated_issues(), mission.occupancy_rebuilds, mission.convoy_lists);
        // An unavailable convoy inventory conservatively pauses enabled Projects.
        let convoy_error = self.refresh_convoys(&mut mission).err();
        let mut project_convoys = ProjectConvoys::new();
        for convoy in mission.convoys.values() {
            project_convoys.entry(convoy.launch.project.clone()).or_default().push(convoy.clone());
        }
        let local = &self.home;
        let mut homes = BTreeMap::new();
        for record in self.projects.sources(&self.namespace).await.map_err(|e| e.to_string())? {
            let root = match record.provenance {
                flotilla_resources::ResourceProvenance::Local => local.clone(),
                flotilla_resources::ResourceProvenance::Replica { origin_root, .. } => origin_root,
            };
            let candidate = (record.object.metadata.creation_timestamp, root);
            let entry = homes.entry(record.object.metadata.name).or_insert_with(|| candidate.clone());
            *entry = candidate.min(entry.clone());
        }
        let projects = projects
            .into_iter()
            .filter(|project| homes.get(&project.metadata.name).is_some_and(|(_, root)| root == local))
            .collect::<Vec<_>>();
        let enabled = projects
            .iter()
            .filter(|project| project.spec.dispatch_policy.as_ref().is_some_and(|policy| policy.enabled))
            .cloned()
            .collect::<Vec<_>>();
        // The issues the enabled Projects' live convoys run, from the convoys this reconciler
        // follows rather than a listing per pass.
        let running = flotilla_projections::dispatch_board::running_issues(
            enabled
                .iter()
                .flat_map(|project| project_convoys.get(&project.metadata.name).into_iter().flatten())
                .filter(|convoy| !convoy.is_over())
                .map(AsRef::as_ref),
        );
        let boards = self.issues.collect_boards(&enabled, running).await.unwrap_or_else(|error| {
            enabled
                .iter()
                .map(|project| (project.metadata.name.clone(), Err(format!("dispatch source inventory unavailable: {error}"))))
                .collect()
        });
        let scopes = enabled.iter().map(|project| project.metadata.name.clone()).collect::<BTreeSet<_>>();
        let mut sources = BTreeSet::new();
        for input in boards.values().filter_map(|input| input.as_ref().ok()) {
            for snapshot in &input.boards {
                sources.insert(snapshot.1.source.clone());
                mission.boards.apply_source(snapshot.1.source.clone(), Some(snapshot.clone()));
            }
        }
        // Unavailable scopes retain last-good evidence until they recover.
        if boards.values().all(Result::is_ok) {
            mission.boards.retain(&scopes, &sources);
        }
        mission.occupancy.retain(|name, _| scopes.contains(name));
        let mut total = ReconcilePass::default();
        let mut reads = PassIssueReads::default();
        for project in projects {
            match self
                .reconcile_project(
                    &project,
                    self.clock.now(),
                    &boards,
                    convoy_error.as_ref().map_or(Ok(&project_convoys), Err),
                    &mut mission,
                    &mut reads,
                )
                .await
            {
                Ok(outcome) => {
                    total.queued += outcome.queued;
                    total.blocked += outcome.blocked;
                    total.dispatches_observed += outcome.dispatches_observed;
                    total.next_due = total.next_due.into_iter().chain(outcome.next_due).min();
                }
                Err(error) => {
                    warn!(project = %project.metadata.name, %error, "dispatch reconciliation failed for project; continuing pass");
                    // Retain readiness history and its attention clock while readers
                    // mark this scope unavailable; recovery must not reset aging.
                    if let Err(write_error) = self.set_queue_error(&project, Some(error)).await {
                        warn!(project = %project.metadata.name, %write_error, "could not publish dispatch source error; continuing pass");
                    }
                    total.project_errors += 1;
                }
            }
        }
        tracing::debug!(
            projects = scopes.len(),
            sources = sources.len(),
            graph_rebuilds = mission.boards.rebuilds() - before.0,
            mission_issue_updates = mission.boards.updated_issues() - before.1,
            occupancy_rebuilds = mission.occupancy_rebuilds - before.2,
            convoy_inventory_reads = mission.convoy_lists - before.3,
            "dispatch reconciliation work"
        );
        Ok(total)
    }

    async fn set_queue_error(&self, project: &ResourceObject<Project>, message: Option<String>) -> Result<(), String> {
        if project.status.as_ref().and_then(|status| status.dispatch_queue_error.as_ref()) == message.as_ref() {
            return Ok(());
        }
        apply_status_patch(&*self.projects, &self.namespace, &project.metadata.name, &ProjectStatusPatch::DispatchQueueError { message })
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn reconcile_project(
        &self,
        project: &ResourceObject<Project>,
        now: DateTime<Utc>,
        boards: &ProjectBoards,
        project_convoys: Result<&ProjectConvoys, &String>,
        mission: &mut MissionState,
        reads: &mut PassIssueReads,
    ) -> Result<ReconcilePass, String> {
        let Some(policy) = project.spec.dispatch_policy.as_ref().filter(|policy| policy.enabled) else {
            self.replace_queue(project, Vec::new(), None).await?;
            self.set_queue_error(project, None).await?;
            return Ok(ReconcilePass::default());
        };

        let project_convoys = project_convoys.map_err(|error| format!("dispatch pass inventory unavailable: {error}"))?;
        let existing = project_convoys.get(&project.metadata.name).map(Vec::as_slice).unwrap_or_default();
        // The issues of one that does not read are not known (#5339): dispatching now could start a
        // second convoy on one of them.
        let may_be_its = |launch: &&UnreadableLaunch| launch.project == project.metadata.name || launch.project.is_empty();
        unreadable::no_launch(mission.unread.values().flatten().filter(may_be_its))?;
        let previous_queue = project.status.as_ref().map(|status| status.dispatch_queue.as_slice()).unwrap_or_default();
        let live = existing.iter().filter(|convoy| !convoy.is_over()).collect::<Vec<_>>();
        let dispatched =
            live.iter().flat_map(|convoy| convoy.launch.admission.issues().map(|issue| issue.reference.clone())).collect::<HashSet<_>>();
        let previous_by_issue = previous_queue.iter().map(|entry| (entry.issue.clone(), entry)).collect::<BTreeMap<_, _>>();

        let input = boards[&project.metadata.name].as_ref().map_err(Clone::clone)?;
        let board =
            mission.boards.scope(&project.metadata.name, input.boards.iter().map(|snapshot| snapshot.1.source.clone()).collect())?;
        let rebuild = mission
            .occupancy
            .get(&project.metadata.name)
            .is_none_or(|cached| !Arc::ptr_eq(&cached.board, &board) || cached.policy != *policy);
        if rebuild {
            let counts = MissionOccupancy::collect(&board, policy, existing.iter().map(AsRef::as_ref))?;
            mission.occupancy_rebuilds += 1;
            mission.occupancy.insert(project.metadata.name.clone(), Occupancy { board: board.clone(), policy: policy.clone(), counts });
        }
        let occupancy = &mission.occupancy[&project.metadata.name];
        let mut ready = input.readiness.clone()?;
        ready.retain(|issue| issue.state == IssueState::Open && issue.labels.iter().any(|label| label == READY_ISSUE_LABEL));
        ready.sort_by(|left, right| left.reference.cmp(&right.reference).then_with(|| right.as_of.cmp(&left.as_of)));
        ready.dedup_by(|left, right| left.reference == right.reference);

        let mut queue = Vec::new();
        let mut blocked = 0;
        for issue in ready {
            if dispatched.contains(&issue.reference) {
                continue;
            }
            let facts = self.cached_facts(&issue.reference, reads).await?;
            let is_ideation = |kind: &str| {
                matches!(kind.rsplit(':').next().unwrap_or(kind).to_ascii_lowercase().as_str(), "grill" | "grilling" | "map" | "brainstorm")
            };
            let ideation = facts.issue_type.as_ref().is_some_and(|kind| kind.eq_ignore_ascii_case("mission"))
                || facts.issue_type.iter().chain(issue.labels.iter()).any(|kind| is_ideation(kind));
            if issue.labels.iter().any(|label| label.eq_ignore_ascii_case("map"))
                && !facts.issue_type.iter().any(|kind| is_ideation(kind))
                && !issue.labels.iter().any(|label| !label.eq_ignore_ascii_case("map") && is_ideation(label))
            {
                warn!(project = %project.metadata.name, issue = %issue.reference.id, "dispatch excluded by reserved plain map label");
            }
            if ideation || facts.has_open_pull_request {
                blocked += 1;
                continue;
            }
            let blockers = facts.blockers;
            let previous = previous_by_issue.get(&issue.reference).copied();
            let mut is_blocked = false;
            let mut blockers_unknown = false;
            for blocker in blockers {
                if !reads.issues.contains_key(&blocker) {
                    reads.issues.insert(blocker.clone(), self.issues.fetch_issue(&blocker).await);
                }
                match reads.issues[&blocker].clone() {
                    Ok(blocker) if blocker.state == IssueState::Closed => {}
                    Ok(_) => is_blocked = true,
                    Err(error) => {
                        warn!(project = %project.metadata.name, issue = %issue.reference.id, blocker = %blocker.id, %error, "blocker could not be observed; treating issue as unavailable");
                        blockers_unknown = true;
                    }
                }
            }
            if is_blocked {
                blocked += 1;
                continue;
            }
            if blockers_unknown {
                blocked += 1;
                continue;
            }

            let ready_observed_at = previous.map_or(now, |entry| entry.ready_observed_at);
            let provenance = previous.map_or_else(
                || format!("{DISPATCH_RECONCILER_PROVENANCE}, issue #{} ready+unblocked at {}", issue.reference.id, now.to_rfc3339()),
                |entry| entry.provenance.clone(),
            );
            let observed_at = previous
                .filter(|entry| entry.issue_as_of == issue.as_of && entry.title == issue.title)
                .map_or(now, |entry| entry.observed_at);
            let mut score = board.score(&issue, policy)?;
            occupancy.counts.apply(&mut score);
            queue.push(DispatchQueueEntry {
                score: Some(score),
                issue: issue.reference,
                title: issue.title,
                issue_as_of: issue.as_of,
                ready_observed_at,
                observed_at,
                provenance,
            });
        }
        queue.sort_by(|left, right| left.ready_observed_at.cmp(&right.ready_observed_at).then_with(|| left.issue.cmp(&right.issue)));
        let previous_attention = project.status.as_ref().and_then(|status| status.dispatch_queue_attention.as_ref());
        let attention = dispatch_queue_attention(&queue, policy, previous_attention, now);
        self.replace_queue(project, queue.clone(), attention).await?;
        let dispatches_observed = self.observe_dispatches(project, previous_queue, &live);
        if project.status.as_ref().is_some_and(|status| status.dispatch_queue_error.is_some()) {
            apply_status_patch(
                &*self.projects,
                &self.namespace,
                &project.metadata.name,
                &ProjectStatusPatch::DispatchQueueError { message: None },
            )
            .await
            .map_err(|error| error.to_string())?;
        }

        let next_due = dispatch_queue_stale_since(&queue, policy).filter(|stale_since| *stale_since > now);
        Ok(ReconcilePass { queued: queue.len(), blocked, dispatches_observed, next_due, ..ReconcilePass::default() })
    }

    async fn cached_facts(&self, reference: &IssueRef, reads: &mut PassIssueReads) -> Result<DispatchIssueFacts, String> {
        if !reads.facts.contains_key(reference) {
            reads.facts.insert(reference.clone(), self.issues.dispatch_facts(reference).await);
        }
        reads.facts[reference].clone()
    }

    fn refresh_convoys(&self, state: &mut MissionState) -> Result<(), String> {
        let reads = self.reads.as_ref();
        // What a launch could not be read for may be a record of its crew, whose changes are not
        // followed here.
        for name in state.unread.keys().cloned().collect::<Vec<_>>() {
            Self::take_in(state, reads, name)?;
        }
        loop {
            if state.watch.is_none() {
                // Follow before listing: racing writes appear in either or both.
                let watch = reads.convoys()?.changes();
                let ConvoyReads { convoys: listed, unreadable } = convoy_reads::listed(reads)?;
                let listed = convoy_reads::one_of_each(listed);
                state.unread.clear();
                for launch in unreadable {
                    state.unread.entry(launch.name.clone()).or_default().push(launch);
                }
                state.convoy_lists += 1;
                state.convoys = listed.into_iter().map(|convoy| (convoy.name().to_owned(), Arc::new(convoy))).collect();
                state.occupancy.clear();
                state.watch = Some(watch);
            }
            let name = match state.watch.as_mut().expect("subscribed").try_recv() {
                Err(TryRecvError::Empty) => return Ok(()),
                Ok(RecordChange::Changed { name, .. }) => name,
                // A home's records moved unseen: list them again.
                Ok(RecordChange::Rescanned) => {
                    state.watch = None;
                    continue;
                }
                Err(TryRecvError::Lagged(_) | TryRecvError::Closed) => {
                    state.watch = None;
                    // Recover a gap from a fresh watch/list on the next pass.
                    return Err("convoy watch interrupted; retry reconciliation".into());
                }
            };
            // Re-read only the changed name to preserve local-over-replica precedence and reveal a
            // replica when its local copy is removed.
            Self::take_in(state, reads, name)?;
        }
    }

    /// Holds convoy `name` as it reads now; a failed read lists every convoy at the next pass.
    fn take_in(state: &mut MissionState, reads: &dyn LifecycleReads, name: String) -> Result<(), String> {
        let ConvoyReads { convoys, unreadable } = convoy_reads::current(reads, &name).inspect_err(|_| state.watch = None)?;
        state.unread.remove(&name);
        if !unreadable.is_empty() {
            state.unread.insert(name.clone(), unreadable);
        }
        let convoy = convoy_reads::one_of_each(convoys).pop();
        if state.convoys.get(&name).map(AsRef::as_ref) == convoy.as_ref() {
            return Ok(());
        }
        if let Some(previous) = state.convoys.remove(&name) {
            state.occupancy.remove(&previous.launch.project);
        }
        if let Some(convoy) = convoy {
            state.occupancy.remove(&convoy.launch.project);
            state.convoys.insert(name, Arc::new(convoy));
        }
        Ok(())
    }

    /// Times each issue the previous queue held that a live convoy now serves. Called only after the
    /// queue without it is written, so the next pass cannot time it again. An issue dispatched without
    /// ever being queued has no ready time and is not timed, nor is one whose convoy ends before a
    /// pass sees it live.
    fn observe_dispatches(
        &self,
        project: &ResourceObject<Project>,
        previous_queue: &[DispatchQueueEntry],
        live: &[&Arc<ConvoyRead>],
    ) -> usize {
        let mut queued = previous_queue.iter().map(|entry| (&entry.issue, entry)).collect::<BTreeMap<_, _>>();
        let mut observed = 0;
        for convoy in live {
            for issue in convoy.launch.admission.issues() {
                let Some(queue_entry) = queued.remove(&issue.reference) else { continue };
                let workflow = pinned_workflow_ref(convoy);
                let time_from_ready =
                    convoy.launch.admitted_at.signed_duration_since(queue_entry.ready_observed_at).to_std().unwrap_or_default();
                self.metrics.record(&project.metadata.name, workflow, time_from_ready);
                info!(
                    project = %project.metadata.name,
                    convoy = convoy.name(),
                    issue = %issue.reference.id,
                    workflow,
                    time_from_ready_seconds = time_from_ready.as_secs(),
                    "queued issue dispatched"
                );
                observed += 1;
            }
        }
        observed
    }

    async fn replace_queue(
        &self,
        project: &ResourceObject<Project>,
        queue: Vec<DispatchQueueEntry>,
        attention: Option<DispatchQueueAttention>,
    ) -> Result<(), String> {
        let current = project.status.clone().unwrap_or_default();
        if current.dispatch_queue == queue && current.dispatch_queue_attention == attention {
            return Ok(());
        }
        apply_status_patch(
            &*self.projects,
            &project.metadata.namespace,
            &project.metadata.name,
            &ProjectStatusPatch::ReplaceDispatchQueue { queue, attention },
        )
        .await
        .map_err(|error| error.to_string())?;
        Ok(())
    }
}

fn dispatch_queue_stale_since(queue: &[DispatchQueueEntry], policy: &DispatchPolicy) -> Option<DateTime<Utc>> {
    let oldest = queue.iter().map(|entry| entry.ready_observed_at).min()?;
    let threshold = i64::try_from(policy.stale_after_seconds).unwrap_or(i64::MAX);
    Some(oldest.checked_add_signed(Duration::seconds(threshold)).unwrap_or(DateTime::<Utc>::MAX_UTC))
}

fn dispatch_queue_attention(
    queue: &[DispatchQueueEntry],
    policy: &DispatchPolicy,
    previous: Option<&DispatchQueueAttention>,
    now: DateTime<Utc>,
) -> Option<DispatchQueueAttention> {
    let oldest = queue.iter().map(|entry| entry.ready_observed_at).min()?;
    let stale_since = dispatch_queue_stale_since(queue, policy)?;
    (now >= stale_since).then(|| {
        let observed_at = previous
            .filter(|attention| {
                attention.count == queue.len() && attention.oldest_ready_observed_at == oldest && attention.stale_since == stale_since
            })
            .map_or(now, |attention| attention.observed_at);
        DispatchQueueAttention { count: queue.len(), oldest_ready_observed_at: oldest, stale_since, observed_at }
    })
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Mutex};

    use flotilla_engine_convoys_testkit::{single_agent, EngineHome};
    use flotilla_protocol::IssueSource;
    use flotilla_resources::lifecycle_reads::RecordChange;
    use flotilla_resources::ConvoyIssue;
    use flotilla_resources::ConvoySpec;
    use flotilla_resources::InputMeta;
    use flotilla_resources::InputValue;
    use flotilla_resources::IssueSnapshot;
    use flotilla_resources::ProjectSpec;
    use flotilla_resources::RepositoryKey;
    use flotilla_store_testkit::VirtualClock;

    use crate::testkits::engine::engine;

    use super::*;

    const NAMESPACE: &str = "flotilla";

    // Stands in for the external tracker; storage/reconciliation remain real.
    struct FakeIssues {
        board_override: Mutex<Option<Vec<flotilla_protocol::DispatchBoardRepository>>>,
        ready: Mutex<Vec<Issue>>,
        by_ref: Mutex<HashMap<IssueRef, Issue>>,
        ready_calls: Mutex<usize>,
        facts_calls: Mutex<usize>,
        facts: Mutex<HashMap<IssueRef, DispatchIssueFacts>>,
        failing_projects: Mutex<HashSet<String>>,
        failing_collection: Mutex<bool>,
        failing_refs: Mutex<HashSet<IssueRef>>,
    }

    impl FakeIssues {
        async fn boards(&self, _project: &ResourceObject<Project>) -> Result<Vec<flotilla_protocol::DispatchBoardRepository>, String> {
            if let Some(boards) = &*self.board_override.lock().expect("board") {
                return Ok(boards.clone());
            }
            let facts = self.facts.lock().expect("facts");
            let issues = self
                .ready
                .lock()
                .expect("ready")
                .iter()
                .chain(self.by_ref.lock().expect("by_ref").values())
                .map(|issue| {
                    flotilla_protocol::DispatchBoardIssue::builder()
                        .id(issue.reference.id.clone())
                        .title(issue.title.clone())
                        .state(issue.state)
                        .url(format!("https://github.com/{}/issues/{}", issue.reference.source.scope, issue.reference.id))
                        .updated_at(issue.as_of.to_rfc3339())
                        .labels(issue.labels.clone())
                        .blocked_by(
                            facts
                                .get(&issue.reference)
                                .into_iter()
                                .flat_map(|f| &f.blockers)
                                .map(|b| flotilla_protocol::DispatchBoardDependency {
                                    url: format!("https://github.com/{}/issues/{}", b.source.scope, b.id),
                                    state: IssueState::Open,
                                })
                                .collect(),
                        )
                        .pull_requests(vec![])
                        .build()
                })
                .collect();
            Ok(vec![flotilla_protocol::DispatchBoardRepository {
                source: source(),
                issues,
                pull_requests: vec![],
                observed_at: flotilla_resources::clock::now(),
                age_seconds: 0,
                refresh_error: None,
            }])
        }
        async fn ready_issues(&self, project: &ResourceObject<Project>) -> Result<Vec<Issue>, String> {
            if self.failing_projects.lock().expect("failing projects lock").contains(&project.metadata.name) {
                return Err("issue source unavailable".to_string());
            }
            *self.ready_calls.lock().expect("ready calls lock") += 1;
            Ok(self.ready.lock().expect("ready lock").clone())
        }
    }

    #[async_trait]
    impl DispatchIssueSource for FakeIssues {
        async fn collect_boards(&self, projects: &[ResourceObject<Project>], _: BTreeSet<IssueRef>) -> Result<ProjectBoards, String> {
            if *self.failing_collection.lock().expect("collection failure") {
                return Err("injected source inventory outage".into());
            }
            let mut result = BTreeMap::new();
            for project in projects {
                result.insert(
                    project.metadata.name.clone(),
                    self.boards(project).await.map(|boards| ProjectBoardInput {
                        readiness: Ok(vec![]),
                        boards: boards
                            .into_iter()
                            .map(|board| {
                                let revision =
                                    flotilla_resources::content_hash(&serde_json::to_value(&board.issues).expect("issue values"))
                                        .expect("issue hash");
                                // The injected tracker has no cache cursor; hash its delivered facts.
                                let revision = u64::from_str_radix(&revision, 16).expect("hash prefix");
                                (revision, Arc::new(board))
                            })
                            .collect(),
                    }),
                );
            }
            for project in projects {
                if project.spec.dispatch_policy.as_ref().is_some_and(|policy| policy.enabled) {
                    if let Some(Ok(input)) = result.get_mut(&project.metadata.name) {
                        input.readiness = self.ready_issues(project).await;
                    }
                }
            }
            Ok(result)
        }
        async fn fetch_issue(&self, reference: &IssueRef) -> Result<Issue, String> {
            if self.failing_refs.lock().expect("failing refs lock").contains(reference) {
                return Err("issue fetch unavailable".to_string());
            }
            self.by_ref.lock().expect("issues lock").get(reference).cloned().ok_or_else(|| "missing issue".to_string())
        }
        async fn dispatch_facts(&self, reference: &IssueRef) -> Result<DispatchIssueFacts, String> {
            *self.facts_calls.lock().expect("fact counts") += 1;
            Ok(self.facts.lock().expect("facts lock").get(reference).cloned().unwrap_or_default())
        }
    }

    fn projects(home: &EngineHome) -> Arc<dyn KindListed<Project>> {
        home.reads().listed()
    }

    fn source() -> IssueSource {
        IssueSource { service: "https://github.com".to_string(), scope: "acme/widgets".to_string() }
    }

    fn issue(id: &str, labels: &[&str], body: Option<&str>, state: IssueState) -> Issue {
        Issue {
            reference: IssueRef { source: source(), id: id.to_string() },
            title: format!("Issue {id}"),
            body: body.map(str::to_string),
            state,
            labels: labels.iter().map(|label| (*label).to_string()).collect(),
            assignees: vec![],
            as_of: "2026-08-04T12:00:00Z".parse().expect("timestamp"),
            observed_at: Some("2026-08-04T12:01:00Z".parse().expect("timestamp")),
            provider_name: "fake".to_string(),
            provider_display_name: "Fake".to_string(),
        }
    }

    #[test]
    fn ready_issue_queries_preserve_each_bindings_tracker_fields() {
        let binding = ResolvedIssueSourceBinding {
            source: source(),
            alias: "widgets".to_string(),
            filter: flotilla_resources::IssueFilter {
                match_fields: BTreeMap::from([("component".to_string(), flotilla_resources::IssueFieldValue::One("terminal".to_string()))]),
            },
            create_with: BTreeMap::new(),
            creatable: true,
        };

        assert_eq!(
            ready_issue_query(&binding),
            IssueQuery {
                search: None,
                label: Some(READY_ISSUE_LABEL.to_string()),
                match_fields: BTreeMap::from([("component".to_string(), vec!["terminal".to_string()])]),
            }
        );
    }

    /// Waits until the daemon's convoys tell of `launch`, ended or live as `ended` says, as the
    /// daemon's dispatch task is woken before it runs a pass.
    async fn told_of(wake: &mut broadcast::Receiver<RecordChange>, home: &EngineHome, launch: &str, ended: bool) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let change = wake.recv().await.expect("following convoys");
                let RecordChange::Changed { name, .. } = change else { continue };
                if name == launch && home.convoy(launch).is_over() == ended {
                    return;
                }
            }
        })
        .await
        .expect("told of the convoy in time");
    }

    fn follow(home: &EngineHome) -> broadcast::Receiver<RecordChange> {
        home.convoys.reads().convoys().expect("convoys").changes()
    }

    async fn harness(
        ready: Vec<Issue>,
        blockers: Vec<Issue>,
        policy: DispatchPolicy,
    ) -> (EngineHome, Arc<FakeIssues>, Arc<VirtualClock>, DispatchReconciler) {
        let backend = EngineHome::open_in("dispatch-home", NAMESPACE);
        projects(&backend)
            .create(
                NAMESPACE,
                &InputMeta::builder().name("widgets".to_string()).build(),
                ProjectSpec {
                    image: None,
                    charter: None,
                    role_definitions: BTreeMap::new(),
                    charter_prose: BTreeMap::new(),
                    parent: None,
                    platform_matrix: Vec::new(),
                    role_needs: Default::default(),
                    skills: BTreeMap::new(),
                    display_name: "Widgets".to_string(),
                    default_workflow_ref: "implement".to_string(),
                    supervision: None,
                    issue_source_bindings: vec![flotilla_resources::IssueSourceBindingSpec::builder()
                        .source(source())
                        .alias("widgets".to_string())
                        .build()],
                    repositories: vec![flotilla_resources::ProjectRepositorySpec {
                        charter_store: None,
                        repo: RepositoryKey("acme/widgets".to_string()),
                        alias: None,
                        roles: Default::default(),
                        subpath: None,
                        subpaths: Vec::new(),
                        default_branch: None,
                    }],
                    dispatch_policy: Some(policy),
                },
            )
            .await
            .expect("project");
        let issues = Arc::new(FakeIssues {
            board_override: Mutex::new(None),
            ready: Mutex::new(ready),
            by_ref: Mutex::new(blockers.into_iter().map(|issue| (issue.reference.clone(), issue)).collect()),
            ready_calls: Mutex::new(0),
            facts_calls: Mutex::new(0),
            facts: Mutex::new(HashMap::new()),
            failing_projects: Mutex::new(Default::default()),
            failing_collection: Mutex::new(false),
            failing_refs: Mutex::new(Default::default()),
        });
        let clock = Arc::new(VirtualClock::new("2026-08-04T12:00:00Z".parse().expect("clock timestamp")));
        let reconciler = DispatchReconciler::new(
            projects(&backend),
            NodeId::new("dispatch-home"),
            NAMESPACE,
            Arc::clone(&issues) as Arc<dyn DispatchIssueSource>,
            Arc::clone(backend.convoys.reads()),
        )
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
        (backend, issues, clock, reconciler)
    }

    // #2860/#2859: overlapping Projects share inventories; unchanged passes do
    // no graph/occupancy work. Convoy add/update/remove and watch recovery affect
    // occupancy independently of graph topology and preserve readiness aging.
    #[tokio::test(start_paused = true)]
    async fn pass_inventories_and_convoy_deltas_have_bounded_work() {
        let (backend, issues, clock, reconciler) = harness(vec![issue("1", &["ready"], None, IssueState::Open)], vec![], policy(60)).await;
        let spec = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").spec;
        for id in 0..12 {
            projects(&backend)
                .create(NAMESPACE, &InputMeta::builder().name(format!("overlap-{id}")).build(), spec.clone())
                .await
                .expect("overlap");
        }
        assert_eq!(reconciler.reconcile_once().await.expect("initial pass").queued, 13);
        let initial = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status").dispatch_queue[0]
            .ready_observed_at;
        clock.advance(Duration::seconds(120));
        assert_eq!(reconciler.reconcile_once().await.expect("unchanged pass").queued, 13);
        assert_eq!(*issues.facts_calls.lock().expect("fact counts"), 2, "one unique issue read per pass across 13 Projects");
        {
            let state = reconciler.mission.lock().await;
            assert_eq!(state.boards.rebuilds(), 13);
            assert_eq!(state.boards.updated_issues(), 0);
            assert_eq!(state.occupancy_rebuilds, 13);
            assert_eq!(state.convoy_lists, 1);
        }
        // A launch's project is fixed at its admission and a launch is never deleted (#3108): a
        // move is one launch ending and another admitted on the destination, and an update is a
        // landing. Once retirement lands, a retire step here counts one more occupancy update.
        let mut wake = follow(&backend);
        let on = |project: &str| ConvoySpec::builder().workflow_ref("implement".into()).project_ref(project.into()).build();
        let watched = backend.admit("watched", on("widgets"), single_agent("coder")).await;
        told_of(&mut wake, &backend, &watched, false).await;
        reconciler.reconcile_once().await.expect("add pass");
        assert_eq!(reconciler.mission.lock().await.occupancy_rebuilds, 14);
        let widgets = projects(&backend).get(NAMESPACE, "widgets").await.expect("widgets").status.expect("status");
        assert_eq!(widgets.dispatch_queue[0].score.as_ref().expect("score").project_active_crews, 1);
        let ended = backend.convoy(&watched);
        backend.convoys.path().abandon(&ended.launch, "operator", "abandoned").await.expect("end the launch");
        told_of(&mut wake, &backend, &watched, true).await;
        let moved = backend.admit("moved", on("overlap-0"), single_agent("coder")).await;
        told_of(&mut wake, &backend, &moved, false).await;
        reconciler.reconcile_once().await.expect("move pass");
        assert_eq!(reconciler.mission.lock().await.occupancy_rebuilds, 16, "old and new scopes each update once");
        let widgets = projects(&backend).get(NAMESPACE, "widgets").await.expect("widgets").status.expect("status");
        let moved_project = projects(&backend).get(NAMESPACE, "overlap-0").await.expect("destination").status.expect("status");
        assert_eq!(widgets.dispatch_queue[0].score.as_ref().expect("score").project_active_crews, 0);
        assert_eq!(moved_project.dispatch_queue[0].score.as_ref().expect("score").project_active_crews, 1);
        flotilla_engine_convoys_testkit::land(&backend.convoys.path(), &backend.convoy(&moved).launch).await;
        told_of(&mut wake, &backend, &moved, true).await;
        reconciler.reconcile_once().await.expect("update pass");
        {
            let state = reconciler.mission.lock().await;
            assert_eq!(state.occupancy_rebuilds, 17);
            assert_eq!(state.boards.rebuilds(), 13);
            assert_eq!(state.convoy_lists, 1);
        }
        // Inject a transport gap at the actual watch seam, then recover from
        // real in-memory resource inventory; no live fleet is involved.
        reconciler.mission.lock().await.watch = Some(broadcast::channel(1).1);
        assert_eq!(reconciler.reconcile_once().await.expect("scoped watch error").project_errors, 13);
        let unavailable = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        assert!(unavailable.dispatch_queue_error.is_some());
        assert_eq!(unavailable.dispatch_queue[0].ready_observed_at, initial);
        reconciler.reconcile_once().await.expect("watch recovery");
        assert_eq!(reconciler.mission.lock().await.convoy_lists, 2);
        *issues.failing_collection.lock().expect("collection failure") = true;
        assert_eq!(reconciler.reconcile_once().await.expect("source inventory outage").project_errors, 13);
        let unavailable = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        assert!(unavailable.dispatch_queue_error.as_ref().expect("error").contains("source inventory unavailable"));
        assert_eq!(unavailable.dispatch_queue[0].ready_observed_at, initial);
        *issues.failing_collection.lock().expect("collection failure") = false;
        issues.failing_projects.lock().expect("failures").insert("overlap-0".into());
        let failed = reconciler.reconcile_once().await.expect("isolated error");
        assert_eq!(failed.project_errors, 1);
        assert_eq!(failed.queued, 12);
        issues.failing_projects.lock().expect("failures").clear();
        reconciler.reconcile_once().await.expect("source recovery");
        let status = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        assert_eq!(status.dispatch_queue[0].ready_observed_at, initial);
        assert!(status.dispatch_queue_attention.is_some());
        let recovered = projects(&backend).get(NAMESPACE, "overlap-0").await.expect("recovered project").status.expect("status");
        assert_eq!(recovered.dispatch_queue[0].ready_observed_at, initial);
        assert!(recovered.dispatch_queue_error.is_none());
    }

    // #2868: local charter copies must not turn every daemon into a queue
    // reconciler. The original Project home alone reads dispatch sources.
    #[tokio::test(start_paused = true)]
    async fn project_home_is_the_only_dispatch_reconciler() {
        let (home, issues, _, reconciler) = harness(vec![issue("1", &["ready"], None, IssueState::Open)], Vec::new(), policy(3600)).await;
        let project = projects(&home).get(NAMESPACE, "widgets").await.unwrap();
        for root in ["second-reconciler", "third-reconciler"] {
            let other = EngineHome::open_in(root, NAMESPACE);
            home.replicate_to(&other);
            let replicated = projects(&other).get_read(NAMESPACE, "widgets").await.unwrap();
            assert_eq!(replicated.object.spec, project.spec, "the home's Project replicated");
            let pass =
                DispatchReconciler::new(projects(&other), NodeId::new(root), NAMESPACE, issues.clone(), Arc::clone(other.convoys.reads()))
                    .reconcile_once()
                    .await
                    .unwrap();
            assert_eq!(pass, ReconcilePass::default());
            assert_eq!(*issues.ready_calls.lock().unwrap(), 0);
        }
        reconciler.reconcile_once().await.unwrap();
        assert_eq!(*issues.ready_calls.lock().unwrap(), 1);
    }

    fn native_edge(issues: &FakeIssues, issue_id: &str, blocker_id: &str) {
        issues
            .facts
            .lock()
            .expect("native facts")
            .entry(IssueRef { source: source(), id: issue_id.into() })
            .or_default()
            .blockers
            .push(IssueRef { source: source(), id: blocker_id.into() });
    }

    fn policy(stale_after_seconds: u64) -> DispatchPolicy {
        DispatchPolicy::builder().stale_after_seconds(stale_after_seconds).build()
    }

    // #2783: a mission score survives real in-memory status writes; changing
    // a field re-ranks a proposal without resetting readiness age or attention.
    #[tokio::test(start_paused = true)]
    async fn mission_scores_reconcile_and_retain_readiness_age() {
        use flotilla_resources::DispatchMission;
        let mut policy = policy(60);
        policy.project_share = 3;
        policy.missions =
            vec![DispatchMission::builder().name("routine".into()).issue(IssueRef { source: source(), id: "99".into() }).build()];
        let (backend, issues, clock, reconciler) =
            harness(vec![issue("1", &[READY_ISSUE_LABEL], None, IssueState::Open)], vec![], policy).await;
        let tracking = flotilla_protocol::DispatchBoardIssue::builder()
            .id("99".into())
            .title("Routine".into())
            .state(IssueState::Open)
            .url("https://github.com/acme/widgets/issues/99".into())
            .updated_at(String::new())
            .labels(vec!["weight:2".into(), "priority:high".into()])
            .blocked_by(vec![])
            .pull_requests(vec![])
            .build();
        let mut boards = issues.boards(&projects(&backend).get(NAMESPACE, "widgets").await.expect("project")).await.expect("board");
        boards[0].issues.push(tracking);
        *issues.board_override.lock().expect("board") = Some(boards.clone());
        let pass = reconciler.reconcile_once().await.expect("first pass");
        let first = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        // Without a change, the pass is due again when the queue goes stale.
        assert_eq!(pass.next_due, Some(first.dispatch_queue[0].ready_observed_at + Duration::seconds(60)));
        let score = first.dispatch_queue[0].score.as_ref().expect("score");
        assert_eq!(f64::from(score.attributes.weight), 2.0);
        assert_eq!(score.attributes.priority, flotilla_protocol::Priority::High);
        assert_eq!(score.project_share, 3);
        assert_eq!(score.project_active_crews, 0);
        boards[0].issues.last_mut().expect("tracking").mission_fields.weight = Some(7.5.try_into().expect("value"));
        *issues.board_override.lock().expect("board") = Some(boards);
        clock.advance(Duration::seconds(60));
        let pass = reconciler.reconcile_once().await.expect("re-rank pass");
        assert_eq!(pass.next_due, None, "attention raised");
        let second = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        assert_eq!(second.dispatch_queue[0].ready_observed_at, first.dispatch_queue[0].ready_observed_at);
        let score = second.dispatch_queue[0].score.as_ref().expect("score");
        assert_eq!(f64::from(score.attributes.weight), 7.5);
        assert_eq!(score.attribute_sources["weight"], "issue_field");
        assert!(second.dispatch_queue_attention.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn ready_unblocked_issues_are_proposed_without_creating_any_convoys() {
        let ready = issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open);
        let unlabeled = issue("1", &[], None, IssueState::Open);
        let blocked = issue("3", &[READY_ISSUE_LABEL], Some("## Blocked by\n\n#9"), IssueState::Open);
        let blocker = issue("9", &[], None, IssueState::Open);
        let (backend, issues, _, reconciler) = harness(vec![unlabeled, blocked, ready.clone()], vec![blocker], policy(300)).await;
        native_edge(&issues, "3", "9");

        let outcome = reconciler.reconcile_once().await.expect("reconcile");

        assert_eq!(outcome.queued, 1);
        assert_eq!(outcome.blocked, 1);
        let project = projects(&backend).get(NAMESPACE, "widgets").await.expect("project");
        assert_eq!(project.status.expect("status").dispatch_queue[0].issue, ready.reference);
        assert!(backend.convoys.listed().is_empty(), "proposer must never admit convoys");
    }

    #[tokio::test(start_paused = true)]
    async fn closing_a_blocker_adds_the_dependent_to_the_queue_on_the_next_pass() {
        let dependent = issue("2", &[READY_ISSUE_LABEL], Some("## Blocked by\n#9"), IssueState::Open);
        let blocker = issue("9", &[], None, IssueState::Open);
        let (backend, issues, _, reconciler) = harness(vec![dependent], vec![blocker], policy(300)).await;
        native_edge(&issues, "2", "9");
        assert_eq!(reconciler.reconcile_once().await.expect("blocked pass").queued, 0);

        issues
            .by_ref
            .lock()
            .expect("issues lock")
            .insert(IssueRef { source: source(), id: "9".to_string() }, issue("9", &[], None, IssueState::Closed));

        assert_eq!(reconciler.reconcile_once().await.expect("unblocked pass").queued, 1);
        assert_eq!(projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status").dispatch_queue.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn unknown_native_dependencies_are_never_proof_of_readiness() {
        let dependent = issue("2", &[READY_ISSUE_LABEL], Some("## Blocked by\n#9"), IssueState::Open);
        let newcomer = issue("3", &[READY_ISSUE_LABEL], Some("## Blocked by\n#9"), IssueState::Open);
        let blocker = issue("9", &[], None, IssueState::Closed);
        let blocker_ref = blocker.reference.clone();
        let (backend, issues, clock, reconciler) = harness(vec![dependent.clone()], vec![blocker], policy(60)).await;
        native_edge(&issues, "2", "9");
        reconciler.reconcile_once().await.expect("verified pass");
        issues
            .facts
            .lock()
            .expect("facts lock")
            .insert(newcomer.reference.clone(), DispatchIssueFacts { blockers: vec![blocker_ref.clone()], ..Default::default() });
        issues.ready.lock().expect("ready lock").push(newcomer);
        issues.failing_refs.lock().expect("failing refs lock").insert(blocker_ref);
        clock.advance(Duration::seconds(60));

        let outcome = reconciler.reconcile_once().await.expect("transient failure pass");

        // Native dependency availability is required even for previously ready issues.
        assert_eq!(outcome.queued, 0);
        assert_eq!(outcome.blocked, 2);
        let status = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        assert!(status.dispatch_queue.is_empty());
        assert!(status.dispatch_queue_attention.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn dispatching_a_queued_issue_times_it_once_and_drops_it_from_the_queue() {
        let ready = issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open);
        let (backend, _, clock, reconciler) = harness(vec![ready.clone()], vec![], policy(300)).await;
        let metrics = Arc::new(DispatchMetrics::default());
        let reconciler = reconciler.with_metrics(Arc::clone(&metrics));
        reconciler.reconcile_once().await.expect("queue pass");
        let ready_at = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status").dispatch_queue[0]
            .ready_observed_at;
        let mut wake = follow(&backend);
        let launch = backend
            .admit(
                "human-dispatch",
                ConvoySpec {
                    started_by: None,
                    title: None,
                    continuation: None,
                    subjects: Vec::new(),
                    role: String::new(),
                    generation: 1,
                    workflow_ref: "review-and-fix".to_string(),
                    dispatching_principal_ref: Default::default(),
                    inputs: BTreeMap::<String, InputValue>::new(),
                    placement_policy: Some("docker-local".to_string()),
                    repositories: Vec::new(),
                    r#ref: Some("fix-2".to_string()),
                    project_ref: "widgets".to_string(),
                    adopted_checkout_refs: Default::default(),
                    instruction: None,
                    promises: Vec::new(),
                    features: Default::default(),
                }
                .with_subjects(
                    vec![ConvoyIssue {
                        reference: ready.reference.clone(),
                        repository_ref: None,
                        snapshot: IssueSnapshot {
                            title: ready.title,
                            body: ready.body,
                            state: ready.state,
                            labels: ready.labels,
                            as_of: ready.as_of,
                        },
                    }],
                    None,
                )
                .expect("subjects"),
                single_agent("coder"),
            )
            .await;
        told_of(&mut wake, &backend, &launch, false).await;
        let convoy = backend.convoy(&launch);
        clock.advance(Duration::seconds(90));

        let outcome = reconciler.reconcile_once().await.expect("dispatch pass");

        assert_eq!(outcome.dispatches_observed, 1);
        assert!(projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status").dispatch_queue.is_empty());
        let timed = |metrics: &DispatchMetrics| {
            let snapshot = metrics.snapshot();
            assert_eq!(snapshot.keys().collect::<Vec<_>>(), [&("widgets".to_string(), "review-and-fix".to_string())]);
            let histogram = snapshot.into_values().next().expect("histogram");
            (histogram.count(), histogram.sum_micros())
        };
        let expected = convoy.launch.admitted_at.signed_duration_since(ready_at).to_std().expect("dispatched after ready");
        assert_eq!(timed(&metrics), (1, u64::try_from(expected.as_micros()).expect("micros")));
        // Only live convoys serve an issue; terminal history cannot suppress a
        // reopened/retriaged issue forever. Which phases are terminal is
        // ConvoyPhase's own mapping; here the launch lives, then ends.
        assert_eq!(reconciler.reconcile_once().await.expect("live pass").queued, 0);
        backend.convoys.path().abandon(&convoy.launch, "operator", "abandoned").await.expect("end the launch");
        told_of(&mut wake, &backend, &launch, true).await;
        assert_eq!(reconciler.reconcile_once().await.expect("ended pass").queued, 1);
        assert_eq!(timed(&metrics).0, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_dispatched_issue_counts_toward_occupancy_while_the_rest_stay_queued() {
        let dispatched = issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open);
        let waiting = issue("3", &[READY_ISSUE_LABEL], None, IssueState::Open);
        let (backend, issues, clock, reconciler) = harness(vec![dispatched.clone(), waiting.clone()], vec![], policy(60)).await;
        reconciler.reconcile_once().await.expect("queue pass");
        let mut wake = follow(&backend);
        let launch = backend
            .admit(
                "missing-workflow-dispatch",
                ConvoySpec {
                    started_by: None,
                    title: None,
                    continuation: None,
                    subjects: Vec::new(),
                    role: String::new(),
                    generation: 1,
                    workflow_ref: "deleted-workflow".to_string(),
                    dispatching_principal_ref: Default::default(),
                    inputs: BTreeMap::<String, InputValue>::new(),
                    placement_policy: None,
                    repositories: Vec::new(),
                    r#ref: Some("fix-2".to_string()),
                    project_ref: "widgets".to_string(),
                    adopted_checkout_refs: Default::default(),
                    instruction: None,
                    promises: Vec::new(),
                    features: Default::default(),
                }
                .with_subjects(
                    vec![ConvoyIssue {
                        reference: dispatched.reference,
                        repository_ref: None,
                        snapshot: IssueSnapshot {
                            title: dispatched.title,
                            body: dispatched.body,
                            state: dispatched.state,
                            labels: dispatched.labels,
                            as_of: dispatched.as_of,
                        },
                    }],
                    None,
                )
                .expect("subjects"),
                single_agent("coder"),
            )
            .await;
        told_of(&mut wake, &backend, &launch, false).await;
        clock.advance(Duration::seconds(60));

        let outcome = reconciler.reconcile_once().await.expect("dispatch pass");

        assert_eq!(outcome.queued, 1);
        assert_eq!(outcome.dispatches_observed, 1);
        let status = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        assert_eq!(status.dispatch_queue.iter().map(|entry| &entry.issue).collect::<Vec<_>>(), vec![&waiting.reference]);
        assert_eq!(status.dispatch_queue[0].score.as_ref().expect("score").project_active_crews, 1);
        assert_eq!(status.dispatch_queue[0].score.as_ref().expect("score").mission_active_crews, 1);
        assert_eq!(status.dispatch_queue_attention.expect("stale attention").count, 1);
        // #3313: changing a live ticket's field moves its mission occupancy to
        // that effective tier, leaving the Project's crew count unchanged.
        let project = projects(&backend).get(NAMESPACE, "widgets").await.expect("project");
        let mut boards = issues.boards(&project).await.expect("boards");
        boards[0].issues.iter_mut().find(|issue| issue.id == "2").expect("served ticket").mission_fields.priority =
            Some(flotilla_protocol::Priority::Urgent);
        *issues.board_override.lock().expect("board") = Some(boards);
        reconciler.reconcile_once().await.expect("tier change pass");
        let status = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        let score = status.dispatch_queue[0].score.as_ref().expect("score");
        assert_eq!(score.attributes.priority, flotilla_protocol::Priority::Medium);
        assert_eq!(score.mission_active_crews, 0);
        assert_eq!(score.project_active_crews, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_non_empty_queue_raises_attention_after_the_policy_threshold() {
        let (backend, _, clock, reconciler) =
            harness(vec![issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open)], vec![], policy(60)).await;
        reconciler.reconcile_once().await.expect("fresh pass");
        assert!(projects(&backend)
            .get(NAMESPACE, "widgets")
            .await
            .expect("project")
            .status
            .expect("status")
            .dispatch_queue_attention
            .is_none());

        clock.advance(Duration::seconds(60));
        reconciler.reconcile_once().await.expect("stale pass");

        let attention = projects(&backend)
            .get(NAMESPACE, "widgets")
            .await
            .expect("project")
            .status
            .expect("status")
            .dispatch_queue_attention
            .expect("attention");
        assert_eq!(attention.count, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unchanged_queue_does_not_rewrite_project_status() {
        let (backend, _, _, reconciler) =
            harness(vec![issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open)], vec![], policy(300)).await;
        reconciler.reconcile_once().await.expect("first pass");
        let first = projects(&backend).get(NAMESPACE, "widgets").await.expect("project");

        reconciler.reconcile_once().await.expect("identical pass");

        let second = projects(&backend).get(NAMESPACE, "widgets").await.expect("project");
        assert_eq!(second.metadata.resource_version, first.metadata.resource_version);
    }

    #[tokio::test(start_paused = true)]
    async fn malformed_mission_publishes_error_preserves_queue_and_recovers() {
        use flotilla_resources::DispatchMission;
        let mut dispatch_policy = policy(60);
        dispatch_policy.missions =
            vec![DispatchMission::builder().name("routine".into()).issue(IssueRef { source: source(), id: "2".into() }).build()];
        let (backend, issues, _, reconciler) =
            harness(vec![issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open)], vec![], dispatch_policy).await;
        let projects = projects(&backend);
        reconciler.reconcile_once().await.expect("initial pass");
        let before = projects.get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        let mut boards = issues.boards(&projects.get(NAMESPACE, "widgets").await.expect("project")).await.expect("board");
        boards[0].issues[0].labels.push("weight:abc".into());
        *issues.board_override.lock().expect("board") = Some(boards);
        assert_eq!(reconciler.reconcile_once().await.expect("invalid pass").project_errors, 1);
        let failed = projects.get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        assert_eq!(failed.dispatch_queue, before.dispatch_queue);
        assert!(failed.dispatch_queue_error.as_deref().expect("visible error").contains("weight"));
        *issues.board_override.lock().expect("board") = None;
        reconciler.reconcile_once().await.expect("recovery");
        let recovered = projects.get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        assert_eq!(recovered.dispatch_queue, before.dispatch_queue);
        assert!(recovered.dispatch_queue_error.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn attention_uses_oldest_entry_even_when_it_is_not_first() {
        let (backend, _, _, reconciler) = harness(
            vec![issue("1", &[READY_ISSUE_LABEL], None, IssueState::Open), issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open)],
            vec![],
            policy(60),
        )
        .await;
        reconciler.reconcile_once().await.expect("queue");
        let mut queue = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status").dispatch_queue;
        queue[1].ready_observed_at -= Duration::seconds(120);
        let oldest = queue[1].ready_observed_at;
        let attention = dispatch_queue_attention(&queue, &policy(60), None, queue[0].ready_observed_at).expect("stale");
        assert_eq!(attention.oldest_ready_observed_at, oldest);
        assert_eq!(attention.count, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn source_outage_preserves_aging_and_deduplicates_errors_then_recovers() {
        let (backend, issues, clock, reconciler) =
            harness(vec![issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open)], vec![], policy(60)).await;
        let projects = projects(&backend);
        reconciler.reconcile_once().await.expect("initial pass");
        clock.advance(Duration::seconds(120));
        reconciler.reconcile_once().await.expect("attention pass");
        let before = projects.get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        issues.failing_projects.lock().expect("failures").insert("widgets".into());
        assert_eq!(reconciler.reconcile_once().await.expect("outage").project_errors, 1);
        let failed = projects.get(NAMESPACE, "widgets").await.expect("project");
        let status = failed.status.as_ref().expect("status");
        assert_eq!(status.dispatch_queue, before.dispatch_queue);
        assert_eq!(status.dispatch_queue_attention, before.dispatch_queue_attention);
        assert!(status.dispatch_queue_error.is_some());
        clock.advance(Duration::seconds(120));
        reconciler.reconcile_once().await.expect("persistent outage");
        assert_eq!(projects.get(NAMESPACE, "widgets").await.expect("project").metadata.resource_version, failed.metadata.resource_version);
        issues.failing_projects.lock().expect("failures").clear();
        reconciler.reconcile_once().await.expect("recovery");
        let recovered = projects.get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        assert_eq!(recovered.dispatch_queue, before.dispatch_queue);
        assert_eq!(recovered.dispatch_queue_attention, before.dispatch_queue_attention);
        assert!(recovered.dispatch_queue_error.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn one_broken_project_does_not_starve_a_healthy_projects_queue() {
        let ready = issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open);
        let (backend, issues, _, reconciler) = harness(vec![ready], vec![], policy(300)).await;
        let widgets = projects(&backend).get(NAMESPACE, "widgets").await.expect("widgets project");
        projects(&backend)
            .create(NAMESPACE, &InputMeta::builder().name("broken".to_string()).build(), widgets.spec.clone())
            .await
            .expect("broken project");
        issues.failing_projects.lock().expect("failing projects lock").insert("broken".to_string());

        let outcome = reconciler.reconcile_once().await.expect("isolated pass");

        assert_eq!(outcome.project_errors, 1);
        assert_eq!(outcome.queued, 1);
        assert_eq!(
            projects(&backend).get(NAMESPACE, "widgets").await.expect("widgets project").status.expect("status").dispatch_queue.len(),
            1
        );
    }

    // Behaviour (#5339): the issues of a convoy that does not read are not known, so its own project
    // proposes nothing and says why; every other project's queue is kept.
    #[tokio::test(start_paused = true)]
    async fn an_unreadable_convoy_pauses_its_own_projects_dispatch_alone() {
        use flotilla_engine_convoys::{admitting::Uniqueness, convoy_map};
        use flotilla_schema::{Frozen, Timestamp};
        use flotilla_state_machines::{machines::convoy::AdmissionBytes, Ref};

        let ready = issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open);
        let (backend, _, clock, reconciler) = harness(vec![ready], vec![], policy(300)).await;
        let widgets = projects(&backend).get(NAMESPACE, "widgets").await.expect("widgets project");
        projects(&backend)
            .create(NAMESPACE, &InputMeta::builder().name("gadgets".to_string()).build(), widgets.spec.clone())
            .await
            .expect("another project");
        assert_eq!(reconciler.reconcile_once().await.expect("first pass").project_errors, 0);

        let spec = ConvoySpec::builder().workflow_ref("review-and-fix".into()).project_ref("widgets".into()).role("work".into()).build();
        let admitted = flotilla_engine_convoys_testkit::convoy("broken", spec, flotilla_engine_convoys_testkit::single_agent("coder"));
        let mut request = convoy_map::request(&admitted).expect("request");
        request.admission = Frozen::new(AdmissionBytes::new(vec![0xff, 0x00])).expect("freeze");
        let (convoys, now) = (backend.convoys.convoys(), Timestamp::from_datetime(&clock.now()));
        let launch = convoys.reserve("broken", now).expect("reserve");
        let rule = Uniqueness::of(&request);
        let mut wake = follow(&backend);
        convoys.world(|world| world.projects.put(&Ref::new(request.project.as_str()), ()));
        convoys.create_reserved(&launch, request, rule, now).expect("admit an undecodable document");
        wake.recv().await.expect("told of the launch");

        let outcome = reconciler.reconcile_once().await.expect("isolated pass");
        assert_eq!((outcome.project_errors, outcome.queued), (1, 1));
        let status = |name: &'static str| {
            let projects = projects(&backend);
            async move { projects.get(NAMESPACE, name).await.expect("project").status.expect("status") }
        };
        let error = status("widgets").await.dispatch_queue_error.expect("why it is paused");
        assert!(error.contains(&launch) && error.contains("does not decode"), "{error}");
        assert_eq!(status("gadgets").await.dispatch_queue_error, None);
    }

    #[tokio::test(start_paused = true)]
    async fn disabled_policy_clears_queue_immediately_without_observing_or_querying() {
        let (backend, issues, _, reconciler) =
            harness(vec![issue("2", &[READY_ISSUE_LABEL], None, IssueState::Open)], vec![], policy(60)).await;
        reconciler.reconcile_once().await.expect("enabled pass");
        let project_resolver = projects(&backend);
        let current = project_resolver.get(NAMESPACE, "widgets").await.expect("project");
        let mut spec = current.spec;
        spec.dispatch_policy.as_mut().expect("policy").enabled = false;
        project_resolver
            .update(NAMESPACE, &InputMeta::from(&current.metadata), &current.metadata.resource_version, spec)
            .await
            .expect("disable policy");
        let calls_before = *issues.ready_calls.lock().expect("ready calls lock");

        assert_eq!(reconciler.reconcile_once().await.expect("disabled pass"), ReconcilePass::default());
        assert_eq!(*issues.ready_calls.lock().expect("ready calls lock"), calls_before);
        let status = project_resolver.get(NAMESPACE, "widgets").await.expect("project").status.expect("status");
        assert!(status.dispatch_queue.is_empty());
        assert!(status.dispatch_queue_attention.is_none());
    }
    // Each predicate input is pinned independently so a missing gate cannot
    // hide behind another false conjunct in a generated combination.
    #[tokio::test(start_paused = true)]
    async fn every_predicate_input_has_an_independent_gate() {
        let mut candidates = (1..=14)
            .filter(|id| *id != 12)
            .map(|id| issue(&id.to_string(), &[READY_ISSUE_LABEL], None, IssueState::Open))
            .collect::<Vec<_>>();
        candidates.iter_mut().find(|issue| issue.reference.id == "2").expect("closed").state = IssueState::Closed;
        candidates.iter_mut().find(|issue| issue.reference.id == "3").expect("unlabelled").labels.clear();
        for (id, label) in [("4", "grilling"), ("5", "wayfinder:map"), ("6", "brainstorm")] {
            candidates.iter_mut().find(|issue| issue.reference.id == id).expect("ideation").labels.push(label.into());
        }
        candidates.iter_mut().find(|issue| issue.reference.id == "13").expect("body").body = Some("## Blocked by\n#12".into());
        let duplicates = candidates.iter().find(|issue| issue.reference.id == "1").expect("valid").clone();
        candidates.extend([duplicates.clone(), duplicates]);
        let (backend, issues, _, reconciler) =
            harness(candidates, vec![issue("12", &[], None, IssueState::Open), issue("15", &[], None, IssueState::Closed)], policy(60))
                .await;
        for (id, kind) in [("7", "Grill"), ("8", "Map"), ("9", "Brainstorm")] {
            issues.facts.lock().expect("facts").insert(
                IssueRef { source: source(), id: id.into() },
                DispatchIssueFacts { issue_type: Some(kind.into()), ..Default::default() },
            );
        }
        issues.facts.lock().expect("facts").insert(
            IssueRef { source: source(), id: "10".into() },
            DispatchIssueFacts { has_open_pull_request: true, ..Default::default() },
        );
        native_edge(&issues, "11", "12");
        native_edge(&issues, "14", "15");
        reconciler.reconcile_once().await.expect("pass");
        let queue = projects(&backend).get(NAMESPACE, "widgets").await.expect("project").status.expect("status").dispatch_queue;
        assert_eq!(queue.iter().map(|entry| entry.issue.id.as_str()).collect::<Vec<_>>(), ["1", "13", "14"]);
    }

    // Contract #2782: every required input independently gates readiness;
    // body prose cannot create a native dependency.
    #[hegel::test]
    fn predicate_inputs_are_conjunctive(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let open = tc.draw(gs::booleans());
        let ready_label = tc.draw(gs::booleans());
        let native_blocked = tc.draw(gs::booleans());
        let serving_pr = tc.draw(gs::booleans());
        let ideation = tc.draw(gs::integers::<usize>().min_value(0).max_value(7));
        let kinds =
            [None, Some("grill"), Some("map"), Some("brainstorm"), Some("Grilling"), Some("Map"), Some("Brainstorm"), Some("Mission")];
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let mut candidate = issue(
                "2",
                if ready_label { &[READY_ISSUE_LABEL] } else { &[] },
                Some("## Blocked by\nUnparseable old convention #99"),
                if open { IssueState::Open } else { IssueState::Closed },
            );
            if ideation > 0 && ideation < 4 {
                candidate.labels.push(kinds[ideation].expect("kind").into());
            }
            let reference = candidate.reference.clone();
            let (backend, issues, _, reconciler) =
                harness(vec![candidate], vec![issue("9", &[], None, IssueState::Open)], policy(300)).await;
            issues.facts.lock().expect("facts").insert(
                reference,
                DispatchIssueFacts {
                    issue_type: if ideation >= 4 { kinds[ideation].map(str::to_string) } else { None },
                    blockers: if native_blocked { vec![IssueRef { source: source(), id: "9".into() }] } else { vec![] },
                    has_open_pull_request: serving_pr,
                },
            );
            assert_eq!(
                reconciler.reconcile_once().await.expect("pass").queued,
                usize::from(open && ready_label && !native_blocked && !serving_pr && ideation == 0)
            );
            assert!(backend.convoys.listed().is_empty());
        });
    }

    /// A forge whose issue "1" carries the ready label once `ready` is set; its board and ready
    /// query both say so.
    #[derive(Default)]
    struct LabelForge {
        ready: std::sync::atomic::AtomicBool,
    }

    impl LabelForge {
        fn issue(&self, reference: IssueRef) -> Issue {
            let labels = if self.ready.load(std::sync::atomic::Ordering::SeqCst) { vec![READY_ISSUE_LABEL.to_string()] } else { vec![] };
            Issue::builder()
                .reference(reference)
                .title("Widget".into())
                .labels(labels)
                .state(IssueState::Open)
                .as_of(flotilla_resources::clock::now())
                .provider_name("test".into())
                .provider_display_name("Test".into())
                .build()
        }
    }

    #[async_trait]
    impl flotilla_issue_tracker::IssueProvider for LabelForge {
        fn supports(&self, _: &IssueSource) -> bool {
            true
        }
        fn board_includes_mission_fields(&self) -> bool {
            true
        }
        async fn query(
            &self,
            source: &IssueSource,
            _: &IssueQuery,
            _: u32,
            _: usize,
        ) -> Result<flotilla_protocol::issue_query::IssueResultPage, String> {
            let issue = self.issue(IssueRef { source: source.clone(), id: "1".into() });
            let items = if issue.labels.is_empty() { vec![] } else { vec![issue] };
            Ok(flotilla_protocol::issue_query::IssueResultPage { total: Some(items.len() as u32), items, has_more: false })
        }
        async fn fetch_by_id(&self, reference: &IssueRef) -> Result<Issue, String> {
            Ok(self.issue(reference.clone()))
        }
        async fn dispatch_facts(&self, _: &IssueRef) -> Result<DispatchIssueFacts, String> {
            Ok(DispatchIssueFacts::default())
        }
        async fn list_changed_since(&self, _: &IssueSource, _: &str, _: usize) -> Result<flotilla_protocol::IssueChangeset, String> {
            Ok(flotilla_protocol::IssueChangeset { updated: vec![], closed: vec![], has_more: false })
        }
        async fn open_in_browser(&self, _: &IssueRef) -> Result<(), String> {
            unreachable!("no browser")
        }
        async fn dispatch_board(&self, source: &IssueSource) -> Result<flotilla_protocol::DispatchBoardRepository, String> {
            let issue = self.issue(IssueRef { source: source.clone(), id: "1".into() });
            Ok(flotilla_protocol::DispatchBoardRepository {
                source: source.clone(),
                observed_at: flotilla_resources::clock::now(),
                age_seconds: 0,
                refresh_error: None,
                issues: vec![flotilla_protocol::DispatchBoardIssue::builder()
                    .id("1".into())
                    .title(issue.title)
                    .state(IssueState::Open)
                    .url("https://github.com/acme/widgets/issues/1".into())
                    .updated_at(String::new())
                    .labels(issue.labels)
                    .blocked_by(vec![])
                    .pull_requests(vec![])
                    .build()],
                pull_requests: vec![],
            })
        }
    }

    // The ready query is cached for a minute, and is read after the board. A board change marks
    // it out of date, so the pass the change wakes decides on the new label rather than the old one.
    #[tokio::test(start_paused = true)]
    async fn a_board_change_makes_the_pass_read_the_new_ready_label() {
        let temp = tempfile::tempdir().expect("config");
        std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"dispatch-wake-test\"\n").expect("daemon config");
        let clock = Arc::new(VirtualClock::new(flotilla_resources::clock::now()));
        let forge = Arc::new(LabelForge::default());
        let daemon = InProcessDaemon::new_with_resource_backend_and_clock(
            Vec::new(),
            Arc::new(flotilla_config::ConfigStore::with_base(temp.path())),
            flotilla_discovery_testkit::fake_discovery_with_provider_set(
                flotilla_discovery_testkit::FakeDiscoveryProviders::default().with_issue_tracker(forge.clone()),
            ),
            flotilla_protocol::HostName::new("test-host"),
            clock.clone(),
        )
        .await;
        // Composed with its engine, as the runtime composes a daemon.
        engine(&daemon);
        let surface = daemon.resource_reads();
        surface
            .keyed::<Project>()
            .create(
                NAMESPACE,
                &InputMeta::builder().name("widgets".to_string()).build(),
                ProjectSpec::builder()
                    .display_name("Widgets".to_string())
                    .issue_source_bindings(vec![flotilla_resources::IssueSourceBindingSpec::builder()
                        .source(source())
                        .alias("widgets".to_string())
                        .build()])
                    .dispatch_policy(DispatchPolicy::builder().stale_after_seconds(3600).build())
                    .build(),
            )
            .await
            .expect("project");
        let reconciler = DispatchReconciler::new(
            surface.listed(),
            daemon.node_id().clone(),
            NAMESPACE,
            Arc::new(DaemonDispatchIssueSource::new(Arc::clone(&daemon))) as Arc<dyn DispatchIssueSource>,
            daemon.lifecycle_reads(),
        );
        let mut changes = daemon.dispatch_board_changes();
        let queue = || async {
            surface.keyed::<Project>().get(NAMESPACE, "widgets").await.expect("project").status.expect("status").dispatch_queue
        };

        // The first pass enrols the source; its first observation is a change.
        reconciler.reconcile_once().await.expect("cold pass");
        changes.changed().await.expect("first board observation");
        clock.advance(Duration::seconds(10));
        reconciler.reconcile_once().await.expect("unready pass");
        assert!(queue().await.is_empty());

        // The label lands. The board's next refresh, a minute on, sees it while the ready query
        // read ten seconds after the board is still within its minute.
        forge.ready.store(true, std::sync::atomic::Ordering::SeqCst);
        clock.advance(Duration::seconds(50));
        tokio::time::advance(std::time::Duration::from_secs(60)).await;
        changes.changed().await.expect("board change");
        reconciler.reconcile_once().await.expect("woken pass");
        assert_eq!(queue().await.iter().map(|entry| entry.issue.id.as_str()).collect::<Vec<_>>(), vec!["1"]);
    }
}
