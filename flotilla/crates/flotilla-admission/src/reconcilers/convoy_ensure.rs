//! Standing-convoy reconciliation and its complete transaction guard.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex as StdMutex},
};

use crate::convoy_admission::PreparedConvoyAdmission;
use crate::convoy_ensure::ConvoyEnsureAdmission;
use crate::convoy_ensure::StandingConvoyBackingInspector;
use crate::homes::DefinitionHome;
use crate::ports::ConvoyTeardown;
use crate::standing::{self, Decision, Ending, HoldAttention, LaunchEnd, StandingHold, StandingReading, StandingRole};
use chrono::{DateTime, Utc};
use flotilla_charter::ops_entry::{
    materialized_workflow_name, ENSURED_FROM_ANNOTATION, ENSURE_PROVENANCE_ANNOTATION, MATERIALIZED_PROJECT_ANNOTATION,
    PRESENTS_AS_ANNOTATION, SOURCE_COMMIT_ANNOTATION, SOURCE_ENTRY_PATH_ANNOTATION, SOURCE_REPOSITORY_ANNOTATION,
};
use flotilla_protocol::{NodeId, PrincipalRef};
use flotilla_resources::attentions::{Attention, Attentions, Fact, OpenAttention, Sender, Subject};
use flotilla_resources::convoy::engine::{launch_of, standing_name, RelaunchCause};
use flotilla_resources::relaunches::{CrewLaunch, CrewLaunchState};
use flotilla_resources::standing_roles::{RunningValues, StandingRoles};
use flotilla_resources::unreadable;
use flotilla_resources::{
    ensure_roll_command, generation_changes, Clock, ControllerRetry, ControllerRetryDisposition, Convoy as ResourceConvoy, ConvoyEnsure,
    ConvoyEnsureSpec, ConvoyPhase, FulfilmentKind, Host as ResourceHost, Project, ReadResourceObject, Repository, ResourceError,
    ResourceObject, ResourceProvenance, WorkflowTemplate, LOCAL_RETRY_LIMIT,
};
use flotilla_store::{
    kind_ports::{KindKeyed, KindQueried},
    selected_definitions, CascadeSources, Followed, StoreQuery, WatchView,
};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tracing::{debug, warn};

/// The note a refused admission leaves: the only state a standing role's controller holds of its
/// own. It is in memory and resets when the controller restarts, which retries at once: a refusal
/// admitted no convoy, so nothing durable records it, and every host derives the rest of the
/// role's state from its convoy, its running values and their attention (#3108).
#[derive(Debug, Clone)]
struct EnsureAdmissionRetry {
    config_hash: String,
    dependency_hash: String,
    retry: ControllerRetry,
    failure: String,
    refused_at: DateTime<Utc>,
}

impl EnsureAdmissionRetry {
    /// Whether the refusals reached [`LOCAL_RETRY_LIMIT`]: the role then waits for an event.
    fn past_limit(&self) -> bool {
        self.retry.next_attempt_at().is_none()
    }
}

/// What a role past the refusal limit needs before it is admitted again.
const ADMISSION_REFUSED_NEEDS: &str = "a changed declaration or dependency, an acknowledgement, or reconcile-now";

/// The reason standing role `ensure`'s restart-limit hold gives its person: how many launches of
/// its crew failed in a row, what failed last, and the command that starts it again, `restart`.
fn restart_limit_reason(failures: u32, last_failure: Option<&str>, restart: &str) -> String {
    let last = last_failure.map(|failure| format!("; the last: {}", failure.trim_end())).unwrap_or_default();
    format!("ensured convoy's crew failed; {failures} consecutive launches failed{last}; once its cause is fixed, start it again with `{restart}`")
}

/// What a person runs to start held role `ensure` again: a roll relaunches the crew in its `open`
/// convoy, and with none open the role is admitted a new one.
fn restart_command(ensure: &str, open: bool) -> String {
    if open {
        ensure_roll_command(ensure)
    } else {
        format!("flotilla resource reconcile-now ConvoyEnsure {ensure}")
    }
}

fn record_ensure_admission_retry(
    retries: &mut HashMap<(String, String), EnsureAdmissionRetry>,
    key: (String, String),
    config_hash: String,
    dependency_hash: String,
    now: DateTime<Utc>,
    failure: String,
) -> (u32, Option<DateTime<Utc>>) {
    let previous = retries.get(&key).map(|entry| &entry.retry);
    let mut retry = ControllerRetry::retryable(previous, now, flotilla_resources::PROVISIONING_RETRY_BACKOFF);
    if retry.attempts >= LOCAL_RETRY_LIMIT {
        retry.disposition = ControllerRetryDisposition::Terminal { needs: ADMISSION_REFUSED_NEEDS.to_owned() };
    }
    let result = (retry.attempts, retry.next_attempt_at());
    retries.insert(key, EnsureAdmissionRetry { config_hash, dependency_hash, retry, failure, refused_at: now });
    result
}

#[derive(Clone, Copy)]
enum EnsureConvoyScope {
    Local,
    IncludingReplicas,
}

/// The standing role `ensure` declares, as its drift and refusal attentions name it.
fn standing_subject(ensure: &ResourceObject<ConvoyEnsure>) -> Subject {
    Subject::StandingRole { project: ensure.spec.project_ref.clone(), role: ensure.spec.role.clone() }
}

/// Whether a convoy has ended: a role whose convoy ended is admitted a new one.
fn ended(convoy: &ResourceObject<ResourceConvoy>) -> bool {
    convoy.status.as_ref().is_some_and(|status| status.phase.is_terminal())
}

/// The configuration that admitted standing convoy `convoy`, or a roll applied to it last, by its
/// hash; empty when its admission recorded none.
fn admitted_config(convoy: &ResourceObject<ResourceConvoy>) -> Result<String, String> {
    Ok(convoy.status.as_ref().and_then(|status| status.ensure_admission.as_ref()).map(ensure_config_hash).transpose()?.unwrap_or_default())
}

/// Whether a work of open standing convoy `convoy` failed, as its view reads it: its current crew
/// launch's vessel failed, and waits for the role to relaunch it (#4957).
fn crew_failed(convoy: &ResourceObject<ResourceConvoy>) -> bool {
    convoy.status.as_ref().is_some_and(|status| status.work.values().any(|work| work.phase == flotilla_resources::WorkPhase::Failed))
}

/// An ended convoy's end as [`standing::fold`] reads it: admitted at its creation under the
/// configuration its admission recorded, and ended as its phase says, at its finish (its admission
/// when none was recorded). `None` while it runs.
pub fn convoy_end(convoy: &ResourceObject<ResourceConvoy>) -> Result<Option<LaunchEnd>, String> {
    let Some(status) = convoy.status.as_ref() else { return Ok(None) };
    let ending = match status.phase {
        ConvoyPhase::Failed => Ending::Failed,
        ConvoyPhase::Abandoned => Ending::Operator,
        ConvoyPhase::Landed => Ending::Delivered,
        _ => return Ok(None),
    };
    let admitted_at = convoy.metadata.creation_timestamp;
    Ok(Some(LaunchEnd {
        launch: convoy.metadata.name.clone(),
        number: Some(convoy.spec.generation),
        config: admitted_config(convoy)?,
        admitted_at,
        ending,
        finished_at: status.finished_at.unwrap_or(admitted_at),
        reason: status.message.clone(),
    }))
}

/// The ends of `launches`, standing convoy `convoy`'s crew launches, that failed, as
/// [`standing::fold`] reads them, by when they ended.
fn failed_launches(convoy: &ResourceObject<ResourceConvoy>, launches: &[CrewLaunch]) -> Result<Vec<LaunchEnd>, String> {
    let config = admitted_config(convoy)?;
    let mut ends: Vec<LaunchEnd> = launches
        .iter()
        .filter_map(|launch| match &launch.state {
            CrewLaunchState::Failed { vessel, requested_at, ended_at, reason } => Some(LaunchEnd {
                launch: vessel.clone(),
                number: None,
                config: config.clone(),
                admitted_at: *requested_at,
                ending: Ending::Failed,
                finished_at: *ended_at,
                reason: Some(format!("{}: {reason}", flotilla_resources::relaunches::launch_name(&launch.work, launch.number))),
            }),
            CrewLaunchState::Running => None,
        })
        .collect();
    ends.sort_by(|a, b| (a.finished_at, &a.launch).cmp(&(b.finished_at, &b.launch)));
    Ok(ends)
}

fn ensure_config_hash(spec: &ConvoyEnsureSpec) -> Result<String, String> {
    let encoded = serde_json::to_vec(spec).map_err(|error| format!("serialize ensure config: {error}"))?;
    Ok(format!("{:x}", Sha256::digest(encoded)))
}

/// What standing-convoy reconciliation reads: each record by its key or a declared query, and the
/// declared ensures whole only through the view a full pass follows them by.
#[derive(Clone)]
pub struct EnsureReads {
    /// The declared ensures by name.
    pub ensures: Arc<dyn KindQueried<ConvoyEnsure>>,
    /// The declared ensures a full pass visits.
    pub declared: Followed<ConvoyEnsure>,
    /// The projects; a project's home is judged from every home's copy of it.
    pub projects: Arc<dyn KindQueried<Project>>,
    pub repositories: Arc<dyn KindKeyed<Repository>>,
    pub workflows: Arc<dyn KindKeyed<WorkflowTemplate>>,
    pub fulfilment_kinds: Arc<dyn KindKeyed<FulfilmentKind>>,
    /// A placement's host reference resolves by a Host's name, else its display name.
    pub hosts: Arc<dyn KindQueried<ResourceHost>>,
    /// A role's convoys, selected through the launch index.
    pub convoys: Arc<dyn KindQueried<ResourceConvoy>>,
    /// The cascade a role's workflow resolves through.
    pub cascade: CascadeSources,
    /// How far the views these reads are answered from have reached.
    pub reached: Arc<dyn flotilla_resources::reached::Reached>,
}

/// The ensures a pass visits: every declared one, or those a change named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnsureSelection {
    Every,
    Named(BTreeSet<String>),
}

impl EnsureSelection {
    /// The ensures either selection visits.
    pub fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Named(mut named), Self::Named(other)) => {
                named.extend(other);
                Self::Named(named)
            }
            _ => Self::Every,
        }
    }
}

/// Owns standing-convoy retries and serializes periodic, explicit and roll passes.
#[derive(bon::Builder)]
pub struct EnsureReconciler {
    reads: EnsureReads,
    attentions: Arc<dyn Attentions>,
    /// This home, which admits the standing roles of the projects homed here.
    home: NodeId,
    teardown: Arc<dyn ConvoyTeardown>,
    clock: Arc<dyn Clock>,
    #[builder(skip)]
    ensure_admission_retries: Mutex<HashMap<(String, String), EnsureAdmissionRetry>>,
    /// Keep periodic and explicit ensure passes in one transaction, including
    /// status reads, backing inspection, admission, and status publication.
    #[builder(skip)]
    ensure_reconciliation: Mutex<()>,
    /// Per namespace, the time each ensure's last pass deferred it to.
    #[builder(skip)]
    next_due: StdMutex<HashMap<String, BTreeMap<String, DateTime<Utc>>>>,
    /// Per namespace, the declared ensures as a full pass reads them.
    #[builder(skip)]
    declared: Mutex<HashMap<String, Arc<WatchView<ConvoyEnsure>>>>,
    /// The daemon's ManifestRoots (#3824 layer 2c).
    manifest_roots: Arc<dyn flotilla_resources::manifest_roots::ManifestRoots>,
    /// Each standing role's running values, which this home's passes fold its launches' ends into.
    standing_roles: Arc<dyn StandingRoles>,
    /// The convoys its passes admitted or relaunched: each pass reads at least that far.
    #[builder(skip)]
    written: flotilla_schema::reads::Written,
}

impl EnsureReconciler {
    fn pass<'a>(&'a self, admission: &'a dyn ConvoyEnsureAdmission) -> EnsurePass<'a> {
        EnsurePass::builder()
            .attentions(Arc::clone(&self.attentions))
            .teardown(&self.teardown)
            .reads(&self.reads)
            .home(&self.home)
            .manifest_roots(Arc::clone(&self.manifest_roots))
            .standing_roles(&*self.standing_roles)
            .clock(&self.clock)
            .ensure_admission_retries(&self.ensure_admission_retries)
            .ensure_reconciliation(&self.ensure_reconciliation)
            .next_due(&self.next_due)
            .declared(&self.declared)
            .admission(admission)
            .written(&self.written)
            .build()
    }
}
impl EnsureReconciler {
    // Test entry point for the integration controller used by orchestration-testkit.
    #[doc(hidden)]
    pub async fn ensure_admission_dependency_hash(
        &self,
        admission: &dyn ConvoyEnsureAdmission,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
    ) -> Result<String, String> {
        self.pass(admission).ensure_admission_dependency_hash(namespace, ensure).await
    }
    // Test entry point for the integration controller used by orchestration-testkit.
    #[doc(hidden)]
    pub async fn start_ensured_convoy(
        &self,
        admission: &dyn ConvoyEnsureAdmission,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
    ) -> Result<String, String> {
        self.pass(admission).start_ensured_convoy(namespace, ensure).await
    }
}
#[derive(bon::Builder)]
struct EnsurePass<'a> {
    attentions: Arc<dyn Attentions>,
    teardown: &'a Arc<dyn ConvoyTeardown>,
    reads: &'a EnsureReads,
    home: &'a NodeId,
    manifest_roots: Arc<dyn flotilla_resources::manifest_roots::ManifestRoots>,
    standing_roles: &'a dyn StandingRoles,
    clock: &'a Arc<dyn Clock>,
    ensure_admission_retries: &'a Mutex<HashMap<(String, String), EnsureAdmissionRetry>>,
    ensure_reconciliation: &'a Mutex<()>,
    next_due: &'a StdMutex<HashMap<String, BTreeMap<String, DateTime<Utc>>>>,
    declared: &'a Mutex<HashMap<String, Arc<WatchView<ConvoyEnsure>>>>,
    admission: &'a dyn ConvoyEnsureAdmission,
    written: &'a flotilla_schema::reads::Written,
}

/// The controller's entry points; `admission` is the composition root's admission each pass uses.
impl EnsureReconciler {
    pub async fn active_ensured_convoys(
        &self,
        admission: &dyn ConvoyEnsureAdmission,
        namespace: &str,
        name: &str,
    ) -> Result<Vec<ReadResourceObject<ResourceConvoy>>, String> {
        self.pass(admission).active_ensured_convoys(namespace, name, EnsureConvoyScope::IncludingReplicas).await
    }
    pub async fn reconcile_convoy_ensures(
        &self,
        admission: &dyn ConvoyEnsureAdmission,
        namespace: &str,
        selection: EnsureSelection,
        backing_inspector: &dyn StandingConvoyBackingInspector,
    ) -> Result<Vec<String>, String> {
        self.pass(admission).reconcile_convoy_ensures(namespace, selection, backing_inspector).await
    }
    pub async fn reconcile_convoy_ensure_now(
        &self,
        admission: &dyn ConvoyEnsureAdmission,
        namespace: &str,
        name: &str,
        backing_inspector: &dyn StandingConvoyBackingInspector,
    ) -> Result<String, String> {
        self.pass(admission).reconcile_convoy_ensure_now(namespace, name, backing_inspector).await
    }
    pub async fn roll_convoy_ensure(&self, admission: &dyn ConvoyEnsureAdmission, namespace: &str, name: &str) -> Result<String, String> {
        self.pass(admission).roll_convoy_ensure(namespace, name).await
    }
    pub fn next_due(&self, namespace: &str) -> Option<DateTime<Utc>> {
        self.next_due.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(namespace)?.values().min().copied()
    }
    pub fn due_by(&self, namespace: &str, at: DateTime<Utc>) -> BTreeSet<String> {
        let due = self.next_due.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        due.get(namespace).into_iter().flatten().filter(|(_, due)| **due <= at).map(|(name, _)| name.clone()).collect()
    }
    pub async fn standing_role(&self, namespace: &str, project: &str, role: &str) -> Result<Option<StandingRole>, String> {
        let declaring = StoreQuery {
            fields: BTreeMap::from([("spec.project_ref".into(), project.to_owned()), ("spec.role".into(), role.to_owned())]),
            ..Default::default()
        };
        let ensures = selected_definitions(&*self.reads.ensures, namespace, declaring).await.map_err(|e| e.to_string())?;
        let Some(ensure) = ensures.into_iter().next() else {
            let unread = self.reads.ensures.unreadable().await.map_err(|error| error.to_string())?;
            unreadable::none(unread.into_iter().filter(|ensure| ensure.may_hold("project", project) && ensure.may_hold("role", role)))?;
            return Ok(None);
        };
        self.role_of(namespace, &ensure).await.map(Some)
    }
}

impl EnsureReconciler {
    /// The standing role `ensure` declares, as every host reads it.
    async fn role_of(&self, namespace: &str, ensure: &ResourceObject<ConvoyEnsure>) -> Result<StandingRole, String> {
        let attentions = &self.attentions;
        // Every host reads the role from its convoy at any home and its admitting home's values;
        // an ended convoy's end not folded in yet reads as folded.
        let convoy = role_convoy(&*self.reads.convoys, namespace, ensure, true).await?;
        let mut values = self.standing_roles.get(&ensure.metadata.name).await?.unwrap_or_default();
        if let Some(end) = convoy.as_ref().map(convoy_end).transpose()?.flatten() {
            values = standing::fold(&values, &end);
        }
        let now = self.clock.now();
        let subject = convoy.as_ref().map(|convoy| convoy.metadata.name.as_str());
        let (reading, attention, _) = standing_reading(&**attentions, namespace, ensure, subject, false, &values, now, false).await?;
        let open = convoy.as_ref().filter(|convoy| !ended(convoy));
        // An open convoy's crew runs unless it failed since the convoy was admitted, its relaunch
        // backing off or held: strikes of an earlier convoy hold no convoy admitted after them, and
        // a hold always raises its attention, so a resumed one, whose hold was cleared, runs.
        let admitted_since =
            |convoy: &ResourceObject<ResourceConvoy>| values.backoff_from.is_none_or(|struck| convoy.metadata.creation_timestamp >= struck);
        let decision = match (open, reading.decision) {
            (Some(convoy), _) if !crew_failed(convoy) && admitted_since(convoy) => Decision::Running,
            (Some(_), Decision::Admit) => Decision::Running,
            (Some(_), Decision::Held { .. }) if !attention.open => Decision::Running,
            (_, decision) => decision,
        };
        let hold = match decision {
            Decision::Held { .. } => Some(StandingHold::RestartLimit),
            _ if open.is_none() && attention.open => Some(StandingHold::BackingUnverified),
            _ => None,
        };
        // Only the host that admits the role holds a refusal note.
        let note = self.ensure_admission_retries.lock().await.get(&(namespace.to_owned(), ensure.metadata.name.clone())).cloned();
        let next_attempt = match decision {
            Decision::BackOff { until } => Some(until),
            _ => note.as_ref().and_then(|note| note.retry.next_attempt_at()),
        };
        let backing = match (hold, subject) {
            (Some(StandingHold::BackingUnverified), Some(convoy)) => attentions
                .open(namespace, Some(Sender::Standing), Some(&Subject::convoy(convoy.to_owned())))
                .await?
                .into_iter()
                .next()
                .map(|open| open.reason),
            _ => None,
        };
        let drift = match open {
            Some(convoy) => ensure_drift(&self.reads, namespace, ensure, convoy).await?,
            None => Vec::new(),
        };
        let drift = (!drift.is_empty()).then(|| format!("ConfigDrift: {}", drift.join("; ")));
        let last_failure = declaration_refused(&*self.reads.projects, namespace, ensure)
            .await?
            .map(|refused| format!("DeclarationRefused: {refused}"))
            .or(drift)
            .or_else(|| {
                matches!(hold, Some(StandingHold::RestartLimit)).then(|| {
                    let restart = restart_command(&ensure.metadata.name, open.is_some());
                    restart_limit_reason(reading.strikes, values.last_failure.as_deref(), &restart)
                })
            })
            .or(backing)
            .or_else(|| matches!(decision, Decision::BackOff { .. }).then(|| TERMINAL_FAILURE.to_owned()))
            .or_else(|| note.map(|note| note.failure));
        Ok(StandingRole {
            convoy: open.map(|convoy| convoy.metadata.name.clone()).or_else(|| hold.and(subject.map(str::to_owned))),
            hold,
            strikes: reading.strikes,
            next_attempt,
            last_failure,
        })
    }
}

/// What a standing role says of itself while its failed crew's relaunch backs off.
const TERMINAL_FAILURE: &str = "ensured convoy's crew failed";

impl EnsurePass<'_> {
    /// Records that `ensure` deferred its work until `at`; the pass's caller wakes it then.
    fn due_at(&self, namespace: &str, ensure: &ResourceObject<ConvoyEnsure>, at: DateTime<Utc>) {
        let mut due = self.next_due.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let earliest = due.entry(namespace.to_owned()).or_default().entry(ensure.metadata.name.clone()).or_insert(at);
        *earliest = (*earliest).min(at);
    }

    /// The declared ensures, as the view a full pass follows them by holds them; the view starts
    /// at the first full pass in `namespace`.
    async fn declared_ensures(&self, namespace: &str) -> Result<Vec<ResourceObject<ConvoyEnsure>>, String> {
        let view = {
            let mut views = self.declared.lock().await;
            match views.get(namespace) {
                Some(view) => Arc::clone(view),
                None => {
                    let view = Arc::new(self.reads.declared.view(namespace, self.home.clone()).await.map_err(|e| e.to_string())?);
                    views.insert(namespace.to_owned(), Arc::clone(&view));
                    view
                }
            }
        };
        view.definitions().await.map_err(|e| e.to_string())
    }

    /// Whether this home is project `project`'s home, which alone admits its convoys.
    async fn is_project_home(&self, namespace: &str, project: &str) -> Result<bool, String> {
        Ok(match crate::homes::project_home(&*self.reads.projects, &*self.manifest_roots, namespace, project, self.home).await? {
            // With no copy of the project here, the parent check reports the orphan.
            DefinitionHome::Unheld => true,
            DefinitionHome::Undecided(_) => false,
            DefinitionHome::At(home) => home == *self.home,
        })
    }

    pub async fn reconcile_convoy_ensures(
        &self,
        namespace: &str,
        selection: EnsureSelection,
        backing_inspector: &dyn StandingConvoyBackingInspector,
    ) -> Result<Vec<String>, String> {
        let _reconciliation = self.ensure_reconciliation.lock().await;
        self.reads.reached.at_least(&self.written.tokens()).await;
        let ensures = match &selection {
            EnsureSelection::Every => {
                // Each full pass tells afresh when it next owes work.
                self.next_due.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(namespace);
                let ensures = self.declared_ensures(namespace).await?;
                let ensure_names = ensures.iter().map(|ensure| ensure.metadata.name.clone()).collect::<HashSet<_>>();
                self.ensure_admission_retries
                    .lock()
                    .await
                    .retain(|(retry_namespace, retry_name), _| retry_namespace != namespace || ensure_names.contains(retry_name));
                ensures
            }
            EnsureSelection::Named(names) => {
                let mut ensures = Vec::new();
                for name in names {
                    // Each ensure visited tells afresh when it next owes work.
                    if let Some(due) = self.next_due.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(namespace) {
                        due.remove(name);
                    }
                    match self.reads.ensures.get(namespace, name).await {
                        Ok(ensure) => ensures.push(ensure),
                        Err(ResourceError::NotFound { .. }) => {
                            self.ensure_admission_retries.lock().await.remove(&(namespace.to_owned(), name.clone()));
                        }
                        Err(error) => return Err(format!("ConvoyEnsure/{name}: {error}")),
                    }
                }
                ensures
            }
        };
        let mut changes = Vec::new();
        let mut errors = Vec::new();
        for ensure in ensures {
            // Every home retires its own convoys another home's earlier one supersedes, the
            // project's home or not: two homes may each have admitted one (#4861).
            match self.retire_superseded_generations(namespace, &ensure).await {
                Ok(Some(change)) => changes.push(change),
                Ok(None) => {}
                Err(error) => errors.push(format!("ConvoyEnsure/{}: {error}", ensure.metadata.name)),
            }
            // The project's home admits every convoy of its project, its standing roles' included.
            match self.is_project_home(namespace, &ensure.spec.project_ref).await {
                Ok(true) => {}
                Ok(false) => {
                    debug!(ensure = %ensure.metadata.name, "skipping standing convoy ensure away from its project's home");
                    continue;
                }
                Err(error) => {
                    errors.push(format!("ConvoyEnsure/{}: could not resolve its project's home: {error}", ensure.metadata.name));
                    continue;
                }
            }
            match self.reads.projects.get(namespace, &ensure.spec.project_ref).await {
                Ok(project) if project.metadata.deletion_timestamp.is_none() => {}
                Ok(_) | Err(ResourceError::NotFound { .. }) => {
                    errors.push(format!("ConvoyEnsure/{}: parent Project/{} is absent", ensure.metadata.name, ensure.spec.project_ref));
                    continue;
                }
                Err(error) => {
                    errors.push(format!(
                        "ConvoyEnsure/{}: could not resolve Project/{}: {error}",
                        ensure.metadata.name, ensure.spec.project_ref
                    ));
                    continue;
                }
            }
            match self.reconcile_convoy_ensure(namespace, &ensure, backing_inspector, false).await {
                Ok(Some(change)) => changes.push(change),
                Ok(None) => {}
                Err(error) => errors.push(format!("ConvoyEnsure/{}: {error}", ensure.metadata.name)),
            }
        }
        if errors.is_empty() {
            Ok(changes)
        } else if changes.is_empty() {
            Err(errors.join("; "))
        } else {
            Err(format!("{}; successful changes: {}", errors.join("; "), changes.join(", ")))
        }
    }

    /// A standing role holds at most one open convoy (#4861, #4957), but two homes may each admit
    /// one before either reads the other's: a home that admits from a stale view of the project's
    /// home, or rolls while another admits. Every home orders the role's open convoys alike,
    /// by creation and then record name, and the earliest holds the role; each home abandons its
    /// own later ones. One still Pending cannot be abandoned yet; its next phase wakes this pass.
    async fn retire_superseded_generations(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
    ) -> Result<Option<String>, String> {
        let live = self.active_ensured_convoys(namespace, &ensure.metadata.name, EnsureConvoyScope::IncludingReplicas).await?;
        // Two homes number their launches apart, so two of them may share a name: a convoy is
        // its home's record of the name.
        let key = |source: &ReadResourceObject<ResourceConvoy>| {
            let home = match &source.provenance {
                ResourceProvenance::Local => self.home.as_str().to_owned(),
                ResourceProvenance::Replica { origin_root, .. } => origin_root.as_str().to_owned(),
            };
            (source.object.metadata.creation_timestamp, home, source.object.metadata.name.clone())
        };
        let Some(holder) = live.iter().map(key).min() else { return Ok(None) };
        let superseded = live
            .iter()
            .filter(|source| matches!(source.provenance, ResourceProvenance::Local) && key(source) != holder)
            .filter(|source| source.object.status.as_ref().is_some_and(|status| status.phase != ConvoyPhase::Pending))
            .map(|source| source.object.metadata.name.clone())
            .collect::<BTreeSet<_>>();
        if superseded.is_empty() {
            return Ok(None);
        }
        let (_, home, holder) = holder;
        let reason =
            format!("standing role {}@{} is held by its earlier convoy {holder} at {home}", ensure.spec.role, ensure.spec.project_ref);
        for convoy in &superseded {
            warn!(ensure = %ensure.metadata.name, %convoy, %holder, %home, "abandoning a superseded standing convoy");
            self.teardown.abandon(namespace, convoy, &reason, Some(&PrincipalRef::implicit_for_namespace(namespace))).await?;
        }
        let superseded = superseded.into_iter().collect::<Vec<_>>().join(", ");
        Ok(Some(format!("ConvoyEnsure/{} retired superseded convoy {superseded}", ensure.metadata.name)))
    }

    /// Drive one ensure's admission synchronously, past its backoff. Below the refusal limit
    /// that resets its retry budget; past it, a refusal waits for the next event again.
    pub async fn reconcile_convoy_ensure_now(
        &self,
        namespace: &str,
        name: &str,
        backing_inspector: &dyn StandingConvoyBackingInspector,
    ) -> Result<String, String> {
        let _reconciliation = self.ensure_reconciliation.lock().await;
        self.reads.reached.at_least(&self.written.tokens()).await;
        let ensure = self.reads.ensures.get(namespace, name).await.map_err(|error| error.to_string())?;
        self.reconcile_convoy_ensure(namespace, &ensure, backing_inspector, true)
            .await
            .map(|change| change.unwrap_or_else(|| format!("ConvoyEnsure/{name} is already reconciled")))
    }

    async fn active_ensured_convoys(
        &self,
        namespace: &str,
        name: &str,
        scope: EnsureConvoyScope,
    ) -> Result<Vec<ReadResourceObject<ResourceConvoy>>, String> {
        let ensure = match self.reads.ensures.get(namespace, name).await {
            Ok(ensure) => ensure,
            Err(ResourceError::NotFound { .. }) => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        let mut query = flotilla_store::live_convoys_query();
        query.include_replicas = matches!(scope, EnsureConvoyScope::IncludingReplicas);
        let rows = ensured_rows(&*self.reads.convoys, namespace, &ensure, query).await?;
        // Two homes' launches may share a name (#4861): an ended one read with a live namesake's
        // index entry is no open convoy.
        Ok(rows.into_iter().filter(|row| !ended(&row.object)).collect())
    }

    /// Applies a drifted declaration to the role's convoy in place (#4957): admission is prepared
    /// from the declaration now, written under the convoy's own name, and its crew relaunched under
    /// it. A declaration admission refuses leaves the convoy and its crew as they were.
    /// A crew whose launch failed is relaunched whether or not the declaration drifted, waiting out
    /// no backoff or hold, and its strikes start again from none: the operator decided to.
    pub async fn roll_convoy_ensure(&self, namespace: &str, name: &str) -> Result<String, String> {
        let _reconciliation = self.ensure_reconciliation.lock().await;
        self.reads.reached.at_least(&self.written.tokens()).await;
        let ensure = self.reads.ensures.get(namespace, name).await.map_err(|error| error.to_string())?;
        if self.declaration_refused(namespace, &ensure).await?.is_some() {
            return Err(format!("ConvoyEnsure/{name} has a refused declaration; refresh successfully before rolling"));
        }
        let convoy = role_convoy(&*self.reads.convoys, namespace, &ensure, false)
            .await?
            .filter(|convoy| !ended(convoy))
            .ok_or_else(|| format!("ConvoyEnsure/{name} has no running convoy on this host"))?;
        self.observe_ensure_config_drift(namespace, &ensure, &convoy).await?;
        // A declaration still naming repositories its Project left would be admitted onto them
        // (#4847): its operational entries must be materialized again first.
        let stale = membership_drift(self.reads, namespace, &ensure).await?;
        if !stale.is_empty() {
            return Err(format!(
                "ConvoyEnsure/{name} {}; refresh project {} so its operational entries move onto its repositories, then roll",
                stale.join("; "),
                ensure.spec.project_ref
            ));
        }
        let launches = self.admission.crew_launches(&convoy).await?;
        let failed = failed_launches(&convoy, &launches)?;
        if failed.is_empty() && generation_changes(&ensure.spec, &convoy).is_empty() {
            return Ok(format!("ConvoyEnsure/{name} has no configuration drift"));
        }
        let (ensure, admission) = self.admission.prepare(namespace, &ensure).await?;
        let mut changes = generation_changes(&ensure.spec, &convoy);
        changes.extend(failed.last().map(|end| format!("start again after {}", end.reason.as_deref().unwrap_or(TERMINAL_FAILURE))));
        if changes.is_empty() {
            return Ok(format!("ConvoyEnsure/{name} has no configuration drift"));
        }
        let changes = changes.join("; ");
        let annotations = ensured_annotations(&ensure)?;
        let launches = self
            .written
            .collecting(self.admission.roll(namespace, &ensure, &convoy.metadata.name, admission, annotations, &changes))
            .await?;
        self.ensure_admission_retries.lock().await.remove(&(namespace.to_string(), name.to_string()));
        if !failed.is_empty() {
            // Folded first, so no later pass counts these ends into the new run.
            let stored = self.standing_roles.get(name).await?.unwrap_or_default();
            let values = failed.iter().fold(stored, |values, end| standing::fold(&values, end));
            self.standing_roles.put(name, &standing::acknowledge(&values)).await?;
            self.clear_ensure_attention(namespace, &ensure).await?;
        }
        self.reads.reached.at_least(&self.written.tokens()).await;
        let rolled = self.reads.convoys.get(namespace, &convoy.metadata.name).await.map_err(|error| error.to_string())?;
        self.observe_ensure_config_drift(namespace, &ensure, &rolled).await?;
        Ok(format!("ConvoyEnsure/{name} relaunched convoy {} in place as launch {}: {changes}", convoy.metadata.name, launches.join(", ")))
    }

    /// Adopts the open ad hoc convoy homed here at `ensure`'s address, its project and role, as the
    /// role's convoy (#4958): admission is prepared from the declaration and written under the
    /// convoy's own name, as a roll is, so it carries the ensure and its provenance from then on
    /// and its crew is relaunched under it. None when no such convoy is open here.
    async fn adopt_ad_hoc_convoy(&self, namespace: &str, ensure: &ResourceObject<ConvoyEnsure>) -> Result<Option<String>, String> {
        let query = StoreQuery {
            labels: BTreeMap::from([
                (flotilla_resources::labels::PROJECT_LABEL.to_owned(), ensure.spec.project_ref.clone()),
                (flotilla_resources::labels::ROLE_LABEL.to_owned(), ensure.spec.role.clone()),
            ]),
            include_replicas: false,
            ..flotilla_store::live_convoys_query()
        };
        let rows = self.reads.convoys.query(namespace, &query).await.map_err(|error| error.to_string())?;
        let Some(convoy) = rows
            .into_iter()
            .map(|source| source.object)
            .filter(|convoy| !ended(convoy) && !flotilla_resources::convoy::reconcile::is_standing(convoy))
            .min_by_key(|convoy| (convoy.metadata.creation_timestamp, convoy.metadata.name.clone()))
        else {
            return Ok(None);
        };
        let name = &ensure.metadata.name;
        if let Some(refused) = self.declaration_refused(namespace, ensure).await? {
            return Err(format!("ConvoyEnsure/{name} cannot adopt convoy {}: {refused}", convoy.metadata.name));
        }
        let (ensure, admission) = self.admission.prepare(namespace, ensure).await?;
        let annotations = ensured_annotations(&ensure)?;
        let reason = format!("adopted by ConvoyEnsure/{name}");
        let launches = self
            .written
            .collecting(self.admission.roll(namespace, &ensure, &convoy.metadata.name, admission, annotations, &reason))
            .await?;
        self.reads.reached.at_least(&self.written.tokens()).await;
        let adopted = self.reads.convoys.get(namespace, &convoy.metadata.name).await.map_err(|error| error.to_string())?;
        self.observe_ensure_config_drift(namespace, &ensure, &adopted).await?;
        tracing::info!(ensure = %name, convoy = %convoy.metadata.name, "standing role adopted its ad hoc convoy");
        Ok(Some(format!("ConvoyEnsure/{name} adopted convoy {} as launch {}", convoy.metadata.name, launches.join(", "))))
    }

    /// Fingerprint the named resources consulted by standing-convoy admission.
    /// A changed fingerprint invalidates a read-only refusal's deadline so the
    /// next reconciliation pass can retry immediately.
    async fn ensure_admission_dependency_hash(&self, namespace: &str, ensure: &ResourceObject<ConvoyEnsure>) -> Result<String, String> {
        let mut versions = BTreeMap::new();
        let project = match self.reads.projects.get_read(namespace, &ensure.spec.project_ref).await {
            Ok(project) => {
                versions.insert(format!("Project/{}", ensure.spec.project_ref), project.object.metadata.resource_version.clone());
                Some(project.object)
            }
            Err(error) => {
                versions.insert(format!("Project/{}", ensure.spec.project_ref), format!("absent:{error}"));
                None
            }
        };
        if let Some(project) = project {
            for repository in &project.spec.repositories {
                let name = repository.repo.to_string();
                let mut found = false;
                for source in self.reads.repositories.get_all(namespace, &name).await.map_err(|error| error.to_string())? {
                    let provenance = match &source.provenance {
                        ResourceProvenance::Local => "local".to_string(),
                        ResourceProvenance::Replica { origin_root, .. } => format!("replica:{origin_root}"),
                    };
                    versions.insert(format!("Repository/{name}/{provenance}"), source.object.metadata.resource_version.clone());
                    found = true;
                }
                if !found {
                    versions.insert(format!("Repository/{name}"), "absent".to_string());
                }
            }
        }
        let cascade = match self.reads.projects.get(namespace, &ensure.spec.project_ref).await {
            Ok(project) => match self.reads.cascade.cascade(namespace, &ensure.spec.project_ref, &project.spec).await {
                Ok(cascade) => {
                    versions.insert("RoleCascade".into(), serde_json::to_string(&cascade).map_err(|error| error.to_string())?);
                    Some(cascade)
                }
                Err(error) => {
                    versions.insert("RoleCascade".into(), format!("refused:{error}"));
                    None
                }
            },
            Err(_) => None,
        };
        let workflow_ref = ensure_workflow_ref(ensure, cascade.as_ref());
        let mut workflow_names =
            BTreeSet::from([materialized_workflow_name(&ensure.spec.project_ref, workflow_ref), workflow_ref.to_string()]);
        if let Some(cascade) = &cascade {
            workflow_names.extend(cascade.project_chain.iter().map(|owner| materialized_workflow_name(owner, workflow_ref)));
        }
        for name in workflow_names {
            let version = self
                .reads
                .workflows
                .get(namespace, &name)
                .await
                .map(|workflow| workflow.metadata.resource_version)
                .unwrap_or_else(|error| format!("absent:{error}"));
            versions.insert(format!("WorkflowTemplate/{name}"), version);
        }
        if let Some(name) = &ensure.spec.placement_policy {
            match self.reads.fulfilment_kinds.get_read(namespace, name).await {
                Ok(kind) => {
                    versions.insert(format!("FulfilmentKind/{name}"), kind.object.metadata.resource_version.clone());
                    // The harnesses the placement's host publishes for it, as admission reads
                    // them: an adapter refusal ends once they change, and no other host
                    // observation resets the refusals.
                    let adapters =
                        match crate::convoy_admission::placement_agent_adapters(&*self.reads.hosts, namespace, &kind.object, false).await {
                            Ok((adapters, detail)) => format!("{adapters:?} ({detail})"),
                            Err(refused) => format!("refused:{refused}"),
                        };
                    versions.insert(format!("PlacementAdapters/{name}"), adapters);
                }
                Err(error) => {
                    versions.insert(format!("FulfilmentKind/{name}"), format!("absent:{error}"));
                }
            }
        }
        let encoded = serde_json::to_vec(&versions).map_err(|error| format!("serialize ensure admission dependencies: {error}"))?;
        Ok(format!("{:x}", Sha256::digest(encoded)))
    }

    async fn reconcile_convoy_ensure(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        backing_inspector: &dyn StandingConvoyBackingInspector,
        force_now: bool,
    ) -> Result<Option<String>, String> {
        let now = self.clock.now();
        let config_hash = ensure_config_hash(&ensure.spec)?;
        let convoy = role_convoy(&*self.reads.convoys, namespace, ensure, false).await?;
        // A role keeps its one convoy (#4957): its crew is relaunched in it.
        if let Some(convoy) = convoy.as_ref().filter(|convoy| !ended(convoy)) {
            self.observe_ensure_config_drift(namespace, ensure, convoy).await?;
            return self.keep_crew_running(namespace, ensure, convoy, now, force_now).await;
        }
        // An open convoy at another home holds the role: none is admitted beside it (#4861), as
        // when the project's home moved here from the home that admitted it.
        if !self.active_ensured_convoys(namespace, &ensure.metadata.name, EnsureConvoyScope::IncludingReplicas).await?.is_empty() {
            debug!(ensure = %ensure.metadata.name, "standing role held by an open convoy at another home");
            return Ok(None);
        }

        // An ad hoc convoy at this address (its project and role) becomes the role's convoy:
        // declaring the ensure promotes it to standing rather than admitting another (#4958).
        if convoy.is_none() {
            if let Some(adopted) = self.adopt_ad_hoc_convoy(namespace, ensure).await? {
                return Ok(Some(adopted));
            }
        }

        let retry_key = (namespace.to_string(), ensure.metadata.name.clone());
        let dependency_hash = self.ensure_admission_dependency_hash(namespace, ensure).await?;
        // A role with no convoy here, or whose convoy delivered or was abandoned, is admitted one;
        // an ended convoy's end is folded in first, and its hold is on it.
        let mut values = self.standing_roles.get(&ensure.metadata.name).await?.unwrap_or_default();
        if let Some(end) = convoy.as_ref().map(convoy_end).transpose()?.flatten() {
            values = standing::fold(&values, &end);
        }
        // A role with nothing counted has no strikes to wait on or hold; one whose convoy retired
        // still has its end's, its hold on that convoy.
        let Some(held_on) = convoy.as_ref().map(|convoy| convoy.metadata.name.clone()).or_else(|| values.counted_launch.clone()) else {
            if self.admission_waits(namespace, ensure, &retry_key, &config_hash, &dependency_hash, force_now, force_now).await? {
                return Ok(None);
            }
            return self.restart_absent_ensured_convoy(namespace, ensure, now).await;
        };
        let (reading, attention, values) = self.standing_reading(namespace, ensure, Some(&held_on), false, values, now, force_now).await?;
        match reading.decision {
            Decision::Running => return Ok(None),
            Decision::Held { raise } => {
                if !raise {
                    return Ok(None);
                }
                // Raised once, as the hold begins; one on its backing earlier is another episode.
                let restart = restart_command(&ensure.metadata.name, false);
                let reason = restart_limit_reason(reading.strikes, values.last_failure.as_deref(), &restart);
                self.raise_ensure_attention(ensure, &held_on, &reason, now).await?;
                return Ok(Some(format!("ConvoyEnsure/{} exhausted restart budget", ensure.metadata.name)));
            }
            Decision::BackOff { .. } | Decision::Admit => {}
        }

        // An ended convoy holds nothing: its backing is released. A forced pass is the recovery
        // boundary for recordless teardown: the operator has acknowledged that raw deletion
        // destroyed the evidence.
        let unverified = match convoy.as_ref() {
            Some(latest) if !force_now && latest.status.as_ref().is_none_or(|status| status.phase != ConvoyPhase::Abandoned) => {
                backing_inspector.verify_backing_dead(latest).await.err().map(|reason| (latest, reason))
            }
            _ => None,
        };
        if let Some((latest, reason)) = unverified {
            let failure = format!("standing convoy teardown held: {reason}");
            warn!(ensure = %ensure.metadata.name, convoy = %latest.metadata.name, %failure, "standing convoy backing evidence refused");
            // The hold on a convoy begins as it ends.
            let ended_at = convoy_end(latest)?.map_or(now, |end| end.finished_at);
            self.raise_ensure_attention(ensure, &latest.metadata.name, &failure, ended_at).await?;
            if attention.open {
                return Ok(None);
            }
            return Ok(Some(format!("ConvoyEnsure/{} held for operator attention", ensure.metadata.name)));
        }
        // The backing is verified dead: a hold on it is answered.
        self.clear_ensure_attention(namespace, ensure).await?;
        if let Decision::BackOff { until } = reading.decision {
            self.due_at(namespace, ensure, until);
            return Ok(None);
        }
        if self.admission_waits(namespace, ensure, &retry_key, &config_hash, &dependency_hash, force_now, force_now).await? {
            return Ok(None);
        }
        // The ended convoy's end is folded in, and it retires once nothing holds it; the role is
        // admitted a new convoy under the next launch name.
        match self.start_ensured_convoy(namespace, ensure).await {
            Ok(_) => self.admitted(namespace, ensure, &retry_key).await,
            Err(error) => self.admission_refused(namespace, ensure, retry_key, config_hash, dependency_hash, now, error).await,
        }
    }

    /// Keeps open convoy `convoy`'s crew running (#4957): each failed crew launch is folded into
    /// the role's strikes by when it ended, and once its backoff has passed the failed works are
    /// relaunched in the convoy. At the strike limit the role is held, the convoy open with no crew
    /// running, until a person acknowledges the hold or reconciles it now: then it resumes.
    async fn keep_crew_running(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        convoy: &ResourceObject<ResourceConvoy>,
        now: DateTime<Utc>,
        force_now: bool,
    ) -> Result<Option<String>, String> {
        let launches = self.admission.crew_launches(convoy).await?;
        let failed = failed_launches(convoy, &launches)?;
        let stored = self.standing_roles.get(&ensure.metadata.name).await?.unwrap_or_default();
        let values = failed.iter().fold(stored, |values, end| standing::fold(&values, end));
        let held_on = convoy.metadata.name.as_str();
        let (reading, attention, values) =
            self.standing_reading(namespace, ensure, Some(held_on), failed.is_empty(), values, now, force_now).await?;
        match reading.decision {
            Decision::Running => {
                // A crew running again answers its role's holds.
                self.clear_ensure_attention(namespace, ensure).await?;
                return Ok(None);
            }
            Decision::Held { raise } => {
                if !raise {
                    return Ok(None);
                }
                let began = failed.last().map_or(now, |end| end.finished_at);
                let restart = restart_command(&ensure.metadata.name, true);
                let reason = restart_limit_reason(reading.strikes, values.last_failure.as_deref(), &restart);
                self.raise_ensure_attention(ensure, held_on, &reason, began).await?;
                return Ok(Some(format!("ConvoyEnsure/{} exhausted restart budget", ensure.metadata.name)));
            }
            Decision::BackOff { until } => {
                self.due_at(namespace, ensure, until);
                return Ok(None);
            }
            Decision::Admit => {}
        }
        // A person who acknowledged the hold, or reconciled now, resumes the role.
        let cause = if attention.open || attention.acknowledged || force_now { RelaunchCause::Resume } else { RelaunchCause::Failure };
        let works: Vec<String> = launches
            .iter()
            .filter(|launch| matches!(launch.state, CrewLaunchState::Failed { .. }))
            .map(|launch| launch.work.clone())
            .collect();
        let reason = values.last_failure.clone().unwrap_or_else(|| TERMINAL_FAILURE.to_owned());
        let launched = self.written.collecting(self.admission.relaunch(convoy, &works, cause, &reason)).await?;
        self.clear_ensure_attention(namespace, ensure).await?;
        Ok(Some(format!(
            "ConvoyEnsure/{} relaunched convoy {} in place as launch {} ({}): {reason}",
            ensure.metadata.name,
            convoy.metadata.name,
            launched.join(", "),
            cause.as_str()
        )))
    }

    async fn restart_absent_ensured_convoy(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, String> {
        self.clear_ensure_attention(namespace, ensure).await?;
        let retry_key = (namespace.to_string(), ensure.metadata.name.clone());
        // With no running convoy, no admitted configuration can have drifted. While refusals
        // run, the role's attention is their own, which only an admission or a changed
        // declaration ends.
        if !self.ensure_admission_retries.lock().await.contains_key(&retry_key) {
            self.attentions.clear(namespace, Sender::Standing, &standing_subject(ensure)).await?;
        }
        match self.start_ensured_convoy(namespace, ensure).await {
            Ok(_) => self.admitted(namespace, ensure, &retry_key).await,
            Err(error) => {
                let config_hash = ensure_config_hash(&ensure.spec)?;
                let dependency_hash = self.ensure_admission_dependency_hash(namespace, ensure).await?;
                self.admission_refused(namespace, ensure, retry_key, config_hash, dependency_hash, now, error).await
            }
        }
    }

    /// A convoy was admitted: the refusal note ends, and with it the refusal attention.
    async fn admitted(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        retry_key: &(String, String),
    ) -> Result<Option<String>, String> {
        self.ensure_admission_retries.lock().await.remove(retry_key);
        self.attentions.clear(namespace, Sender::Standing, &standing_subject(ensure)).await?;
        Ok(Some(format!("started {}@{}", ensure.spec.role, ensure.spec.project_ref)))
    }

    /// Records a refused admission: a warning with its cause and the in-memory refusal note, which
    /// backs the next attempt off. At [`LOCAL_RETRY_LIMIT`] refusals in a row the role stops
    /// retrying on time and tells a person, once while the refusals run. A refusal is no strike:
    /// no convoy was admitted.
    #[allow(clippy::too_many_arguments)]
    async fn admission_refused(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        retry_key: (String, String),
        config_hash: String,
        dependency_hash: String,
        now: DateTime<Utc>,
        error: String,
    ) -> Result<Option<String>, String> {
        warn!(ensure = %ensure.metadata.name, %error, "standing convoy admission refused");
        let (refusals, retry_at) = {
            let mut retries = self.ensure_admission_retries.lock().await;
            record_ensure_admission_retry(&mut retries, retry_key, config_hash, dependency_hash, now, error.clone())
        };
        let Some(retry_at) = retry_at else {
            let fact = Fact::Refused {
                ensure: ensure.metadata.name.clone(),
                project: ensure.spec.project_ref.clone(),
                role: ensure.spec.role.clone(),
            };
            // The same refusal is one open attention; a person's acknowledgement answers the
            // refusals before it, and a later one tells them again.
            self.attentions.raise(namespace, &Attention::new(fact, format!("AdmissionRefused: {error}"), now)).await?;
            return Err(format!("admission refused ({refusals} consecutive refusals); waiting for {ADMISSION_REFUSED_NEEDS}: {error}"));
        };
        self.due_at(namespace, ensure, retry_at);
        Err(format!("admission refused ({refusals} consecutive refusals); retry at {retry_at}: {error}"))
    }

    /// Whether a refused admission still waits, telling the pass when a timed wait ends. A changed
    /// declaration or dependency ends the wait and resets the count; a changed declaration also
    /// withdraws the refusal attention. Below [`LOCAL_RETRY_LIMIT`] refusals the wait ends at its
    /// deadline or when `released`. Past it, only reconcile-now (`forced`) or a person's
    /// acknowledgement since the last refusal admits, and the note stays, so the next refusal
    /// waits again.
    #[allow(clippy::too_many_arguments)]
    async fn admission_waits(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        retry_key: &(String, String),
        config_hash: &str,
        dependency_hash: &str,
        released: bool,
        forced: bool,
    ) -> Result<bool, String> {
        let Some(note) = self.ensure_admission_retries.lock().await.get(retry_key).cloned() else { return Ok(false) };
        if note.config_hash != config_hash || note.dependency_hash != dependency_hash {
            self.ensure_admission_retries.lock().await.remove(retry_key);
            if note.past_limit() && note.config_hash != config_hash {
                self.attentions.clear(namespace, Sender::Standing, &standing_subject(ensure)).await?;
            }
            return Ok(false);
        }
        if !note.past_limit() {
            if released {
                self.ensure_admission_retries.lock().await.remove(retry_key);
                return Ok(false);
            }
            let retry_at = note.retry.next_attempt_at().expect("a note below the limit is retryable");
            if retry_at <= self.clock.now() {
                return Ok(false);
            }
            self.due_at(namespace, ensure, retry_at);
            return Ok(true);
        }
        if forced {
            return Ok(false);
        }
        let acknowledged = self.attentions.acknowledged(namespace, Sender::Standing, &standing_subject(ensure), note.refused_at).await?;
        Ok(acknowledged.is_none())
    }

    /// The role's reading, its hold attention and its running values, `values` with its ends
    /// folded in and a person's acknowledgement of the hold on `held_on` taken: each written once,
    /// here, where the role is admitted. Folding an ended convoy's end releases it to retire.
    #[allow(clippy::too_many_arguments)]
    async fn standing_reading(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        held_on: Option<&str>,
        live: bool,
        values: RunningValues,
        now: DateTime<Utc>,
        forced: bool,
    ) -> Result<(StandingReading, HoldAttention, RunningValues), String> {
        let stored = self.standing_roles.get(&ensure.metadata.name).await?;
        let (reading, attention, values) =
            standing_reading(&*self.attentions, namespace, ensure, held_on, live, &values, now, forced).await?;
        if stored.as_ref() != Some(&values) && values != RunningValues::default() {
            self.standing_roles.put(&ensure.metadata.name, &values).await?;
        }
        Ok((reading, attention, values))
    }

    /// Raises or clears the role's drift attention from how its declaration differs from the
    /// configuration that admitted `convoy`, or that its last roll applied.
    async fn observe_ensure_config_drift(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        convoy: &ResourceObject<ResourceConvoy>,
    ) -> Result<(), String> {
        let changes = ensure_drift(self.reads, namespace, ensure, convoy).await?;
        // Only the convoy's authority host raises runtime attention.
        match self.reads.convoys.get(namespace, &convoy.metadata.name).await {
            Ok(_) => {}
            Err(ResourceError::NotFound { .. }) => return Ok(()),
            Err(error) => return Err(error.to_string()),
        }
        let role = standing_subject(ensure);
        if changes.is_empty() {
            return self.attentions.clear(namespace, Sender::Standing, &role).await;
        }
        let fact = Fact::Drift {
            ensure: ensure.metadata.name.clone(),
            project: ensure.spec.project_ref.clone(),
            role: ensure.spec.role.clone(),
            convoy: convoy.metadata.name.clone(),
        };
        let reason = format!("ConfigDrift: {}; run {}", changes.join("; "), ensure_roll_command(&ensure.metadata.name));
        // A convoy's drift is one episode from its admission: a person who acknowledged it
        // answered every change to its declaration since.
        self.attentions.raise(namespace, &Attention::new(fact, reason, convoy.metadata.creation_timestamp)).await
    }

    async fn raise_ensure_attention(
        &self,
        ensure: &ResourceObject<ConvoyEnsure>,
        convoy: &str,
        reason: &str,
        began_at: DateTime<Utc>,
    ) -> Result<(), String> {
        let fact = Fact::Hold { ensure: ensure.metadata.name.clone(), convoy: convoy.to_owned() };
        self.attentions.raise(&ensure.metadata.namespace, &Attention::new(fact, reason, began_at)).await
    }

    /// Clears the hold on any of the ensure's convoys: each is a launch of the role's standing name.
    async fn clear_ensure_attention(&self, namespace: &str, ensure: &ResourceObject<ConvoyEnsure>) -> Result<(), String> {
        let standing = standing_name(&ensure.spec.project_ref, &ensure.spec.role)?;
        let holds = self.attentions.open(namespace, Some(Sender::Standing), None).await?.into_iter().filter(OpenAttention::is_hold);
        for hold in holds {
            if matches!(&hold.subject, Subject::Convoy { convoy } if launch_of(convoy) == standing) {
                self.attentions.clear(namespace, Sender::Standing, &hold.subject).await?;
            }
        }
        Ok(())
    }

    /// The refusal the role's project declaration carries, if any: an ensure is refused with it.
    async fn declaration_refused(&self, namespace: &str, ensure: &ResourceObject<ConvoyEnsure>) -> Result<Option<String>, String> {
        declaration_refused(&*self.reads.projects, namespace, ensure).await
    }

    async fn start_ensured_convoy(&self, namespace: &str, ensure: &ResourceObject<ConvoyEnsure>) -> Result<String, String> {
        let (ensure, admission) = self.admission.prepare(namespace, ensure).await?;
        match self.commit_ensured_convoy(namespace, &ensure, admission).await {
            Ok(name) => Ok(name),
            // A commit that fails after creating its convoy has still admitted it; the
            // caller records it, or its end would never count against the restart budget (#4310).
            // An open convoy homed here is this commit's: a role is admitted one only with none open,
            // and each reconciliation pass holds the ensure reconciliation lock, so no other pass
            // admits for this ensure meanwhile.
            Err(error) => match self.active_ensured_convoys(namespace, &ensure.metadata.name, EnsureConvoyScope::Local).await {
                // The read failing too says nothing of the commit; its own error is the one to report.
                Err(listing) => Err(format!("{error}; and the open convoy could not be read after it: {listing}")),
                Ok(live) => match live.into_iter().map(|source| source.object).max_by_key(|convoy| convoy.spec.generation) {
                    Some(admitted) => {
                        let (ensure, convoy) = (&ensure.metadata.name, &admitted.metadata.name);
                        warn!(%ensure, %convoy, %error, "standing convoy admitted, though its commit failed after");
                        Ok(admitted.metadata.name)
                    }
                    None => Err(error),
                },
            },
        }
    }

    async fn commit_ensured_convoy(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        admission: PreparedConvoyAdmission,
    ) -> Result<String, String> {
        let annotations = ensured_annotations(ensure)?;
        let name = self.written.collecting(self.admission.commit(namespace, ensure, admission, annotations)).await?;
        self.reads.reached.at_least(&self.written.tokens()).await;
        let convoy = self.reads.convoys.get(namespace, &name).await.map_err(|error| error.to_string())?;
        self.observe_ensure_config_drift(namespace, ensure, &convoy).await?;
        Ok(name)
    }
}

/// Reaps standing convoy `convoy_name` of ConvoyEnsure `ensure_name` through `teardown`: one that
/// is gone is already reaped, and one another ensure owns is refused.
pub async fn reap_ensured_convoy(
    convoys: &dyn KindKeyed<ResourceConvoy>,
    teardown: &dyn ConvoyTeardown,
    namespace: &str,
    ensure_name: &str,
    convoy_name: &str,
) -> Result<(), String> {
    let convoy = match convoys.get(namespace, convoy_name).await {
        Ok(convoy) => convoy,
        Err(ResourceError::NotFound { .. }) => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    if convoy.metadata.annotations.get(ENSURED_FROM_ANNOTATION).map(String::as_str) != Some(ensure_name) {
        return Err(format!("refusing to reap standing convoy: it is not owned by ConvoyEnsure/{ensure_name}"));
    }
    teardown.reap(namespace, convoy_name).await
}
/// The annotations a convoy `ensure` admits, or a roll of it, carries: the ensure it is ensured
/// from, with its charter provenance.
fn ensured_annotations(ensure: &ResourceObject<ConvoyEnsure>) -> Result<BTreeMap<String, String>, String> {
    let commit = ensure
        .metadata
        .annotations
        .get(SOURCE_COMMIT_ANNOTATION)
        .cloned()
        .ok_or_else(|| "materialized ensure has no source commit provenance".to_string())?;
    let provenance = format!("ensured from {} @ {commit}", ensure.metadata.name);
    let mut annotations = BTreeMap::from([
        (ENSURED_FROM_ANNOTATION.to_string(), ensure.metadata.name.clone()),
        (ENSURE_PROVENANCE_ANNOTATION.to_string(), provenance),
    ]);
    for key in [MATERIALIZED_PROJECT_ANNOTATION, SOURCE_REPOSITORY_ANNOTATION, SOURCE_COMMIT_ANNOTATION, SOURCE_ENTRY_PATH_ANNOTATION] {
        if let Some(value) = ensure.metadata.annotations.get(key) {
            annotations.insert(key.to_string(), value.clone());
        }
    }
    if let Some(presents_as) = &ensure.spec.presents_as {
        annotations.insert(PRESENTS_AS_ANNOTATION.to_string(), presents_as.clone());
    }
    Ok(annotations)
}

/// Role `ensure`'s convoy homed here, or at any home with `everywhere`: its open one, else the
/// one that ended last and has not retired. A role keeps one convoy (#4957); a retired convoy's
/// end is folded into the role's values, and it is read no more.
async fn role_convoy(
    convoys: &dyn KindQueried<ResourceConvoy>,
    namespace: &str,
    ensure: &ResourceObject<ConvoyEnsure>,
    everywhere: bool,
) -> Result<Option<ResourceObject<ResourceConvoy>>, String> {
    let query = StoreQuery { include_replicas: everywhere, ..Default::default() };
    let rows = ensured_rows(convoys, namespace, ensure, query).await?;
    Ok(rows.into_iter().map(|source| source.object).max_by_key(|convoy| (!ended(convoy), convoy.spec.generation)))
}

/// The rows of role `ensure`'s convoys that `base` selects. Those the role admitted are launches
/// of its standing name, read through the launch index by their project and that name. One it
/// adopted (#4958) keeps the launch name it was admitted under: it is read, while open, through
/// the role index of open launches by its project and role. The ensure annotation tells both
/// apart from an ad hoc convoy of the role. A role keeps one open convoy, so the second read is
/// made only when no launch of its standing name is open.
///
/// Refused, naming it, while a launch that may hold the role is unreadable (#5339): whether the
/// role has an open convoy is not known.
async fn ensured_rows(
    convoys: &dyn KindQueried<ResourceConvoy>,
    namespace: &str,
    ensure: &ResourceObject<ConvoyEnsure>,
    base: StoreQuery,
) -> Result<Vec<ReadResourceObject<ResourceConvoy>>, String> {
    use flotilla_resources::labels::{LAUNCH_OF_LABEL, PROJECT_LABEL, ROLE_LABEL};
    let ensured = (format!("metadata.annotations.\"{ENSURED_FROM_ANNOTATION}\""), ensure.metadata.name.clone());
    let project = ensure.spec.project_ref.clone();
    let standing = standing_name(&project, &ensure.spec.role)?;
    // A launch that does not read says nothing of its ensure: the selection is made after the read.
    let mut admitted = base.clone();
    admitted.labels = BTreeMap::from([(PROJECT_LABEL.to_owned(), project.clone()), (LAUNCH_OF_LABEL.to_owned(), standing.clone())]);
    let mut rows = convoys.query(namespace, &admitted).await.map_err(|error| error.to_string())?;
    unreadable::no_convoy(rows.iter().map(|row| &row.object))?;
    rows.retain(|row| row.object.metadata.annotations.get(ENSURED_FROM_ANNOTATION) == Some(&ensure.metadata.name));
    // A role keeps one open convoy (#4957): with one among its launches, it adopted none.
    if rows.iter().any(|row| !ended(&row.object)) {
        return Ok(rows);
    }
    no_unreadable_holder(convoys, namespace, ensure, base.include_replicas).await?;
    let mut adopted = flotilla_store::live_convoys_query();
    adopted.fields.insert(ensured.0, ensured.1);
    adopted.labels = BTreeMap::from([(PROJECT_LABEL.to_owned(), project), (ROLE_LABEL.to_owned(), ensure.spec.role.clone())]);
    adopted.include_replicas = base.include_replicas;
    let other_launch = |row: &ReadResourceObject<ResourceConvoy>| row.object.metadata.labels.get(LAUNCH_OF_LABEL) != Some(&standing);
    rows.extend(convoys.query(namespace, &adopted).await.map_err(|error| error.to_string())?.into_iter().filter(other_launch));
    Ok(rows)
}

/// Refuses while an unreadable launch, held here or at any home with `everywhere`, may hold
/// `ensure`'s role: one its record puts in another project or role does not.
async fn no_unreadable_holder(
    convoys: &dyn KindQueried<ResourceConvoy>,
    namespace: &str,
    ensure: &ResourceObject<ConvoyEnsure>,
    everywhere: bool,
) -> Result<(), String> {
    use flotilla_resources::labels::{PROJECT_LABEL, ROLE_LABEL};
    let names: BTreeSet<_> = convoys.unreadable().await.map_err(|error| error.to_string())?.into_iter().map(|launch| launch.name).collect();
    for name in names {
        let copies = convoys.get_all(namespace, &name).await.map_err(|error| error.to_string())?;
        let may_be = |labels: &BTreeMap<String, String>, label: &str, value: &str| labels.get(label).is_none_or(|held| held == value);
        unreadable::no_convoy(
            copies.iter().filter(|copy| everywhere || copy.provenance == ResourceProvenance::Local).map(|copy| &copy.object).filter(
                |convoy| {
                    let labels = &convoy.metadata.labels;
                    may_be(labels, PROJECT_LABEL, &ensure.spec.project_ref) && may_be(labels, ROLE_LABEL, &ensure.spec.role)
                },
            ),
        )?;
    }
    Ok(())
}

/// The role's strike run and decision ([`standing::derive`]) from its running `values`, whether
/// its crew is `live` (running), and the hold attention about its convoy `held_on`: whether one is
/// open, and whether a person acknowledged it since the last strike ended, which ends the run.
/// Returns `values` as the acknowledgement leaves them.
#[allow(clippy::too_many_arguments)]
async fn standing_reading(
    attentions: &dyn Attentions,
    namespace: &str,
    ensure: &ResourceObject<ConvoyEnsure>,
    held_on: Option<&str>,
    live: bool,
    values: &RunningValues,
    now: DateTime<Utc>,
    forced: bool,
) -> Result<(StandingReading, HoldAttention, RunningValues), String> {
    let mut attention = HoldAttention::default();
    let mut values = values.clone();
    if let Some(convoy) = held_on.filter(|_| values.counted_launch.is_some() || values.counted.is_some()) {
        // A standing role's attention about a convoy is its hold.
        let subject = Subject::convoy(convoy.to_owned());
        attention.open = !attentions.open(namespace, Some(Sender::Standing), Some(&subject)).await?.is_empty();
        // A hold begins once the strike that raised it ended.
        if let Some(since) = values.backoff_from.filter(|_| values.strikes > 0) {
            attention.acknowledged = attentions.acknowledged(namespace, Sender::Standing, &subject, since).await?.is_some();
        }
    }
    if attention.acknowledged {
        values = standing::acknowledge(&values);
    }
    let reading = standing::derive(&values, live, &ensure_config_hash(&ensure.spec)?, attention, now, forced);
    Ok((reading, attention, values))
}

/// The workflow `ensure` runs: its own, or else the one its role's cascade gives it.
fn ensure_workflow_ref<'a>(ensure: &'a ResourceObject<ConvoyEnsure>, cascade: Option<&'a flotilla_resources::ResolvedCascade>) -> &'a str {
    if ensure.spec.workflow_ref.is_empty() {
        cascade.map(|cascade| cascade.workflow(Some(&ensure.spec.role)).value.as_str()).unwrap_or("")
    } else {
        &ensure.spec.workflow_ref
    }
}

/// How `ensure`'s declaration and the workflow template it runs name repositories its Project no
/// longer lists (#4847); none when its Project is not found. The template is found as admission
/// finds it: materialized by the innermost project of the chain, else by its own name.
async fn membership_drift(reads: &EnsureReads, namespace: &str, ensure: &ResourceObject<ConvoyEnsure>) -> Result<Vec<String>, String> {
    let project = match reads.projects.get(namespace, &ensure.spec.project_ref).await {
        Ok(project) => project,
        Err(ResourceError::NotFound { .. }) => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    // A refused cascade leaves the ensure's own workflow and project to search.
    let cascade = reads.cascade.cascade(namespace, &ensure.spec.project_ref, &project.spec).await.ok();
    let workflow_ref = ensure_workflow_ref(ensure, cascade.as_ref());
    let mut workflow = None;
    if !workflow_ref.is_empty() {
        let owners = cascade.as_ref().map_or_else(|| vec![ensure.spec.project_ref.clone()], |cascade| cascade.project_chain.clone());
        let names = owners.iter().rev().map(|owner| materialized_workflow_name(owner, workflow_ref)).chain([workflow_ref.to_string()]);
        for name in names {
            match reads.workflows.get(namespace, &name).await {
                Ok(found) => {
                    workflow = Some((name, found.spec));
                    break;
                }
                Err(ResourceError::NotFound { .. }) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
    }
    Ok(flotilla_resources::membership_changes(&ensure.spec, &project.spec, workflow.as_ref().map(|(name, spec)| (name.as_str(), spec))))
}

/// Every way `ensure` has drifted: from the configuration that admitted `convoy`, or that its last
/// roll applied, and from its Project's repositories.
async fn ensure_drift(
    reads: &EnsureReads,
    namespace: &str,
    ensure: &ResourceObject<ConvoyEnsure>,
    convoy: &ResourceObject<ResourceConvoy>,
) -> Result<Vec<String>, String> {
    let mut changes = generation_changes(&ensure.spec, convoy);
    changes.extend(membership_drift(reads, namespace, ensure).await?);
    Ok(changes)
}

/// The refusal `ensure`'s project declaration carries, if any: its ensures are refused with it.
async fn declaration_refused(
    projects: &dyn KindKeyed<Project>,
    namespace: &str,
    ensure: &ResourceObject<ConvoyEnsure>,
) -> Result<Option<String>, String> {
    match projects.get(namespace, &ensure.spec.project_ref).await {
        Ok(project) => Ok(project.status.and_then(|status| status.declaration_refused).map(|refused| refused.message)),
        Err(ResourceError::NotFound { .. }) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use chrono::{Duration as ChronoDuration, TimeZone};
    use flotilla_engine_convoys_testkit::EngineHome;
    use flotilla_protocol::CanonicalHostId;
    use flotilla_resources::ConvoySpec;
    use flotilla_resources::ConvoyStatus;
    use flotilla_resources::ProjectSpec;
    use flotilla_resources::WorkflowTemplateSpec;
    use flotilla_store_testkit::VirtualClock;

    use super::*;
    use async_trait::async_trait;
    use flotilla_engine_messages_testkit::{acknowledge, designate_fleet, person_messages};
    use flotilla_resources::InputMeta;

    // Stands in for provider-backed admission and lifecycle operations. Resource
    // storage, status patches, the clock and the reconcile loop are real.
    #[derive(bon::Builder, Clone)]
    struct Admission {
        #[builder(skip)]
        refused: Arc<AtomicBool>,
        #[builder(skip)]
        fails_after_create: Arc<AtomicBool>,
        #[builder(skip)]
        prepares: Arc<AtomicU32>,
        #[builder(skip)]
        commits: Arc<AtomicU32>,
        #[builder(skip)]
        reaps: Arc<AtomicU32>,
        /// The engine its generations are admitted on and its attentions raised on.
        home: Arc<EngineHome>,
        /// The launches admitted, oldest first.
        #[builder(skip)]
        launches: Arc<std::sync::Mutex<Vec<String>>>,
        /// The open convoy's crew launches, as its vessel launches would read.
        #[builder(skip)]
        crew: Arc<std::sync::Mutex<Vec<CrewLaunch>>>,
        /// Each relaunch in place: the works relaunched, and why.
        #[builder(skip)]
        relaunched: Arc<std::sync::Mutex<Vec<Relaunched>>>,
    }

    /// One relaunch in place: the works relaunched, and why.
    type Relaunched = (Vec<String>, RelaunchCause);

    #[async_trait]
    impl ConvoyEnsureAdmission for Admission {
        fn local_host_id(&self) -> Option<CanonicalHostId> {
            None
        }
        async fn prepare(
            &self,
            _: &str,
            ensure: &ResourceObject<ConvoyEnsure>,
        ) -> Result<(ResourceObject<ConvoyEnsure>, PreparedConvoyAdmission), String> {
            self.prepares.fetch_add(1, Ordering::SeqCst);
            if self.refused.load(Ordering::SeqCst) {
                return Err("admission unavailable".into());
            }
            Ok((
                ensure.clone(),
                PreparedConvoyAdmission::builder()
                    .evidence(crate::test_support::kinds_of(&self.home.engine))
                    .name("unused".into())
                    .spec(ConvoySpec::builder().workflow_ref("standing".into()).project_ref(ensure.spec.project_ref.clone()).build())
                    .workflow(WorkflowTemplateSpec::builder().build())
                    .build(),
            ))
        }
        async fn commit(
            &self,
            namespace: &str,
            ensure: &ResourceObject<ConvoyEnsure>,
            _: PreparedConvoyAdmission,
            annotations: BTreeMap<String, String>,
        ) -> Result<String, String> {
            let generation = self.commits.fetch_add(1, Ordering::SeqCst) + 1;
            // The generation is admitted on the engine, as the next launch of its role.
            let spec = ConvoySpec::builder()
                .workflow_ref("standing".into())
                .project_ref(ensure.spec.project_ref.clone())
                .role(ensure.spec.role.clone())
                .generation(u64::from(generation))
                .build();
            let status = ConvoyStatus {
                ensure_admission: Some(ensure.spec.clone()),
                ..flotilla_engine_convoys_testkit::single_agent(&ensure.spec.role)
            };
            let mut convoy = flotilla_engine_convoys_testkit::convoy(namespace, &ensure.metadata.name, spec, status);
            convoy.metadata.annotations = annotations;
            let launch = self.home().convoys.launch(convoy).await;
            self.launches.lock().expect("launches").push(launch.clone());
            if self.fails_after_create.load(Ordering::SeqCst) {
                return Err("status patch retry budget exhausted".into());
            }
            Ok(launch)
        }
        async fn roll(
            &self,
            _: &str,
            _: &ResourceObject<ConvoyEnsure>,
            _: &str,
            _: PreparedConvoyAdmission,
            _: BTreeMap<String, String>,
            _: &str,
        ) -> Result<Vec<String>, String> {
            unreachable!("not rolling in these contracts")
        }
        async fn relaunch(
            &self,
            _: &ResourceObject<ResourceConvoy>,
            works: &[String],
            cause: RelaunchCause,
            _: &str,
        ) -> Result<Vec<String>, String> {
            self.relaunched.lock().expect("relaunched").push((works.to_vec(), cause));
            let mut crew = self.crew.lock().expect("crew");
            let mut launched = Vec::new();
            for launch in crew.iter_mut().filter(|launch| works.contains(&launch.work)) {
                launch.number += 1;
                launch.state = CrewLaunchState::Running;
                launched.push(flotilla_resources::relaunches::launch_name(&launch.work, launch.number));
            }
            Ok(launched)
        }
        async fn crew_launches(&self, _: &ResourceObject<ResourceConvoy>) -> Result<Vec<CrewLaunch>, String> {
            Ok(self.crew.lock().expect("crew").clone())
        }
    }

    impl Admission {
        /// Fails the open convoy's crew launch now, as its vessel would: a launch of `work` on
        /// the home, requested `ran` before.
        fn fail_crew(&self, work: &str, now: DateTime<Utc>, ran: ChronoDuration) {
            let mut crew = self.crew.lock().expect("crew");
            let at = match crew.iter().position(|launch| launch.work == work) {
                Some(at) => at,
                None => {
                    crew.push(CrewLaunch { work: work.to_owned(), number: 1, state: CrewLaunchState::Running });
                    crew.len() - 1
                }
            };
            let launch = &mut crew[at];
            launch.state = CrewLaunchState::Failed {
                vessel: format!("vessel-{work}#{}@home", launch.number),
                requested_at: now - ran,
                ended_at: now,
                reason: "provisioning refused".into(),
            };
        }

        fn home(&self) -> &EngineHome {
            &self.home
        }

        /// The role's declarations at the home.
        fn ensures(&self) -> Arc<dyn flotilla_store::kind_ports::KindListed<ConvoyEnsure>> {
            self.home.reads().listed()
        }
    }

    #[async_trait]
    impl ConvoyTeardown for Admission {
        async fn abandon(&self, _: &str, _: &str, _: &str, _: Option<&PrincipalRef>) -> Result<(), String> {
            unreachable!("not rolling in these contracts")
        }
        async fn reap(&self, namespace: &str, name: &str) -> Result<(), String> {
            self.reaps.fetch_add(1, Ordering::SeqCst);
            // The engine ends the launch; it stays readable, ended.
            let convoy = self.home.reads().keyed::<ResourceConvoy>().get(namespace, name).await.map_err(|e| e.to_string())?;
            let path = self.home().convoys.path();
            path.abandon(&convoy, "operator", "reaped").await
        }
    }

    enum Backing {
        Dead,
        Live,
    }
    #[async_trait]
    impl StandingConvoyBackingInspector for Backing {
        async fn verify_backing_dead(&self, _: &ResourceObject<ResourceConvoy>) -> Result<(), String> {
            if matches!(self, Self::Dead) {
                Ok(())
            } else {
                Err("backing still live".into())
            }
        }
    }

    // Both live scopes and local generation history read only the role's generations, through the
    // launch index by their project and the role's launch name.
    #[tokio::test(start_paused = true)]
    async fn ensured_convoys_read_only_matching_rows() {
        use flotilla_store::load_metrics::{measure, ReadCounts};
        /// The Convoys the port reads returned, as the engine's port counts them.
        fn convoys_read(reads: &ReadCounts) -> u64 {
            reads.get("Convoy port").map_or(0, |counts| counts.rows)
        }
        /// Admits the same 312 generations at `home`: three of ensure `wanted` (the last live), the
        /// rest of `other`, ended but ten. A standing generation never lands: it ends failed. A
        /// role holds one live convoy, so each live one of `other` is of a role of its own.
        async fn admit_generations(home: &EngineHome) {
            for index in 0..312 {
                let ensure = if index == 0 || index >= 310 { "wanted" } else { "other" };
                let role = if ensure == "other" && index >= 300 { format!("other-{index}") } else { ensure.to_string() };
                // Named as admission names a standing role's generations.
                let mut convoy = flotilla_engine_convoys_testkit::convoy(
                    "test",
                    &standing_name("test", ensure).expect("standing name"),
                    ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("test".into()).role(role).build(),
                    flotilla_engine_convoys_testkit::single_agent(ensure),
                );
                convoy.metadata.annotations = BTreeMap::from([(ENSURED_FROM_ANNOTATION.into(), ensure.into())]);
                if index < 300 || index == 310 {
                    convoy.status.as_mut().expect("status").phase = ConvoyPhase::Failed;
                }
                home.convoys.launch(convoy).await;
            }
        }
        let home = Arc::new(EngineHome::open_in("home", "test"));
        for ensure in ["wanted", "other"] {
            home.reads()
                .keyed::<ConvoyEnsure>()
                .create(
                    "test",
                    &InputMeta::builder().name(ensure.into()).build(),
                    ConvoyEnsureSpec::builder()
                        .project_ref("test".into())
                        .role(ensure.into())
                        .workflow_ref("workflow".into())
                        .repositories(Vec::new())
                        .build(),
                )
                .await
                .expect("declare the role");
        }
        admit_generations(&home).await;
        // Another home's generations, replicated here as its log arrives.
        let remote = EngineHome::open_in("remote", "test");
        admit_generations(&remote).await;
        remote.replicate_to(&home);
        let clock = Arc::new(VirtualClock::new(flotilla_resources::clock::now()));
        let admission = Admission::builder().home(Arc::clone(&home)).build();
        let controller = new_controller(&admission, &clock);
        for scope in [EnsureConvoyScope::Local, EnsureConvoyScope::IncludingReplicas] {
            let (rows, reads) = measure(controller.pass(&admission).active_ensured_convoys("test", "wanted", scope)).await;
            // The role's three generations at each home are read; the live one at each answers.
            let (expected, read) = if matches!(scope, EnsureConvoyScope::Local) { (1, 3) } else { (2, 6) };
            assert_eq!(rows.expect("query").len(), expected);
            assert_eq!(convoys_read(&reads), read);
        }
        let (rows, reads) =
            measure(controller.pass(&admission).active_ensured_convoys("test", "absent", EnsureConvoyScope::IncludingReplicas)).await;
        assert!(rows.expect("empty query").is_empty());
        assert_eq!(convoys_read(&reads), 0);
        let wanted = admission.ensures().get("test", "wanted").await.expect("the role's declaration");
        let convoys = home.reads().listed::<ResourceConvoy>();
        let (newest, reads) = measure(role_convoy(&*convoys, "test", &wanted, false)).await;
        assert!(newest.expect("local convoys").is_some_and(|convoy| !ended(&convoy)), "the open convoy answers");
        assert_eq!(convoys_read(&reads), 3);
    }

    async fn fixture() -> (EnsureReconciler, Admission, Arc<VirtualClock>) {
        let clock = Arc::new(VirtualClock::new(Utc.with_ymd_and_hms(2026, 8, 15, 12, 0, 0).single().expect("fixture timestamp")));
        let home = Arc::new(EngineHome::open_with("home", "test", clock.clone()));
        let reads = home.reads();
        reads
            .keyed::<Project>()
            .create(
                "test",
                &InputMeta::builder().name("project".into()).build(),
                ProjectSpec::builder().display_name("project".into()).default_workflow_ref("standing".into()).build(),
            )
            .await
            .expect("fixture operation succeeds");
        reads
            .keyed::<ConvoyEnsure>()
            .create(
                "test",
                &InputMeta::builder()
                    .name("standing".into())
                    // As project operations materialise it: the engine keeps provenance whole.
                    .annotations(BTreeMap::from([
                        (MATERIALIZED_PROJECT_ANNOTATION.into(), "project".into()),
                        (SOURCE_REPOSITORY_ANNOTATION.into(), "repository".into()),
                        (SOURCE_COMMIT_ANNOTATION.into(), "commit".into()),
                        (SOURCE_ENTRY_PATH_ANNOTATION.into(), "ops/standing.md".into()),
                    ]))
                    .build(),
                ConvoyEnsureSpec::builder()
                    .project_ref("project".into())
                    .role("standing".into())
                    .workflow_ref("standing".into())
                    .repositories(Vec::new())
                    .build(),
            )
            .await
            .expect("fixture operation succeeds");
        designate_fleet(reads, "test").await;
        let admission = Admission::builder().home(Arc::clone(&home)).build();
        let controller = new_controller(&admission, &clock);
        (controller, admission, clock)
    }

    /// A controller over `admission`'s engine, as the daemon composes one: a restarted one keeps
    /// nothing but what the store holds.
    fn new_controller(admission: &Admission, clock: &Arc<VirtualClock>) -> EnsureReconciler {
        let reads = admission.home().reads();
        EnsureReconciler::builder()
            .teardown(Arc::new(admission.clone()))
            .reads(EnsureReads {
                ensures: reads.queried(),
                declared: Followed::new(reads.listed()),
                projects: reads.queried(),
                repositories: reads.keyed(),
                workflows: reads.keyed(),
                fulfilment_kinds: reads.keyed(),
                hosts: reads.queried(),
                convoys: reads.queried(),
                cascade: CascadeSources { projects: reads.keyed(), designations: reads.keyed(), crew_defaults: reads.queried() },
                reached: reads.reached(),
            })
            .attentions(admission.home().messages.attentions())
            .home(NodeId::new("home"))
            .clock(clock.clone())
            .manifest_roots(Arc::clone(&admission.home().engine.ports.manifest_roots))
            .standing_roles(Arc::clone(&admission.home().engine.ports.standing_roles))
            .build()
    }

    /// Whether the standing role's hold on its convoy is open.
    async fn hold_open(admission: &Admission) -> bool {
        let open = admission.home().messages.attentions().open("test", Some(Sender::Standing), None).await.expect("attentions");
        open.iter().any(OpenAttention::is_hold)
    }
    /// The role's newest generation.
    fn current(admission: &Admission) -> String {
        admission.launches.lock().expect("launches").last().expect("a generation was admitted").clone()
    }
    /// The role's first generation.
    fn first(admission: &Admission) -> String {
        admission.launches.lock().expect("launches").first().expect("a generation was admitted").clone()
    }
    async fn standing(controller: &EnsureReconciler) -> StandingRole {
        controller.standing_role("test", "project", "standing").await.expect("role reads").expect("role declared")
    }
    /// Fails the newest generation now, as the engine ends it: its failure is stamped by the
    /// home's clock.
    async fn fail_current(admission: &Admission) {
        let convoy = admission.home().convoy(&current(admission)).await;
        let path = admission.home().convoys.path();
        path.fail(&convoy, "operator", "failed").await.expect("fixture operation succeeds");
    }

    // A pass for the ensures a change named visits those alone: another role waits for a pass
    // that names it.
    #[tokio::test(start_paused = true)]
    async fn a_named_pass_visits_only_the_ensures_named() {
        let (controller, admission, _clock) = fixture().await;
        admission
            .home()
            .reads()
            .keyed::<ConvoyEnsure>()
            .create(
                "test",
                &InputMeta::builder()
                    .name("other".into())
                    .annotations(BTreeMap::from([
                        (MATERIALIZED_PROJECT_ANNOTATION.into(), "project".into()),
                        (SOURCE_REPOSITORY_ANNOTATION.into(), "repository".into()),
                        (SOURCE_COMMIT_ANNOTATION.into(), "commit".into()),
                        (SOURCE_ENTRY_PATH_ANNOTATION.into(), "ops/other.md".into()),
                    ]))
                    .build(),
                ConvoyEnsureSpec::builder()
                    .project_ref("project".into())
                    .role("other".into())
                    .workflow_ref("standing".into())
                    .repositories(Vec::new())
                    .build(),
            )
            .await
            .expect("declare another role");
        let named = EnsureSelection::Named(BTreeSet::from(["standing".to_owned()]));
        controller.reconcile_convoy_ensures(&admission, "test", named, &Backing::Dead).await.expect("named pass");
        assert_eq!(admission.prepares.load(Ordering::SeqCst), 1, "only the named role is visited");
        assert_eq!(admission.commits.load(Ordering::SeqCst), 1, "only the named role is admitted");
        controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.expect("full pass");
        assert_eq!(admission.commits.load(Ordering::SeqCst), 2, "a full pass admits the other role");
    }

    // Behaviour (#3108 retirement): a standing generation's end holds it until its role's pass
    // counts it; counted, it retires, and the role still backs off from its strike.
    #[tokio::test(start_paused = true)]
    async fn a_counted_generation_retires_and_its_strike_remains() {
        let (controller, admission, clock) = fixture().await;
        controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.expect("admit");
        fail_current(&admission).await;
        let failed = current(&admission);
        let retire = || admission.home().convoys.convoys().retire(&failed, flotilla_schema::Timestamp::from_datetime(&clock.now()));
        let held = format!("{:?}", retire());
        assert!(held.contains("standing-role:standing"), "uncounted, the end holds its generation: {held}");

        controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.expect("count");
        assert_eq!(format!("{:?}", retire()), "Ok(Retired)");
        let restarted = new_controller(&admission, &clock);
        restarted.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.expect("back off");
        assert_eq!(admission.commits.load(Ordering::SeqCst), 1, "the retired generation's strike still backs the role off");
        assert_eq!(standing(&restarted).await.strikes, 1);
    }

    // #2220: read-only admission refusals obey their deadline and retry without consuming the
    // restart budget. The deadline is the admitting host's note, so a new controller retries at once.
    #[tokio::test(start_paused = true)]
    async fn admission_backoff_obeys_its_deadline_and_resets_at_restart() {
        let (controller, admission, clock) = fixture().await;
        admission.refused.store(true, Ordering::SeqCst);
        assert!(controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.is_err());
        let role = standing(&controller).await;
        assert!(role.next_attempt.is_some_and(|at| at > clock.now()), "the admitting host shows its deadline");
        assert_eq!(role.last_failure.as_deref().map(|failure| failure.contains("admission unavailable")), Some(true));
        clock.advance(ChronoDuration::seconds(29));
        assert!(controller
            .reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead)
            .await
            .expect("fixture operation succeeds")
            .is_empty());
        assert_eq!(admission.prepares.load(Ordering::SeqCst), 1);
        let controller = new_controller(&admission, &clock);
        assert!(controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.is_err());
        assert_eq!(admission.prepares.load(Ordering::SeqCst), 2, "the note is in memory: a restarted controller retries");
        admission.refused.store(false, Ordering::SeqCst);
        clock.advance(ChronoDuration::seconds(30));
        assert_eq!(
            controller
                .reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead)
                .await
                .expect("fixture operation succeeds")
                .len(),
            1
        );
        let role = standing(&controller).await;
        assert_eq!(role.strikes, 0);
        assert_eq!(role.next_attempt, None);
        assert_eq!(role.convoy, Some(first(&admission)));
        assert_eq!(admission.commits.load(Ordering::SeqCst), 1);
    }

    // #3108: refusals with the same hashes stop retrying on time at LOCAL_RETRY_LIMIT and tell a
    // person once. Reconcile-now and an acknowledgement each admit once more; a changed declaration
    // withdraws the attention and resets the count; an admission ends both.
    #[tokio::test(start_paused = true)]
    async fn refusals_past_the_limit_wait_for_events_with_one_attention() {
        let (controller, admission, clock) = fixture().await;
        let messages = &admission.home().messages;
        let refusal_messages = || async {
            let primitives = messages.primitives();
            let mut count = 0;
            for inbox in primitives.person_inboxes("test").await.expect("person inboxes") {
                count += primitives
                    .inbox_messages(&inbox)
                    .expect("messages")
                    .into_iter()
                    .filter(|(_, message)| {
                        message.spec().subject().is_some_and(|subject| subject.address.as_str() == "project:project/role:standing")
                    })
                    .count();
            }
            count
        };
        let pass = || controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead);
        admission.refused.store(true, Ordering::SeqCst);
        for _ in 0..LOCAL_RETRY_LIMIT {
            assert!(pass().await.is_err());
            clock.advance(ChronoDuration::minutes(16));
        }
        assert_eq!(admission.prepares.load(Ordering::SeqCst), LOCAL_RETRY_LIMIT);
        assert_eq!(refusal_messages().await, 1, "the limit tells a person");
        let role = standing(&controller).await;
        assert_eq!(role.next_attempt, None, "past the limit nothing is due on time");

        // Time alone admits nothing more.
        clock.advance(ChronoDuration::hours(6));
        assert!(pass().await.expect("waits").is_empty());
        assert_eq!(admission.prepares.load(Ordering::SeqCst), LOCAL_RETRY_LIMIT);

        // Reconcile-now tries once; the same refusal raises no second message.
        assert!(controller.reconcile_convoy_ensure_now(&admission, "test", "standing", &Backing::Dead).await.is_err());
        assert_eq!(admission.prepares.load(Ordering::SeqCst), LOCAL_RETRY_LIMIT + 1);
        assert!(pass().await.expect("waits again").is_empty());
        assert_eq!(admission.prepares.load(Ordering::SeqCst), LOCAL_RETRY_LIMIT + 1);
        assert_eq!(refusal_messages().await, 1, "repeated refusals with the same hashes are one message");

        // A person's acknowledgement admits once more; the refusal after it tells them again.
        let waiting = person_messages(messages.primitives(), "test").await;
        acknowledge(messages.primitives(), "test", waiting.first().expect("the refusal waits for a person")).await;
        clock.advance(ChronoDuration::seconds(1));
        assert!(pass().await.is_err());
        assert_eq!(admission.prepares.load(Ordering::SeqCst), LOCAL_RETRY_LIMIT + 2);
        assert!(pass().await.expect("waits after the answered attempt").is_empty());
        assert_eq!(admission.prepares.load(Ordering::SeqCst), LOCAL_RETRY_LIMIT + 2);
        assert_eq!(refusal_messages().await, 2);

        // A changed declaration withdraws the attention and tries again with a fresh count.
        let ensures = admission.ensures();
        let ensure = ensures.get("test", "standing").await.expect("ensure");
        let changed = ConvoyEnsureSpec { workflow_ref: "standing-two".into(), ..ensure.spec.clone() };
        ensures
            .update("test", &InputMeta::from(&ensure.metadata), &ensure.metadata.resource_version, changed.clone())
            .await
            .expect("declaration changed");
        assert!(pass().await.is_err());
        assert_eq!(admission.prepares.load(Ordering::SeqCst), LOCAL_RETRY_LIMIT + 3);
        let open = admission.home().messages.attentions().open("test", Some(Sender::Standing), None).await.expect("attentions");
        assert!(open.is_empty(), "a changed declaration ends the refusal attention: {open:?}");
        assert!(standing(&controller).await.next_attempt.is_some(), "a fresh count retries on time");

        // An admission ends the note.
        admission.refused.store(false, Ordering::SeqCst);
        clock.advance(ChronoDuration::minutes(1));
        assert_eq!(pass().await.expect("admits").len(), 1);
        assert_eq!(standing(&controller).await.convoy, Some(first(&admission)));
    }

    // #2220: live backing raises attention and holds admission; verified death
    // schedules a restart, and three failed generations exhaust the strike budget.
    #[tokio::test(start_paused = true)]
    async fn backing_attention_restart_and_strike_budget() {
        let (controller, admission, clock) = fixture().await;
        controller
            .reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead)
            .await
            .expect("fixture operation succeeds");
        fail_current(&admission).await;
        controller
            .reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Live)
            .await
            .expect("fixture operation succeeds");
        assert_eq!(admission.commits.load(Ordering::SeqCst), 1);
        assert!(hold_open(&admission).await, "live backing holds it for a person");
        for expected_commits in 2..=3 {
            controller
                .reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead)
                .await
                .expect("fixture operation succeeds");
            assert!(!hold_open(&admission).await, "verified death clears the hold");
            clock.advance(ChronoDuration::minutes(3));
            controller
                .reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead)
                .await
                .expect("fixture operation succeeds");
            assert_eq!(admission.commits.load(Ordering::SeqCst), expected_commits);
            fail_current(&admission).await;
        }
        controller
            .reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead)
            .await
            .expect("fixture operation succeeds");
        clock.advance(ChronoDuration::hours(1));
        assert!(controller
            .reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead)
            .await
            .expect("fixture operation succeeds")
            .is_empty());
        assert_eq!(admission.commits.load(Ordering::SeqCst), 3);
        assert!(hold_open(&admission).await, "the restart limit holds it for a person");
    }

    // Behaviour (#4957): a role keeps its one convoy. Each failed crew launch is a strike, by when
    // it ended; once its backoff passes the failed work is relaunched in the convoy, and at the
    // strike limit the role is held with its convoy open and no crew running, until a person's
    // acknowledgement resumes it. No second convoy is admitted.
    #[tokio::test(start_paused = true)]
    async fn a_failed_crew_relaunches_in_its_convoy_up_to_the_hold() {
        let (controller, admission, clock) = fixture().await;
        let pass = || controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead);
        pass().await.expect("admit");
        let convoy = current(&admission);
        // Each launch runs its five seconds before it fails.
        clock.advance(ChronoDuration::seconds(5));
        for strike in 1..=2u32 {
            admission.fail_crew("standing", clock.now(), ChronoDuration::seconds(5));
            pass().await.expect("count the failure");
            let role = standing(&controller).await;
            assert_eq!((role.strikes, role.convoy.as_deref()), (strike, Some(convoy.as_str())));
            assert!(role.next_attempt.is_some_and(|at| at > clock.now()), "the relaunch backs off");
            assert!(admission.relaunched.lock().expect("relaunched").len() < strike as usize, "not before its backoff");
            clock.advance(ChronoDuration::minutes(3));
            let changes = pass().await.expect("relaunch");
            assert!(changes.iter().any(|change| change.contains(&format!("in place as launch standing#{}", strike + 1))), "{changes:?}");
        }
        admission.fail_crew("standing", clock.now(), ChronoDuration::seconds(5));
        let changes = pass().await.expect("hold");
        assert!(changes.iter().any(|change| change.contains("exhausted restart budget")), "{changes:?}");
        assert!(hold_open(&admission).await, "the restart limit holds it for a person");
        clock.advance(ChronoDuration::hours(1));
        assert!(pass().await.expect("held").is_empty(), "held, its crew is not relaunched");
        let role = standing(&controller).await;
        assert_eq!((role.hold, role.convoy.as_deref()), (Some(StandingHold::RestartLimit), Some(convoy.as_str())));

        // The person acknowledges the hold; the role resumes, its crew relaunched in its convoy.
        // The person answers what waits for them: the hold among it.
        let messages = &admission.home().messages;
        for waiting in person_messages(messages.primitives(), "test").await {
            acknowledge(messages.primitives(), "test", &waiting).await;
        }
        clock.advance(ChronoDuration::seconds(1));
        pass().await.expect("resume");
        let relaunched = admission.relaunched.lock().expect("relaunched").clone();
        assert_eq!(
            relaunched.iter().map(|(_, cause)| *cause).collect::<Vec<_>>(),
            [RelaunchCause::Failure, RelaunchCause::Failure, RelaunchCause::Resume]
        );
        assert!(!hold_open(&admission).await, "the resumed role's hold is answered");
        assert_eq!(admission.commits.load(Ordering::SeqCst), 1, "the role keeps one convoy");
        assert_eq!(standing(&controller).await.strikes, 0, "the acknowledgement ended the run");
    }

    // #4310: a commit that fails after creating its convoy has admitted a generation all the same;
    // that generation's failure counts against the restart budget, and no other is admitted for it.
    #[tokio::test(start_paused = true)]
    async fn a_generation_whose_commit_failed_after_creation_still_counts() {
        let (controller, admission, clock) = fixture().await;
        admission.fails_after_create.store(true, Ordering::SeqCst);
        controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.expect("admitted");
        admission.fails_after_create.store(false, Ordering::SeqCst);
        fail_current(&admission).await;
        controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.expect("failure counted");
        assert_eq!(standing(&controller).await.strikes, 1, "the generation's failure is a strike");
        clock.advance(ChronoDuration::minutes(3));
        controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.expect("restarted");
        assert_eq!(admission.commits.load(Ordering::SeqCst), 2, "one successor, after the backoff");
    }

    // #2220: reaping is idempotent for absence and refuses another ensure's
    // convoy before crossing the lifecycle port. One scenario covers the glue.
    #[tokio::test(start_paused = true)]
    async fn reap_checks_ownership_and_delegates_once() {
        let (controller, admission, _) = fixture().await;
        let ensure = admission.ensures().get("test", "standing").await.expect("ensure fixture");
        controller.start_ensured_convoy(&admission, "test", &ensure).await.expect("fixture operation succeeds");
        let generation = first(&admission);
        let reap = |ensure: &'static str, convoy: String| {
            let controller = &controller;
            async move { reap_ensured_convoy(&*controller.reads.convoys, &*controller.teardown, "test", ensure, &convoy).await }
        };
        assert!(reap("foreign", generation.clone()).await.is_err());
        assert_eq!(admission.reaps.load(Ordering::SeqCst), 0);
        reap("standing", generation.clone()).await.expect("fixture operation succeeds");
        assert_eq!(admission.reaps.load(Ordering::SeqCst), 1);
        // An ended launch stays readable on the engine; a generation that is absent is reaped
        // without crossing the lifecycle port.
        reap("standing", "absent#9".into()).await.expect("fixture operation succeeds");
        assert_eq!(admission.reaps.load(Ordering::SeqCst), 1);
    }
    // d9: a role refused because its pinned placement's host had not yet published the harness
    // is admitted on the next pass once the host publishes it, not at the refusal's deadline.
    // A host observation that leaves the placement's harnesses as they were changes nothing.
    #[tokio::test(start_paused = true)]
    async fn a_placement_harness_published_ends_the_refusal_wait() {
        use flotilla_resources::{
            FulfilmentFacts, FulfilmentKindSpec, FulfilmentRealisation, HarnessFacts, Host, HostSpec, HostStatus, PlacementImageSource,
        };
        let (controller, admission, _clock) = fixture().await;
        let hosts = admission.home().reads().keyed::<Host>();
        let host = hosts.create("test", &InputMeta::builder().name("home".into()).build(), HostSpec::default()).await.expect("host");
        hosts.set_status("test", "home", &host.metadata.resource_version, &HostStatus::default()).await.expect("host observed");
        admission
            .home()
            .reads()
            .keyed::<FulfilmentKind>()
            .create(
                "test",
                &InputMeta::builder().name("crews".into()).build(),
                FulfilmentKindSpec::builder()
                    .host_ref("home".into())
                    .pool("pool".into())
                    .realisation(FulfilmentRealisation::DockerPerVessel {
                        image: Some(PlacementImageSource::Literal("crew:pinned".into())),
                    })
                    .build(),
            )
            .await
            .expect("placement");
        let ensures = admission.ensures();
        let ensure = ensures.get("test", "standing").await.expect("ensure fixture");
        let pinned = ConvoyEnsureSpec { placement_policy: Some("crews".into()), ..ensure.spec.clone() };
        ensures
            .update("test", &InputMeta::from(&ensure.metadata), &ensure.metadata.resource_version, pinned.clone())
            .await
            .expect("pinned");

        admission.refused.store(true, Ordering::SeqCst);
        assert!(controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.is_err());
        admission.refused.store(false, Ordering::SeqCst);

        // An observation of something else: the refusal still waits for its deadline.
        let observed = hosts.get("test", "home").await.expect("host");
        let mut status = HostStatus { daemon_generation: Some("other".into()), ..HostStatus::default() };
        hosts.set_status("test", "home", &observed.metadata.resource_version, &status).await.expect("host observed");
        assert!(controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.is_ok());
        assert_eq!(admission.commits.load(Ordering::SeqCst), 0, "waits while the placement's harnesses are unchanged");

        // The host publishes the placement's harness: the next pass admits, the clock unmoved.
        let observed = hosts.get("test", "home").await.expect("host");
        status.fulfilment_facts.insert(
            "crews".into(),
            FulfilmentFacts {
                harnesses: [("standing".into(), HarnessFacts { version: "1".into(), models: Default::default() })].into(),
                ..FulfilmentFacts::default()
            },
        );
        hosts.set_status("test", "home", &observed.metadata.resource_version, &status).await.expect("harness published");
        controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.expect("admitted");
        assert_eq!(admission.commits.load(Ordering::SeqCst), 1);
    }

    // #2220: a named admission dependency arriving invalidates a refusal's
    // deadline and allows the next pass to retry immediately.
    #[tokio::test(start_paused = true)]
    async fn dependency_arrival_invalidates_admission_backoff() {
        let (controller, admission, _) = fixture().await;
        let ensure = admission.ensures().get("test", "standing").await.expect("ensure fixture");
        let absent = controller.ensure_admission_dependency_hash(&admission, "test", &ensure).await.expect("fixture operation succeeds");
        admission.refused.store(true, Ordering::SeqCst);
        assert!(controller.reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead).await.is_err());
        admission
            .home()
            .reads()
            .keyed::<WorkflowTemplate>()
            .create("test", &InputMeta::builder().name("standing".into()).build(), WorkflowTemplateSpec::builder().build())
            .await
            .expect("fixture operation succeeds");
        assert_ne!(
            absent,
            controller.ensure_admission_dependency_hash(&admission, "test", &ensure).await.expect("fixture operation succeeds")
        );
        admission.refused.store(false, Ordering::SeqCst);
        assert_eq!(
            controller
                .reconcile_convoy_ensures(&admission, "test", EnsureSelection::Every, &Backing::Dead)
                .await
                .expect("fixture operation succeeds")
                .len(),
            1
        );
        assert_eq!(admission.commits.load(Ordering::SeqCst), 1);
    }
}
