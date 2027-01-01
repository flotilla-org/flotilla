//! The standing-convoy controller (#5633): a standing role is the convoy that holds it.
//!
//! - [`StandingReconciler::declare`] compares the whole set of roles git declares for a project
//!   with the convoys that hold them, at the project's home: it opens a convoy for a new role,
//!   records what an open one should run instead, and ends the ones no longer declared.
//! - A pass starts each convoy whose crew has not started, and keeps each started one's crew
//!   running: it counts failures, backs off, and holds the role at [`flotilla_resources::standing::FAILURE_LIMIT`].
//! - [`StandingReconciler::roll`] applies what git declares now, or starts the crew again, because
//!   a person asked.
//!
//! What a role is doing is read from its convoy. A refused start is the exception: only this
//! home's memory holds its reason and backoff, so a restarted daemon tries again at once.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError},
};

use chrono::{DateTime, Utc};
use flotilla_charter::ops_entry::materialized_workflow_name;
use flotilla_protocol::NodeId;
use flotilla_resources::{
    attentions::{Attention, Attentions, Fact, OpenAttention, Sender, Subject},
    convoy::engine::{launch_of, standing_name, EngineConvoys, OpenStanding, RelaunchCause},
    convoy_reads::{self, ConvoyRead},
    convoy_records::{ConvoyEnd, ConvoyListing, ConvoyRecord, Ending, OpenLaunches},
    drift_message,
    lifecycle_reads::LifecycleReads,
    membership_changes,
    relaunches::{launch_name, CrewLaunch, CrewLaunchState},
    roll_command,
    standing::{next_start, FAILURES_RESET_AFTER},
    unreadable, Clock, ControllerRetry, ControllerRetryDisposition, ConvoyPhase, DeclaredRole, FulfilmentKind, Host as ResourceHost,
    Project, Repository, RepositoryKey, ResourceError, ResourceProvenance, StandingAdmission, StandingConfiguration, WorkflowTemplate,
    LOCAL_RETRY_LIMIT,
};
use flotilla_store::{
    kind_ports::{KindKeyed, KindQueried},
    CascadeSources,
};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tracing::{debug, warn};

use crate::{
    homes::DefinitionHome,
    placement_wait,
    ports::ConvoyTeardown,
    project_ops::{ProjectOperations, RolesTaken},
    standing::{StandingConvoyAdmission, StandingConvoyBackingInspector},
};

/// What this home remembers of a convoy whose start was refused. Nothing durable holds it: a
/// restarted controller tries at once.
#[derive(Debug, Clone)]
struct Refusal {
    wanted: StandingConfiguration,
    dependencies: String,
    retry: ControllerRetry,
    reason: String,
    refused_at: DateTime<Utc>,
}

impl Refusal {
    /// Whether the refusals reached [`LOCAL_RETRY_LIMIT`]: the role then waits for an event.
    fn past_limit(&self) -> bool {
        self.retry.next_attempt_at().is_none()
    }
}

/// Why a convoy's crew has not started, as its home last found (#5633).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotStarted {
    pub reason: String,
    /// When its home tries again on its own; none when it waits for something to change.
    pub next_attempt: Option<DateTime<Utc>>,
}

/// What a role past the refusal limit needs before its crew is started again.
const REFUSED_NEEDS: &str = "a changed declaration or dependency, an acknowledgement, or a roll";

/// What a failed crew whose vessel gave no reason is told by.
const CREW_FAILED: &str = "its crew failed";

/// The reason a held role gives its person.
fn held_reason(project: &str, role: &str, failures: u32, last: &str) -> String {
    format!(
        "standing convoy's crew failed; {failures} consecutive launches failed; the last: {}; once its cause is fixed, start it again with `{}`",
        last.trim_end(),
        roll_command(project, role)
    )
}

/// What standing-convoy reconciliation reads: each record by its key or an index, and no kind whole.
#[derive(Clone)]
pub struct StandingReads {
    /// The projects; a project's home is judged from every home's copy of it.
    pub projects: Arc<dyn KindQueried<Project>>,
    pub repositories: Arc<dyn KindKeyed<Repository>>,
    pub workflows: Arc<dyn KindKeyed<WorkflowTemplate>>,
    pub fulfilment_kinds: Arc<dyn KindKeyed<FulfilmentKind>>,
    /// A placement's host reference resolves by a Host's name, else its display name.
    pub hosts: Arc<dyn KindQueried<ResourceHost>>,
    pub convoys: Arc<dyn LifecycleReads>,
    /// The cascade a role's workflow resolves through.
    pub cascade: CascadeSources,
    /// How far the views these reads are answered from have reached.
    pub reached: Arc<dyn flotilla_resources::reached::Reached>,
}

/// The convoys a pass visits: every standing one open here, or those a change named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StandingSelection {
    Every,
    Named(BTreeSet<String>),
}

impl StandingSelection {
    /// The convoys either selection visits.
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

/// A standing role by its project and name.
type Role = (String, String);

/// Owns standing convoys' retries, and serializes passes, declared sets and rolls.
#[derive(bon::Builder)]
pub struct StandingReconciler {
    reads: StandingReads,
    engine: Arc<dyn EngineConvoys>,
    attentions: Arc<dyn Attentions>,
    /// This home, which holds the standing convoys of the projects homed here.
    home: NodeId,
    teardown: Arc<dyn ConvoyTeardown>,
    clock: Arc<dyn Clock>,
    /// The daemon's ManifestRoots (#3824 layer 2c).
    manifest_roots: Arc<dyn flotilla_resources::manifest_roots::ManifestRoots>,
    /// The refused starts, by convoy.
    #[builder(skip)]
    refusals: StdMutex<HashMap<String, Refusal>>,
    /// Why an unstarted convoy's previous run still holds it back, by convoy.
    #[builder(skip)]
    torn_down_first: StdMutex<HashMap<String, String>>,
    /// The time each convoy's last pass deferred it to.
    #[builder(skip)]
    next_due: StdMutex<BTreeMap<String, DateTime<Utc>>>,
    /// This home's open launches, followed between full passes.
    #[builder(skip)]
    open: StdMutex<OpenLaunches>,
    /// Held across each pass, declared set and roll, from its reads to its writes.
    #[builder(skip)]
    guard: Mutex<()>,
    /// The convoys its writes reached: each pass reads at least that far.
    #[builder(skip)]
    written: flotilla_schema::reads::Written,
}

fn locked<T>(state: &StdMutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl StandingReconciler {
    /// The earliest time a pass deferred a convoy to.
    pub fn next_due(&self) -> Option<DateTime<Utc>> {
        locked(&self.next_due).values().min().copied()
    }

    /// The convoys deferred to `at` or before.
    pub fn due_by(&self, at: DateTime<Utc>) -> BTreeSet<String> {
        locked(&self.next_due).iter().filter(|(_, due)| **due <= at).map(|(name, _)| name.clone()).collect()
    }

    /// Why the crew of `convoy`, homed here, has not started, where a start was tried.
    pub fn not_started(&self, convoy: &str) -> Option<NotStarted> {
        if let Some(reason) = locked(&self.torn_down_first).get(convoy) {
            return Some(NotStarted { reason: reason.clone(), next_attempt: None });
        }
        let refusals = locked(&self.refusals);
        let refusal = refusals.get(convoy)?;
        Some(NotStarted { reason: refusal.reason.clone(), next_attempt: refusal.retry.next_attempt_at() })
    }

    fn due_at(&self, convoy: &str, at: DateTime<Utc>) {
        locked(&self.next_due).insert(convoy.to_owned(), at);
    }

    /// Forgets what this home remembers of `convoy`'s refused starts.
    fn forget(&self, convoy: &str) {
        locked(&self.refusals).remove(convoy);
        locked(&self.torn_down_first).remove(convoy);
    }

    /// Waits until the reads hold what this controller wrote last.
    async fn caught_up(&self) {
        self.reads.reached.at_least(&self.written.tokens()).await;
    }

    /// Whether this home is `project`'s home, which alone holds its standing convoys.
    async fn is_project_home(&self, namespace: &str, project: &str) -> Result<bool, String> {
        Ok(match crate::homes::project_home(&*self.reads.projects, &*self.manifest_roots, namespace, project, &self.home).await? {
            DefinitionHome::Unheld => true,
            DefinitionHome::Undecided(_) => false,
            DefinitionHome::At(home) => home == self.home,
        })
    }

    /// Every convoy that holds or held `role` at any home and has not retired, or that is open and
    /// would hold it once adopted.
    fn of_role(&self, (project, role): &Role) -> Result<Vec<ConvoyRead>, String> {
        let convoys = self.reads.convoys.as_ref();
        let records = convoys.convoys()?;
        let standing = standing_name(project, role)?;
        let ConvoyListing { records: mut held, unreadable: unread } = records.launches_of(&standing, project)?;
        unreadable::no_launch(&unread)?;
        // One the role adopted keeps the launch name it was admitted under (#4958).
        let ConvoyListing { records: open, unreadable: unread } = records.open_of_role(project, role)?;
        unreadable::no_launch(unread.iter().filter(|launch| launch.role.as_ref().is_none_or(|held| held == role)))?;
        held.extend(open.into_iter().filter(|convoy| convoy.launch_of != standing));
        convoy_reads::of_launches(convoys, held)
    }
}

/// What a project's git declares, against the convoys that hold its roles.
impl StandingReconciler {
    /// Applies `roles`, every standing role git declares for `project` now, as host `reader` read
    /// them, at the project's home. A set from a host the project's charter is no longer bound to
    /// is refused: it may be older than the bound host's. Applying the same set again changes nothing.
    /// A pass then starts what this opened. Returns what changed, and the roles whose open convoy
    /// lives at another home, which `operations` names, and which this one cannot change.
    pub async fn declare(
        &self,
        namespace: &str,
        project: &str,
        reader: &str,
        roles: &[DeclaredRole],
        operations: &dyn ProjectOperations,
    ) -> Result<RolesTaken, String> {
        let _guard = self.guard.lock().await;
        self.caught_up().await;
        if !self.is_project_home(namespace, project).await? {
            return Err(format!("project {project} is not homed at {}, which holds its standing convoys", self.home));
        }
        let members = match self.reads.projects.get(namespace, project).await {
            Ok(definition) => definition.spec.repositories,
            Err(ResourceError::NotFound { .. }) => return Err(format!("project {project} is not held here")),
            Err(error) => return Err(error.to_string()),
        };
        let bound = members.into_iter().filter_map(|member| Some(member.charter_store?.host)).collect::<BTreeSet<_>>();
        if !bound.is_empty() && !bound.contains(reader) {
            let bound = bound.into_iter().collect::<Vec<_>>().join(", ");
            return Err(format!("project {project} is bound to {bound}, so its standing roles are not taken from {reader}"));
        }
        let mut declared = BTreeMap::new();
        for role in roles {
            if declared.insert(role.role.as_str(), role).is_some() {
                return Err(format!("project {project} declares standing role `{}` twice", role.role));
            }
        }
        // Read whole or not at all: a convoy that does not read may hold a declared role.
        let ConvoyListing { records, unreadable: unread } = self.reads.convoys.convoys()?.of_project(project)?;
        unreadable::no_launch(&unread)?;
        let mut changes = Vec::new();
        for role in declared.values() {
            let held: Vec<&ConvoyRecord> = records.iter().filter(|convoy| convoy.role() == role.role).collect();
            changes.extend(self.written.collecting(self.declare_role(project, role, &held)).await?);
        }
        let here = self.home.to_string();
        let mut unapplied = Vec::new();
        for convoy in records.iter().filter(|convoy| convoy.home != here && convoy.standing() && convoy.ended.is_none()) {
            let role = convoy.role();
            let said = match declared.get(role) {
                Some(declared) if convoy.wanted.as_deref().or_else(|| convoy.configuration()) == Some(&declared.configuration) => continue,
                Some(_) => "its changed settings were not applied",
                None => "it is no longer declared, but was not closed",
            };
            let host = operations.home_named(&convoy.home).await;
            unapplied.push(format!(
                "{role}@{project}: {said}: its convoy {name} lives on {host}, which is not the project's home; run \
                 `flotilla convoy abandon {name} --reason <why>`, then `flotilla project refresh {project}`",
                name = convoy.name
            ));
        }
        for convoy in records.iter().filter(|convoy| convoy.home == here && !declared.contains_key(convoy.role())) {
            changes.extend(self.written.collecting(self.withdraw(namespace, project, convoy)).await?);
        }
        Ok(RolesTaken { changes, unapplied })
    }

    /// Applies one declared role, given the convoys of `held` at its address.
    async fn declare_role(&self, project: &str, declared: &DeclaredRole, held: &[&ConvoyRecord]) -> Result<Option<String>, String> {
        let (role, configuration) = (&declared.role, &declared.configuration);
        let here = |convoy: &ConvoyRecord| convoy.home == self.home.as_str();
        let earliest = |convoy: &&&ConvoyRecord| (convoy.admitted_at, convoy.name.clone());
        let open = |standing: bool| held.iter().filter(move |convoy| convoy.ended.is_none() && convoy.standing() == standing);
        if let Some(convoy) = open(true).filter(|convoy| here(convoy)).min_by_key(earliest) {
            let wanted = (!convoy.started() || convoy.configuration() != Some(configuration)).then_some(configuration);
            if convoy.wanted.as_deref() == wanted {
                return Ok(None);
            }
            self.engine.want(convoy, wanted).await?;
            return Ok(Some(match wanted {
                Some(_) => format!("{role}@{project}: its settings changed"),
                None => format!("{role}@{project}: runs its declared settings"),
            }));
        }
        // An open convoy at another home holds the role: none opens beside it (#4861).
        if open(true).next().is_some() {
            debug!(project, role, "standing role held by an open convoy at another home");
            return Ok(None);
        }
        // An ordinary convoy already open at this address becomes the role's (#4958), once a pass
        // relaunches its crew under what it is given here to want.
        if let Some(convoy) = open(false).filter(|convoy| here(convoy)).min_by_key(earliest) {
            if convoy.wanted.as_deref() == Some(configuration) {
                return Ok(None);
            }
            self.engine.want(convoy, Some(configuration)).await?;
            return Ok(Some(format!("{role}@{project}: adopting convoy {}", convoy.name)));
        }
        // A role whose convoy ended stays ended while git says the same of it.
        let last = held.iter().filter(|convoy| convoy.standing()).max_by(|a, b| a.standing_order().cmp(&b.standing_order()));
        if last.and_then(|convoy| self.last_declared(convoy)) == Some(configuration) {
            return Ok(None);
        }
        let name = self.engine.open_standing(&OpenStanding { project: project.to_owned(), declared: declared.clone() }).await?;
        Ok(Some(format!("{role}@{project}: opened convoy {name}")))
    }

    /// Ends `convoy`, homed here, whose role `project` no longer declares: a standing one is ended
    /// and retired, and one waiting to be adopted is left as the ordinary convoy it is.
    async fn withdraw(&self, namespace: &str, project: &str, convoy: &ConvoyRecord) -> Result<Option<String>, String> {
        let role = convoy.role();
        if !convoy.standing() {
            if convoy.ended.is_none() && convoy.wanted.is_some() {
                self.engine.want(convoy, None).await?;
            }
            return Ok(None);
        }
        self.forget(&convoy.name);
        self.clear_holds(namespace, &(project.to_owned(), role.to_owned())).await?;
        self.attentions.clear(namespace, Sender::Standing, &subject(project, role)).await?;
        self.teardown.withdraw(namespace, &convoy.name, &format!("project {project} no longer declares standing role {role}")).await?;
        Ok(convoy.ended.is_none().then(|| format!("{role}@{project}: closed convoy {}, no longer declared", convoy.name)))
    }

    /// What git declared of ended convoy `convoy`'s role as far as its home knows: none once the
    /// role was withdrawn, so declaring it again opens another.
    fn last_declared<'a>(&self, convoy: &'a ConvoyRecord) -> Option<&'a StandingConfiguration> {
        match &convoy.ended {
            Some(Ending::Held(ConvoyEnd::NotDeclared { .. }, _)) => None,
            _ if self.engine.withdrawn(convoy) => None,
            _ => convoy.wanted.as_deref().or_else(|| convoy.configuration()),
        }
    }
}

/// The standing role its drift and refusal attentions are about.
fn subject(project: &str, role: &str) -> Subject {
    Subject::StandingRole { project: project.to_owned(), role: role.to_owned() }
}

/// The current one of a role's `runs`: its open one, else the one that ended last.
fn current_run<'a>(runs: impl Iterator<Item = &'a ConvoyRead>) -> Option<&'a ConvoyRead> {
    runs.max_by(|a, b| a.launch.standing_order().cmp(&b.launch.standing_order()))
}

/// The passes that start standing convoys and keep them running.
impl StandingReconciler {
    /// Visits the roles of the standing convoys `selection` names.
    pub async fn reconcile(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        selection: StandingSelection,
        backing: &dyn StandingConvoyBackingInspector,
    ) -> Result<Vec<String>, String> {
        let _guard = self.guard.lock().await;
        self.caught_up().await;
        let records = self.reads.convoys.convoys()?;
        let names = match selection {
            StandingSelection::Every => {
                let open = locked(&self.open).read(records)?;
                // Each full pass tells afresh when it next owes work.
                locked(&self.next_due).clear();
                locked(&self.refusals).retain(|convoy, _| open.contains(convoy));
                locked(&self.torn_down_first).retain(|convoy, _| open.contains(convoy));
                open
            }
            StandingSelection::Named(names) => names,
        };
        let mut roles = BTreeSet::<Role>::new();
        for name in names {
            // Each convoy visited tells afresh when it next owes work.
            locked(&self.next_due).remove(&name);
            for convoy in records.named(&name, None)?.records {
                if convoy.ended.is_none() && (convoy.standing() || convoy.wanted.is_some()) {
                    roles.insert((convoy.project.clone(), convoy.role().to_owned()));
                }
            }
        }
        let (mut changes, mut errors) = (Vec::new(), Vec::new());
        for role in roles {
            match self.reconcile_role(admission, namespace, &role, backing).await {
                Ok(changed) => changes.extend(changed),
                Err(error) => errors.push(format!("{}@{}: {error}", role.1, role.0)),
            }
        }
        match (errors.is_empty(), changes.is_empty()) {
            (true, _) => Ok(changes),
            (false, true) => Err(errors.join("; ")),
            (false, false) => Err(format!("{}; successful changes: {}", errors.join("; "), changes.join(", "))),
        }
    }

    async fn reconcile_role(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        role: &Role,
        backing: &dyn StandingConvoyBackingInspector,
    ) -> Result<Vec<String>, String> {
        let mut convoys = self.of_role(role)?;
        // Every home retires its own convoys another home's earlier one supersedes, the project's
        // home or not: two homes may each have opened one (#4861).
        if let Some(retired) = self.retire_superseded(namespace, role, &convoys).await? {
            return Ok(vec![retired]);
        }
        match self.reads.projects.get(namespace, &role.0).await {
            Ok(project) if project.metadata.deletion_timestamp.is_none() => {}
            Ok(_) | Err(ResourceError::NotFound { .. }) => return Err(format!("Project/{} is absent", role.0)),
            Err(error) => return Err(format!("could not read Project/{}: {error}", role.0)),
        }
        let standing_open = convoys.iter().any(|convoy| convoy.launch.standing() && !convoy.is_over());
        // An ordinary convoy of the address concerns its role only while it waits to be adopted.
        convoys.retain(|convoy| convoy.launch.standing() || (!standing_open && convoy.here && convoy.launch.wanted.is_some()));
        let Some(convoy) = current_run(convoys.iter()).filter(|convoy| convoy.here && !convoy.is_over()) else {
            return Ok(Vec::new());
        };
        // One opened here before another host was known to be the project's home still starts: it holds
        // the role, and no other host can start it.
        if convoy.launch.started() && !self.is_project_home(namespace, &role.0).await? {
            debug!(project = %role.0, role = %role.1, "leaving a standing convoy away from its project's home");
            return Ok(Vec::new());
        }
        let changed = if !convoy.launch.started() {
            let previous = current_run(convoys.iter().filter(|run| run.here && run.is_over()));
            self.start(admission, namespace, role, convoy, previous, backing).await?
        } else if !convoy.launch.standing() {
            self.adopt(admission, namespace, role, convoy).await?
        } else {
            self.keep_running(admission, namespace, role, convoy).await?
        };
        Ok(changed.into_iter().collect())
    }

    /// A standing role holds at most one open convoy (#4861, #4957), but two homes may each open
    /// one before either reads the other's. Every home orders the role's open convoys alike, by
    /// when they opened and then their home and name; the earliest holds the role, and each home
    /// abandons its own later ones. A started one still Pending cannot be abandoned yet; its next
    /// phase wakes a pass.
    async fn retire_superseded(&self, namespace: &str, (project, role): &Role, convoys: &[ConvoyRead]) -> Result<Option<String>, String> {
        let key = |convoy: &ConvoyRead| (convoy.launch.admitted_at, convoy.launch.home.clone(), convoy.name().to_owned());
        let open: Vec<&ConvoyRead> = convoys.iter().filter(|convoy| convoy.launch.standing() && !convoy.is_over()).collect();
        let Some(holder) = open.iter().map(|convoy| key(convoy)).min() else { return Ok(None) };
        let superseded: BTreeSet<&str> = open
            .iter()
            .filter(|convoy| convoy.here && key(convoy) != holder)
            .filter(|convoy| !convoy.launch.started() || convoy.phase != ConvoyPhase::Pending)
            .map(|convoy| convoy.name())
            .collect();
        if superseded.is_empty() {
            return Ok(None);
        }
        let (_, home, holder) = holder;
        let reason = format!("standing role {role}@{project} is held by its earlier convoy {holder} at {home}");
        for convoy in &superseded {
            warn!(%project, %role, %convoy, %holder, %home, "abandoning a superseded standing convoy");
            self.written.collecting(self.teardown.abandon(namespace, convoy, &reason)).await?;
            self.forget(convoy);
        }
        Ok(Some(format!("{role}@{project}: retired superseded convoy {}", superseded.into_iter().collect::<Vec<_>>().join(", "))))
    }

    /// Starts the crew of `convoy`, which has none, once `previous`, the role's last ended convoy
    /// here, is verified torn down.
    async fn start(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        role: &Role,
        convoy: &ConvoyRead,
        previous: Option<&ConvoyRead>,
        backing: &dyn StandingConvoyBackingInspector,
    ) -> Result<Option<String>, String> {
        if let Some(previous) = previous.filter(|previous| previous.phase != ConvoyPhase::Abandoned) {
            if let Err(reason) = backing.verify_backing_dead(&previous.launch).await {
                let reason = format!("standing convoy teardown held: {reason}");
                warn!(convoy = %previous.name(), %reason, "a standing role's previous convoy still holds what it used");
                locked(&self.torn_down_first).insert(convoy.name().to_owned(), reason.clone());
                // The hold on a convoy begins as it ends.
                let began = previous.finished_at().unwrap_or(previous.launch.admitted_at);
                self.raise_hold(namespace, previous.name(), &reason, began).await?;
                return Ok(None);
            }
            self.clear_holds(namespace, role).await?;
        }
        locked(&self.torn_down_first).remove(convoy.name());
        let wanted = wanted(convoy)?;
        let dependencies = self.dependencies(namespace, &role.0, &role.1, wanted).await?;
        if self.refusal_waits(namespace, role, convoy.name(), wanted, &dependencies).await? {
            return Ok(None);
        }
        let (started, awaits_look) = placement_wait::noting(self.start_now(admission, namespace, role, convoy, wanted)).await;
        match started {
            Ok(started) => Ok(Some(started)),
            Err(error) => Err(self.refused(namespace, role, convoy.name(), wanted, dependencies, (error, awaits_look)).await?),
        }
    }

    /// Prepares and starts the crew of `convoy` with `wanted`, past any wait.
    async fn start_now(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        held: &Role,
        convoy: &ConvoyRead,
        wanted: &StandingConfiguration,
    ) -> Result<String, String> {
        let (project, role) = held;
        let (standing, prepared) = self.prepare(admission, namespace, project, role, wanted).await?;
        self.written.collecting(admission.start(namespace, &convoy.launch, &standing, prepared)).await?;
        self.forget(convoy.name());
        self.clear_holds(namespace, held).await?;
        self.attentions.clear(namespace, Sender::Standing, &subject(project, role)).await?;
        Ok(format!("{role}@{project}: started convoy {}", convoy.name()))
    }

    async fn prepare(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        project: &str,
        role: &str,
        configuration: &StandingConfiguration,
    ) -> Result<(StandingAdmission, crate::convoy_admission::PreparedConvoyAdmission), String> {
        let standing = StandingAdmission { project_ref: project.to_owned(), role: role.to_owned(), configuration: configuration.clone() };
        admission.prepare(namespace, &standing).await
    }

    /// Makes `convoy`, an ordinary one open at the role's address, the role's (#4958): its crew is
    /// relaunched under what it was given to want, and it holds the role from then on.
    async fn adopt(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        role: &Role,
        convoy: &ConvoyRead,
    ) -> Result<Option<String>, String> {
        let wanted = wanted(convoy)?;
        let reason = format!("adopted by standing role {}@{}", role.1, role.0);
        self.apply_wanted(admission, namespace, role, convoy, wanted, &reason).await
    }

    /// Relaunches `convoy`'s crew under `wanted`, unless a refusal of it still waits.
    async fn apply_wanted(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        role: &Role,
        convoy: &ConvoyRead,
        wanted: &StandingConfiguration,
        reason: &str,
    ) -> Result<Option<String>, String> {
        let dependencies = self.dependencies(namespace, &role.0, &role.1, wanted).await?;
        if self.refusal_waits(namespace, role, convoy.name(), wanted, &dependencies).await? {
            return Ok(None);
        }
        let (rolled, awaits_look) = placement_wait::noting(self.roll_onto(admission, namespace, role, convoy, wanted, reason)).await;
        match rolled {
            Ok(launches) => Ok(Some(format!("{}@{}: {reason}, as launch {}", role.1, role.0, launches.join(", ")))),
            Err(error) => Err(self.refused(namespace, role, convoy.name(), wanted, dependencies, (error, awaits_look)).await?),
        }
    }

    /// Relaunches `convoy`'s crew in place under `configuration`, prepared now, for `changes`.
    async fn roll_onto(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        role: &Role,
        convoy: &ConvoyRead,
        configuration: &StandingConfiguration,
        changes: &str,
    ) -> Result<Vec<String>, String> {
        let (standing, prepared) = self.prepare(admission, namespace, &role.0, &role.1, configuration).await?;
        let launches = self.written.collecting(admission.roll(namespace, &convoy.launch, &standing, prepared, changes)).await?;
        self.forget(convoy.name());
        self.clear_holds(namespace, role).await?;
        self.attentions.clear(namespace, Sender::Standing, &subject(&role.0, &role.1)).await?;
        Ok(launches)
    }

    /// Keeps started convoy `convoy`'s crew running (#4957): each launch of it that failed since the
    /// last counted is counted, and once its backoff has passed the failed works are relaunched in
    /// the convoy. At the failure limit ([`next_start`]) the role is held, its convoy open with no crew running, until
    /// a person acknowledges the hold or rolls it, or git changes its entry: the changed entry is
    /// then what it starts with.
    async fn keep_running(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        role: &Role,
        convoy: &ConvoyRead,
    ) -> Result<Option<String>, String> {
        self.observe_drift(namespace, role, &convoy.launch).await?;
        let failed = failed_launches(admission.crew_launches(&convoy.launch).await?);
        let Some(last) = failed.last() else {
            // A crew running again answers its role's holds.
            self.clear_holds(namespace, role).await?;
            return Ok(None);
        };
        let (failures, last_at) = count(convoy.launch.failures, convoy.launch.last_failure_at, &failed);
        if Some(last_at) != convoy.launch.last_failure_at {
            self.written.collecting(self.engine.count_failures(&convoy.launch, failures, last_at)).await?;
        }
        let works: Vec<String> = failed.iter().map(|launch| launch.work.clone()).collect();
        let cause = match next_start(failures, last_at) {
            Some(at) if at > self.clock.now() => {
                self.due_at(convoy.name(), at);
                return Ok(None);
            }
            Some(_) => RelaunchCause::Failure,
            None => {
                if let Some(wanted) = convoy.launch.wanted.as_deref() {
                    let reason = format!("starting again with its changed settings after {}", last.reason);
                    let applied = self.apply_wanted(admission, namespace, role, convoy, wanted, &reason).await;
                    if !matches!(applied, Ok(None)) {
                        return applied;
                    }
                }
                let held = Subject::convoy(convoy.name().to_owned());
                if self.attentions.acknowledged(namespace, Sender::Standing, &held, last_at).await?.is_none() {
                    if self.attentions.open(namespace, Some(Sender::Standing), Some(&held)).await?.is_empty() {
                        let reason = held_reason(&role.0, &role.1, failures, &last.reason);
                        self.raise_hold(namespace, convoy.name(), &reason, last_at).await?;
                        return Ok(Some(format!("{}@{}: held after {failures} failures in a row", role.1, role.0)));
                    }
                    return Ok(None);
                }
                RelaunchCause::Resume
            }
        };
        let launched = self.written.collecting(admission.relaunch(&convoy.launch, &works, cause, &last.reason)).await?;
        self.clear_holds(namespace, role).await?;
        Ok(Some(format!(
            "{}@{}: relaunched convoy {} in place as launch {} ({}): {}",
            role.1,
            role.0,
            convoy.name(),
            launched.join(", "),
            cause.as_str(),
            last.reason
        )))
    }
}

/// What a convoy that waits to start, or to be adopted, is to run.
fn wanted(convoy: &ConvoyRead) -> Result<&StandingConfiguration, String> {
    convoy.launch.wanted.as_deref().ok_or_else(|| format!("convoy {} wants no configuration to start with", convoy.name()))
}

/// One failed crew launch of a standing convoy.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FailedLaunch {
    work: String,
    requested_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    reason: String,
}

/// The current crew launches of `launches` that failed, by when they ended.
fn failed_launches(launches: Vec<CrewLaunch>) -> Vec<FailedLaunch> {
    let mut failed: Vec<FailedLaunch> = launches
        .into_iter()
        .filter_map(|launch| match launch.state {
            CrewLaunchState::Failed { requested_at, ended_at, reason, .. } => {
                let reason =
                    format!("{}: {}", launch_name(&launch.work, launch.number), if reason.is_empty() { CREW_FAILED } else { &reason });
                Some(FailedLaunch { work: launch.work, requested_at, ended_at, reason })
            }
            CrewLaunchState::Running => None,
        })
        .collect();
    failed.sort_by(|a, b| (a.ended_at, &a.work).cmp(&(b.ended_at, &b.work)));
    failed
}

/// `failures` in a row, the last counted at `last`, with those of `failed` that ended since counted
/// too, and when the last of them ended. `failed` is not empty.
fn count(failures: u32, last: Option<DateTime<Utc>>, failed: &[FailedLaunch]) -> (u32, DateTime<Utc>) {
    let since = failed.iter().filter(|launch| last.is_none_or(|last| launch.ended_at > last));
    let (failures, last) = since.fold((failures, last), |(failures, _), launch| {
        let ran_long = launch.ended_at - launch.requested_at >= FAILURES_RESET_AFTER;
        (if ran_long { 1 } else { failures.saturating_add(1) }, Some(launch.ended_at))
    });
    (failures, last.unwrap_or_else(|| failed.last().map_or(DateTime::<Utc>::MIN_UTC, |launch| launch.ended_at)))
}

/// Refused starts.
impl StandingReconciler {
    /// Records that starting `convoy` was refused, and backs the next attempt off; at
    /// [`LOCAL_RETRY_LIMIT`] refusals in a row the role stops retrying on time and tells a person,
    /// once while the refusals run. A refusal is no failure: no crew ran. One that only
    /// `awaits_look`, whose host has not said yet what is there, is tried again for as long as that
    /// lasts (#6152). Returns what the pass reports.
    async fn refused(
        &self,
        namespace: &str,
        (project, role): &Role,
        convoy: &str,
        wanted: &StandingConfiguration,
        dependencies: String,
        (reason, awaits_look): (String, bool),
    ) -> Result<String, String> {
        warn!(%project, %role, %convoy, %reason, "starting a standing convoy was refused");
        let now = self.clock.now();
        let retry = {
            let mut refusals = locked(&self.refusals);
            let previous = refusals.get(convoy).map(|refusal| &refusal.retry);
            let counted = previous.filter(|_| !awaits_look);
            let mut retry = ControllerRetry::retryable(counted, now, flotilla_resources::PROVISIONING_RETRY_BACKOFF);
            if awaits_look {
                // Neither a refusal more nor an end of those before it.
                retry.attempts = previous.map_or(0, |retry| retry.attempts);
            } else if retry.attempts >= LOCAL_RETRY_LIMIT {
                retry.disposition = ControllerRetryDisposition::Terminal { needs: REFUSED_NEEDS.to_owned() };
            }
            let refusal = Refusal { wanted: wanted.clone(), dependencies, retry: retry.clone(), reason: reason.clone(), refused_at: now };
            refusals.insert(convoy.to_owned(), refusal);
            retry
        };
        let refusals = retry.attempts;
        let Some(retry_at) = retry.next_attempt_at() else {
            let fact = Fact::Refused { project: project.clone(), role: role.clone(), convoy: convoy.to_owned() };
            // The same refusal is one open attention; a person's acknowledgement answers the
            // refusals before it, and a later one tells them again.
            self.attentions.raise(namespace, &Attention::new(fact, reason.clone(), now)).await?;
            return Ok(format!("admission refused ({refusals} consecutive refusals); waiting for {REFUSED_NEEDS}: {reason}"));
        };
        self.due_at(convoy, retry_at);
        Ok(format!("admission refused ({refusals} consecutive refusals); retry at {retry_at}: {reason}"))
    }

    /// Whether `convoy`'s refused start still waits, telling the pass when a timed wait ends. A
    /// changed declaration or dependency ends the wait and resets the count; a changed declaration
    /// also withdraws the refusal attention. Past [`LOCAL_RETRY_LIMIT`] refusals only a person's
    /// acknowledgement since the last one ends it otherwise, and the count stays, so the next
    /// refusal waits again.
    async fn refusal_waits(
        &self,
        namespace: &str,
        (project, role): &Role,
        convoy: &str,
        wanted: &StandingConfiguration,
        dependencies: &str,
    ) -> Result<bool, String> {
        let Some(refusal) = locked(&self.refusals).get(convoy).cloned() else { return Ok(false) };
        if refusal.wanted != *wanted || refusal.dependencies != dependencies {
            locked(&self.refusals).remove(convoy);
            if refusal.past_limit() && refusal.wanted != *wanted {
                self.attentions.clear(namespace, Sender::Standing, &subject(project, role)).await?;
            }
            return Ok(false);
        }
        if let Some(retry_at) = refusal.retry.next_attempt_at() {
            if retry_at <= self.clock.now() {
                return Ok(false);
            }
            self.due_at(convoy, retry_at);
            return Ok(true);
        }
        let acknowledged = self.attentions.acknowledged(namespace, Sender::Standing, &subject(project, role), refusal.refused_at).await?;
        Ok(acknowledged.is_none())
    }

    /// Fingerprint the named resources consulted by standing-convoy admission.
    /// A changed fingerprint invalidates a read-only refusal's deadline so the
    /// next reconciliation pass can retry immediately.
    async fn dependencies(
        &self,
        namespace: &str,
        project_ref: &str,
        role: &str,
        configuration: &StandingConfiguration,
    ) -> Result<String, String> {
        let mut versions = BTreeMap::new();
        let project = match self.reads.projects.get_read(namespace, project_ref).await {
            Ok(project) => {
                versions.insert(format!("Project/{}", project_ref), project.object.metadata.resource_version.clone());
                Some(project.object)
            }
            Err(error) => {
                versions.insert(format!("Project/{}", project_ref), format!("absent:{error}"));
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
        let cascade = match self.reads.projects.get(namespace, project_ref).await {
            Ok(project) => match self.reads.cascade.cascade(namespace, project_ref, &project.spec).await {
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
        let workflow_ref = declared_workflow(role, configuration, cascade.as_ref());
        let mut workflow_names = BTreeSet::from([materialized_workflow_name(project_ref, workflow_ref), workflow_ref.to_string()]);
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
        if let Some(name) = &configuration.placement_policy {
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
        let encoded = serde_json::to_vec(&versions).map_err(|error| format!("serialize standing admission dependencies: {error}"))?;
        Ok(format!("{:x}", Sha256::digest(encoded)))
    }
}

/// What a person rolls (#5633).
impl StandingReconciler {
    /// Rolls `convoy`, homed here, because a person asked, waiting out no backoff or hold:
    /// - one whose crew has not started is started now;
    /// - a started one runs what its role declares now, and a failed crew is launched again, its
    ///   failures forgotten;
    /// - for one that has ended, the role is opened again, in a new convoy, with what it last ran.
    pub async fn roll(&self, admission: &dyn StandingConvoyAdmission, namespace: &str, convoy: &str) -> Result<String, String> {
        let _guard = self.guard.lock().await;
        let RollDue { role, convoy, roll } = self.roll_due(admission, namespace, convoy).await?;
        match roll {
            Roll::Nothing => Ok(format!("{}@{} already runs its declared settings", role.1, role.0)),
            Roll::Open(configuration) => self.open_again(admission, namespace, &role, &convoy, configuration).await,
            Roll::Start(configuration) => self.start_now(admission, namespace, &role, &convoy, &configuration).await,
            Roll::Relaunch(configuration, changes) => {
                let launches = self.roll_onto(admission, namespace, &role, &convoy, &configuration, &changes).await?;
                Ok(format!(
                    "{}@{} relaunched convoy {} in place as launch {}: {changes}",
                    role.1,
                    role.0,
                    convoy.name(),
                    launches.join(", ")
                ))
            }
        }
    }

    /// The project and the repositories a roll of `convoy` would admit a crew with now; none when
    /// it is refused before that, or has nothing to apply.
    pub async fn roll_admits(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        convoy: &str,
    ) -> Option<(String, Vec<RepositoryKey>)> {
        let _guard = self.guard.lock().await;
        let RollDue { role, roll, .. } = self.roll_due(admission, namespace, convoy).await.ok()?;
        match roll {
            Roll::Nothing => None,
            Roll::Open(configuration) | Roll::Start(configuration) | Roll::Relaunch(configuration, _) => {
                Some((role.0, configuration.repositories))
            }
        }
    }

    /// What a roll of `convoy` does now, or why it is refused.
    async fn roll_due(&self, admission: &dyn StandingConvoyAdmission, namespace: &str, convoy: &str) -> Result<RollDue, String> {
        self.caught_up().await;
        let Some(convoy) = convoy_reads::here(self.reads.convoys.as_ref(), convoy)? else {
            return Err(format!("convoy {convoy} is not held here"));
        };
        if !convoy.launch.standing() {
            return Err(format!("convoy {} holds no standing role: only a standing convoy is rolled", convoy.name()));
        }
        let role: Role = (convoy.launch.project.clone(), convoy.role().to_owned());
        if !self.is_project_home(namespace, &role.0).await? {
            return Err(format!("project {} is not homed here, where convoy {} is", role.0, convoy.name()));
        }
        if convoy.is_over() {
            let roll = Roll::Open(self.reopens_with(&role, &convoy)?);
            return Ok(RollDue { role, convoy, roll });
        }
        if !convoy.launch.started() {
            let roll = Roll::Start(wanted(&convoy)?.clone());
            return Ok(RollDue { role, convoy, roll });
        }
        let configuration = convoy
            .launch
            .wanted
            .as_deref()
            .or_else(|| convoy.launch.configuration())
            .ok_or_else(|| format!("convoy {} records no settings to start with; refresh project {}", convoy.name(), role.0))?
            .clone();
        let failed = failed_launches(admission.crew_launches(&convoy.launch).await?);
        // A declaration still naming repositories its Project left would be started on them
        // (#4847): its operational entries must be read again first.
        let stale = self.membership_drift(namespace, &role, &configuration).await?;
        if !stale.is_empty() {
            return Err(format!(
                "{}@{}: {}; refresh project {} so its operational entries move onto its repositories, then roll",
                role.1,
                role.0,
                stale.join("; "),
                role.0
            ));
        }
        let mut changes = convoy.launch.changes();
        changes.extend(failed.last().map(|launch| format!("start again after {}", launch.reason)));
        let roll = if changes.is_empty() { Roll::Nothing } else { Roll::Relaunch(configuration, changes.join("; ")) };
        Ok(RollDue { role, convoy, roll })
    }

    /// What the role of ended convoy `ended` is opened again with, or why it is not.
    fn reopens_with(&self, role: &Role, ended: &ConvoyRead) -> Result<StandingConfiguration, String> {
        let (project, name) = role;
        if ended.launch.retired {
            return Err(format!("convoy {} has retired: its role is held by a later convoy, or no longer declared", ended.name()));
        }
        if let Some(open) = self.of_role(role)?.iter().find(|convoy| !convoy.is_over()) {
            return Err(format!("{name}@{project} is held by open convoy {}", open.name()));
        }
        self.last_declared(&ended.launch)
            .cloned()
            .ok_or_else(|| format!("{name}@{project} cannot be opened again: its project does not declare it"))
    }

    /// Opens the role of ended convoy `ended` again with `configuration` and starts it.
    async fn open_again(
        &self,
        admission: &dyn StandingConvoyAdmission,
        namespace: &str,
        role: &Role,
        ended: &ConvoyRead,
        configuration: StandingConfiguration,
    ) -> Result<String, String> {
        let (project, name) = role;
        let declared = DeclaredRole { role: name.clone(), title: ended.launch.title.clone(), configuration };
        let open = OpenStanding { project: project.clone(), declared: declared.clone() };
        let opened = self.written.collecting(self.engine.open_standing(&open)).await?;
        self.caught_up().await;
        let convoy = convoy_reads::held(self.reads.convoys.as_ref(), &opened)?;
        // The convoy is open: a start refused here is a pass's to try again.
        match self.start_now(admission, namespace, role, &convoy, &declared.configuration).await {
            Ok(_) => Ok(format!("{name}@{project} opened again as convoy {opened}")),
            Err(error) => Ok(format!("{name}@{project} opened again as convoy {opened}, not started yet: {error}")),
        }
    }
}

/// A roll of `convoy`, which holds `role`.
struct RollDue {
    role: Role,
    convoy: ConvoyRead,
    roll: Roll,
}

/// What a roll does.
enum Roll {
    /// Its crew runs what the role declares.
    Nothing,
    /// Opens the role of an ended convoy again.
    Open(StandingConfiguration),
    /// Starts a crew that has not started.
    Start(StandingConfiguration),
    /// Relaunches the crew in place, for the changes said.
    Relaunch(StandingConfiguration, String),
}

/// What people are told.
impl StandingReconciler {
    /// Raises or clears the role's drift attention from how what `convoy` runs differs from what
    /// its role declares, and from its project's repositories.
    async fn observe_drift(&self, namespace: &str, role: &Role, convoy: &ConvoyRecord) -> Result<(), String> {
        let mut changes = convoy.changes();
        if let Some(configuration) = convoy.wanted.as_deref().or_else(|| convoy.configuration()) {
            changes.extend(self.membership_drift(namespace, role, configuration).await?);
        }
        if changes.is_empty() {
            // While refusals run, the role's attention is their own.
            if !locked(&self.refusals).contains_key(&convoy.name) {
                self.attentions.clear(namespace, Sender::Standing, &subject(&role.0, &role.1)).await?;
            }
            return Ok(());
        }
        if locked(&self.refusals).get(&convoy.name).is_some_and(Refusal::past_limit) {
            return Ok(());
        }
        let fact = Fact::Drift { project: role.0.clone(), role: role.1.clone(), convoy: convoy.name.clone() };
        let changes = self.naming_repositories(namespace, convoy, changes).await;
        // A convoy's drift is one episode from its admission: a person who acknowledged it
        // answered every change to its declaration since.
        let reason = drift_message(&role.0, &role.1, &changes);
        self.attentions.raise(namespace, &Attention::new(fact, reason, convoy.admitted_at)).await
    }

    /// `changes` with each repository `convoy` runs with or wants named by its remote, as a person
    /// knows it; one whose record is not read keeps its key.
    async fn naming_repositories(&self, namespace: &str, convoy: &ConvoyRecord, mut changes: Vec<String>) -> Vec<String> {
        let configurations = convoy.wanted.as_deref().into_iter().chain(convoy.configuration());
        let keys: BTreeSet<String> =
            configurations.flat_map(|configuration| &configuration.repositories).map(ToString::to_string).collect();
        for key in keys.iter().filter(|key| !key.is_empty()) {
            if !changes.iter().any(|change| change.contains(key)) {
                continue;
            }
            let Ok(repository) = self.reads.repositories.get(namespace, key).await else { continue };
            if let Some(remote) = repository.spec.live_remote() {
                changes.iter_mut().for_each(|change| *change = change.replace(key, remote));
            }
        }
        changes
    }

    async fn raise_hold(&self, namespace: &str, convoy: &str, reason: &str, began_at: DateTime<Utc>) -> Result<(), String> {
        self.attentions.raise(namespace, &Attention::new(Fact::Hold { convoy: convoy.to_owned() }, reason, began_at)).await
    }

    /// Clears the hold on any of the role's convoys: each is a launch of its standing name, or the
    /// one it adopted.
    async fn clear_holds(&self, namespace: &str, role: &Role) -> Result<(), String> {
        let standing = standing_name(&role.0, &role.1)?;
        let holds = self.attentions.open(namespace, Some(Sender::Standing), None).await?.into_iter().filter(OpenAttention::is_hold);
        for hold in holds {
            let Subject::Convoy { convoy } = &hold.subject else { continue };
            let adopted = || -> Result<bool, String> {
                let held = self.reads.convoys.convoys()?.get(convoy, None)?;
                Ok(held.is_some_and(|held| held.standing_role() == Some((role.0.as_str(), role.1.as_str()))))
            };
            if launch_of(convoy) == standing || adopted()? {
                self.attentions.clear(namespace, Sender::Standing, &hold.subject).await?;
            }
        }
        Ok(())
    }

    /// How `configuration` and the workflow template it runs name repositories the role's Project no
    /// longer lists (#4847); none when its Project is not found. The template is found as admission
    /// finds it: materialized by the innermost project of the chain, else by its own name.
    async fn membership_drift(
        &self,
        namespace: &str,
        (project_ref, role): &Role,
        configuration: &StandingConfiguration,
    ) -> Result<Vec<String>, String> {
        let reads = &self.reads;
        let project = match reads.projects.get(namespace, project_ref).await {
            Ok(project) => project,
            Err(ResourceError::NotFound { .. }) => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        // A refused cascade leaves the role's own workflow and project to search.
        let cascade = reads.cascade.cascade(namespace, project_ref, &project.spec).await.ok();
        let workflow_ref = declared_workflow(role, configuration, cascade.as_ref());
        let mut workflow = None;
        if !workflow_ref.is_empty() {
            let owners = cascade.as_ref().map_or_else(|| vec![project_ref.clone()], |cascade| cascade.project_chain.clone());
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
        let workflow = workflow.as_ref().map(|(name, spec)| (name.as_str(), spec));
        Ok(membership_changes(configuration, project_ref, &project.spec, workflow))
    }
}

/// The workflow standing role `role` runs with `configuration`: its own, or else the one its
/// role's cascade gives it.
fn declared_workflow<'a>(
    role: &str,
    configuration: &'a StandingConfiguration,
    cascade: Option<&'a flotilla_resources::ResolvedCascade>,
) -> &'a str {
    if configuration.workflow_ref.is_empty() {
        cascade.map(|cascade| cascade.workflow(Some(role)).value.as_str()).unwrap_or("")
    } else {
        &configuration.workflow_ref
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use async_trait::async_trait;
    use chrono::{Duration as ChronoDuration, TimeZone};
    use flotilla_engine_convoys_testkit::EngineHome;
    use flotilla_engine_messages_testkit::{acknowledge, designate_fleet, person_messages};
    use flotilla_resources::{
        CharterSource, CharterStoreBinding, ConvoySpec, InputMeta, ProjectRepositorySpec, ProjectSpec, RepositoryKey, WorkflowTemplateSpec,
    };
    use flotilla_store_testkit::VirtualClock;

    use super::*;
    use crate::convoy_admission::PreparedConvoyAdmission;

    const PROJECT: &str = "project";
    const ROLE: &str = "standing";
    /// The one work of the crews [`Admission`] starts.
    const WORK: &str = "work";

    // Stands in for provider-backed admission. The engine its convoys are written on, the
    // attentions, the clock and the reconcile loop are real.
    #[derive(bon::Builder, Clone)]
    struct Admission {
        #[builder(skip)]
        refused: Arc<AtomicBool>,
        /// Its refusals are for want of a look at a host.
        #[builder(skip)]
        awaits_look: Arc<AtomicBool>,
        #[builder(skip)]
        prepares: Arc<AtomicU32>,
        home: Arc<EngineHome>,
        /// The open convoy's crew launches, as its vessel launches would read.
        #[builder(skip)]
        crew: Arc<StdMutex<Vec<CrewLaunch>>>,
        /// Why each relaunch in place was made.
        #[builder(skip)]
        relaunched: Arc<StdMutex<Vec<RelaunchCause>>>,
    }

    /// `convoy` as admission hands `standing`'s to the engine.
    fn configured(convoy: &ConvoyRecord, standing: &StandingAdmission) -> ConvoyRecord {
        let spec = ConvoySpec::builder()
            .workflow_ref(standing.configuration.workflow_ref.clone())
            .project_ref(standing.project_ref.clone())
            .role(standing.role.clone())
            .build();
        let workflow = flotilla_engine_convoys_testkit::single_agent(&standing.role);
        let mut configured = flotilla_engine_convoys_testkit::convoy(&convoy.name, spec, workflow);
        let admission = configured.admission_mut().expect("started");
        admission.standing = Some(standing.clone());
        admission.r#ref = Some(flotilla_resources::standing_branch(&standing.project_ref, &standing.role));
        configured
    }

    #[async_trait]
    impl StandingConvoyAdmission for Admission {
        async fn prepare(&self, _: &str, standing: &StandingAdmission) -> Result<(StandingAdmission, PreparedConvoyAdmission), String> {
            self.prepares.fetch_add(1, Ordering::SeqCst);
            if self.refused.load(Ordering::SeqCst) {
                assert!(!self.awaits_look.load(Ordering::SeqCst) || placement_wait::noted(), "a pass waits for no look");
                return Err("admission unavailable".into());
            }
            let prepared = PreparedConvoyAdmission::builder()
                .evidence(crate::test_support::home_kinds(&self.home))
                .name("unused".into())
                .spec(ConvoySpec::builder().workflow_ref("standing".into()).project_ref(standing.project_ref.clone()).build())
                .workflow(WorkflowTemplateSpec::builder().build())
                .build();
            Ok((standing.clone(), prepared))
        }
        async fn start(
            &self,
            _: &str,
            convoy: &ConvoyRecord,
            standing: &StandingAdmission,
            _: PreparedConvoyAdmission,
        ) -> Result<(), String> {
            *locked(&self.crew) = vec![CrewLaunch { work: WORK.into(), number: 1, state: CrewLaunchState::Running }];
            self.home.convoys.path().start(convoy, &configured(convoy, standing), &[]).await
        }
        async fn roll(
            &self,
            _: &str,
            convoy: &ConvoyRecord,
            standing: &StandingAdmission,
            _: PreparedConvoyAdmission,
            changes: &str,
        ) -> Result<Vec<String>, String> {
            self.relaunch_as(convoy, RelaunchCause::Roll, changes, Some(&configured(convoy, standing))).await
        }
        async fn relaunch(
            &self,
            convoy: &ConvoyRecord,
            works: &[String],
            cause: RelaunchCause,
            reason: &str,
        ) -> Result<Vec<String>, String> {
            assert_eq!(works, [WORK]);
            self.relaunch_as(convoy, cause, reason, None).await
        }
        async fn crew_launches(&self, _: &ConvoyRecord) -> Result<Vec<CrewLaunch>, String> {
            Ok(locked(&self.crew).clone())
        }
    }

    impl Admission {
        async fn relaunch_as(
            &self,
            convoy: &ConvoyRecord,
            cause: RelaunchCause,
            reason: &str,
            configured: Option<&ConvoyRecord>,
        ) -> Result<Vec<String>, String> {
            locked(&self.relaunched).push(cause);
            for launch in locked(&self.crew).iter_mut() {
                launch.number += 1;
                launch.state = CrewLaunchState::Running;
            }
            self.home.convoys.path().relaunch(convoy, &[WORK.into()], cause, reason, configured, &[]).await
        }

        /// Fails the open convoy's crew launch now, as its vessel would, requested `ran` before.
        fn fail_crew(&self, now: DateTime<Utc>, ran: ChronoDuration) {
            for launch in locked(&self.crew).iter_mut() {
                launch.state = CrewLaunchState::Failed {
                    vessel: format!("vessel-{}#{}@home", launch.work, launch.number),
                    requested_at: now - ran,
                    ended_at: now,
                    reason: "provisioning refused".into(),
                };
            }
        }

        fn causes(&self) -> Vec<RelaunchCause> {
            locked(&self.relaunched).clone()
        }

        fn prepared(&self) -> u32 {
            self.prepares.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl ConvoyTeardown for Admission {
        async fn abandon(&self, _: &str, name: &str, reason: &str) -> Result<(), String> {
            self.home.convoys.path().abandon(&self.home.convoy(name).launch, reason).await
        }
        async fn withdraw(&self, _: &str, name: &str, reason: &str) -> Result<(), String> {
            self.home.convoys.path().withdraw(&self.home.convoy(name).launch, reason).await.map(drop)
        }
    }

    enum Backing {
        Dead,
        Live,
    }
    #[async_trait]
    impl StandingConvoyBackingInspector for Backing {
        async fn verify_backing_dead(&self, _: &ConvoyRecord) -> Result<(), String> {
            match self {
                Self::Dead => Ok(()),
                Self::Live => Err("backing still live".into()),
            }
        }
    }

    /// One home whose project declares standing roles.
    struct Fixture {
        controller: StandingReconciler,
        admission: Admission,
        clock: Arc<VirtualClock>,
    }

    /// `role` as git declares it, running workflow `workflow`.
    fn role(role: &str, workflow: &str) -> DeclaredRole {
        let configuration = StandingConfiguration::builder().workflow_ref(workflow.into()).repositories(Vec::new()).build();
        DeclaredRole { role: role.into(), title: None, configuration }
    }

    impl Fixture {
        async fn new() -> Self {
            Self::at("home").await
        }

        async fn at(home: &str) -> Self {
            let clock = Arc::new(VirtualClock::new(Utc.with_ymd_and_hms(2026, 8, 15, 12, 0, 0).single().expect("fixture timestamp")));
            let home = Arc::new(EngineHome::open_with(home, "test", clock.clone()));
            let project = ProjectSpec::builder().display_name(PROJECT.into()).default_workflow_ref("standing".into()).build();
            home.reads()
                .keyed::<Project>()
                .create("test", &InputMeta::builder().name(PROJECT.into()).build(), project)
                .await
                .expect("the project");
            designate_fleet(home.reads(), "test").await;
            let admission = Admission::builder().home(home).build();
            Self { controller: controller(&admission, &clock), admission, clock }
        }

        /// The daemon restarted: it keeps nothing but what the store holds.
        fn restart(&mut self) {
            self.controller = controller(&self.admission, &self.clock);
        }

        async fn declare_from(&self, reader: &str, roles: &[DeclaredRole]) -> Result<RolesTaken, String> {
            self.controller.declare("test", PROJECT, reader, roles, &crate::test_support::TestProjectOperations::default()).await
        }

        async fn declare(&self, roles: &[DeclaredRole]) -> Vec<String> {
            self.declare_from("reader", roles).await.expect("the declared set is taken").changes
        }

        async fn pass_with(&self, selection: StandingSelection, backing: &Backing) -> Result<Vec<String>, String> {
            self.controller.reconcile(&self.admission, "test", selection, backing).await
        }

        async fn pass(&self) -> Result<Vec<String>, String> {
            self.pass_with(StandingSelection::Every, &Backing::Dead).await
        }

        async fn roll(&self, convoy: &str) -> Result<String, String> {
            self.controller.roll(&self.admission, "test", convoy).await
        }

        /// The open convoy of role `role`.
        fn open_of(&self, role: &str) -> Option<ConvoyRecord> {
            let held = self.controller.of_role(&(PROJECT.into(), role.into())).expect("the role's convoys");
            let mut open = held.into_iter().filter(|convoy| convoy.here && !convoy.is_over());
            let convoy = open.next();
            assert!(open.next().is_none(), "a role holds one open convoy");
            convoy.map(|convoy| convoy.launch)
        }

        fn open(&self) -> ConvoyRecord {
            self.open_of(ROLE).expect("an open convoy")
        }

        async fn end(&self, convoy: &str) {
            let convoy = self.admission.home.convoy(convoy).launch;
            self.admission.home.convoys.path().fail(&convoy, "failed").await.expect("end the convoy");
        }

        async fn attentions(&self) -> Vec<OpenAttention> {
            self.admission.home.messages.attentions().open("test", Some(Sender::Standing), None).await.expect("attentions")
        }

        async fn held(&self) -> bool {
            self.attentions().await.iter().any(OpenAttention::is_hold)
        }

        /// A person acknowledges everything that waits for them.
        async fn acknowledge(&self) {
            let messages = self.admission.home.messages.primitives();
            for waiting in person_messages(messages, "test").await {
                acknowledge(messages, "test", &waiting).await;
            }
            self.clock.advance(ChronoDuration::seconds(1));
        }

        /// Fails the role's crew three times in a row, each relaunched after its backoff, and has
        /// the last counted: the role is held.
        async fn fail_to_the_hold(&self) {
            self.clock.advance(ChronoDuration::seconds(1));
            for _ in 1..flotilla_resources::standing::FAILURE_LIMIT {
                self.admission.fail_crew(self.clock.now(), ChronoDuration::seconds(5));
                self.pass().await.expect("count the failure");
                self.clock.advance(ChronoDuration::minutes(3));
                self.pass().await.expect("relaunch");
            }
            self.admission.fail_crew(self.clock.now(), ChronoDuration::seconds(5));
            let changes = self.pass().await.expect("hold");
            assert!(changes.iter().any(|change| change.contains("held after 3 failures in a row")), "{changes:?}");
        }
    }

    fn controller(admission: &Admission, clock: &Arc<VirtualClock>) -> StandingReconciler {
        let reads = admission.home.reads();
        StandingReconciler::builder()
            .teardown(Arc::new(admission.clone()))
            .engine(admission.home.convoys.path())
            .reads(StandingReads {
                projects: reads.queried(),
                repositories: reads.keyed(),
                workflows: reads.keyed(),
                fulfilment_kinds: reads.keyed(),
                hosts: reads.queried(),
                convoys: Arc::clone(admission.home.convoys.reads()),
                cascade: CascadeSources { projects: reads.keyed(), designations: reads.keyed(), crew_defaults: reads.queried() },
                reached: reads.reached(),
            })
            .attentions(admission.home.messages.attentions())
            .home(NodeId::new(admission.home.engine.service.home()))
            .clock(clock.clone())
            .manifest_roots(Arc::clone(&admission.home.engine.ports.manifest_roots))
            .build()
    }

    // Behaviour: a role's convoys are found by its project and name, however many others the homes
    // hold: no home's convoys are listed.
    #[tokio::test(start_paused = true)]
    async fn a_roles_convoys_are_read_without_listing_any_home() {
        /// Three runs of role `wanted`, the last open, among many ended ones of `other`.
        async fn open_runs(home: &EngineHome) {
            let path = home.convoys.path();
            for index in 0..60 {
                let role = if index == 0 || index >= 58 { "wanted" } else { "other" };
                let opened = flotilla_engine_convoys_testkit::open_role(&path, PROJECT, role).await;
                if index < 59 {
                    path.abandon(&home.convoy(&opened).launch, "ended").await.expect("end the run");
                }
            }
        }
        let fixture = Fixture::new().await;
        let home = &fixture.admission.home;
        open_runs(home).await;
        let remote = EngineHome::open_in("remote", "test");
        open_runs(&remote).await;
        remote.replicate_to(home);
        let listings = home.convoys.convoy_listings();
        let held = fixture.controller.of_role(&(PROJECT.into(), "wanted".into())).expect("the role's convoys");
        assert_eq!(held.iter().filter(|convoy| !convoy.is_over()).count(), 2, "the open one of each home");
        assert!(held.iter().all(|convoy| convoy.role() == "wanted"), "{held:?}");
        assert!(fixture.controller.of_role(&(PROJECT.into(), "absent".into())).expect("no role").is_empty());
        assert_eq!(home.convoys.convoy_listings(), listings);
    }

    // Behaviour (#5696): git declares a role, so flotilla made its convoy, whoever's command had git
    // read; and what waits on whoever started it goes to the operator.
    #[tokio::test(start_paused = true)]
    async fn a_roles_convoy_is_made_by_nobody_whoever_had_it_declared() {
        let fixture = Fixture::new().await;
        let declared = [role(ROLE, "standing")];
        flotilla_schema::by::asking(flotilla_schema::By::person("ada"), fixture.declare(&declared)).await;
        let opened = fixture.open();
        assert_eq!((&opened.made_by, opened.dispatcher()), (&flotilla_schema::By::Nobody, None));
    }

    // Behaviour: a pass a change named visits those convoys alone: another role waits for a pass
    // that names its own.
    #[tokio::test(start_paused = true)]
    async fn a_named_pass_visits_only_the_convoys_named() {
        let fixture = Fixture::new().await;
        assert_eq!(fixture.declare(&[role(ROLE, "standing"), role("other", "standing")]).await.len(), 2);
        let named = StandingSelection::Named([fixture.open().name].into());
        fixture.pass_with(named, &Backing::Dead).await.expect("named pass");
        assert_eq!(fixture.admission.prepared(), 1);
        assert!(fixture.open().started() && !fixture.open_of("other").expect("open").started());
        fixture.pass().await.expect("full pass");
        assert!(fixture.open_of("other").expect("open").started());
    }

    // Behaviour: the whole declared set is compared with the project's convoys. The same set changes
    // nothing; a new role opens; a changed one is recorded on its convoy and not applied; one left
    // out is closed for that cause and retired; and declared again it opens afresh.
    #[tokio::test(start_paused = true)]
    async fn a_declared_set_opens_changes_and_closes_roles() {
        let fixture = Fixture::new().await;
        let (first, other) = (role(ROLE, "standing"), role("other", "standing"));
        fixture.declare(&[first.clone(), other.clone()]).await;
        fixture.pass().await.expect("start both");
        assert!(fixture.declare(&[other.clone(), first.clone()]).await.is_empty(), "the same set changes nothing");
        let running = fixture.open();
        assert_eq!((running.started(), running.wanted.as_deref()), (true, None));

        let changed = fixture.declare(&[role(ROLE, "another"), other.clone()]).await;
        assert_eq!(changed, ["standing@project: its settings changed"]);
        fixture.pass().await.expect("a running crew is left alone");
        let shown = fixture.open();
        assert_eq!(shown.name, running.name);
        assert_eq!(shown.changes(), ["workflow: was standing, now another"]);
        assert_eq!(fixture.admission.causes(), []);
        assert_eq!(fixture.attentions().await.len(), 1, "a person is told");

        let closed = fixture.declare(std::slice::from_ref(&other)).await;
        assert_eq!(closed, [format!("standing@project: closed convoy {}, no longer declared", running.name)]);
        let ended = fixture.admission.home.convoy(&running.name).launch;
        assert!(matches!(ended.ended, Some(Ending::Held(ConvoyEnd::NotDeclared { .. }, _))) && ended.retired, "{ended:?}");
        assert!(fixture.attentions().await.is_empty(), "its attention went with it");
        assert!(fixture.open_of("other").expect("the other role").started());
        let refused = fixture.roll(&running.name).await.expect_err("nothing declares it");
        assert!(refused.contains("retired"), "{refused}");

        assert_eq!(fixture.declare(&[role(ROLE, "another"), other]).await.len(), 1);
        assert_ne!(fixture.open().name, running.name);
    }

    // Behaviour: a set is refused whole when it names a role twice, and when its reader is not the
    // host the project's charter is bound to now: an earlier host cannot overwrite the bound one's.
    #[tokio::test(start_paused = true)]
    async fn a_set_from_an_earlier_host_or_with_a_role_twice_is_refused() {
        let fixture = Fixture::new().await;
        let twice = fixture.declare_from("reader", &[role(ROLE, "one"), role(ROLE, "two")]).await;
        assert!(twice.expect_err("a duplicate").contains("twice"));

        let projects = fixture.admission.home.reads().keyed::<Project>();
        let project = projects.get("test", PROJECT).await.expect("project");
        let mut spec = project.spec.clone();
        let source = CharterSource::LocalDirectory { directory: "/charter".into() };
        spec.repositories = vec![ProjectRepositorySpec::builder()
            .repo(RepositoryKey("ops".into()))
            .charter_store(CharterStoreBinding { host: "bound".into(), source })
            .build()];
        projects.update("test", &InputMeta::from(&project.metadata), &project.metadata.resource_version, spec).await.expect("bind");
        let earlier = fixture.declare_from("earlier", &[role(ROLE, "standing")]).await;
        assert_eq!(
            earlier.expect_err("not the bound host"),
            "project project is bound to bound, so its standing roles are not taken from earlier"
        );
        assert!(fixture.open_of(ROLE).is_none(), "a refused set writes nothing");
        fixture.declare_from("bound", &[role(ROLE, "standing")]).await.expect("the bound host's set");
        fixture.declare_from("earlier", &[]).await.expect_err("an empty set is no exception");
        fixture.open();
    }

    // Behaviour: an ended convoy stays ended while git says the same of its role, across a restart;
    // a changed entry, or a person's roll, opens the role again.
    #[tokio::test(start_paused = true)]
    async fn an_ended_role_opens_again_for_a_changed_entry_or_a_roll() {
        let mut fixture = Fixture::new().await;
        let declared = [role(ROLE, "standing")];
        fixture.declare(&declared).await;
        fixture.pass().await.expect("start");
        let first = fixture.open().name;
        fixture.end(&first).await;
        fixture.restart();
        assert!(fixture.declare(&declared).await.is_empty());
        assert!(fixture.pass().await.expect("nothing to do").is_empty());
        assert!(fixture.open_of(ROLE).is_none());

        let opened = fixture.roll(&first).await.expect("a person opens it again");
        let second = fixture.open();
        assert_eq!(opened, format!("standing@project opened again as convoy {}", second.name));
        assert!(second.started());
        assert_eq!(second.configuration().map(|held| held.workflow_ref.as_str()), Some("standing"));
        assert!(fixture.roll(&first).await.expect_err("its role is held").contains("is held by open convoy"));

        fixture.end(&second.name).await;
        fixture.declare(&[role(ROLE, "another")]).await;
        fixture.pass().await.expect("start the changed role");
        assert_eq!(fixture.open().configuration().map(|held| held.workflow_ref.as_str()), Some("another"));
    }

    // Behaviour: an ordinary convoy open at a declared role's address becomes the role's, relaunched
    // under what git declares; one git stops declaring before a pass is left as it was.
    #[tokio::test(start_paused = true)]
    async fn an_ordinary_convoy_at_a_roles_address_is_adopted() {
        let fixture = Fixture::new().await;
        let spec = ConvoySpec::builder().workflow_ref("chat".into()).project_ref(PROJECT.into()).role(ROLE.into()).build();
        let ordinary = flotilla_engine_convoys_testkit::convoy("chat", spec, flotilla_engine_convoys_testkit::single_agent(ROLE));
        let ordinary = fixture.admission.home.convoys.launch(ordinary).await;
        *locked(&fixture.admission.crew) = vec![CrewLaunch { work: WORK.into(), number: 1, state: CrewLaunchState::Running }];

        assert_eq!(fixture.declare(&[role(ROLE, "standing")]).await, [format!("standing@project: adopting convoy {ordinary}")]);
        fixture.declare(&[]).await;
        assert!(fixture.pass().await.expect("left alone").is_empty());
        let left = fixture.admission.home.convoy(&ordinary).launch;
        assert_eq!((left.standing(), left.wanted, left.ended), (false, None, None));

        fixture.declare(&[role(ROLE, "standing")]).await;
        fixture.pass().await.expect("adopt");
        let held = fixture.open();
        assert_eq!((held.name.as_str(), held.standing(), held.wanted.as_deref()), (ordinary.as_str(), true, None));
        fixture.end(&ordinary).await;
        assert!(fixture.declare(&[role(ROLE, "standing")]).await.is_empty(), "an adopted convoy stays ended too");
    }

    // Behaviour: of two homes' open convoys of one role, the one opened first holds it; the other's
    // home ends its own.
    #[tokio::test(start_paused = true)]
    async fn the_later_of_two_homes_convoys_is_ended_by_its_home() {
        let fixture = Fixture::new().await;
        let earlier = EngineHome::open_with("earlier", "test", fixture.clock.clone());
        let holder = flotilla_engine_convoys_testkit::open_role(&earlier.convoys.path(), PROJECT, ROLE).await;
        fixture.clock.advance(ChronoDuration::seconds(1));
        fixture.declare(&[role(ROLE, "standing")]).await;
        let own = fixture.open().name;
        earlier.replicate_to(&fixture.admission.home);
        let changes = fixture.pass().await.expect("retire its own");
        assert_eq!(changes, [format!("standing@project: retired superseded convoy {own}")]);
        assert!(fixture.open_of(ROLE).is_none());
        let sent = fixture.declare_from("reader", &[role(ROLE, "changed")]).await.expect("taken");
        assert!(sent.changes.is_empty(), "the other home's holds the role");
        let [told] = &sent.unapplied[..] else { panic!("{sent:?}") };
        assert!(told.contains(&format!("its convoy {holder} lives on earlier")), "{told}");
    }

    // #2220: refused starts obey their deadline and count no failure. The deadline is in the home's
    // memory, so a restarted controller tries at once.
    #[tokio::test(start_paused = true)]
    async fn a_refused_start_waits_out_its_backoff_or_a_restart() {
        let mut fixture = Fixture::new().await;
        fixture.declare(&[role(ROLE, "standing")]).await;
        let convoy = fixture.open().name;
        fixture.admission.refused.store(true, Ordering::SeqCst);
        fixture.pass().await.expect_err("refused");
        let why = fixture.controller.not_started(&convoy).expect("its home knows why");
        assert!(why.reason.contains("admission unavailable"), "{why:?}");
        assert_eq!(fixture.controller.next_due(), why.next_attempt);
        assert!(why.next_attempt.is_some_and(|at| at > fixture.clock.now()));
        fixture.clock.advance(ChronoDuration::seconds(29));
        assert!(fixture.pass().await.expect("waits").is_empty());
        assert_eq!(fixture.admission.prepared(), 1);
        fixture.restart();
        fixture.pass().await.expect_err("a restarted controller retries");
        assert_eq!(fixture.admission.prepared(), 2);

        fixture.admission.refused.store(false, Ordering::SeqCst);
        fixture.clock.advance(ChronoDuration::seconds(30));
        assert_eq!(fixture.pass().await.expect("started").len(), 1);
        let started = fixture.open();
        assert_eq!((started.name.as_str(), started.started(), started.failures, started.wanted), (convoy.as_str(), true, 0, None));
        assert_eq!(fixture.controller.not_started(&convoy), None);
    }

    // #6152: a role whose host gives no answer is never given up, nor told of as refused: it starts
    // at the first try after the host answers.
    #[tokio::test(start_paused = true)]
    async fn a_start_that_awaits_a_look_is_tried_until_it_is_answered() {
        let fixture = Fixture::new().await;
        fixture.declare(&[role(ROLE, "standing")]).await;
        fixture.admission.refused.store(true, Ordering::SeqCst);
        fixture.admission.awaits_look.store(true, Ordering::SeqCst);
        for tried in 1..=3 * LOCAL_RETRY_LIMIT {
            fixture.pass().await.expect_err("no answer yet");
            assert_eq!(fixture.admission.prepared(), tried);
            fixture.clock.advance(ChronoDuration::seconds(30));
        }
        assert!(fixture.attentions().await.is_empty(), "nobody is asked to help");
        // The refusals before and after one that awaits a look are counted together.
        for refusal in 1..=LOCAL_RETRY_LIMIT {
            fixture.admission.awaits_look.store(false, Ordering::SeqCst);
            fixture.pass().await.expect_err("refused");
            fixture.clock.advance(ChronoDuration::minutes(16));
            if refusal == LOCAL_RETRY_LIMIT / 2 {
                fixture.admission.awaits_look.store(true, Ordering::SeqCst);
                fixture.pass().await.expect_err("no answer");
                fixture.clock.advance(ChronoDuration::minutes(16));
            }
        }
        assert_eq!(fixture.attentions().await.len(), 1, "a person is told at the limit");
        fixture.admission.refused.store(false, Ordering::SeqCst);
        fixture.acknowledge().await;
        assert_eq!(fixture.pass().await.expect("started").len(), 1);
    }

    // #3108: refusals stop retrying on time at LOCAL_RETRY_LIMIT and tell a person once. A roll and
    // an acknowledgement each try once more; a changed declaration withdraws the attention and
    // resets the count; a start ends both.
    #[tokio::test(start_paused = true)]
    async fn refusals_past_the_limit_wait_for_events_with_one_attention() {
        let fixture = Fixture::new().await;
        fixture.declare(&[role(ROLE, "standing")]).await;
        let convoy = fixture.open().name;
        let told = || async {
            let primitives = fixture.admission.home.messages.primitives();
            let mut count = 0;
            for inbox in primitives.person_inboxes("test").await.expect("person inboxes") {
                let messages = primitives.inbox_messages(&inbox).expect("messages").into_iter();
                let about = |subject: &str| subject == "project:project/role:standing";
                count += messages.filter(|(_, message)| message.spec().subject().is_some_and(|of| about(of.address.as_str()))).count();
            }
            count
        };
        fixture.admission.refused.store(true, Ordering::SeqCst);
        for _ in 0..LOCAL_RETRY_LIMIT {
            fixture.pass().await.expect_err("refused");
            fixture.clock.advance(ChronoDuration::minutes(16));
        }
        assert_eq!((fixture.admission.prepared(), told().await), (LOCAL_RETRY_LIMIT, 1));
        assert_eq!(fixture.controller.not_started(&convoy).expect("why").next_attempt, None, "past the limit nothing is due on time");
        fixture.clock.advance(ChronoDuration::hours(6));
        assert!(fixture.pass().await.expect("waits").is_empty());
        assert_eq!(fixture.admission.prepared(), LOCAL_RETRY_LIMIT);

        fixture.roll(&convoy).await.expect_err("a roll tries once");
        assert!(fixture.pass().await.expect("waits again").is_empty());
        assert_eq!((fixture.admission.prepared(), told().await), (LOCAL_RETRY_LIMIT + 1, 1));

        fixture.acknowledge().await;
        fixture.pass().await.expect_err("an acknowledgement tries once");
        assert!(fixture.pass().await.expect("waits after the answered attempt").is_empty());
        assert_eq!((fixture.admission.prepared(), told().await), (LOCAL_RETRY_LIMIT + 2, 2));

        fixture.declare(&[role(ROLE, "another")]).await;
        fixture.pass().await.expect_err("a changed declaration tries afresh");
        assert_eq!(fixture.admission.prepared(), LOCAL_RETRY_LIMIT + 3);
        assert!(fixture.attentions().await.is_empty(), "and withdraws the attention");
        assert!(fixture.controller.not_started(&convoy).expect("why").next_attempt.is_some());

        fixture.admission.refused.store(false, Ordering::SeqCst);
        fixture.clock.advance(ChronoDuration::minutes(1));
        assert_eq!(fixture.pass().await.expect("starts").len(), 1);
    }

    // #2220: a role's next convoy waits while the last one's backing may be live, and a person is
    // told; its verified death lets it start.
    #[tokio::test(start_paused = true)]
    async fn a_role_waits_for_its_last_convoys_backing() {
        let fixture = Fixture::new().await;
        fixture.declare(&[role(ROLE, "standing")]).await;
        fixture.pass().await.expect("start");
        fixture.end(&fixture.open().name).await;
        fixture.declare(&[role(ROLE, "another")]).await;
        let opened = fixture.open().name;
        assert!(fixture.pass_with(StandingSelection::Every, &Backing::Live).await.expect("held back").is_empty());
        assert!(!fixture.open().started() && fixture.held().await);
        assert!(fixture.controller.not_started(&opened).expect("why").reason.contains("backing still live"));
        fixture.pass().await.expect("starts");
        assert!(fixture.open().started() && !fixture.held().await);
        assert_eq!(fixture.controller.not_started(&opened), None);
    }

    // Behaviour (#4957): a role keeps its one convoy. Each failed crew launch is counted by when it
    // ended; once its backoff passes the crew is relaunched in the convoy, and at the limit the role
    // is held, its convoy open with no crew running, until a person's acknowledgement resumes it.
    #[tokio::test(start_paused = true)]
    async fn a_failed_crew_relaunches_in_its_convoy_up_to_the_hold() {
        let mut fixture = Fixture::new().await;
        fixture.declare(&[role(ROLE, "standing")]).await;
        fixture.pass().await.expect("start");
        let convoy = fixture.open().name;
        for failures in 1..=2u32 {
            fixture.admission.fail_crew(fixture.clock.now(), ChronoDuration::seconds(5));
            fixture.pass().await.expect("count the failure");
            assert_eq!((fixture.open().failures, fixture.open().last_failure_at), (failures, Some(fixture.clock.now())));
            assert!(fixture.controller.next_due().is_some_and(|at| at > fixture.clock.now()), "the relaunch backs off");
            assert!(fixture.controller.due_by(fixture.clock.now()).is_empty());
            fixture.restart();
            fixture.pass().await.expect("counted once, across a restart");
            assert_eq!(fixture.open().failures, failures);
            assert_eq!(fixture.admission.causes().len(), failures as usize - 1, "not before its backoff");
            fixture.clock.advance(ChronoDuration::minutes(3));
            let changes = fixture.pass().await.expect("relaunch");
            assert!(changes[0].contains(&format!("in place as launch work#{}", failures + 1)), "{changes:?}");
        }
        fixture.admission.fail_crew(fixture.clock.now(), ChronoDuration::seconds(5));
        fixture.pass().await.expect("hold");
        assert!(fixture.held().await);
        fixture.clock.advance(ChronoDuration::hours(1));
        assert!(fixture.pass().await.expect("held").is_empty(), "held, its crew is not relaunched");
        assert_eq!((fixture.open().failures, fixture.controller.next_due()), (3, None));

        fixture.acknowledge().await;
        fixture.pass().await.expect("resume");
        assert_eq!(fixture.admission.causes(), [RelaunchCause::Failure, RelaunchCause::Failure, RelaunchCause::Resume]);
        assert!(!fixture.held().await, "the resumed role's hold is answered");
        assert_eq!((fixture.open().name, fixture.open().failures), (convoy, 0), "the role keeps its convoy, its count over");
    }

    // Behaviour: a held role starts again with its changed entry; a roll starts it again with what
    // it ran. Either forgets its failures.
    #[tokio::test(start_paused = true)]
    async fn a_held_role_starts_again_for_a_changed_entry_or_a_roll() {
        let fixture = Fixture::new().await;
        fixture.declare(&[role(ROLE, "standing")]).await;
        fixture.pass().await.expect("start");
        let convoy = fixture.open().name;
        fixture.fail_to_the_hold().await;
        fixture.declare(&[role(ROLE, "another")]).await;
        assert_eq!(fixture.pass().await.expect("released").len(), 1);
        let released = fixture.open();
        assert_eq!((released.name.as_str(), released.failures, released.wanted.as_deref()), (convoy.as_str(), 0, None));
        assert_eq!(released.configuration().map(|held| held.workflow_ref.as_str()), Some("another"));
        assert!(!fixture.held().await);

        fixture.fail_to_the_hold().await;
        let rolled = fixture.roll(&convoy).await.expect("a roll starts it again");
        assert!(rolled.contains("start again after work#"), "{rolled}");
        assert_eq!((fixture.open().name, fixture.open().failures), (convoy, 0));
        assert!(!fixture.held().await);
    }

    // Behaviour: a crew that ran long before it failed starts a new count.
    #[tokio::test(start_paused = true)]
    async fn a_long_run_starts_the_count_again() {
        let fixture = Fixture::new().await;
        fixture.declare(&[role(ROLE, "standing")]).await;
        fixture.pass().await.expect("start");
        for ran in [ChronoDuration::seconds(5), FAILURES_RESET_AFTER] {
            fixture.admission.fail_crew(fixture.clock.now(), ran);
            fixture.pass().await.expect("count the failure");
            assert_eq!(fixture.open().failures, 1);
            fixture.clock.advance(ChronoDuration::minutes(3));
            fixture.pass().await.expect("relaunch");
        }
    }

    // d9: a role refused because its pinned placement's host had not yet published the harness
    // starts on the next pass once the host publishes it, not at the refusal's deadline. A host
    // observation that leaves the placement's harnesses as they were changes nothing.
    #[tokio::test(start_paused = true)]
    async fn a_placement_harness_published_ends_the_refusal_wait() {
        use flotilla_resources::{
            FulfilmentFacts, FulfilmentKindSpec, FulfilmentRealisation, HarnessFacts, Host, HostSpec, HostStatus, PlacementImageSource,
        };
        let fixture = Fixture::new().await;
        let reads = fixture.admission.home.reads();
        let hosts = reads.keyed::<Host>();
        let host = hosts.create("test", &InputMeta::builder().name("home".into()).build(), HostSpec::default()).await.expect("host");
        hosts.set_status("test", "home", &host.metadata.resource_version, &HostStatus::default()).await.expect("host observed");
        let crews = FulfilmentKindSpec::builder()
            .host_ref("home".into())
            .pool("pool".into())
            .realisation(FulfilmentRealisation::DockerPerVessel { image: Some(PlacementImageSource::Literal("crew:pinned".into())) })
            .build();
        reads.keyed::<FulfilmentKind>().create("test", &InputMeta::builder().name("crews".into()).build(), crews).await.expect("placement");
        let mut pinned = role(ROLE, "standing");
        pinned.configuration.placement_policy = Some("crews".into());
        fixture.declare(&[pinned]).await;
        fixture.admission.refused.store(true, Ordering::SeqCst);
        fixture.pass().await.expect_err("refused");
        fixture.admission.refused.store(false, Ordering::SeqCst);

        // An observation of something else: the refusal still waits for its deadline.
        let observed = hosts.get("test", "home").await.expect("host");
        let mut status = HostStatus { daemon_generation: Some("other".into()), ..HostStatus::default() };
        hosts.set_status("test", "home", &observed.metadata.resource_version, &status).await.expect("host observed");
        assert!(fixture.pass().await.expect("waits while the placement's harnesses are unchanged").is_empty());

        // The host publishes the placement's harness: the next pass starts it, the clock unmoved.
        let observed = hosts.get("test", "home").await.expect("host");
        let harnesses = [("standing".into(), HarnessFacts { version: "1".into(), models: Default::default() })].into();
        status.fulfilment_facts.insert("crews".into(), FulfilmentFacts { harnesses, ..FulfilmentFacts::default() });
        hosts.set_status("test", "home", &observed.metadata.resource_version, &status).await.expect("harness published");
        fixture.pass().await.expect("starts");
        assert!(fixture.open().started());
    }

    // #2220: a workflow a start was refused for arriving lets the next pass try at once.
    #[tokio::test(start_paused = true)]
    async fn an_arrived_dependency_ends_the_refusal_wait() {
        let fixture = Fixture::new().await;
        fixture.declare(&[role(ROLE, "standing")]).await;
        fixture.admission.refused.store(true, Ordering::SeqCst);
        fixture.pass().await.expect_err("refused");
        fixture.admission.refused.store(false, Ordering::SeqCst);
        assert!(fixture.pass().await.expect("waits").is_empty());
        fixture
            .admission
            .home
            .reads()
            .keyed::<WorkflowTemplate>()
            .create("test", &InputMeta::builder().name("standing".into()).build(), WorkflowTemplateSpec::builder().build())
            .await
            .expect("the workflow arrives");
        assert_eq!(fixture.pass().await.expect("starts").len(), 1);
    }
}
