//! The old Convoy's shape onto the engine's and back (#3587 layers 6 and 9).
//!
//! One deterministic mapping serves engine admission, the crew verbs, the
//! one-way copy back into the old status, and the layer 9 import:
//!
//! - **Seats** (#3574 decision 11): an old crew `(vessel, role)` of the
//!   frozen workflow snapshot is the seat of its role, with the vessel as the
//!   discriminator only when the role repeats across the snapshot's vessels.
//!   A crew added later (a handoff target) is always discriminated by its
//!   vessel. The snapshot never changes, so no seat is renamed by a later
//!   crew of the same role.
//! - **Labels** (#3721 look-over ruling): a label is the permanent name of
//!   what a promise delivers, unique in its convoy and unchanged by
//!   `Reassign`. The template declares one deliverable per seat, so a
//!   template promise is `template/<role>[~<seat>]/<kind>`, named by the seat
//!   it was declared for; any other declaration (a dispatch
//!   label, a crew's own id) is labelled by its id. A label already taken is
//!   refused, never qualified: [`clash`] at admission, the crew verbs after.
//!   [`old_id`] gives back the id crews submit against on the old path.
//!   Only the import qualifies a label by its seat ([`imported_label`]),
//!   for old ids that repeat across crews.
//! - **Targets**: a promise is about its convoy's work, so its target is the
//!   convoy's address.
//! - **Submissions**: a `pr` submission is its change request's address at
//!   the commit observed, if any; a `decision-ledger` submission is its
//!   artifact slot's address at the artifact's digest.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_resources::{
    address::{artifact_address, record_name, submission_subject_text},
    convoy::reconcile::is_ensured,
    promises::{self as old, PromiseKind as OldKind, PromiseSource as OldSource, PromiseState as OldState},
    AdmissionDocument, Convoy as OldConvoy, ConvoyStatus, ForgeSpec, ResourceObject, SupervisionTarget,
};
use flotilla_schema::{Frozen, Timestamp};
use flotilla_state_machines::{
    kinds::{stock, Catalog},
    machines::agent_session::StartedBy,
    machines::convoy::{
        AdmissionBytes, AdmittedPromise, Convoy, ConvoyRequest, Duty, DutyId, DutyScope, FeatureSource as EngineFeatureSource, HeldBranch,
        Priority, Progress, Promise, PromiseId, PromiseSource, Seat, SeatName, Terms,
    },
    Resource,
};

/// The seat of each old crew of one convoy, and back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Crews {
    seats: BTreeMap<(String, String), SeatName>,
}

impl Crews {
    /// Every crew the old status names: its admitted workflow's, seated by
    /// the repeat rule over the frozen snapshot, and any a handoff or promise
    /// added since, each seated under its vessel.
    pub fn of(status: &ConvoyStatus) -> Self {
        let mut admitted = BTreeSet::new();
        for vessel in status.workflow_snapshot.iter().flat_map(|snapshot| &snapshot.vessels) {
            admitted.extend(vessel.crew.iter().map(|crew| (vessel.name.clone(), crew.role.clone())));
        }
        let mut later = BTreeSet::new();
        for (vessel, crew) in &status.crew_work {
            later.extend(crew.keys().map(|role| (vessel.clone(), role.clone())));
        }
        for (vessel, crew) in &status.promises {
            later.extend(crew.keys().map(|role| (vessel.clone(), role.clone())));
        }
        let mut crews = Self::from_pairs(admitted);
        for (vessel, role) in later {
            let seat = crews.seat(&vessel, &role);
            crews.seats.entry((vessel, role)).or_insert(seat);
        }
        crews
    }

    fn from_pairs(pairs: BTreeSet<(String, String)>) -> Self {
        let mut vessels: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, role) in &pairs {
            *vessels.entry(role.as_str()).or_default() += 1;
        }
        let seats = pairs
            .iter()
            .map(|(vessel, role)| {
                let seat = if vessels[role.as_str()] > 1 { vessel.clone() } else { String::new() };
                ((vessel.clone(), role.clone()), SeatName::new(role, seat))
            })
            .collect();
        Self { seats }
    }

    /// The seat of `(vessel, role)`. A crew the snapshot does not name (a
    /// handoff target) is seated under its vessel.
    pub fn seat(&self, vessel: &str, role: &str) -> SeatName {
        match self.seats.get(&(vessel.to_owned(), role.to_owned())) {
            Some(seat) => seat.clone(),
            None => SeatName::new(role, vessel),
        }
    }

    /// The old crew a seat stands for.
    pub fn crew(&self, seat: &SeatName) -> Option<(&str, &str)> {
        self.seats.iter().find(|(_, named)| *named == seat).map(|((vessel, role), _)| (vessel.as_str(), role.as_str()))
    }

    pub fn seats(&self) -> impl Iterator<Item = (&(String, String), &SeatName)> {
        self.seats.iter()
    }
}

/// The label a newly declared promise gets: the name of what it delivers.
/// The template declares one deliverable of `kind` per seat of its frozen
/// workflow, so a template promise is named by that seat, given once at
/// declaration and kept through any `Reassign`. Any other declaration is
/// named by its declarer, so its id is its label.
pub fn label(seat: &SeatName, id: &str, kind: OldKind, source: OldSource) -> String {
    match source {
        OldSource::Template => format!("template/{}/{}", seat_key(seat), kind.as_str()),
        OldSource::Dispatch | OldSource::Crew => id.to_owned(),
    }
}

/// The id a crew submits an engine promise against on the old path: a
/// template promise's `template/<kind>`, else its label less any import
/// qualifier.
pub fn old_id(promise: &Promise) -> String {
    match promise.source {
        PromiseSource::Template => format!("template/{}", promise.kind),
        PromiseSource::Dispatch | PromiseSource::Crew => unqualified(&promise.label).to_owned(),
    }
}

/// An imported label's old id: the label, less any seat qualifier. No old
/// id starts with `@`.
fn unqualified(label: &str) -> &str {
    match label.strip_prefix('@').and_then(|rest| rest.split_once('/')) {
        Some((_, id)) => id,
        None => label,
    }
}

/// The label an imported old promise gets (layer 9 only, #3721 look-over
/// ruling): its old id while no other crew of the convoy uses that id, else
/// qualified by its seat, `@<role>[~<seat>]/<id>`. Old records named promises
/// per crew, so this keeps their ids; a new declaration is never qualified.
pub fn imported_label(seat: &SeatName, id: &str, repeated: bool) -> String {
    if repeated {
        format!("@{}/{id}", seat_key(seat))
    } else {
        id.to_owned()
    }
}

/// Why a label cannot be declared in `convoy`: another promise holds it.
pub fn taken(convoy: &Resource<Convoy>, label: &str) -> Option<String> {
    convoy.spec().promises.iter().map(|row| &row.record).find(|promise| promise.label == label).map(|promise| {
        format!(
            "promise label `{label}` is already declared in this convoy, owned by `{}`; declare the deliverable under a distinct label",
            seat_key(&promise.owner)
        )
    })
}

/// Why an admission request cannot be admitted: two of its promises share a
/// label. Template labels are unique by seat and dispatch labels by admission,
/// so this guards the request rather than shaping it.
pub fn clash(request: &ConvoyRequest) -> Option<String> {
    let mut owners: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for promise in request.promises.values() {
        owners.entry(promise.label.as_str()).or_default().push(seat_key(&promise.owner));
    }
    owners.into_iter().find(|(_, seats)| seats.len() > 1).map(|(label, seats)| {
        format!(
            "promise label `{label}` is declared by several seats ({}); a label names one deliverable, so give each a distinct label",
            seats.join(", ")
        )
    })
}

/// A seat as views show it: its role, and `~<seat>` when it has one.
pub(crate) fn seat_key(seat: &SeatName) -> String {
    if seat.seat.is_empty() {
        seat.role.to_string()
    } else {
        format!("{}~{}", seat.role, seat.seat)
    }
}

/// The engine promise an old crew calls `id`: its own promise of that label,
/// or of that old id. A crew addresses only the promises it owns, so another
/// crew's promise of the same id is never it.
pub fn find<'a>(convoy: &'a Resource<Convoy>, seat: &SeatName, id: &str) -> Option<&'a Promise> {
    let owned: Vec<&Promise> = convoy.spec().promises.iter().map(|row| &row.record).filter(|promise| promise.owner == *seat).collect();
    owned.iter().copied().find(|promise| promise.label == id).or_else(|| {
        let ids = old_ids(convoy);
        owned.into_iter().find(|promise| ids.get(&promise.id).map(String::as_str) == Some(id))
    })
}

/// The id each engine promise shows in the old status: its [`old_id`], or
/// its full label where two promises of one owner would share an old id
/// (after a handoff brought one over).
pub fn old_ids(convoy: &Resource<Convoy>) -> BTreeMap<PromiseId, String> {
    let mut used: BTreeSet<(SeatName, String)> = BTreeSet::new();
    let mut ids = BTreeMap::new();
    for row in convoy.spec().promises.iter() {
        let promise = &row.record;
        let short = old_id(promise);
        let id = if used.insert((promise.owner.clone(), short.clone())) { short } else { promise.label.to_string() };
        used.insert((promise.owner.clone(), id.clone()));
        ids.insert(promise.id, id);
    }
    ids
}

/// The convoy's project address; a convoy naming no project is refused.
pub fn project(convoy: &ResourceObject<OldConvoy>) -> Result<Address, String> {
    let project = &convoy.spec.project_ref;
    Address::project(project).map_err(|error| format!("convoy `{}` project `{project}`: {error}", convoy.metadata.name))
}

pub use flotilla_resources::convoy::engine::engine_name;

/// The convoy's address, under its project.
pub fn address(convoy: &ResourceObject<OldConvoy>) -> Result<Address, String> {
    // A convoy a role admitted is a launch of the role's standing name, an address; one the role
    // adopted (#4958) keeps the launch name and address it was admitted under.
    if is_ensured(convoy) {
        if let Ok(address) = engine_name(convoy)?.parse::<Address>() {
            return Ok(address);
        }
    }
    let name = &convoy.metadata.name;
    project(convoy)?.child(AddressKind::Convoy, name).map_err(|error| format!("convoy `{name}`: {error}"))
}

/// Who supervises the convoy's seats: the workflow's first supervision
/// target, else the project's operator role (#3587 seat-relations ruling:
/// the convoy's supervisor role, absent a template override or a parent). A role of the convoy's
/// own crew is read under `at`, the convoy's address.
pub fn supervisor(convoy: &ResourceObject<OldConvoy>, at: &Address) -> Result<Address, String> {
    let project = project(convoy)?;
    let operator = || project.child(AddressKind::Role, "operator").map_err(|error| error.to_string());
    let target =
        convoy.status.as_ref().and_then(|status| status.workflow_snapshot.as_ref()).and_then(|snapshot| snapshot.supervision.as_ref());
    match target.and_then(|targets| targets.first()) {
        Some(SupervisionTarget::ConvoyCrew { role, .. }) => at.child(AddressKind::Role, role).map_err(|error| error.to_string()),
        Some(SupervisionTarget::ProjectCrew { convoy_role, .. }) => {
            project.child(AddressKind::Role, convoy_role).map_err(|error| error.to_string())
        }
        Some(SupervisionTarget::Address { address }) => {
            address.parse().map_err(|error| format!("supervision address `{address}`: {error}"))
        }
        Some(SupervisionTarget::Operator) | None => operator(),
    }
}

/// The old kinds as engine kind names.
pub fn kind_name(kind: OldKind) -> &'static str {
    kind.as_str()
}

fn source(source: OldSource) -> PromiseSource {
    match source {
        OldSource::Template => PromiseSource::Template,
        OldSource::Dispatch => PromiseSource::Dispatch,
        OldSource::Crew => PromiseSource::Crew,
    }
}

fn old_source(source: PromiseSource) -> OldSource {
    match source {
        PromiseSource::Template => OldSource::Template,
        PromiseSource::Dispatch => OldSource::Dispatch,
        PromiseSource::Crew => OldSource::Crew,
    }
}

/// An old promise as the engine's request takes it, before seats and labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldDeclaration {
    pub vessel: String,
    pub role: String,
    pub id: String,
    pub kind: OldKind,
    pub source: OldSource,
}

/// The promises an old status holds and the admitted ones it lacks yet, in
/// a fixed order: by vessel, role, then the order the status lists them.
pub fn declarations(convoy: &ResourceObject<OldConvoy>, status: &ConvoyStatus) -> Vec<OldDeclaration> {
    let mut out: Vec<OldDeclaration> = status
        .promises
        .iter()
        .flat_map(|(vessel, crew)| {
            crew.iter().flat_map(move |(role, promises)| {
                promises.iter().map(move |promise| OldDeclaration {
                    vessel: vessel.clone(),
                    role: role.clone(),
                    id: promise.id.clone(),
                    kind: promise.kind,
                    source: promise.source,
                })
            })
        })
        .collect();
    for (vessel, role, operation) in old::admitted_declarations(&convoy.spec.promises, status, is_ensured(convoy)) {
        if let old::PromiseOperation::Declare { id, kind, source } = operation {
            if !out.iter().any(|known| known.vessel == vessel && known.role == role && known.id == id) {
                out.push(OldDeclaration { vessel, role, id, kind, source });
            }
        }
    }
    out.sort_by(|a, b| (&a.vessel, &a.role).cmp(&(&b.vessel, &b.role)));
    out
}

/// The engine request for an old convoy's admission: its seats, each old
/// promise owned by its seat under its label, the stock kinds it uses frozen.
/// Duties hold a standing convoy, or one owing no promise, open ([`holding_duties`]).
pub fn request(convoy: &ResourceObject<OldConvoy>) -> Result<ConvoyRequest, String> {
    let status = convoy.status.as_ref().ok_or_else(|| format!("convoy `{}` has no status", convoy.metadata.name))?;
    let crews = Crews::of(status);
    let target = address(convoy)?;
    let supervised_by = supervisor(convoy, &target)?;
    let declared = declarations(convoy, status);
    let mut promises = BTreeMap::new();
    for (index, declaration) in declared.iter().enumerate() {
        let owner = crews.seat(&declaration.vessel, &declaration.role);
        let label = label(&owner, &declaration.id, declaration.kind, declaration.source);
        let id = PromiseId(u32::try_from(index).map_err(|_| "a convoy holds fewer than 2^32 promises".to_owned())?);
        promises.insert(
            id,
            AdmittedPromise {
                label,
                kind: kind_name(declaration.kind).to_owned(),
                target: target.clone(),
                source: source(declaration.source),
                owner,
            },
        );
    }
    let seats = crews
        .seats()
        .map(|(_, seat)| Seat {
            failed: None,
            retired: false,
            replacements: 0,
            role: seat.role.clone(),
            seat: seat.seat.clone(),
            parent: None,
            supervised_by: supervised_by.clone(),
        })
        .collect();
    let used: BTreeSet<&str> = promises.values().map(|promise: &AdmittedPromise| promise.kind.as_str()).collect();
    let kinds = Catalog::resolve(&stock(), &[]).and_then(|catalog| catalog.freeze(used)).map_err(|error| error.to_string())?;
    let (workflow_ref, admission) = admission(convoy)?;
    let duties = holding_duties(convoy, &crews, promises.is_empty())?;
    Ok(ConvoyRequest {
        title: convoy.spec.title.clone(),
        started_by: convoy.spec.started_by.as_ref().map(stored_started_by).transpose()?,
        branches: held_branches(&convoy.spec),
        launch_of: engine_name(convoy)?,
        role: convoy.spec.role.clone(),
        workflow_ref,
        admission,
        project: project(convoy)?,
        promises,
        duties,
        seats,
        priority: Priority(0),
        kinds,
        features: convoy.spec.features.iter().map(|feature| (feature.name.clone(), feature_source(feature.source))).collect(),
    })
}

/// A starter as the old spec carries it, as the engine stores it (#4959): refused when its session
/// is not an address.
pub fn stored_started_by(started_by: &flotilla_protocol::StartedBy) -> Result<StartedBy, String> {
    let session = started_by.session.parse().map_err(|error| format!("starter session `{}`: {error}", started_by.session))?;
    Ok(StartedBy {
        harness: started_by.harness.as_str().into(),
        thread: started_by.thread.as_str().into(),
        call: started_by.call.as_deref().map(Into::into),
        session,
    })
}

/// A stored starter as the old spec carries it (#4959).
pub fn old_started_by(started_by: &StartedBy) -> flotilla_protocol::StartedBy {
    flotilla_protocol::StartedBy {
        harness: started_by.harness.to_string(),
        thread: started_by.thread.to_string(),
        call: started_by.call.as_ref().map(ToString::to_string),
        session: started_by.session.to_string(),
    }
}

/// The branch `spec` works on, in each of its repositories.
pub fn held_branches(spec: &flotilla_resources::ConvoySpec) -> Vec<HeldBranch> {
    let Some(branch) = &spec.r#ref else { return Vec::new() };
    spec.repositories
        .iter()
        .map(|repository| HeldBranch { repository: repository.repo_ref.to_string().into(), branch: branch.as_str().into() })
        .collect()
}

/// A feature's source as the engine stores it.
pub fn feature_source(source: flotilla_resources::FeatureSource) -> EngineFeatureSource {
    match source {
        flotilla_resources::FeatureSource::Label => EngineFeatureSource::Label,
        flotilla_resources::FeatureSource::Dispatcher => EngineFeatureSource::Dispatcher,
    }
}

/// A stored feature's source as the old shape spells it.
pub fn old_feature_source(source: EngineFeatureSource) -> flotilla_resources::FeatureSource {
    match source {
        EngineFeatureSource::Label => flotilla_resources::FeatureSource::Label,
        EngineFeatureSource::Dispatcher => flotilla_resources::FeatureSource::Dispatcher,
    }
}

/// The annotations admission records in typed fields of the document, or as creation inputs of
/// the old record; every other annotation is provenance, kept as it was.
const ADMITTED: [&str; 7] = [
    flotilla_resources::WORKFLOW_SNAPSHOT_ANNOTATION,
    flotilla_resources::PLACEMENT_SNAPSHOT_ANNOTATION,
    flotilla_resources::VESSEL_PLACEMENTS_ANNOTATION,
    flotilla_resources::BRIEF_ARTIFACTS_ANNOTATION,
    flotilla_resources::ADOPTED_CHECKOUT_ANNOTATION,
    flotilla_resources::convoy::ADMISSION_PLACEMENT_ANNOTATION,
    flotilla_resources::convoy::ENSURE_ADMISSION_ANNOTATION,
];

/// The workflow an old convoy was admitted with, and its admission document:
/// what its spec and its bootstrapped status froze that no engine column or
/// record holds. Refused for a convoy not yet bootstrapped, which has no
/// workflow snapshot.
pub fn admission(convoy: &ResourceObject<OldConvoy>) -> Result<(String, Frozen<AdmissionBytes>), String> {
    let name = &convoy.metadata.name;
    let status = convoy.status.as_ref().ok_or_else(|| format!("convoy {name} has no status"))?;
    let workflow_snapshot = status.workflow_snapshot.clone().ok_or_else(|| format!("convoy {name} has no workflow snapshot"))?;
    let spec = &convoy.spec;
    let annotations = &convoy.metadata.annotations;
    let document = AdmissionDocument {
        workflow_snapshot,
        placement_decision: status.placement_decision.clone(),
        placement_policy: spec.placement_policy.clone(),
        // An old convoy admitted with no role was known by its name; admission now names every
        // convoy's role.
        role: if spec.role.is_empty() { name.clone() } else { spec.role.clone() },
        ensure_admission: status.ensure_admission.clone(),
        naming: status.naming.clone(),
        dispatching_principal_ref: spec.dispatching_principal_ref.clone(),
        continuation: spec.continuation.clone(),
        inputs: spec.inputs.clone(),
        repositories: spec.repositories.clone(),
        r#ref: spec.r#ref.clone(),
        adopted_checkout_refs: spec.adopted_checkout_refs.clone(),
        subjects: spec.declared_subjects()?,
        instruction: spec.instruction.clone(),
        workflow_template: annotations.get(flotilla_resources::WORKFLOW_SNAPSHOT_ANNOTATION).cloned(),
        placement_snapshot: annotations.get(flotilla_resources::PLACEMENT_SNAPSHOT_ANNOTATION).cloned(),
        vessel_placements: annotations
            .get(flotilla_resources::VESSEL_PLACEMENTS_ANNOTATION)
            .map(|pins| serde_json::from_str(pins))
            .transpose()
            .map_err(|error| format!("convoy {name}: vessel placements: {error}"))?
            .unwrap_or_default(),
        brief_artifacts: annotations.contains_key(flotilla_resources::BRIEF_ARTIFACTS_ANNOTATION),
        adopted_checkout: annotations
            .get(flotilla_resources::ADOPTED_CHECKOUT_ANNOTATION)
            .map(|adopted| serde_json::from_str(adopted))
            .transpose()
            .map_err(|error| format!("convoy {name}: adopted checkout: {error}"))?,
        provenance: annotations.iter().filter(|(key, _)| !ADMITTED.contains(&key.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect(),
    };
    let bytes = document.encode().map_err(|error| format!("convoy {name}: {error}"))?;
    let admission = Frozen::new(AdmissionBytes::new(bytes)).map_err(|error| format!("convoy {name}: admission document: {error}"))?;
    Ok((spec.workflow_ref.clone(), admission))
}

/// A submission's address and revision, from an old submission of `kind`
/// by `role` in `convoy`.
pub fn submission(
    convoy: &str,
    role: &str,
    kind: OldKind,
    submission: &old::Submission,
    forges: &[ForgeSpec],
) -> Result<(Address, String), String> {
    match kind {
        OldKind::Pr => {
            let address = submission.subject_address(forges)?;
            Ok((address, submission.metadata.get("commit").cloned().unwrap_or_default()))
        }
        OldKind::DecisionLedger => {
            let producer = submission.metadata.get("producer").map(String::as_str).unwrap_or(role);
            let address = artifact_address(convoy, producer, OldKind::DecisionLedger.as_str(), convoy)?;
            Ok((address, submission.metadata.get("digest").cloned().unwrap_or_default()))
        }
        // A report addresses the artifact by the slot it was put under: crew submission stamps
        // its producer and subject (#4968).
        OldKind::Report => {
            let producer = submission.metadata.get("producer").map(String::as_str).unwrap_or(role);
            let about = submission.metadata.get("about").ok_or("a report submission names no artifact subject")?;
            let address = artifact_address(convoy, producer, OldKind::Report.as_str(), about)?;
            Ok((address, submission.metadata.get("digest").cloned().unwrap_or_default()))
        }
        OldKind::Unknown => Err("a promise kind this build does not know cannot be submitted here".to_owned()),
    }
}

/// An engine submission in the old shape, submitted at `at` where that is known.
fn old_submission(
    address: &Address,
    revision: &str,
    at: Option<DateTime<Utc>>,
    verdict: Option<old::SubmissionVerdict>,
) -> old::Submission {
    let mut metadata = BTreeMap::new();
    let reference = match address.kind() {
        AddressKind::ChangeRequest => {
            if !revision.is_empty() {
                metadata.insert("commit".to_owned(), revision.to_owned());
            }
            submission_subject_text(address).unwrap_or_else(|_| address.as_str().to_owned())
        }
        AddressKind::Artifact => {
            if !revision.is_empty() {
                metadata.insert("digest".to_owned(), revision.to_owned());
            }
            record_name(address).unwrap_or_else(|| address.as_str().to_owned())
        }
        _ => address.as_str().to_owned(),
    };
    old::Submission { reference, metadata, submitted_at: at, verdict }
}

fn time(timestamp: Timestamp) -> DateTime<Utc> {
    timestamp.to_datetime().unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

/// What a convoy's log records of its promises that its record does not hold (run 3 F7): when
/// each submission was written, the verdict that settled it, and a retraction's reason. A keyed
/// read of one convoy reads it; a listing maps the record alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PromiseHistory {
    /// Each promise's submissions' write times, by position; `None` where the entry is not held.
    pub submitted: BTreeMap<PromiseId, Vec<Option<DateTime<Utc>>>>,
    /// The verdict that settled a promise's submission at a position: a Reject (whose edge
    /// carries no reason), an observed keep, a keeping verdict or a retraction.
    pub verdicts: BTreeMap<(PromiseId, usize), old::SubmissionVerdict>,
    /// A retracted promise's retraction reason, as its Retract edge recorded it.
    pub retractions: BTreeMap<PromiseId, String>,
}

/// The engine's promises in the old status's shape, for the one-way copy.
/// Each promise sits under its owner seat's crew, with its old id; a kind
/// the old status cannot spell (`results`) is left out.
///
/// The record alone gives a kept promise's current submission its acceptance, at the keep; a
/// submission's time, any other verdict and a retraction's reason are only in the log, so they
/// are absent unless `history` carries them.
pub fn old_promises(
    convoy: &Resource<Convoy>,
    crews: &Crews,
    history: Option<&PromiseHistory>,
) -> BTreeMap<String, BTreeMap<String, Vec<old::Promise>>> {
    let ids = old_ids(convoy);
    let mut out: BTreeMap<String, BTreeMap<String, Vec<old::Promise>>> = BTreeMap::new();
    for row in convoy.spec().promises.iter() {
        let promise = &row.record;
        let Ok(kind) = promise.kind.parse::<OldKind>() else { continue };
        let (vessel, role) = match crews.crew(&promise.owner) {
            Some((vessel, role)) => (vessel.to_owned(), role.to_owned()),
            None => (promise.owner.seat.to_string(), promise.owner.role.to_string()),
        };
        let since = time(promise.progress.since);
        let state = match promise.progress.value {
            Progress::Pending => OldState::Open,
            Progress::Submitted => OldState::Submitted,
            Progress::Kept => OldState::Kept,
            Progress::Retracted => OldState::Retracted,
        };
        let count = promise.submissions.len();
        let submissions = promise
            .submissions
            .iter()
            .enumerate()
            .map(|(index, submitted)| {
                let recorded = history.and_then(|history| history.verdicts.get(&(promise.id, index))).cloned();
                let verdict = match (index + 1 == count, promise.progress.value) {
                    (true, Progress::Kept) => recorded
                        .or_else(|| Some(old::SubmissionVerdict { accepted: true, who: "engine".into(), at: since, why: "kept".into() })),
                    _ => recorded,
                };
                let at =
                    history.and_then(|history| history.submitted.get(&promise.id)).and_then(|times| times.get(index)).copied().flatten();
                old_submission(&submitted.record.address, &submitted.record.revision, at, verdict)
            })
            .collect();
        out.entry(vessel.clone()).or_default().entry(role.clone()).or_default().push(old::Promise {
            id: ids.get(&promise.id).cloned().unwrap_or_else(|| promise.label.to_string()),
            vessel,
            role,
            source: old_source(promise.source),
            kind,
            state,
            retraction_reason: history
                .filter(|_| promise.progress.value == Progress::Retracted)
                .and_then(|history| history.retractions.get(&promise.id))
                .cloned(),
            submissions,
        });
    }
    out
}

/// The enduring obligation for each agent seat, excluding tool seats, of a
/// convoy held open until it is ended: a standing convoy, and an ad hoc convoy
/// that owes no promise (`unpromised`), such as a conversation started with
/// none (#4958). IDs are assigned once from the frozen admission snapshot.
/// AddSeat does not rebuild this snapshot or renumber the already stored duties.
pub fn holding_duties(convoy: &ResourceObject<OldConvoy>, crews: &Crews, unpromised: bool) -> Result<BTreeMap<DutyId, Duty>, String> {
    if !is_ensured(convoy) && !unpromised {
        return Ok(BTreeMap::new());
    }
    let agents: BTreeSet<_> = convoy
        .status
        .iter()
        .flat_map(|s| &s.workflow_snapshot)
        .flat_map(|s| &s.vessels)
        .flat_map(|v| {
            v.crew.iter().filter(|c| matches!(c.source, flotilla_resources::CrewSource::Agent { .. })).map(|c| crews.seat(&v.name, &c.role))
        })
        .collect();
    agents
        .into_iter()
        .enumerate()
        .map(|(i, owner)| {
            Ok((
                DutyId(u32::try_from(i).map_err(|_| "too many duties")?),
                Duty { owner, scope: DutyScope::Lifetime, terms: Terms::default() },
            ))
        })
        .collect()
}
