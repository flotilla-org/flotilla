//! Promise state machine shared by commands and discovery. Verdicts retain every attempt.
use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::WorkflowSnapshot;
use crate::{
    address::{Address, AddressKind, ForgeDirectory},
    convoy_reads::ConvoyRead,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PromiseKind {
    Pr,
    DecisionLedger,
    /// A seat's report: the address of a Markdown artifact of kind `report` it put (#4968).
    Report,
    /// Tolerant reader `unknown-promise-kind`: a kind a newer build declared, read by this one.
    /// It is never declared, submitted or kept here; it stays in the record so the convoy still
    /// decodes (#4968). Not a shim: it reads newer shapes, so nothing retires it.
    #[serde(other)]
    Unknown,
}

impl PromiseKind {
    /// Canonical stored spelling, shared by template promise identifiers.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pr => "pr",
            Self::DecisionLedger => "decision-ledger",
            Self::Report => "report",
            Self::Unknown => "unknown",
        }
    }
}

impl std::str::FromStr for PromiseKind {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, String> {
        [Self::Pr, Self::DecisionLedger, Self::Report]
            .into_iter()
            .find(|kind| kind.as_str() == value)
            .ok_or_else(|| format!("unknown promise kind `{value}`; expected pr, decision-ledger or report"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromiseSource {
    Template,
    Dispatch,
    Crew,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromiseState {
    Open,
    Submitted,
    Kept,
    Retracted,
}
impl PromiseState {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Kept | Self::Retracted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Promise {
    pub id: String,
    pub vessel: String,
    pub role: String,
    pub source: PromiseSource,
    pub kind: PromiseKind,
    pub state: PromiseState,
    pub retraction_reason: Option<String>,
    pub submissions: Vec<Submission>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submission {
    pub reference: String,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    /// When it was submitted; absent where the reader holds only the engine's record, which does
    /// not carry the time (its log entry does). Widened from required (run 3 F7): every stored
    /// value still decodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub verdict: Option<SubmissionVerdict>,
}
impl Submission {
    pub fn subject(&self) -> &str {
        self.metadata.get("subject").map(String::as_str).unwrap_or(&self.reference)
    }

    /// The change request or issue this submission names.
    ///
    /// The stored text is a leaf in any service spelling
    /// (`cr/<service>/<scope>/<n>`, resolved through `forges` as a leaf is) or
    /// lenient address input such as a PR URL. Text naming anything else, such
    /// as a decision-ledger record, names no subject.
    pub fn subject_address(&self, forges: &[crate::ForgeSpec]) -> Result<Address, String> {
        let text = self.subject();
        let address = match text.parse::<flotilla_protocol::LeafAddress>() {
            Ok(leaf) => crate::address::leaf_address(&leaf, forges)?,
            Err(_) => flotilla_address::resolve(text, &ForgeDirectory::new(forges))
                .map_err(|error| format!("submission subject `{text}`: {error}"))?,
        };
        match address.kind() {
            AddressKind::ChangeRequest | AddressKind::Issue => Ok(address),
            kind => Err(format!("submission subject `{text}` names a {kind}, not a change request or issue")),
        }
    }

    /// Whether this submission names the change request or issue `address`.
    pub fn names(&self, address: &Address, forges: &[crate::ForgeSpec]) -> bool {
        self.subject_address(forges).is_ok_and(|named| &named == address)
    }

    /// Whether two submissions name the same subject: the same text, or text
    /// that resolves to the same address through `forges`.
    pub fn same_subject(&self, other: &Submission, forges: &[crate::ForgeSpec]) -> bool {
        self.subject() == other.subject() || self.subject_address(forges).is_ok_and(|address| other.names(&address, forges))
    }
}

/// Include produced subjects that have not yet entered the state machine, even
/// when the owner has not declared any promises. Finished history needs no IO.
pub fn needs_observation(convoy: &ConvoyRead, kind: PromiseKind) -> bool {
    if convoy.is_over() {
        return false;
    }
    convoy.promises().any(|p| p.kind == kind && !p.state.terminal())
        || (kind == PromiseKind::Pr
            && convoy.launch.subjects.iter().any(|subject| {
                subject.relationship == flotilla_protocol::Relationship::Produces
                    && subject.subject.kind == flotilla_protocol::SubjectKind::ChangeRequest
                    && crate::address::subject_address(&subject.subject, &[])
                        .is_ok_and(|address| !convoy.promises().any(|p| p.submissions.iter().any(|s| s.names(&address, &[]))))
            }))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmissionVerdict {
    pub accepted: bool,
    pub who: String,
    pub at: DateTime<Utc>,
    pub why: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromiseOperation {
    Declare { id: String, kind: PromiseKind, source: PromiseSource },
    Submit { id: String, kind: PromiseKind, source: PromiseSource, submission: Submission },
    Retract { id: String, reason: String },
    Verdict { id: String, reference: String, submitted_at: Option<DateTime<Utc>>, verdict: SubmissionVerdict },
}

/// Promises by work, then role.
pub type Promises = BTreeMap<String, BTreeMap<String, Vec<Promise>>>;

/// The promises seat `(vessel, role)` owns.
pub fn owned<'a>(promises: &'a Promises, vessel: &str, role: &str) -> &'a [Promise] {
    promises.get(vessel).and_then(|crew| crew.get(role)).map(Vec::as_slice).unwrap_or_default()
}

/// The ids of the promises seat `(vessel, role)` owns that are neither kept nor retracted.
pub fn pending(promises: &Promises, vessel: &str, role: &str) -> Vec<String> {
    owned(promises, vessel, role).iter().filter(|p| !p.state.terminal()).map(|p| p.id.clone()).collect()
}

/// The deliverer minimum follows PR evidence even when a named obligation owns it.
fn is_default_pr(promise: &Promise) -> bool {
    promise.id == "template/pr" && promise.kind == PromiseKind::Pr && promise.source == PromiseSource::Template
}

/// The generic admission slot does not make a single named submission ambiguous.
pub fn submission_candidates(promises: &[Promise], kind: PromiseKind) -> Vec<&Promise> {
    let open = promises.iter().filter(|p| p.kind == kind && p.state == PromiseState::Open).collect::<Vec<_>>();
    let named = kind == PromiseKind::Pr && open.iter().any(|p| !is_default_pr(p));
    open.into_iter().filter(|p| !named || !is_default_pr(p)).collect()
}

/// A dispatch-supplied promise, resolved against the admitted workflow and
/// frozen into the Convoy spec (ADR 0061). The label is the promise ID the
/// owner submits against, so it is unique within the convoy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchPromise {
    pub label: String,
    pub kind: PromiseKind,
    pub vessel: String,
    pub role: String,
}

/// Labels become promise IDs and CLI arguments. The charset excludes `/`, so
/// they never collide with `template/...`, handoff or discovered-subject IDs.
/// A leading letter or digit keeps `crew submit --promise <label>` from
/// reading the label as a flag, and rules out `.` and `..`.
pub fn validate_dispatch_label(label: &str) -> Result<(), String> {
    let mut chars = label.chars();
    if !chars.next().is_some_and(|ch| ch.is_ascii_alphanumeric())
        || !chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(format!(
            "promise label `{label}` must start with an ASCII letter or digit and use only ASCII letters, digits, `-`, `_` and `.`"
        ));
    }
    Ok(())
}

/// Where the authored workflow places each crew role, before allocation
/// regroups, renames or matrix-expands vessels: `(authored vessel, role)`.
/// A role-list workflow places a role in the vessel hint that names it, or in
/// a vessel named after the role, as allocation expansion does.
pub fn authored_owners(workflow: &crate::WorkflowTemplateSpec) -> Vec<(String, String)> {
    if workflow.roles.is_empty() {
        return workflow
            .vessels
            .iter()
            .flat_map(|vessel| vessel.crew.iter().map(move |crew| (vessel.name.clone(), crew.role.clone())))
            .collect();
    }
    workflow
        .roles
        .iter()
        .map(|crew| {
            let vessel = workflow.vessels.iter().find(|hint| hint.crew.iter().any(|member| member.role == crew.role));
            (vessel.map_or_else(|| crew.role.clone(), |hint| hint.name.clone()), crew.role.clone())
        })
        .collect()
}

/// Resolve dispatch requests against the final admitted workflow. Unknown
/// kinds, owners and labels are refused instead of silently dropping work.
/// An omitted owner defaults to the single crew member marked `deliverer`, else, with none
/// marked, to the workflow's only agent crew member.
/// An explicit owner may name the final vessel, or the vessel the dispatcher
/// saw in the authored workflow (`authored`, from [`authored_owners`]) when
/// allocation placed that role in exactly one final vessel.
pub fn resolve_dispatch_promises(
    workflow: &crate::WorkflowTemplateSpec,
    authored: &[(String, String)],
    requests: &[flotilla_protocol::DispatchPromiseRequest],
) -> Result<Vec<DispatchPromise>, String> {
    let mut resolved: Vec<DispatchPromise> = Vec::with_capacity(requests.len());
    for request in requests {
        let refuse = |reason: String| format!("--promise {request}: {reason}");
        let kind = request.kind.parse::<PromiseKind>().map_err(refuse)?;
        validate_dispatch_label(&request.label).map_err(refuse)?;
        let (vessel, crew) = match &request.owner {
            Some(owner) => resolve_explicit_owner(workflow, authored, owner).map_err(refuse)?,
            None => {
                let deliverers = workflow
                    .vessels
                    .iter()
                    .flat_map(|vessel| vessel.crew.iter().filter(|crew| crew.deliverer).map(move |crew| (vessel, crew)))
                    .collect::<Vec<_>>();
                // A workflow marking no deliverer, such as a conversation (#4958), gives an
                // omitted owner to its only agent crew member.
                let agents = workflow
                    .vessels
                    .iter()
                    .flat_map(|vessel| {
                        vessel
                            .crew
                            .iter()
                            .filter(|crew| matches!(crew.source, crate::CrewSource::Agent { .. }))
                            .map(move |crew| (vessel, crew))
                    })
                    .collect::<Vec<_>>();
                match (deliverers.as_slice(), agents.as_slice()) {
                    ([owner], _) | ([], [owner]) => *owner,
                    ([], _) => {
                        return Err(refuse(format!(
                            "the workflow marks no crew member as deliverer and has several agents; name the owner with --promise {}:{}@<vessel>/<role>",
                            request.kind, request.label
                        )))
                    }
                    (several, _) => {
                        let names =
                            several.iter().map(|(vessel, crew)| format!("{}/{}", vessel.name, crew.role)).collect::<Vec<_>>().join(", ");
                        return Err(refuse(format!(
                            "the workflow marks several deliverers ({names}); name the owner with --promise {}:{}@<vessel>/<role>",
                            request.kind, request.label
                        )));
                    }
                }
            }
        };
        if !matches!(crew.source, crate::CrewSource::Agent { .. }) {
            return Err(refuse(format!("`{}/{}` is a tool crew member and cannot keep promises", vessel.name, crew.role)));
        }
        if let Some(existing) = resolved.iter().find(|existing| existing.label == request.label) {
            return Err(refuse(format!(
                "duplicate promise label `{}` (already promised by {}/{}); labels are promise IDs and must be unique",
                request.label, existing.vessel, existing.role
            )));
        }
        resolved.push(DispatchPromise { label: request.label.clone(), kind, vessel: vessel.name.clone(), role: crew.role.clone() });
    }
    Ok(resolved)
}

fn resolve_explicit_owner<'w>(
    workflow: &'w crate::WorkflowTemplateSpec,
    authored: &[(String, String)],
    owner: &flotilla_protocol::PromiseOwner,
) -> Result<(&'w crate::VesselRequirement, &'w crate::CrewSpec), String> {
    let holding = |vessel: &'w crate::VesselRequirement| vessel.crew.iter().find(|crew| crew.role == owner.role).map(|crew| (vessel, crew));
    if let Some(found) = workflow.vessels.iter().find(|vessel| vessel.name == owner.vessel).and_then(holding) {
        return Ok(found);
    }
    let authored_vessel = authored.iter().any(|(vessel, _)| *vessel == owner.vessel);
    if authored.iter().any(|(vessel, role)| *vessel == owner.vessel && *role == owner.role) {
        let placed = workflow.vessels.iter().filter_map(holding).collect::<Vec<_>>();
        return match placed.as_slice() {
            [found] => Ok(*found),
            several => {
                let names = several.iter().map(|(vessel, _)| format!("{}/{}", vessel.name, owner.role)).collect::<Vec<_>>().join(", ");
                Err(format!("role `{}/{}` was allocated to several vessels ({names}); name one of them", owner.vessel, owner.role))
            }
        };
    }
    match workflow.vessels.iter().find(|vessel| vessel.name == owner.vessel) {
        Some(vessel) => {
            let roles = vessel.crew.iter().map(|crew| crew.role.as_str()).collect::<Vec<_>>().join(", ");
            Err(format!("unknown role `{}/{}`; crew of `{}`: {roles}", owner.vessel, owner.role, owner.vessel))
        }
        None if authored_vessel => {
            let roles = authored.iter().filter(|(vessel, _)| *vessel == owner.vessel).map(|(_, role)| role.as_str()).collect::<Vec<_>>();
            Err(format!("unknown role `{}/{}`; crew of `{}`: {}", owner.vessel, owner.role, owner.vessel, roles.join(", ")))
        }
        None => {
            let mut vessels = authored.iter().map(|(vessel, _)| vessel.as_str()).collect::<Vec<_>>();
            vessels.extend(workflow.vessels.iter().map(|vessel| vessel.name.as_str()));
            vessels.sort_unstable();
            vessels.dedup();
            Err(format!("unknown vessel `{}`; workflow vessels: {}", owner.vessel, vessels.join(", ")))
        }
    }
}

/// The promises admission gives a convoy that runs `workflow`: what its template declares, the
/// `dispatch` ones, and (owner ruling, #3108) a decision ledger for each agent seat of a convoy
/// that is not `standing` that would owe nothing, unless its dispatch excluded the template
/// ledger, so a convoy never reads Landing while one of its agents owes nothing. A standing
/// convoy's seats owe nothing by default: it stays open across tasks.
pub fn admitted_promises(workflow: &WorkflowSnapshot, dispatch: &[DispatchPromise], standing: bool) -> Promises {
    let mut admitted = Promises::new();
    for vessel in &workflow.vessels {
        for crew in &vessel.crew {
            let template = |kind: PromiseKind| (format!("template/{}", kind.as_str()), kind, PromiseSource::Template);
            // An exclusion remains in the snapshot for explain, but is never an open promise.
            let mut owed: Vec<_> = [PromiseKind::Pr, PromiseKind::DecisionLedger, PromiseKind::Report]
                .into_iter()
                .filter(|kind| crew.promises.iter().any(|promise| promise.kind == *kind) || (crew.deliverer && *kind == PromiseKind::Pr))
                .filter(|kind| !crew.promise_exclusions.contains(kind))
                .map(template)
                .collect();
            owed.extend(
                dispatch
                    .iter()
                    .filter(|promise| promise.vessel == vessel.name && promise.role == crew.role)
                    .map(|promise| (promise.label.clone(), promise.kind, PromiseSource::Dispatch)),
            );
            let agent = matches!(crew.source, crate::CrewSource::Agent { .. });
            if owed.is_empty() && agent && !standing && !crew.promise_exclusions.contains(&PromiseKind::DecisionLedger) {
                owed.push(template(PromiseKind::DecisionLedger));
            }
            if owed.is_empty() {
                continue;
            }
            let open = owed.into_iter().map(|(id, kind, source)| Promise {
                id,
                vessel: vessel.name.clone(),
                role: crew.role.clone(),
                source,
                kind,
                state: PromiseState::Open,
                retraction_reason: None,
                submissions: Vec::new(),
            });
            admitted.entry(vessel.name.clone()).or_default().entry(crew.role.clone()).or_default().extend(open);
        }
    }
    admitted
}

/// An observation due on a promise of seat `(vessel, role)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueObservation {
    pub vessel: String,
    pub role: String,
    pub operation: PromiseOperation,
}

/// Discovery and explicit claim attribution share the same submission transition.
pub fn discovered_submission(
    convoy: &ConvoyRead,
    vessel: &str,
    role: &str,
    subject: &flotilla_protocol::Subject,
    forges: &[crate::ForgeSpec],
    now: DateTime<Utc>,
) -> Option<PromiseOperation> {
    let address = crate::address::subject_address(subject, forges).ok()?;
    if convoy.promises().any(|p| p.submissions.iter().any(|s| s.names(&address, forges))) {
        return None;
    }
    let reference = crate::address::submission_subject_text(&address).ok()?;
    let open = submission_candidates(owned(&convoy.launch.promises, vessel, role), PromiseKind::Pr);
    let id = match open.as_slice() {
        [p] => p.id.clone(),
        _ => reference.clone(),
    };
    Some(PromiseOperation::Submit {
        id,
        kind: PromiseKind::Pr,
        source: PromiseSource::Crew,
        submission: Submission { reference, metadata: BTreeMap::new(), submitted_at: Some(now), verdict: None },
    })
}

/// Every observation due on `status`, each an edge of its own: at most one per promise, and a
/// discovered submission only for the discovery owner's seat when none of its promises has one
/// due, since a submission names the promise it lands on. Each edit is made against the record
/// as it then is, so one pass applies them all.
pub fn due_observations(
    convoy: &ConvoyRead,
    change_requests: &BTreeMap<String, crate::ResourceObject<crate::ChangeRequest>>,
    artifacts: &BTreeMap<String, crate::ResourceObject<crate::Artifact>>,
    forges: &[crate::ForgeSpec],
    now: DateTime<Utc>,
    stale_after: std::time::Duration,
) -> Vec<DueObservation> {
    if convoy.is_over() {
        return Vec::new();
    }
    let due_on = |vessel: &str, role: &str, operation| DueObservation { vessel: vessel.into(), role: role.into(), operation };
    let mut due = Vec::new();
    let mut seats = BTreeSet::new();
    for (vessel, crew) in &convoy.launch.promises {
        for (role, promises) in crew {
            for promise in promises {
                let operation = ledger_submission(promise, convoy.name(), role, artifacts, now)
                    .or_else(|| observed_verdict(promise, role, change_requests, artifacts, forges, now, Some(stale_after)));
                if let Some(operation) = operation {
                    seats.insert((vessel.as_str(), role.as_str()));
                    due.push(due_on(vessel, role, operation));
                }
            }
        }
    }
    // Every produced PR participates. Explicit submissions retain their owner;
    // branch discovery uses the workflow's PR owner when it is unambiguous.
    let Some((vessel, role)) = discovery_owner(convoy) else { return due };
    if seats.contains(&(vessel, role)) {
        return due;
    }
    for subject in convoy.launch.subjects.iter().filter(|s| {
        s.relationship == flotilla_protocol::Relationship::Produces && s.subject.kind == flotilla_protocol::SubjectKind::ChangeRequest
    }) {
        if let Some(mut operation) = discovered_submission(convoy, vessel, role, &subject.subject, forges, now) {
            if let PromiseOperation::Submit { submission, .. } = &mut operation {
                if let Some(name) =
                    crate::address::subject_address(&subject.subject, forges).ok().and_then(|address| crate::address::record_name(&address))
                {
                    if let Some(commit) = change_requests
                        .get(&name)
                        .and_then(|record| record.status.as_ref())
                        .and_then(|status| status.head_sha.value.as_ref())
                    {
                        submission.metadata.insert("commit".into(), commit.clone());
                    }
                }
            }
            due.push(due_on(vessel, role, operation));
            break;
        }
    }
    due
}

/// The change requests an ended convoy's Submitted pr promises name, each its current submission's
/// (#3108 ruling 1): the world still resolves them, and until it does they hold the convoy. None
/// for a convoy still open, whose observations [`due_observations`] makes.
pub fn ended_submissions(convoy: &ConvoyRead, forges: &[crate::ForgeSpec]) -> BTreeSet<Address> {
    if !convoy.is_over() {
        return BTreeSet::new();
    }
    convoy
        .promises()
        .filter(|promise| promise.kind == PromiseKind::Pr && promise.state == PromiseState::Submitted)
        .filter_map(|promise| promise.submissions.last()?.subject_address(forges).ok())
        .filter(|address| address.kind() == AddressKind::ChangeRequest)
        .collect()
}

/// An ended convoy's next resolution by the world (#3108 ruling 1): a Submitted pr promise whose
/// change request is recorded merged is kept, and one recorded closed is rejected, the convoy
/// staying ended. The record is taken however old it is: an ended convoy that holds no checkout
/// keeps nothing observing its change request fresh, and its close may predate the pass that
/// reads it. Nothing else is observed of an ended convoy.
pub fn next_ended_observation(
    convoy: &ConvoyRead,
    change_requests: &BTreeMap<String, crate::ResourceObject<crate::ChangeRequest>>,
    forges: &[crate::ForgeSpec],
    now: DateTime<Utc>,
) -> Option<DueObservation> {
    if !convoy.is_over() {
        return None;
    }
    let artifacts = BTreeMap::new();
    convoy.launch.promises.iter().find_map(|(vessel, crew)| {
        crew.iter().find_map(|(role, promises)| {
            promises.iter().filter(|promise| promise.kind == PromiseKind::Pr).find_map(|promise| {
                let operation = observed_verdict(promise, role, change_requests, &artifacts, forges, now, None)?;
                Some(DueObservation { vessel: vessel.clone(), role: role.clone(), operation })
            })
        })
    })
}

/// The artifacts [`due_observations`] reads for `convoy`'s decision ledger and report promises:
/// each open ledger promise's slot, and each submitted ledger's or report's submitted artifact.
pub fn ledger_artifact_names(convoy: &ConvoyRead) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if convoy.is_over() {
        return names;
    }
    for crew in convoy.launch.promises.values() {
        for (role, promises) in crew {
            for promise in promises.iter().filter(|promise| matches!(promise.kind, PromiseKind::DecisionLedger | PromiseKind::Report)) {
                match promise.state {
                    PromiseState::Open if promise.kind == PromiseKind::DecisionLedger => {
                        names.extend(crate::address::artifact_slot_record_name(convoy.name(), role, "decision-ledger", convoy.name()).ok())
                    }
                    PromiseState::Submitted => {
                        names.extend(promise.submissions.last().map(|submission| submitted_artifact(submission).to_owned()))
                    }
                    _ => {}
                }
            }
        }
    }
    names
}

/// The artifact kind a report names, and the media type its body must have (#4968).
pub const REPORT_ARTIFACT_KIND: &str = "report";
pub const REPORT_MEDIA_TYPE: &str = "text/markdown";

/// Why `artifact` cannot be `role`'s report in `convoy`, or none when it can: a Markdown artifact
/// of kind `report` that the seat itself put in this convoy. Submission refuses on it, and
/// observation keeps a report only while it holds.
pub fn report_refusal(artifact: &crate::ResourceObject<crate::Artifact>, convoy: &str, role: &str) -> Option<String> {
    let spec = &artifact.spec;
    let name = &artifact.metadata.name;
    if spec.kind != REPORT_ARTIFACT_KIND {
        return Some(format!("artifact `{name}` is of kind `{}`; a report is an artifact of kind `{REPORT_ARTIFACT_KIND}`", spec.kind));
    }
    if spec.media_type != REPORT_MEDIA_TYPE {
        return Some(format!("artifact `{name}` is `{}`; a report is Markdown (`{REPORT_MEDIA_TYPE}`)", spec.media_type));
    }
    if spec.convoy != convoy || spec.producer != role {
        return Some(format!(
            "artifact `{name}` was put by `{}` in convoy `{}`, not by `{role}` in `{convoy}`",
            spec.producer, spec.convoy
        ));
    }
    None
}

/// The record name of the artifact a report or ledger `reference` names: `artifact/<name>`, or
/// the name alone.
pub fn artifact_reference_name(reference: &str) -> &str {
    reference.strip_prefix("artifact/").map(|reference| reference.rsplit('/').next().unwrap_or(reference)).unwrap_or(reference)
}

/// The record name of the artifact `submission` references.
fn submitted_artifact(submission: &Submission) -> &str {
    artifact_reference_name(&submission.reference)
}

fn ledger_submission(
    promise: &Promise,
    convoy: &str,
    role: &str,
    artifacts: &BTreeMap<String, crate::ResourceObject<crate::Artifact>>,
    now: DateTime<Utc>,
) -> Option<PromiseOperation> {
    if promise.kind != PromiseKind::DecisionLedger || promise.state != PromiseState::Open {
        return None;
    }
    let name = crate::address::artifact_slot_record_name(convoy, role, "decision-ledger", convoy).ok()?;
    let artifact = artifacts.get(&name)?;
    Some(PromiseOperation::Submit {
        id: promise.id.clone(),
        kind: promise.kind,
        source: promise.source,
        submission: Submission {
            reference: name,
            metadata: BTreeMap::from([("digest".into(), artifact.spec.digest.clone())]),
            submitted_at: Some(now),
            verdict: None,
        },
    })
}

fn observed_verdict(
    promise: &Promise,
    role: &str,
    change_requests: &BTreeMap<String, crate::ResourceObject<crate::ChangeRequest>>,
    artifacts: &BTreeMap<String, crate::ResourceObject<crate::Artifact>>,
    forges: &[crate::ForgeSpec],
    now: DateTime<Utc>,
    // How old a change request's observation may be; none takes the record as it is.
    stale_after: Option<std::time::Duration>,
) -> Option<PromiseOperation> {
    if promise.state != PromiseState::Submitted {
        return None;
    }
    let submission = promise.submissions.last()?;
    let (accepted, who, why) = match promise.kind {
        // Kept verifies artifact existence/provenance, not the quality of its
        // decisions. Ledger validation remains the artifact intake boundary.
        PromiseKind::DecisionLedger => {
            let artifact = artifacts.get(submitted_artifact(submission))?;
            if artifact.spec.kind != "decision-ledger"
                || artifact.spec.producer != submission.metadata.get("producer").map(String::as_str).unwrap_or(role)
                || submission.metadata.get("digest").is_some_and(|digest| *digest != artifact.spec.digest)
            {
                return None;
            }
            (true, "artifact", "decision ledger artifact exists")
        }
        // A report is kept once the store holds the Markdown artifact the seat submitted, at the
        // submitted digest; no outside readiness check stands between (#4968).
        PromiseKind::Report => {
            let artifact = artifacts.get(submitted_artifact(submission))?;
            let producer = submission.metadata.get("producer").map(String::as_str).unwrap_or(role);
            if report_refusal(artifact, &artifact.spec.convoy, producer).is_some()
                || submission.metadata.get("digest").is_some_and(|digest| *digest != artifact.spec.digest)
            {
                return None;
            }
            (true, "artifact", "report artifact exists")
        }
        // A kind a newer build declared: that build keeps it.
        PromiseKind::Unknown => return None,
        PromiseKind::Pr => {
            let name = submission.subject_address(forges).and_then(|address| match address.kind() {
                AddressKind::ChangeRequest => crate::address::record_name(&address).ok_or_else(|| format!("{address} names no record")),
                kind => Err(format!("names a {kind}")),
            });
            let name = match name {
                Ok(name) => name,
                Err(error) => {
                    tracing::debug!(promise = %promise.id, reference = %submission.subject(), %error, "promise submission does not name a PR");
                    return None;
                }
            };
            let record = change_requests.get(&name)?.status.as_ref()?;
            let observation = &record.state;
            if stale_after
                .is_some_and(|stale_after| now.signed_duration_since(observation.observed_at).to_std().is_ok_and(|age| age > stale_after))
            {
                return None;
            }
            match observation.value {
                Some(crate::ObservedChangeRequestState::Merged) => (true, "forge", "PR merged"),
                Some(crate::ObservedChangeRequestState::Closed) => (false, "forge", "PR closed without merging"),
                _ => return None,
            }
        }
    };
    Some(PromiseOperation::Verdict {
        id: promise.id.clone(),
        reference: submission.reference.clone(),
        submitted_at: submission.submitted_at,
        verdict: SubmissionVerdict { accepted, who: who.into(), at: now, why: why.into() },
    })
}

fn discovery_owner(convoy: &ConvoyRead) -> Option<(&str, &str)> {
    let candidates = convoy
        .launch
        .promises
        .iter()
        .flat_map(|(vessel, crew)| {
            crew.iter().filter(|(_, ps)| ps.iter().any(|p| p.kind == PromiseKind::Pr)).map(move |(role, _)| (vessel, role))
        })
        .collect::<Vec<_>>();
    let fallback = convoy.crew.iter().flat_map(|(vessel, crew)| crew.keys().map(move |role| (vessel, role))).collect::<Vec<_>>();
    let declared = convoy
        .workflow()
        .vessels
        .iter()
        .flat_map(|vessel| {
            vessel
                .crew
                .iter()
                .filter(|crew| {
                    crew.deliverer
                        || crew
                            .completion_conditions
                            .iter()
                            .any(|condition| matches!(condition, crate::CompletionCondition::ChangeRequest { .. }))
                })
                .map(move |crew| (&vessel.name, &crew.role))
        })
        .collect::<Vec<_>>();
    let owners = if !candidates.is_empty() {
        &candidates
    } else if !declared.is_empty() {
        &declared
    } else {
        &fallback
    };
    owners
        .iter()
        .find(|(_, role)| role.as_str() == "coder")
        .or_else(|| owners.first())
        .map(|(vessel, role)| (vessel.as_str(), role.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convoy_reads::{sample, sample_workflow};
    use std::sync::Arc;

    /// Convoy `demo` whose coder owes `promises` and nothing else.
    fn owing(promises: Vec<Promise>) -> ConvoyRead {
        let mut convoy = sample("demo#1", sample_workflow(&["coder"]));
        convoy.launch.promises = BTreeMap::from([("work".into(), BTreeMap::from([("coder".into(), promises)]))]);
        convoy
    }

    /// Promise `id` of the coder, with one submission of `reference` awaiting its verdict, if any.
    fn promise(id: &str, kind: PromiseKind, reference: Option<&str>) -> Promise {
        Promise {
            id: id.into(),
            vessel: "work".into(),
            role: "coder".into(),
            source: PromiseSource::Crew,
            kind,
            state: if reference.is_some() { PromiseState::Submitted } else { PromiseState::Open },
            retraction_reason: None,
            submissions: reference.map(submission).into_iter().collect(),
        }
    }

    fn produces(convoy: &mut ConvoyRead, subject: flotilla_protocol::Subject) {
        let source = crate::SubjectDiscovery { source: crate::SubjectDiscoverySource::Branch, at: crate::clock::fixed() };
        let relationship = flotilla_protocol::Relationship::Produces;
        convoy.launch.subjects.push(crate::DiscoveredSubject { subject, relationship, sources: vec![source] });
    }

    // Behaviour (#4968): a submitted report is kept once the store holds the Markdown artifact of
    // kind `report` its own seat put in this convoy, at the submitted digest; anything else leaves it
    // submitted, and submission is refused for the same reasons, each named.
    #[test]
    fn a_report_is_kept_on_its_seats_markdown_report_artifact() {
        use crate::{Artifact, ArtifactSpec, ObjectMeta, ResourceObject};
        let digest = "a1".repeat(32);
        let artifact = |kind: &str, media_type: &str, producer: &str, digest: &str| ResourceObject::<Artifact> {
            metadata: ObjectMeta {
                name: "artifact-report".into(),
                namespace: "flotilla".into(),
                resource_version: "1".into(),
                labels: BTreeMap::new(),
                annotations: BTreeMap::new(),
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: crate::clock::fixed(),
                merge: None,
            },
            spec: ArtifactSpec::builder()
                .convoy("demo#1".into())
                .producer(producer.into())
                .kind(kind.into())
                .subject("demo#1".into())
                .digest(digest.into())
                .size(1)
                .media_type(media_type.into())
                .expires_at(crate::clock::fixed())
                .build(),
            status: None,
        };
        let mut report = promise("template/report", PromiseKind::Report, Some("artifact/artifact-report"));
        report.submissions[0].metadata = BTreeMap::from([("producer".into(), "coder".into()), ("digest".into(), digest.clone())]);
        let convoy = owing(vec![report]);
        let kept = |artifact: ResourceObject<Artifact>| {
            let artifacts = BTreeMap::from([(artifact.metadata.name.clone(), artifact)]);
            due_observations(&convoy, &BTreeMap::new(), &artifacts, &[], crate::clock::fixed(), std::time::Duration::MAX)
                .iter()
                .any(|due| matches!(&due.operation, PromiseOperation::Verdict { verdict, .. } if verdict.accepted))
        };
        assert!(kept(artifact("report", REPORT_MEDIA_TYPE, "coder", &digest)), "the seat's Markdown report keeps it");
        for (refused, named) in [
            (artifact("decision-ledger", REPORT_MEDIA_TYPE, "coder", &digest), "kind"),
            (artifact("report", "text/html", "coder", &digest), "Markdown"),
            (artifact("report", REPORT_MEDIA_TYPE, "reviewer", &digest), "put by `reviewer`"),
        ] {
            let refusal = report_refusal(&refused, "demo#1", "coder");
            assert!(refusal.as_deref().is_some_and(|refusal| refusal.contains(named)), "{refusal:?} names {named}");
            assert!(!kept(refused), "{named}: not kept");
        }
        assert!(!kept(artifact("report", REPORT_MEDIA_TYPE, "coder", &"b2".repeat(32))), "another digest is not the one submitted");
        assert!(
            report_refusal(&artifact("report", REPORT_MEDIA_TYPE, "coder", &digest), "other", "coder").is_some(),
            "another convoy's report"
        );
    }

    // A kind a newer build declares decodes as `Unknown`, so the convoy holding it still reads,
    // and no author can name it: it is never parsed from text.
    #[test]
    fn an_unknown_kind_decodes_and_cannot_be_authored() {
        for (text, kind) in [("\"pr\"", PromiseKind::Pr), ("\"report\"", PromiseKind::Report), ("\"demo-video\"", PromiseKind::Unknown)] {
            assert_eq!(serde_json::from_str::<PromiseKind>(text).expect("decodes"), kind, "{text}");
        }
        assert!("unknown".parse::<PromiseKind>().is_err());
        assert_eq!("report".parse::<PromiseKind>(), Ok(PromiseKind::Report));
    }

    fn pr_subject(number: u64) -> flotilla_protocol::Subject {
        let address = crate::address::stored_change_request_address("github.com", "org/repo", number, &[]).expect("address");
        crate::address::subject_for(&address).expect("subject")
    }
    fn submission(reference: &str) -> Submission {
        Submission { reference: reference.into(), metadata: BTreeMap::new(), submitted_at: DateTime::from_timestamp(1, 0), verdict: None }
    }

    // ADR 0066 §3: a submission names its PR whatever text recorded it: the
    // old host-spelled `cr/` text a previous generation wrote, a pasted PR
    // URL, or the stored spelling this generation writes. They compare equal
    // by address; another number in the same repository does not.
    #[test]
    fn submissions_compare_by_the_subject_address() {
        let lab = crate::ForgeSpec::builder()
            .forge_id("lab".into())
            .kind(crate::ForgeKind::Forgejo)
            .hosts(std::collections::BTreeSet::from(["forgejo.lab.example".to_string()]))
            .https_url("https://forgejo.lab.example".into())
            .git_ssh_host("forgejo.lab.example".into())
            .build();
        let forges = [lab];
        for spellings in [
            [
                "cr/github.com/Flotilla-Org/flotilla/7",
                "https://github.com/flotilla-org/Flotilla/pull/7",
                "cr/github.com/flotilla-org/flotilla/7",
            ],
            ["cr/forgejo.lab.example/Team/Repo/3", "https://forgejo.lab.example/Team/Repo/pulls/3", "cr/lab/team/repo/3"],
        ] {
            let [old, url, current] = spellings.map(submission);
            let address = old.subject_address(&forges).expect("old text resolves");
            assert_eq!(url.subject_address(&forges).as_ref(), Ok(&address));
            assert_eq!(crate::address::submission_subject_text(&address).as_deref(), Ok(current.subject()));
            assert!(old.same_subject(&url, &forges) && url.same_subject(&current, &forges), "{spellings:?}");
        }
        let other = submission("https://github.com/flotilla-org/flotilla/pull/8");
        assert!(!other.same_subject(&submission("cr/github.com/flotilla-org/flotilla/7"), &[]));
        assert!(submission("decision-ledger-record").subject_address(&[]).is_err(), "a ledger record names no PR");
    }

    // ADR 0061: stale forge evidence neither keeps nor rejects an open convoy's
    // submission; refreshing the same resource is sufficient to produce the next
    // verdict. An ended convoy takes the recorded merge or close however old it is.
    #[hegel::test]
    fn stale_observation_has_no_verdict_until_the_convoy_ended(tc: hegel::TestCase) {
        let state = if tc.draw(hegel::generators::booleans()) {
            crate::ObservedChangeRequestState::Merged
        } else {
            crate::ObservedChangeRequestState::Closed
        };
        let convoy = owing(vec![promise("feature", PromiseKind::Pr, Some("cr/github.com/org/repo/1"))]);
        let now = crate::clock::fixed();
        let name = crate::address::record_name(
            &crate::address::stored_change_request_address("github.com", "org/repo", 1, &[]).expect("change request address"),
        )
        .expect("record name");
        let mut record = crate::ResourceObject::<crate::ChangeRequest> {
            metadata: crate::ObjectMeta {
                name: name.clone(),
                namespace: "test".into(),
                resource_version: "1".into(),
                labels: BTreeMap::new(),
                annotations: BTreeMap::new(),
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: now,
                merge: None,
            },
            spec: crate::ChangeRequestSpec::builder()
                .service("github.com".into())
                .scope("org/repo".into())
                .number(1)
                .observing_authority("test".into())
                .build(),
            status: Some(crate::ChangeRequestStatus {
                failing_checks: Vec::new(),
                state: crate::Observation::known(state, now - chrono::Duration::seconds(181)),
                head_sha: Default::default(),
                title: Default::default(),
                author: Default::default(),
                review_decision: Default::default(),
                review_requested_from_owner: Default::default(),
                checks: Default::default(),
                mergeable: Default::default(),
                review: crate::ChangeRequestReviewObservation { actionable_at_head: Default::default() },
            }),
        };
        let due = |record: &crate::ResourceObject<crate::ChangeRequest>| {
            let recorded = BTreeMap::from([(name.clone(), record.clone())]);
            due_observations(&convoy, &recorded, &BTreeMap::new(), &[], now, std::time::Duration::from_secs(180))
        };
        assert!(due(&record).is_empty(), "stale evidence decides nothing");
        let ended = ConvoyRead { phase: crate::ConvoyPhase::Abandoned, ..convoy.clone() };
        let recorded = BTreeMap::from([(name.clone(), record.clone())]);
        assert!(next_ended_observation(&ended, &recorded, &[], now).is_some(), "an ended convoy reads the record as recorded");
        assert!(next_ended_observation(&convoy, &recorded, &[], now).is_none(), "an open one's is not due that way");
        record.status.as_mut().unwrap().state.observed_at = now;
        let [due] = due(&record).try_into().expect("one verdict");
        let accepted = matches!(due.operation, PromiseOperation::Verdict { verdict, .. } if verdict.accepted);
        assert_eq!(accepted, state == crate::ObservedChangeRequestState::Merged);
    }

    // ADR 0061 with ADR 0066: a produced change request is submitted against its owner's one open
    // pr promise, under its own reference where none or several are open, since it cannot say
    // which was meant. One already submitted in any spelling of its subject is submitted no more.
    #[test]
    fn a_produced_change_request_is_submitted_once_where_its_promise_is_clear() {
        let reference = "cr/github.com/org/repo/1";
        for (open, id) in [(vec![], reference), (vec!["a"], "a"), (vec!["a", "b"], reference), (vec!["template/pr", "b"], "b")] {
            let promises = open.iter().map(|id| {
                let source = if id.starts_with("template") { PromiseSource::Template } else { PromiseSource::Dispatch };
                Promise { source, ..promise(id, PromiseKind::Pr, None) }
            });
            let mut convoy = owing(promises.collect());
            let mut respelled = pr_subject(1);
            respelled.source.scope = "Org/repo".into();
            produces(&mut convoy, respelled.clone());
            let submitted = |convoy: &ConvoyRead, subject: &flotilla_protocol::Subject| {
                discovered_submission(convoy, "work", "coder", subject, &[], crate::clock::fixed())
            };
            let Some(PromiseOperation::Submit { id: submitted_to, submission: made, .. }) = submitted(&convoy, &respelled) else {
                panic!("{open:?}: a submission")
            };
            assert_eq!((submitted_to.as_str(), made.reference.as_str()), (id, reference), "{open:?}");
            convoy = owing(vec![promise(id, PromiseKind::Pr, Some(&made.reference))]);
            for subject in [respelled, pr_subject(1)] {
                assert_eq!(submitted(&convoy, &subject), None, "{open:?}: submitted already");
            }
        }
    }

    // ADR 0021: an over convoy is observed no further, whatever it produced.
    #[test]
    fn an_over_convoy_has_no_observation_due() {
        let mut convoy = owing(vec![promise("template/pr", PromiseKind::Pr, None)]);
        Arc::make_mut(&mut convoy.launch.admission).workflow_snapshot.vessels[0].crew[0].deliverer = true;
        produces(&mut convoy, pr_subject(1));
        let due = |convoy: &ConvoyRead| {
            due_observations(convoy, &BTreeMap::new(), &BTreeMap::new(), &[], crate::clock::fixed(), std::time::Duration::from_secs(180))
                .len()
        };
        assert_eq!(due(&convoy), 1);
        convoy.phase = crate::ConvoyPhase::Landed;
        assert_eq!(due(&convoy), 0);
    }

    // ADR 0047: fields added since read as absent from what an older build wrote.
    #[test]
    fn an_older_builds_evaluation_and_submission_decode() {
        let evaluation = serde_json::json!({"mode":"claim_exit", "satisfied": true, "unmet": []});
        assert!(serde_json::from_value::<crate::SettlementEvaluation>(evaluation).unwrap().promises.is_empty());
        let submission = serde_json::json!({"reference":"cr/github.com/org/repo/1", "submitted_at":"2026-01-01T00:00:00Z"});
        let decoded: Submission = serde_json::from_value(submission).unwrap();
        assert!(decoded.metadata.is_empty() && decoded.verdict.is_none());
    }

    fn request(raw: &str) -> flotilla_protocol::DispatchPromiseRequest {
        raw.parse().expect("promise syntax")
    }
    fn dispatched(label: &str, kind: PromiseKind, role: &str) -> DispatchPromise {
        DispatchPromise { label: label.into(), kind, vessel: "work".into(), role: role.into() }
    }

    // ADR 0061 (#2987): resolution against the stock implement-review workflow.
    // The owner defaults to the deliverer (coder); every unresolvable request
    // is refused with the reason and the offending argument.
    #[test]
    fn dispatch_promises_resolve_against_the_admitted_workflow() {
        let workflow = crate::implement_review_workflow_spec();
        let authored = authored_owners(&workflow);
        let resolve =
            |raw: &[&str]| resolve_dispatch_promises(&workflow, &authored, &raw.iter().map(|raw| request(raw)).collect::<Vec<_>>());
        assert_eq!(
            resolve(&["pr:api-split", "pr:ui_split.v2", "decision-ledger:notes@work/reviewer"]),
            Ok(vec![
                dispatched("api-split", PromiseKind::Pr, "coder"),
                dispatched("ui_split.v2", PromiseKind::Pr, "coder"),
                dispatched("notes", PromiseKind::DecisionLedger, "reviewer"),
            ])
        );
        for (raw, refusal) in [
            (vec!["demo-video:walkthrough"], "--promise demo-video:walkthrough: unknown promise kind `demo-video`"),
            (vec!["pr:x@work/designer"], "unknown role `work/designer`; crew of `work`: coder, reviewer"),
            (vec!["pr:x@review/coder"], "unknown vessel `review`; workflow vessels: work"),
            (vec!["pr:a/b"], "promise label `a/b` must start with an ASCII letter or digit"),
            (vec!["pr:x:y"], "promise label `x:y` must start with an ASCII letter or digit"),
            (vec!["pr:-x"], "promise label `-x` must start with an ASCII letter or digit"),
            (vec!["pr:--force"], "promise label `--force` must start with an ASCII letter or digit"),
            (vec!["pr:.."], "promise label `..` must start with an ASCII letter or digit"),
            (vec!["pr:team@api@work/coder"], "promise label `team@api` must start with an ASCII letter or digit"),
            (vec!["pr:x", "decision-ledger:x@work/reviewer"], "duplicate promise label `x` (already promised by work/coder)"),
        ] {
            let error = resolve(&raw).expect_err("refused");
            assert!(error.contains(refusal), "{raw:?}: {error}");
        }
    }

    // ADR 0061: an omitted owner needs exactly one deliverer; an explicit owner
    // never depends on the marker. Labels admit only the documented charset.
    // Every deliverer marking and owner form is enumerated for a generated
    // label of mixed valid and invalid characters and for a known-valid label.
    #[hegel::test]
    fn dispatch_owner_and_label_rules(tc: hegel::TestCase) {
        use hegel::generators as gs;
        const ALPHABET: &[char] = &['a', 'Z', '0', '-', '_', '.', ' ', '/', '@', ':', 'é'];
        let length = tc.draw(gs::integers::<usize>().min_value(1).max_value(6));
        let generated: String = (0..length).map(|_| ALPHABET[tc.draw(gs::integers::<usize>().max_value(ALPHABET.len() - 1))]).collect();
        for label in [generated, "api-split".to_string()] {
            let valid_label = label.starts_with(|ch: char| ch.is_ascii_alphanumeric())
                && label.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
            for (coder, reviewer, explicit) in [false, true]
                .into_iter()
                .flat_map(|c| [false, true].into_iter().flat_map(move |r| [None, Some("reviewer")].map(|e| (c, r, e))))
            {
                let mut workflow = crate::implement_review_workflow_spec();
                workflow.vessels[0].crew[0].deliverer = coder;
                workflow.vessels[0].crew[1].deliverer = reviewer;
                let request = flotilla_protocol::DispatchPromiseRequest {
                    kind: "pr".into(),
                    label: label.clone(),
                    owner: explicit.map(|role| flotilla_protocol::PromiseOwner { vessel: "work".into(), role: role.into() }),
                };
                let owner = match (explicit, coder, reviewer) {
                    (Some(role), _, _) => Some(role),
                    (None, true, false) => Some("coder"),
                    (None, false, true) => Some("reviewer"),
                    (None, _, _) => None,
                };
                let case = format!("label={label:?} coder={coder} reviewer={reviewer} explicit={explicit:?}");
                let resolved = resolve_dispatch_promises(&workflow, &authored_owners(&workflow), std::slice::from_ref(&request));
                match (valid_label, owner) {
                    (true, Some(role)) => assert_eq!(resolved, Ok(vec![dispatched(&label, PromiseKind::Pr, role)]), "{case}"),
                    (false, _) => assert!(resolved.expect_err(&case).contains("must start with an ASCII letter or digit"), "{case}"),
                    (true, None) => {
                        let error = resolved.expect_err(&case);
                        assert!(error.contains(&format!("name the owner with --promise pr:{label}@<vessel>/<role>")), "{case}: {error}");
                        let reason = if coder { "several deliverers (work/coder, work/reviewer)" } else { "no crew member as deliverer" };
                        assert!(error.contains(reason), "{case}: {error}");
                    }
                }
            }
        }
    }

    // Behaviour (#4958): a workflow marking no deliverer gives an omitted owner to its only agent
    // crew member, as a conversation's one crew owns the promises its start passes.
    #[test]
    fn an_omitted_owner_is_the_only_agent_when_none_delivers() {
        let workflow = crate::conversation_workflow_spec();
        let request = flotilla_protocol::DispatchPromiseRequest { kind: "decision-ledger".into(), label: "notes".into(), owner: None };
        assert_eq!(
            resolve_dispatch_promises(&workflow, &authored_owners(&workflow), &[request]),
            Ok(vec![DispatchPromise {
                label: "notes".into(),
                kind: PromiseKind::DecisionLedger,
                vessel: "work".into(),
                role: "conversant".into()
            }])
        );
    }

    // ADR 0061: dispatchers name owners in the authored workflow, but
    // allocation may regroup, rename or matrix-expand vessels. An authored
    // owner resolves to the one final vessel holding that role, a final name
    // resolves directly, and a role placed in several vessels is refused.
    #[test]
    fn explicit_owners_follow_allocation_renames() {
        let authored_workflow = crate::implement_review_workflow_spec();
        let authored = authored_owners(&authored_workflow);
        assert_eq!(authored, vec![("work".to_string(), "coder".to_string()), ("work".to_string(), "reviewer".to_string())]);
        let split = |names: &[(&str, usize)]| {
            let mut workflow = authored_workflow.clone();
            workflow.vessels = names
                .iter()
                .map(|(name, member)| crate::VesselRequirement {
                    name: (*name).into(),
                    crew: vec![authored_workflow.vessels[0].crew[*member].clone()],
                    ..authored_workflow.vessels[0].clone()
                })
                .collect();
            workflow
        };
        let owned_by = |label: &str, vessel: &str, role: &str| DispatchPromise {
            label: label.into(),
            kind: PromiseKind::Pr,
            vessel: vessel.into(),
            role: role.into(),
        };
        let renamed = split(&[("work", 0), ("reviewer", 1)]);
        assert_eq!(
            resolve_dispatch_promises(&renamed, &authored, &[request("pr:a@work/reviewer"), request("pr:b@reviewer/reviewer")]),
            Ok(vec![owned_by("a", "reviewer", "reviewer"), owned_by("b", "reviewer", "reviewer")])
        );
        let expanded = split(&[("coder[linux]", 0), ("coder[macos]", 0), ("reviewer", 1)]);
        let error = resolve_dispatch_promises(&expanded, &authored, &[request("pr:a@work/coder")]).expect_err("ambiguous");
        assert!(error.contains("role `work/coder` was allocated to several vessels (coder[linux]/coder, coder[macos]/coder)"), "{error}");
        assert_eq!(
            resolve_dispatch_promises(&expanded, &authored, &[request("pr:a@coder[linux]/coder")]),
            Ok(vec![owned_by("a", "coder[linux]", "coder")])
        );
        let error = resolve_dispatch_promises(&renamed, &authored, &[request("pr:a@work/designer")]).expect_err("unknown role");
        assert!(error.contains("unknown role `work/designer`; crew of `work`: coder"), "{error}");
        let error = resolve_dispatch_promises(&renamed, &authored, &[request("pr:a@ops/coder")]).expect_err("unknown vessel");
        assert!(error.contains("unknown vessel `ops`; workflow vessels: reviewer, work"), "{error}");
    }

    // ADR 0061: role-list workflows place unhinted roles in vessels named
    // after the role, as allocation expansion does.
    #[test]
    fn authored_owners_follow_role_list_hints() {
        let mut workflow = crate::implement_review_workflow_spec();
        workflow.roles = workflow.vessels[0].crew.clone();
        workflow.vessels[0].crew.truncate(1);
        assert_eq!(
            authored_owners(&workflow),
            vec![("work".to_string(), "coder".to_string()), ("reviewer".to_string(), "reviewer".to_string())]
        );
    }

    // ADR 0061: tool crew members cannot submit, so they cannot own promises.
    #[test]
    fn tool_crew_cannot_own_dispatch_promises() {
        let mut workflow = crate::implement_review_workflow_spec();
        workflow.vessels[0].crew[1].source = crate::CrewSource::Tool { command: "make lint".into() };
        let error =
            resolve_dispatch_promises(&workflow, &authored_owners(&workflow), &[request("pr:x@work/reviewer")]).expect_err("tool owner");
        assert!(error.contains("`work/reviewer` is a tool crew member"), "{error}");
    }

    // ADR 0061 and the owner ruling of #3108: admission gives a seat the promises its template
    // declares and the dispatch ones addressed to it, a deliverer a PR among them. An agent seat
    // that would owe nothing owes a template decision ledger, unless its dispatch excluded that or
    // the convoy is standing; a tool seat and a seat the workflow lacks owe nothing.
    #[test]
    fn admission_gives_each_seat_its_promises() {
        let mut workflow = sample_workflow(&["idle", "excluded", "tool", "coder", "dispatched"]);
        let crew = &mut workflow.vessels[0].crew;
        crew[1].promise_exclusions.push(PromiseKind::DecisionLedger);
        crew[2].source = crate::CrewSource::Tool { command: "sleep infinity".into() };
        crew[3].deliverer = true;
        crew[3].promises.push(crate::TemplatePromise { owner: "coder".into(), kind: PromiseKind::DecisionLedger });
        let dispatch = [
            dispatched("api-split", PromiseKind::Pr, "coder"),
            dispatched("notes", PromiseKind::Pr, "dispatched"),
            dispatched("stray", PromiseKind::Pr, "designer"),
        ];
        for standing in [false, true] {
            let admitted = admitted_promises(&workflow, &dispatch, standing);
            let owed = |role: &str| {
                let owed = owned(&admitted, "work", role);
                assert!(owed.iter().all(|promise| promise.state == PromiseState::Open && promise.role == role));
                owed.iter().map(|promise| (promise.id.as_str(), promise.source, promise.kind)).collect::<Vec<_>>()
            };
            let ledger = ("template/decision-ledger", PromiseSource::Template, PromiseKind::DecisionLedger);
            assert_eq!(owed("idle"), if standing { vec![] } else { vec![ledger] });
            for role in ["excluded", "tool", "designer"] {
                assert_eq!(owed(role), vec![], "{role}");
            }
            let pr = ("template/pr", PromiseSource::Template, PromiseKind::Pr);
            assert_eq!(owed("coder"), vec![pr, ledger, ("api-split", PromiseSource::Dispatch, PromiseKind::Pr)]);
            assert_eq!(owed("dispatched"), vec![("notes", PromiseSource::Dispatch, PromiseKind::Pr)]);
        }
    }
}
