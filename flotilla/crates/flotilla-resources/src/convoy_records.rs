//! Convoys as the engine's launches hold them (#3108).
//!
//! The engine holds each convoy as a launch (`<launch_of>#<n>`, [`ConvoyRecord`]). Nothing about
//! a convoy's phases is stored: [`ConvoyRead`](crate::convoy_reads::ConvoyRead) derives its phase, each work's and
//! each crew member's with [`super::convoy::view::derive`] from the launch, the Vessels of its
//! works and its seats' readings, so every reader sees the same phases at the same inputs.
//!
//! What only the convoy's home observes (attention, turn-delivery failures, stall supervision,
//! a branch scan's error, a work's provisioning retry) is held in that home's memory
//! ([`ConvoyMemory`]) and traced on each change; it is lost on restart, and each judgement then
//! starts again from observation. Readers at other homes see none of it.

use crate::lifecycle_reads::RecordChange;
use rigging_alloc::held::{Figure, HeapBytes, Tree, TreeSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock, PoisonError,
    },
};

use chrono::{DateTime, Utc};

use crate::convoy::{
    admission::AdmissionDocument,
    engine::split_launch,
    promises,
    view::{self, ConvoyFacts, CrewReading, Ended, VesselReading},
    BoundChangeRequest, ConvoyAttention, ConvoyIssue, ConvoyRepositorySpec, ConvoySpec, CrewWorkPhase, CrewWorkState, DeclaredSubject,
    DiscoveredSubject, NudgeObligation, StalledCondition, TurnDeliveryStatus, WorkCompletionAuthority, WorkPhase, WorkState,
    WorkflowSnapshot,
};
use crate::standing::{configuration_changes, standing_branch, StandingConfiguration};
use flotilla_address::{Address, Kind};
use flotilla_protocol::{CanonicalHostId, PlacementDecision};
use flotilla_schema::By;

/// What people call a convoy: its title, else the role it was started as. A message to a person names
/// it so, and not by its record's name, which says nothing to them.
pub fn called<'a>(title: Option<&'a str>, role: Option<&'a str>) -> Option<&'a str> {
    title.into_iter().chain(role).map(str::trim).find(|name| !name.is_empty())
}

/// How much of a convoy's name a sentence gives: a title may be the first words of its brief, and what
/// happened, which follows it, is to be read where only the start of a line is shown.
const NAME_CHARS: usize = 60;

/// What a sentence calls crew member `role` of the convoy it calls `convoy`, which has `seats`.
pub fn crew_called(convoy: &str, role: &str, seats: usize) -> String {
    let convoy = in_sentence(convoy);
    if seats > 1 {
        format!("{role} in {convoy}")
    } else {
        convoy
    }
}

fn in_sentence(name: &str) -> String {
    match name.char_indices().nth(NAME_CHARS) {
        Some((end, _)) => format!("{}…", name[..end].trim_end()),
        None => name.to_owned(),
    }
}

/// How a launch ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvoyEnd {
    /// Delivered, with the disposition it was delivered with.
    Delivered { disposition: String },
    /// Abandoned because its work failed: a standing role's strike.
    Failed { reason: String },
    /// Abandoned by an operator.
    Abandoned { reason: String },
    /// Abandoned because its project no longer declares its standing role (#5633).
    NotDeclared { reason: String },
}

/// That a launch ended, and how and when where this store holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// How and when it ended: from its state, or from its end edge's log entry once it retired.
    Held(ConvoyEnd, DateTime<Utc>),
    /// It retired, so it ended; the log entry saying how and when is not held here (a replica
    /// restored from a snapshot taken after the end).
    NotHeld,
}

impl Ending {
    /// How and when it ended, where held here.
    pub fn held(&self) -> Option<(&ConvoyEnd, DateTime<Utc>)> {
        match self {
            Self::Held(end, at) => Some((end, *at)),
            Self::NotHeld => None,
        }
    }
}

/// One seat as the launch records it, by its old crew `(work, role)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeatRecord {
    /// A supervisor's or operator's Fail verdict, its reason.
    pub failed: Option<String>,
    /// When that verdict was written, as the launch's log holds it (#4957): a standing role counts
    /// a failed seat as its crew launch's failure. None without a verdict, or where the log does not
    /// hold its entry.
    pub failed_at: Option<DateTime<Utc>>,
    /// Its promises were reassigned to another seat (a handoff).
    pub handed_back: bool,
    /// The open stall AwaitingReply raised about it, any home's.
    pub stalled: Option<SeatStall>,
    /// When the last of the promises it owns was kept; none while none is.
    pub kept_at: Option<DateTime<Utc>>,
    /// The seat it was added under, by work and role (a handoff's sender): the one that asked
    /// for it (#4959). None for a seat admission created.
    pub parent: Option<(String, String)>,
    /// The times a standing convoy relaunched it in place (#4957); 0 for a convoy never relaunched.
    pub relaunches: u32,
}

/// A seat's stall as its open stall record carries it to every home: the evidence its crew
/// declared, none of it for an inferred stall.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeatStall {
    pub report: Option<String>,
    pub reason: Option<crate::StallReason>,
    pub proposed_disposition: Option<crate::StallProposedDisposition>,
}

/// One launch of a convoy, as its home's engine holds it, in the old shapes its readers take.
#[derive(Debug, Clone, PartialEq)]
pub struct ConvoyRecord {
    /// The launch: `<launch_of>#<n>`.
    pub name: String,
    /// The home that holds it: its only writer.
    pub home: String,
    /// Its version at its home; it moves with each write.
    pub version: u64,
    /// The name this is a launch of: a standing role's name, or a finite convoy's own.
    pub launch_of: String,
    pub launch: u64,
    /// The project it belongs to, by name.
    pub project: String,
    /// The workflow its crew runs; none while its crew has not started.
    pub workflow_ref: Option<String>,
    /// What admission froze, shared with the engine record it was read from. None for a standing
    /// role's convoy whose crew has not started (#5633): it has no vessel, seat, repository or
    /// subject yet, which [`Self::workflow`] and the accessors beside it say.
    pub admission: Option<Arc<AdmissionDocument>>,
    /// The role stored with it; none for a launch admitted before its role was stored, whose
    /// admission names it ([`Self::role`]).
    pub stored_role: Option<String>,
    /// The configuration its standing role declares when the convoy does not run it (#5633); always
    /// one while its crew has not started.
    pub wanted: Option<Arc<StandingConfiguration>>,
    /// Its crew's failures in a row, as its home counts them, and when the last one counted ended.
    pub failures: u32,
    pub last_failure_at: Option<DateTime<Utc>>,
    /// When it was admitted: its creation's log time.
    pub admitted_at: DateTime<Utc>,
    /// That it ended, and how and when where held here; none while it is open.
    pub ended: Option<Ending>,
    /// It retired: nothing holds it any more, and how it ended is read from its end edge's log
    /// entry, where this store holds it.
    pub retired: bool,
    /// Its seats by work, then role.
    pub seats: BTreeMap<String, BTreeMap<String, SeatRecord>>,
    /// Its promises by work, then role.
    pub promises: BTreeMap<String, BTreeMap<String, Vec<promises::Promise>>>,
    /// The subjects linked to it (an unlinked one is in `unlinked`).
    pub subjects: Vec<DiscoveredSubject>,
    pub unlinked: Vec<flotilla_protocol::Subject>,
    /// The features admission fixed (#4783).
    pub features: Vec<crate::ConvoyFeature>,
    /// What people call it, as renamed in place (#4959).
    pub title: Option<String>,
    /// Who started it: a person, or the session of the agent that did. Nobody where flotilla did,
    /// as for a standing convoy, or its record does not say.
    pub made_by: By,
}

/// A launch whose record could not be read (its admission document does not decode, say): what
/// the engine's own spec says of it, and why the rest could not be read. Nothing of its state is
/// known, so nothing of it is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableLaunch {
    pub name: String,
    pub home: String,
    pub version: u64,
    pub launch_of: String,
    pub launch: u64,
    /// The project it belongs to, by name.
    pub project: String,
    /// The role it holds, where its admission reads.
    pub role: Option<String>,
    pub workflow_ref: Option<String>,
    /// When it was created: its record's creation time.
    pub created_at: DateTime<Utc>,
    /// Whether it retired, where that reads: no listing holds one that did.
    pub retired: bool,
    pub reason: String,
}

/// A work of a launch and the canonical host admission placed it on; none where it placed it on none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkPlacement {
    pub name: String,
    pub host: Option<CanonicalHostId>,
}

/// Where admission placed a launch's works, and whether it is over (`O`): what a host's occupancy
/// counts of it, and no more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvoyPlacement<O = bool> {
    pub name: String,
    pub home: String,
    pub over: O,
    pub works: Vec<WorkPlacement>,
}

impl<O> ConvoyPlacement<O> {
    /// The canonical host `work` was placed on.
    pub fn host_of(&self, work: &str) -> Option<&CanonicalHostId> {
        self.works.iter().find(|placed| placed.name == work)?.host.as_ref()
    }
}

/// The placement launch `record` was admitted with, `over` as given.
pub fn placement_of<O>(record: &ConvoyRecord, over: O) -> ConvoyPlacement<O> {
    let host = |work: &str| record.placement_of_work(work).map(|decision| decision.target_host.reference.clone());
    let works = record.workflow().vessels.iter().map(|work| WorkPlacement { name: work.name.clone(), host: host(&work.name) });
    ConvoyPlacement { name: record.name.clone(), home: record.home.clone(), over, works: works.collect() }
}

/// Placements, beside the launches that cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementListing<O = bool> {
    pub placements: Vec<ConvoyPlacement<O>>,
    pub unreadable: Vec<UnreadableLaunch>,
}

/// What holds a launch from retiring (#3108 retirement): each dependent as `kind:name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchHolds {
    /// It is open: it retires once it ends and these release.
    Open(BTreeSet<String>),
    /// It ended: it retires once these release; none when nothing holds it.
    Ended(BTreeSet<String>),
    Retired,
}

/// The launches a read found: those read whole, and those that could not be.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConvoyListing {
    pub records: Vec<ConvoyRecord>,
    pub unreadable: Vec<UnreadableLaunch>,
}

impl std::fmt::Display for UnreadableLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "convoy {} at {} cannot be read: {}", self.name, self.home, self.reason)
    }
}

impl ConvoyListing {
    pub fn extend(&mut self, other: ConvoyListing) {
        self.records.extend(other.records);
        self.unreadable.extend(other.unreadable);
    }

    /// Every launch's name, read or not.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.records.iter().map(|record| record.name.as_str()).chain(self.unreadable.iter().map(|launch| launch.name.as_str()))
    }
}

/// What a work's Vessel says, for the read view.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkFacts {
    pub reading: VesselReading,
    /// When the Vessel was requested, became ready, and ended.
    pub ready_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// The Vessel's reason, while it says one.
    pub message: Option<String>,
}

/// What the convoy's home observes of one crew member, in memory.
#[derive(Debug, Clone, Default, PartialEq, Eq, HeapBytes)]
pub struct CrewNotes {
    pub task_assigned: bool,
    pub pending_follow_up: Option<flotilla_protocol::ResourceRef>,
    pub resumed_at: Option<DateTime<Utc>>,
    pub resume_brief_id: Option<String>,
    /// What the crew said when it declared its stall. The stall note's evidence also gathers the
    /// judge's delivery diagnostics, so the report is kept apart from it.
    pub stall_report: Option<String>,
}

/// What seats wait for, as a person reads it, by work, then role.
pub type Waiting = BTreeMap<String, BTreeMap<String, String>>;

/// What the convoy's home observes of one launch, in memory (owner's ruling: local observations
/// stay local, #3108). Traced where each changes; empty after a restart.
#[derive(Debug, Clone, Default, PartialEq, HeapBytes)]
pub struct ConvoyNotes {
    pub attention: Option<ConvoyAttention>,
    /// Turn delivery's failures and episodes, by source.
    pub turn_deliveries: BTreeMap<String, TurnDeliveryStatus>,
    pub nudge_obligations: Vec<NudgeObligation>,
    /// The stalls the home judged, one about each stalled seat and one about no seat, each with
    /// its supervision's progress. A seat's stall is replicated as the open stall AwaitingReply
    /// about it ([`SeatRecord::stalled`]); what the judge saw and how far it has escalated is the
    /// home's own.
    pub stalls: crate::Stalls,
    /// What each seat left idle waits for that will give it its next turn, by work, then role: its
    /// change request's checks, a person's reply, or runs of its own (#6114). Such a seat is not stalled
    /// (#5617), unless its own runs are all it waits for and have told nothing for too long.
    pub waiting: Waiting,
    /// When the home last scanned the convoy's branches for subjects, which paces the next scan.
    pub branch_subject_scan_at: Option<DateTime<Utc>>,
    pub branch_subject_scan_error: Option<String>,
    /// By work, then role.
    pub crew: BTreeMap<String, BTreeMap<String, CrewNotes>>,
    /// The convoy is ready to land but for its crews' messages, so a Message change wakes it.
    pub lands_on_messages: bool,
    /// Where a repository landed on a target other than the one it declared, as observed when
    /// the convoy was delivered.
    pub target_mismatches: Vec<crate::TargetMismatch>,
}

impl ConvoyNotes {
    /// The launch waits for capacity on a host its placement chose.
    pub fn waits_for_capacity(&self) -> bool {
        self.stalls.about(None).is_some_and(|stall| stall.cause == Some(crate::StallCause::Capacity))
    }

    /// What seat `(work, role)` waits for: what the stall judge found, or, once it declared a stall
    /// that is with a person, that person's ruling on what it reported.
    pub fn waiting_for(&self, work: &str, role: &str) -> Option<String> {
        let with_person = || {
            let stall = self.stalls.about(Some((work, role)))?;
            let told =
                stall.source == crate::StallEvidenceSource::Crew && stall.rung == crate::StallRung::Operator && stall.supervisor.is_none();
            let report = self.crew.get(work)?.get(role)?.stall_report.as_ref();
            told.then(|| format!("a person: {}", report.unwrap_or(&stall.evidence)))
        };
        self.waiting.get(work).and_then(|roles| roles.get(role)).cloned().or_else(with_person)
    }

    /// The launch lands once its crews' messages let it.
    pub fn lands_on_messages(&self) -> bool {
        self.lands_on_messages
    }
}

/// The facts a read view joins to a launch.
#[derive(Debug, Clone, Copy)]
pub struct ConvoyJoins<'a> {
    /// Each work's Vessel, by work name; a work with none has never had one.
    pub works: &'a BTreeMap<String, WorkFacts>,
    /// The seats `(work, role)` whose session is launched and has its task.
    pub working: &'a BTreeSet<(String, String)>,
    /// The home's notes, at the launch's own home only.
    pub notes: Option<&'a ConvoyNotes>,
}

impl ConvoyRecord {
    /// Launch `name` as `home` asks its engine to admit it, for `spec` and as `admission` froze it:
    /// open, unwritten, owing what its workflow and `spec`'s dispatch give its seats.
    pub fn admitting(name: &str, home: &str, spec: ConvoySpec, admission: AdmissionDocument, at: DateTime<Utc>) -> Result<Self, String> {
        let (of, launch) = split_launch(name).ok_or_else(|| format!("`{name}` names no reserved launch"))?;
        Ok(Self {
            name: name.to_owned(),
            home: home.to_owned(),
            version: 0,
            launch_of: of.to_owned(),
            launch,
            project: spec.project_ref,
            workflow_ref: Some(spec.workflow_ref),
            stored_role: None,
            promises: promises::admitted_promises(&admission.workflow_snapshot, &spec.promises, admission.standing.is_some()),
            admission: Some(Arc::new(admission)),
            wanted: None,
            failures: 0,
            last_failure_at: None,
            admitted_at: at,
            ended: None,
            retired: false,
            seats: BTreeMap::new(),
            subjects: Vec::new(),
            unlinked: Vec::new(),
            features: spec.features,
            title: spec.title,
            made_by: By::current(),
        })
    }

    /// What admission recorded with it under annotation `key`.
    pub fn provenance(&self, key: &str) -> Option<&str> {
        self.admission.as_deref()?.provenance.get(key).map(String::as_str)
    }

    /// Whether its crew has started: a standing role's convoy opens before its crew can be worked
    /// out (#5633).
    pub fn started(&self) -> bool {
        self.admission.is_some()
    }

    /// The workflow admission froze for it: an empty one while its crew has not started.
    pub fn workflow(&self) -> &WorkflowSnapshot {
        static NOT_STARTED: OnceLock<WorkflowSnapshot> = OnceLock::new();
        self.admission
            .as_deref()
            .map_or_else(|| NOT_STARTED.get_or_init(WorkflowSnapshot::default), |admission| &admission.workflow_snapshot)
    }

    /// The repositories admission resolved for it.
    pub fn repositories(&self) -> &[ConvoyRepositorySpec] {
        self.admission.as_deref().map_or(&[], |admission| &admission.repositories)
    }

    /// The subjects its admission declared, carried issues and a bound change request among them.
    pub fn declared_subjects(&self) -> &[DeclaredSubject] {
        self.admission.as_deref().map_or(&[], |admission| &admission.subjects)
    }

    /// The issues admission carried.
    pub fn issues(&self) -> impl Iterator<Item = &ConvoyIssue> {
        self.admission.as_deref().into_iter().flat_map(AdmissionDocument::issues)
    }

    /// The change request admission bound.
    pub fn change_request(&self) -> Option<&BoundChangeRequest> {
        self.admission.as_deref()?.change_request()
    }

    /// The branch its crew works on, as its admission names it.
    pub fn branch(&self) -> Option<&str> {
        self.admission.as_deref()?.r#ref.as_deref()
    }

    /// Where admission placed its vessels, when it pinned them.
    pub fn placement(&self) -> Option<&PlacementDecision> {
        self.admission.as_deref()?.placement_decision.as_ref()
    }

    /// Where admission placed `work`: its own pin, else the convoy's placement.
    pub fn placement_of_work(&self, work: &str) -> Option<&PlacementDecision> {
        let pins = self.admission.as_deref().map(|admission| &admission.vessel_placements);
        pins.and_then(|pins| pins.get(work)).map(|pin| &pin.decision).or(self.placement())
    }

    /// The checkouts its admission adopted, by repository.
    pub fn adopted_checkouts(&self) -> &BTreeMap<crate::RepositoryKey, String> {
        static NONE: BTreeMap<crate::RepositoryKey, String> = BTreeMap::new();
        self.admission.as_deref().map_or(&NONE, |admission| &admission.adopted_checkout_refs)
    }

    /// Orders a standing role's runs, whichever homes they are at: the current one is the last. An
    /// open one comes after every ended one, and of those the one that ended last is the role's
    /// newest: of two homes' runs the one kept is the earlier. Each home numbers its own launches,
    /// so the number only orders those of one instant.
    pub fn standing_order(&self) -> impl Ord + '_ {
        let ended = self.ended.as_ref().and_then(Ending::held).map(|(_, at)| at);
        (self.ended.is_none(), ended, self.admitted_at, self.launch, self.home.as_str())
    }

    /// The project and role it stands for; none for a finite convoy.
    pub fn standing_role(&self) -> Option<(&str, &str)> {
        match self.admission.as_deref() {
            Some(admission) => admission.standing.as_ref().map(|standing| (standing.project_ref.as_str(), standing.role.as_str())),
            None => Some((&self.project, self.role())),
        }
    }

    /// The person who started it, by name, to whom what waits on its dispatcher is sent; without
    /// one, that reaches the operator role. Shim `admission-dispatching-principal`: an earlier
    /// build's launch names them in its document, `implicit` or `operator` where it knew nobody.
    pub fn dispatcher(&self) -> Option<String> {
        if let Some(person) = self.made_by.address().filter(|address| address.kind() == Kind::Person) {
            return Some(person.name().to_owned());
        }
        let earlier = self.admission.as_deref()?.dispatching_principal_ref.as_ref()?;
        Some(earlier.name.clone()).filter(|name| !["implicit", "operator"].contains(&name.as_str()))
    }

    /// The session of the agent that started it.
    pub fn starter(&self) -> Option<Address> {
        self.made_by.address().filter(|address| address.kind() == Kind::Session)
    }

    /// The document its crew was admitted with, to change before it is written.
    pub fn admission_mut(&mut self) -> Option<&mut AdmissionDocument> {
        self.admission.as_mut().map(Arc::make_mut)
    }

    /// What a sentence to a person calls it ([`called`]), a standing role's convoy with its project,
    /// as each project may have that role. Never its record's name.
    pub fn called(&self) -> String {
        match (called(self.title.as_deref(), None), called(None, Some(self.role()))) {
            (Some(title), _) => in_sentence(title),
            (None, Some(role)) if self.standing() => format!("the {} {role}", self.project),
            (None, Some(role)) => role.to_owned(),
            (None, None) => format!("a convoy of {}", self.project),
        }
    }

    /// What a sentence to a person calls its crew member `role`: the convoy, where that is its only one.
    pub fn crew_called(&self, role: &str) -> String {
        crew_called(&self.called(), role, self.seats.values().map(BTreeMap::len).sum())
    }

    /// The configuration its crew was started with: a standing convoy's, where its admission recorded it.
    pub fn configuration(&self) -> Option<&StandingConfiguration> {
        self.admission.as_deref()?.standing.as_ref().map(|standing| &standing.configuration)
    }

    /// How what a started standing convoy runs differs from what its role declares: the
    /// configuration it wants, and the branch it works on, one line per change (#5633). Empty for
    /// any other convoy, and for one whose crew has not started, which runs nothing.
    pub fn changes(&self) -> Vec<String> {
        let Some((project, role)) = self.standing_role().filter(|_| self.started()) else { return Vec::new() };
        let mut changes = self.wanted.as_ref().map(|wanted| configuration_changes(wanted, self.configuration())).unwrap_or_default();
        let (worked, branch) = (self.branch().unwrap_or("not set"), standing_branch(project, role));
        if worked != branch {
            changes.push(format!("branch: was {worked}, now {branch}"));
        }
        changes
    }

    /// Whether this is a standing role's convoy: only one opens before its crew starts.
    pub fn standing(&self) -> bool {
        self.admission.as_ref().is_none_or(|admission| admission.standing.is_some())
    }

    /// The relaunches counted for work `work`: the most any of its seats counts (#4957).
    pub fn relaunches(&self, work: &str) -> u32 {
        self.seats.get(work).into_iter().flat_map(BTreeMap::values).map(|seat| seat.relaunches).max().unwrap_or(0)
    }

    /// Why it failed, when it ended failed and how is held here.
    pub fn failure(&self) -> Option<&str> {
        match self.ended.as_ref()?.held()? {
            (ConvoyEnd::Failed { reason }, _) => Some(reason),
            _ => None,
        }
    }

    /// The launch as one that cannot be read, for `reason`: a record it is joined with does
    /// not decode, so its state is not known.
    pub fn unread(&self, reason: String) -> UnreadableLaunch {
        UnreadableLaunch {
            name: self.name.clone(),
            home: self.home.clone(),
            version: self.version,
            launch_of: self.launch_of.clone(),
            launch: self.launch,
            project: self.project.clone(),
            role: Some(self.role().to_owned()),
            workflow_ref: self.workflow_ref.clone(),
            created_at: self.admitted_at,
            retired: self.retired,
            reason,
        }
    }

    /// The role it was admitted for.
    pub fn role(&self) -> &str {
        match &self.admission {
            Some(admission) => admission.standing.as_ref().map_or(admission.role.as_str(), |standing| standing.role.as_str()),
            None => self.stored_role.as_deref().unwrap_or_default(),
        }
    }

    /// The seats `(work, role)` at work: each whose session is `live` and that is wanted running.
    pub fn working(&self, live: &BTreeSet<(String, String)>, notes: Option<&ConvoyNotes>) -> BTreeSet<(String, String)> {
        live.iter().filter(|(work, role)| self.wanted_running(work, role, notes)).cloned().collect()
    }

    /// Whether seat `(work, role)` is wanted running: an eager role from its launch, any other
    /// once its task is delivered (`notes`, at the launch's home).
    pub fn wanted_running(&self, work: &str, role: &str, notes: Option<&ConvoyNotes>) -> bool {
        let eager = self
            .workflow()
            .vessels
            .iter()
            .find(|vessel| vessel.name == work)
            .is_some_and(|vessel| vessel.eagerly_started_roles().contains(role));
        eager || notes.and_then(|notes| notes.crew.get(work)).and_then(|roles| roles.get(role)).is_some_and(|crew| crew.task_assigned)
    }

    /// Whether its phase is terminal with `launches`, its works' Vessel launches at every home, as
    /// [`Self::derive`] derives it. Its home's notes and its live sessions are left out: they
    /// never make a phase terminal.
    pub fn is_terminal(&self, launches: &[crate::vessel_records::VesselRecord]) -> bool {
        let snapshot = self.workflow();
        let vessels = snapshot
            .vessels
            .iter()
            .filter_map(|requirement| {
                launches
                    .iter()
                    .filter(|vessel| vessel.convoy_home == self.home && vessel.work() == requirement.name)
                    .max_by_key(|vessel| (vessel.requested_at, vessel.launch_number()))
                    .map(|vessel| (requirement.name.clone(), VesselReading::At(vessel.phase())))
            })
            .collect();
        let crew = self.crew_readings(&BTreeSet::new(), None);
        view::derive(&ConvoyFacts { ended: self.end(), snapshot, vessels: &vessels, crew: &crew, standing: self.standing() })
            .phase
            .is_terminal()
    }

    /// A view's message for a launch that ended where how it ended is not held here.
    pub const END_NOT_HELD: &'static str = "retired; the log entry of how it ended is not held here";

    /// A view's message for an open convoy whose crew has not started (#5633).
    pub const NOT_STARTED: &'static str = "not started";

    fn end(&self) -> Option<Ended> {
        self.ended.as_ref().map(|ending| match ending {
            Ending::Held(ConvoyEnd::Delivered { .. }, _) => Ended::Delivered,
            Ending::Held(ConvoyEnd::Failed { .. }, _) => Ended::Failed,
            Ending::Held(ConvoyEnd::Abandoned { .. } | ConvoyEnd::NotDeclared { .. }, _) => Ended::Abandoned,
            Ending::NotHeld => Ended::NotHeld,
        })
    }

    /// How and when it ended, where held here.
    fn held_end(&self) -> Option<(&ConvoyEnd, DateTime<Utc>)> {
        self.ended.as_ref().and_then(Ending::held)
    }

    /// Each seat's reading. A seat is stalled while a stall is raised about it: replicated as its
    /// open stall AwaitingReply, or the home's open stall note, whichever rung it is at.
    fn crew_readings(
        &self,
        working: &BTreeSet<(String, String)>,
        notes: Option<&ConvoyNotes>,
    ) -> BTreeMap<String, BTreeMap<String, CrewReading>> {
        let mut readings: BTreeMap<String, BTreeMap<String, CrewReading>> = BTreeMap::new();
        for (work, roles) in &self.promises {
            for (role, owned) in roles {
                let reading = readings.entry(work.clone()).or_default().entry(role.clone()).or_default();
                reading.promises = owned.len() as u32;
                reading.open = owned.iter().filter(|promise| !promise.state.terminal()).count() as u32;
            }
        }
        for (work, roles) in &self.seats {
            for (role, seat) in roles {
                let reading = readings.entry(work.clone()).or_default().entry(role.clone()).or_default();
                reading.failed = seat.failed.is_some();
                reading.handed_back = seat.handed_back;
                reading.stalled = seat.stalled.is_some();
            }
        }
        for (work, role) in notes.into_iter().flat_map(|notes| &notes.stalls).filter_map(StalledCondition::seat) {
            readings.entry(work.to_owned()).or_default().entry(role.to_owned()).or_default().stalled = true;
        }
        for (work, role) in working {
            readings.entry(work.clone()).or_default().entry(role.clone()).or_default().working = true;
        }
        readings
    }

    /// The claim seat `(work, role)` made by settling its promises: when the last of them was
    /// kept, and the decision ledger it submitted. None while any is unsettled or none was kept.
    fn claim(&self, work: &str, role: &str) -> Option<(DateTime<Utc>, Option<String>)> {
        let owned = self.promises.get(work)?.get(role)?;
        if owned.iter().any(|promise| !promise.state.terminal()) {
            return None;
        }
        let at = self.seats.get(work)?.get(role)?.kept_at?;
        let ledger = owned
            .iter()
            .filter(|promise| promise.state == promises::PromiseState::Kept && promise.kind == promises::PromiseKind::DecisionLedger)
            .find_map(|promise| promise.submissions.last().map(|submission| submission.reference.clone()));
        Some((at, ledger))
    }

    /// Its phase, each work's and each crew member's, derived from `joins`.
    pub fn derive(&self, joins: &ConvoyJoins<'_>) -> view::ConvoyReading {
        let vessels = joins.works.iter().map(|(work, facts)| (work.clone(), facts.reading)).collect();
        let crew = self.crew_readings(joins.working, joins.notes);
        let snapshot = self.workflow();
        view::derive(&ConvoyFacts { ended: self.end(), snapshot, vessels: &vessels, crew: &crew, standing: self.standing() })
    }

    /// Each work's state: its phase as `derived`, and what its Vessel, in `works`, says of it.
    pub fn work_states(&self, derived: &view::ConvoyReading, works: &BTreeMap<String, WorkFacts>) -> BTreeMap<String, WorkState> {
        let finished_at = self.held_end().map(|(_, at)| at);
        derived
            .work
            .iter()
            .map(|(name, phase)| {
                let facts = works.get(name);
                let state = WorkState {
                    phase: *phase,
                    completion_authority: if *phase == WorkPhase::Complete {
                        WorkCompletionAuthority::Promises
                    } else {
                        WorkCompletionAuthority::default()
                    },
                    ready_at: facts.and_then(|facts| facts.ready_at),
                    started_at: facts.and_then(|facts| facts.started_at),
                    finished_at: facts.and_then(|facts| facts.finished_at).or(finished_at.filter(|_| phase.is_terminal())),
                    message: facts.and_then(|facts| facts.message.clone()),
                };
                (name.clone(), state)
            })
            .collect()
    }

    /// Each seat's state, by work, then role: its phase as `derived`, with what its promises, its
    /// record and its home's `notes` say of it.
    pub fn crew_states(&self, derived: &view::ConvoyReading, notes: &ConvoyNotes) -> BTreeMap<String, BTreeMap<String, CrewWorkState>> {
        derived
            .crew
            .iter()
            .map(|(work, roles)| {
                let roles = roles
                    .iter()
                    .map(|(role, phase)| {
                        let noted = notes.crew.get(work).and_then(|roles| roles.get(role)).cloned().unwrap_or_default();
                        // A Done seat's claim is its settled promises; nothing of it is stored.
                        let (claimed_at, decision_ledger_ref) = self.claim(work, role).filter(|_| *phase == CrewWorkPhase::Done).unzip();
                        let seat = self.seats.get(work).and_then(|seats| seats.get(role));
                        // A stalled seat's stall as its record carries it to every home.
                        let recorded = seat.and_then(|seat| seat.stalled.as_ref()).filter(|_| *phase == CrewWorkPhase::Stalled);
                        // A failed seat says why it failed; a seat the end overtook says how the launch
                        // ended; a stalled seat gives the report its crew made, as this home noted it
                        // or as its stall record carries it.
                        let message = match phase {
                            CrewWorkPhase::Ended => self.held_end().map(|(end, _)| match end {
                                ConvoyEnd::Delivered { disposition } => disposition.clone(),
                                ConvoyEnd::Failed { reason } | ConvoyEnd::Abandoned { reason } | ConvoyEnd::NotDeclared { reason } => {
                                    reason.clone()
                                }
                            }),
                            _ => seat.and_then(|seat| seat.failed.clone()).or(noted
                                .stall_report
                                .filter(|_| *phase == CrewWorkPhase::Stalled)
                                .or_else(|| recorded.and_then(|stall| stall.report.clone()))),
                        };
                        let state = CrewWorkState::builder()
                            .task_assigned(noted.task_assigned)
                            .maybe_pending_follow_up(noted.pending_follow_up)
                            .phase(*phase)
                            .completion_authority(if *phase == CrewWorkPhase::Done {
                                WorkCompletionAuthority::Promises
                            } else {
                                WorkCompletionAuthority::default()
                            })
                            .maybe_resumed_at(noted.resumed_at)
                            .maybe_resume_brief_id(noted.resume_brief_id)
                            .maybe_finished_at(claimed_at)
                            .maybe_decision_ledger_ref(decision_ledger_ref.flatten())
                            .maybe_message(message)
                            .maybe_stall_reason(recorded.and_then(|stall| stall.reason))
                            .maybe_stall_proposed_disposition(recorded.and_then(|stall| stall.proposed_disposition))
                            .build();
                        (role.clone(), state)
                    })
                    .collect();
                (work.clone(), roles)
            })
            .collect()
    }
}

/// The refusal of plain name `name`, whose role convoys in each of `projects` hold: it names each
/// candidate as `<name>@<project>`.
pub fn several_projects<P: AsRef<str>>(name: &str, projects: impl IntoIterator<Item = P>) -> String {
    let candidates: Vec<String> = projects.into_iter().map(|project| format!("{name}@{}", project.as_ref())).collect();
    format!("convoy `{name}` is held in several projects; name one: {}", candidates.join(", "))
}

/// Whether a convoy is over, as far as its own record and its vessels' say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over {
    /// It ended.
    Ended,
    /// It is open, and nothing of it failed.
    Open,
    /// It is open, and a seat or a work's vessel of it failed or may have: it is over as its works'
    /// phases say, which read its crew's sessions too ([`crate::convoy_reads::is_over`]).
    AsItsWorksRead,
}

/// A convoy as a listing tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedConvoy {
    pub name: String,
    pub home: String,
    /// `None` when its record does not read.
    pub read: Option<ListedRecord>,
}

/// What a listing tells of a convoy whose record reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedRecord {
    /// Whether it has not ended.
    pub open: bool,
    pub project: String,
    pub title: Option<String>,
    /// Who started it.
    pub made_by: By,
}

impl ListedConvoy {
    /// What people call it: its title, else its name.
    pub fn called(&self) -> &str {
        let title = self.read.as_ref().and_then(|read| read.title.as_deref());
        title.filter(|title| !title.is_empty()).unwrap_or(&self.name)
    }
}

impl From<&ConvoyRecord> for ListedConvoy {
    fn from(record: &ConvoyRecord) -> Self {
        let read = ListedRecord {
            open: record.ended.is_none(),
            project: record.project.clone(),
            title: record.title.clone(),
            made_by: record.made_by.clone(),
        };
        Self { name: record.name.clone(), home: record.home.clone(), read: Some(read) }
    }
}

/// The convoys' records at this home and the replicas of other homes', with this home's notes.
pub trait ConvoyRecords: Send + Sync {
    /// The stored kinds these launches are read from: a log entry of any other kind changes none.
    fn codes(&self) -> Vec<flotilla_schema::KindCode>;
    /// This home.
    fn home(&self) -> &str;
    /// Launch `name` held at `home`, or at this home when `None`.
    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<ConvoyRecord>, String>;
    /// Launch `name` held at `home`, or at every home that holds one when `None`, a retired one
    /// with how it ended; one that cannot be read is listed as unreadable, so it neither fails the
    /// read nor hides the others. A port that reads one home reads this home's for `None`.
    fn named(&self, name: &str, home: Option<&str>) -> Result<ConvoyListing, String> {
        Ok(ConvoyListing { records: self.get(name, home)?.into_iter().collect(), unreadable: Vec::new() })
    }
    /// What a listing tells of launch `name` at each home that holds it, retired or not: what a
    /// reader that needs no whole record asks. The default tells [`ConvoyRecords::named`]'s.
    fn copies(&self, name: &str) -> Result<Vec<ListedConvoy>, String> {
        let ConvoyListing { records, unreadable } = self.named(name, None)?;
        let unread = unreadable.into_iter().map(|launch| ListedConvoy { name: launch.name, home: launch.home, read: None });
        Ok(records.iter().map(ListedConvoy::from).chain(unread).collect())
    }
    /// Whether launch `name` homed at `home` was archived: its record is gone, and its home's
    /// archive left its tombstone. A launch never read here, or whose replica is missing, was not.
    /// A port that keeps no archive has archived none.
    fn archived(&self, _name: &str, _home: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// The newest launch of `of` in `project` held at `home`, or at this home when `None`.
    fn newest(&self, of: &str, project: &str, home: Option<&str>) -> Result<Option<ConvoyRecord>, String>;
    /// What holds launch `name` held at `home`, or at this home when `None`, from retiring; none
    /// when no such launch is held.
    fn holds(&self, name: &str, home: Option<&str>) -> Result<Option<LaunchHolds>, String>;
    /// Whether launch `name` is over, and the home whose copy says so: this home's, else the
    /// lexically first that holds one; `None` when none does. `Err` when that copy's state does not
    /// read.
    fn over(&self, name: &str) -> Result<Option<(String, Over)>, String>;
    /// Whether this home holds a vessel: a launch of a work here, its newest, neither released nor,
    /// having ended otherwise, of a convoy that is over. One that does not read counts: it is
    /// there, and its crew may be at work. `works_over` says whether the open convoy of that name and
    /// home is over, where [`Over::AsItsWorksRead`] leaves that to it.
    fn holds_vessel(&self, works_over: &dyn Fn(&str, &str) -> Result<bool, String>) -> Result<bool, String>;
    /// Every launch at every home this store holds that has not retired, by home then name: what a
    /// reader that needs no whole record lists. The default tells [`ConvoyRecords::every`]'s.
    fn unretired(&self) -> Result<Vec<ListedConvoy>, String> {
        let ConvoyListing { records, unreadable } = self.every()?;
        let unread = unreadable.into_iter().map(|launch| ListedConvoy { name: launch.name, home: launch.home, read: None });
        Ok(records.iter().map(ListedConvoy::from).chain(unread).collect())
    }
    /// The newest launch, at any home this store holds and retired or not, that holds `role` in
    /// `project`, or in whichever one project holds it when `None`: what a plain name names once
    /// no live or unretired launch answers for it. `Err` ([`several_projects`]) when `project` is
    /// `None` and launches in several projects hold the role (run 3 F6). A launch that cannot be
    /// read is passed over.
    fn newest_holding(&self, role: &str, project: Option<&str>) -> Result<Option<ConvoyRecord>, String>;
    /// Every launch held at `home`; one that cannot be read is listed as unreadable.
    fn at(&self, home: &str) -> Result<ConvoyListing, String>;
    /// Every launch at every home this store holds; one that cannot be read is listed as
    /// unreadable.
    fn every(&self) -> Result<ConvoyListing, String>;
    /// Every home's launches of `of` in `project` that have not retired, read through the kind's
    /// `by_launch` index; one that cannot be read is listed as unreadable. The default filters
    /// [`ConvoyRecords::every`].
    fn launches_of(&self, of: &str, project: &str) -> Result<ConvoyListing, String> {
        let mut listing = self.every()?;
        listing.records.retain(|record| record.project == project && record.launch_of == of);
        listing.unreadable.retain(|launch| launch.project == project && launch.launch_of == of);
        Ok(listing)
    }
    /// Every home's launches in `project`, ended or not, that have not retired, read through the
    /// leading column of the kind's `by_launch` index; one that cannot be read is listed as
    /// unreadable. The default filters [`ConvoyRecords::every`], for a port that keeps no index.
    fn of_project(&self, project: &str) -> Result<ConvoyListing, String> {
        let mut listing = self.every()?;
        listing.records.retain(|record| record.project == project);
        listing.unreadable.retain(|launch| launch.project == project);
        Ok(listing)
    }
    /// Every home's launches holding a link of `subject`, an unlinked one included, that have not
    /// retired, read through the kind's `by_subject` index; one that cannot be read is listed as
    /// unreadable. The default filters [`ConvoyRecords::every`], for a port that keeps no index.
    fn linked_to(&self, subject: &flotilla_address::Address) -> Result<ConvoyListing, String> {
        let subject = crate::address::subject_for(subject)?;
        let mut listing = self.every()?;
        listing
            .records
            .retain(|record| record.subjects.iter().any(|linked| linked.subject == subject) || record.unlinked.contains(&subject));
        Ok(listing)
    }
    /// Where the works are placed of every home's launches that have not ended, or of launch `name`
    /// at every home holding it, ended or not. The default tells [`ConvoyRecords::open`]'s and
    /// [`ConvoyRecords::named`]'s, whether one that has not ended is over left to its works.
    fn placements(&self, name: Option<&str>) -> Result<PlacementListing<Over>, String> {
        let ConvoyListing { records, unreadable } = name.map_or_else(|| self.open(), |name| self.named(name, None))?;
        let over = |record: &ConvoyRecord| if record.ended.is_some() { Over::Ended } else { Over::AsItsWorksRead };
        Ok(PlacementListing { placements: records.iter().map(|record| placement_of(record, over(record))).collect(), unreadable })
    }
    /// Every home's launches that have not ended; one that cannot be read is listed as unreadable.
    /// The default filters [`ConvoyRecords::every`].
    fn open(&self) -> Result<ConvoyListing, String> {
        let mut listing = self.every()?;
        listing.records.retain(|record| record.ended.is_none());
        Ok(listing)
    }
    /// Every home's launches in `project` that have not ended, read through the kind's
    /// `open_by_project` index; one that cannot be read is listed as unreadable. The default
    /// filters [`ConvoyRecords::every`], for a port that keeps no index.
    fn open_in(&self, project: &str) -> Result<ConvoyListing, String> {
        let mut listing = self.every()?;
        listing.records.retain(|record| record.project == project && record.ended.is_none());
        listing.unreadable.retain(|launch| launch.project == project);
        Ok(listing)
    }
    /// Every home's open launches of `role` in `project`, read through the kind's `open_by_role`
    /// index; an unreadable launch in `project` is listed whatever its role. The default filters
    /// [`ConvoyRecords::open_in`].
    fn open_of_role(&self, project: &str, role: &str) -> Result<ConvoyListing, String> {
        let mut listing = self.open_in(project)?;
        listing.records.retain(|record| record.role() == role);
        Ok(listing)
    }
    /// Every home's launches admitted at or after `since` that ended failed, retired ones
    /// included with how they ended, so a launch that failed soon after it was admitted is still
    /// told once it has retired (#4840). The default filters [`ConvoyRecords::every`], which a
    /// port that keeps no retired launch lists whole.
    fn failed_since(&self, since: DateTime<Utc>) -> Result<Vec<ConvoyRecord>, String> {
        Ok(self.every()?.records.into_iter().filter(|record| record.admitted_at >= since && record.failure().is_some()).collect())
    }
    /// The launches whose records change, as they are written or replicated here, from now on.
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        tokio::sync::broadcast::channel(1).1
    }
    /// A cursor over the launches' changes from now on, read from the log; none where no log is
    /// held, and a reader then reads everything afresh.
    fn cursor(&self) -> Option<Box<dyn crate::lifecycle_reads::ChangeCursor<RecordChange>>> {
        None
    }
    /// What this home observes of its own launches.
    fn memory(&self) -> &ConvoyMemory;
}

/// This home's notes on its launches, in memory.
#[derive(Debug)]
pub struct ConvoyMemory {
    notes: Mutex<Tree<String, ConvoyNotes>>,
    changes: tokio::sync::broadcast::Sender<String>,
    _changes_held: rigging_alloc::held::Claim,
    /// Which launches' notes changed, and how many times, since this home started: told and
    /// counted together.
    changed: Mutex<crate::engine_records::UnloggedJournal>,
    /// How many launches, at any home, the convoy views last listed as unreadable.
    unreadable: AtomicU64,
    /// The evidence records each launch's last pass read: a change of one wakes only the
    /// launches that read it. Kept apart from the notes, which readers see.
    evidence: Mutex<EvidenceReads>,
    /// What `notes`, `changed` and `evidence` hold, one figure each.
    held: [Arc<Figure>; 3],
}

/// How many notes a slow follower may fall behind by. One that lags reads every convoy again, and as
/// sixty convoys start at once the slowest is this far behind.
const NOTES: usize = 256;

impl Default for ConvoyMemory {
    fn default() -> Self {
        let (changes, _changes_held) =
            rigging_alloc::held::made("convoy note changes being told", || tokio::sync::broadcast::channel(NOTES).0);
        Self {
            notes: Mutex::default(),
            changes,
            _changes_held,
            changed: Mutex::default(),
            unreadable: AtomicU64::new(0),
            evidence: Mutex::default(),
            held: ["convoy notes", "convoy note changes", "convoy evidence reads"].map(Figure::new),
        }
    }
}

/// Which records each launch's last pass read, by kind and record name, both ways round: the
/// evidence its promises are observed from and the hosts it waits on for capacity.
#[derive(Debug, Default, HeapBytes)]
struct EvidenceReads {
    /// What each launch's last completed pass noted; an empty set is a pass that read none.
    by_launch: Tree<(String, &'static str), BTreeSet<String>>,
    by_record: Tree<(&'static str, String), TreeSet<String>>,
    /// The launches reading every record of a kind: no pass of theirs has noted what it reads,
    /// so any change of the kind wakes them. Each holds the names noted before its first read.
    every: Tree<(String, &'static str), BTreeSet<String>>,
}

impl EvidenceReads {
    fn replace(&mut self, name: &str, kind: &'static str, records: BTreeSet<String>) {
        self.every.remove(&(name.to_owned(), kind));
        let before = self.by_launch.remove(&(name.to_owned(), kind)).unwrap_or_default();
        for record in before.difference(&records) {
            let key = (kind, record.clone());
            let left = self.by_record.change(&key, |launches| {
                launches.remove(name);
                launches.len()
            });
            if left == Some(0) {
                self.by_record.remove(&key);
            }
        }
        for record in records.difference(&before) {
            self.by_record.change_or_new((kind, record.clone()), |launches| launches.insert(name.to_owned()));
        }
        self.by_launch.insert((name.to_owned(), kind), records);
    }
}

impl ConvoyMemory {
    /// How many launches the convoy views hold as unreadable.
    pub fn unreadable(&self) -> u64 {
        self.unreadable.load(Ordering::Relaxed)
    }

    /// Sets how many launches the convoy views hold as unreadable.
    pub fn set_unreadable(&self, count: u64) {
        self.unreadable.store(count, Ordering::Relaxed);
    }

    /// The launches whose notes change, from now on.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.changes.subscribe()
    }

    /// How many times the notes have changed since this home started. Counted after each change
    /// is in place, so a reader that reads this before the notes sees at least those changes.
    pub fn changed(&self) -> u64 {
        self.changed.lock().unwrap_or_else(PoisonError::into_inner).count()
    }

    /// Where a reader stands that has read every note change counted so far.
    pub fn notes_read(&self) -> crate::engine_records::UnloggedRead {
        self.changed.lock().unwrap_or_else(PoisonError::into_inner).read()
    }

    /// The launches whose notes changed since `read`; `Err` holds why they cannot be named.
    pub fn noted_since(&self, read: Option<&crate::engine_records::UnloggedRead>) -> Result<BTreeSet<String>, String> {
        self.changed.lock().unwrap_or_else(PoisonError::into_inner).since(read)
    }

    /// Tells the subscribers and counts the change as one step: a subscriber that reads the count
    /// and then drains its receiver has received every change counted, and one woken by the change
    /// reads a count that holds it.
    fn noted(&self, name: &str) {
        let mut changed = self.changed.lock().unwrap_or_else(PoisonError::into_inner);
        // No follower is no reason to fail: one may subscribe later.
        drop(self.changes.send(name.to_owned()));
        changed.record([name.to_owned()]);
        self.held[1].set(changed.heap_bytes(), changed.len());
    }

    /// The launches with a crew member's follow-up pending, read from the notes alone.
    pub fn pending_follow_ups(&self) -> Vec<String> {
        let notes = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        notes
            .iter()
            .filter(|(_, notes)| notes.crew.values().flat_map(BTreeMap::values).any(|crew| crew.pending_follow_up.is_some()))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// The notes on launch `name`; empty when none are held.
    pub fn get(&self, name: &str) -> ConvoyNotes {
        self.notes.lock().unwrap_or_else(PoisonError::into_inner).get(name).cloned().unwrap_or_default()
    }

    /// Changes the notes on launch `name` with `change`; returns whether they changed. Each change
    /// is traced, as the only record of it.
    pub fn update<T>(&self, name: &str, change: impl FnOnce(&mut ConvoyNotes) -> T) -> (T, bool) {
        let mut held = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        let (output, changed, empty) = held.change_or_new(name.to_owned(), |notes| {
            let before = notes.clone();
            let output = change(notes);
            let changed = *notes != before;
            if changed {
                tracing::info!(convoy = %name, notes = ?notes, "convoy notes changed");
            }
            (output, changed, *notes == ConvoyNotes::default())
        });
        if empty {
            held.remove(name);
        }
        self.held[0].set(held.heap_bytes(), held.len());
        drop(held);
        if changed {
            self.noted(name);
        }
        (output, changed)
    }

    /// How many launches wait for capacity on a host their placement chose.
    pub fn capacity_waits(&self) -> u64 {
        let held = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        held.values().filter(|notes| notes.waits_for_capacity()).count() as u64
    }

    /// The launches whose notes `waiting` selects: those a change of what they wait on wakes.
    pub fn waiting(&self, waiting: fn(&ConvoyNotes) -> bool) -> Vec<String> {
        let held = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        held.iter().filter(|(_, notes)| waiting(notes)).map(|(name, _)| name.clone()).collect()
    }

    /// Notes that launch `name` reads the `kind` records named `records`, in place of what it read
    /// before. A pass notes them before reading, so a change after its read still wakes it. A
    /// capacity wait notes its Hosts by every reference a change may name them by: placement's,
    /// the canonical id and the display name.
    pub fn note_evidence(&self, name: &str, kind: &'static str, records: BTreeSet<String>) {
        let mut held = self.evidence.lock().unwrap_or_else(PoisonError::into_inner);
        held.replace(name, kind, records);
        self.reckon_evidence(&held);
    }

    /// Notes, before a pass's first read that may fail, the `kind` records it names without
    /// reading. A launch an earlier pass noted keeps that note and adds these; one with none
    /// reads every `kind` record until a pass notes what it reads, so a pass that fails before
    /// then is woken by any change of the kind, as every open launch once was.
    pub fn note_evidence_unread(&self, name: &str, kind: &'static str, records: BTreeSet<String>) {
        let mut held = self.evidence.lock().unwrap_or_else(PoisonError::into_inner);
        let EvidenceReads { by_launch, by_record, every } = &mut *held;
        let key = (name.to_owned(), kind);
        if by_launch.contains_key(&key) {
            for record in &records {
                by_record.change_or_new((kind, record.clone()), |launches| launches.insert(name.to_owned()));
            }
            by_launch.change(&key, |noted| noted.extend(records));
        } else {
            every.insert(key, records);
        }
        self.reckon_evidence(&held);
    }

    /// Ends a pass that completed without noting its `kind` reads: a launch still reading every
    /// `kind` record reads only those noted before its first read.
    pub fn settle_evidence(&self, name: &str, kind: &'static str) {
        let mut held = self.evidence.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(records) = held.every.remove(&(name.to_owned(), kind)) {
            held.replace(name, kind, records);
            self.reckon_evidence(&held);
        }
    }

    fn reckon_evidence(&self, held: &EvidenceReads) {
        self.held[2].set(held.heap_bytes(), held.by_launch.len() + held.every.len());
    }

    /// Drops what launch `name` reads, once it has ended and reads nothing.
    pub fn drop_evidence(&self, name: &str) {
        let mut held = self.evidence.lock().unwrap_or_else(PoisonError::into_inner);
        let kinds = held.by_launch.keys().chain(held.every.keys()).filter(|(launch, _)| launch == name).map(|(_, kind)| *kind);
        for kind in kinds.collect::<BTreeSet<_>>() {
            held.replace(name, kind, BTreeSet::new());
            held.by_launch.remove(&(name.to_owned(), kind));
        }
        self.reckon_evidence(&held);
    }

    /// The launches whose last pass read the `kind` record `record`, and those reading every
    /// `kind` record.
    pub fn reading(&self, kind: &'static str, record: &str) -> Vec<String> {
        let held = self.evidence.lock().unwrap_or_else(PoisonError::into_inner);
        let named = held.by_record.get(&(kind, record.to_owned())).into_iter().flat_map(|launches| launches.iter());
        let every = held.every.keys().filter(|(_, read)| *read == kind).map(|(name, _)| name);
        named.chain(every).cloned().collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// The launches whose last pass read any `kind` record, and those reading every one.
    pub fn readers(&self, kind: &'static str) -> BTreeSet<String> {
        let held = self.evidence.lock().unwrap_or_else(PoisonError::into_inner);
        let named = held.by_launch.iter().filter(|((_, read), records)| *read == kind && !records.is_empty()).map(|((name, _), _)| name);
        let every = held.every.keys().filter(|(_, read)| *read == kind).map(|(name, _)| name);
        named.chain(every).cloned().collect()
    }

    /// Drops the notes on launch `name`, once it has ended and its home no longer judges it.
    pub fn forget(&self, name: &str) {
        let forgotten = {
            let mut held = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
            let forgotten = held.remove(name).is_some();
            self.held[0].set(held.heap_bytes(), held.len());
            forgotten
        };
        if forgotten {
            self.noted(name);
        }
    }
}

#[cfg(test)]
mod tests;

/// This home's launches that have not ended, held between reads (#4412 C): the first read lists
/// this home's launches once, and each later read gets by key only the launches the log wrote
/// since the read before. A launch that cannot be read counts as open, since nothing says it
/// ended. A port without a log, or a log that no longer holds what was written since, is listed
/// again.
#[derive(Default)]
pub struct OpenLaunches {
    held: Option<HeldOpen>,
}

struct HeldOpen {
    open: BTreeSet<String>,
    cursor: Box<dyn crate::lifecycle_reads::ChangeCursor<RecordChange>>,
    through: BTreeMap<String, u64>,
}

impl OpenLaunches {
    /// The launches at `convoys`' home that have not ended, as of this read.
    pub fn read(&mut self, convoys: &dyn ConvoyRecords) -> Result<BTreeSet<String>, String> {
        let here = convoys.home().to_owned();
        if let Some(held) = &mut self.held {
            match held.cursor.since(&held.through)? {
                crate::lifecycle_reads::CursorSince::Changed { written, through } => {
                    let names: BTreeSet<String> = written.into_iter().filter(|(_, home)| *home == here).map(|(name, _)| name).collect();
                    for name in names {
                        if open(&convoys.named(&name, Some(&here))?) {
                            held.open.insert(name);
                        } else {
                            held.open.remove(&name);
                        }
                    }
                    held.through = through;
                    return Ok(held.open.clone());
                }
                crate::lifecycle_reads::CursorSince::Expired(_) => self.held = None,
            }
        }
        // The position is taken before the listing: a write between the two is read again next
        // time, which changes nothing.
        let cursor = convoys.cursor();
        let through = cursor.as_ref().map(|cursor| cursor.read_through());
        let listing = convoys.at(&here)?;
        let open: BTreeSet<String> = listing
            .records
            .into_iter()
            .filter(|record| record.ended.is_none())
            .map(|record| record.name)
            .chain(listing.unreadable.into_iter().map(|launch| launch.name))
            .collect();
        if let (Some(cursor), Some(through)) = (cursor, through) {
            self.held = Some(HeldOpen { open: open.clone(), cursor, through });
        }
        Ok(open)
    }
}

/// Whether a launch read by name has not ended: held, not ended and not retired, or unreadable.
fn open(listing: &ConvoyListing) -> bool {
    !listing.unreadable.is_empty() || listing.records.iter().any(|record| record.ended.is_none() && !record.retired)
}
