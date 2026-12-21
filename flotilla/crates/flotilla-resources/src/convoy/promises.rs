//! Promise state machine shared by commands and discovery. Verdicts retain every attempt.
use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::ConvoyStatus;
use crate::address::{Address, AddressKind, ForgeDirectory};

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

    /// The kind defines readiness; declarations never author their own checks.
    /// Crew completion applies this rule to selected PR declarations and to
    /// stock deliverers' discovered PRs. An explicit PR exclusion disables it.
    /// Keeping a PR still requires a merge; readiness alone does not keep it.
    pub fn readiness_condition(self) -> Option<crate::CompletionCondition> {
        match self {
            Self::Pr => Some(crate::CompletionCondition::ChangeRequest {
                field_path: ".ready".into(),
                operator: flotilla_protocol::LeafOperator::Equal,
                literal: "true".into(),
                optional_when_absent: true,
            }),
            Self::DecisionLedger | Self::Report | Self::Unknown => None,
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

/// Commands check the persisted effect after an optimistic patch, because a
/// concurrent verdict, completion or retraction can make the operation stale.
pub fn effect_present(status: &ConvoyStatus, vessel: &str, role: &str, operation: &PromiseOperation) -> bool {
    let id = match operation {
        PromiseOperation::Declare { id, .. }
        | PromiseOperation::Submit { id, .. }
        | PromiseOperation::Retract { id, .. }
        | PromiseOperation::Verdict { id, .. } => id,
    };
    let Some(promise) = owned(status, vessel, role).iter().find(|p| &p.id == id) else {
        return false;
    };
    match operation {
        PromiseOperation::Declare { kind, source, .. } => promise.kind == *kind && promise.source == *source,
        PromiseOperation::Submit { kind, submission, .. } => {
            promise.kind == *kind
                && matches!(promise.state, PromiseState::Submitted | PromiseState::Kept)
                && promise.submissions.last().is_some_and(|prior| {
                    prior.same_subject(submission, &[])
                        && submission.metadata.iter().all(|(key, value)| prior.metadata.get(key) == Some(value))
                })
        }
        PromiseOperation::Retract { reason, .. } => {
            promise.state == PromiseState::Retracted && promise.retraction_reason.as_ref() == Some(reason)
        }
        PromiseOperation::Verdict { reference, submitted_at, verdict, .. } => promise
            .submissions
            .last()
            .is_some_and(|s| s.reference == *reference && s.submitted_at == *submitted_at && s.verdict.as_ref() == Some(verdict)),
    }
}

/// Include produced subjects that have not yet entered the state machine, even
/// when the owner has not declared any promises. Finished history needs no IO.
pub fn needs_observation(status: &ConvoyStatus, kind: PromiseKind) -> bool {
    if status.phase.is_terminal() {
        return false;
    }
    status.promises.values().any(|crew| crew.values().any(|ps| ps.iter().any(|p| p.kind == kind && !p.state.terminal())))
        || (kind == PromiseKind::Pr
            && status.subjects.iter().any(|subject| {
                subject.relationship == flotilla_protocol::Relationship::Produces
                    && subject.subject.kind == flotilla_protocol::SubjectKind::ChangeRequest
                    && crate::address::subject_address(&subject.subject, &[]).is_ok_and(|address| {
                        !status
                            .promises
                            .values()
                            .flat_map(BTreeMap::values)
                            .flatten()
                            .any(|p| p.submissions.iter().any(|s| s.names(&address, &[])))
                    })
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

pub fn owned<'a>(status: &'a ConvoyStatus, vessel: &str, role: &str) -> &'a [Promise] {
    status.promises.get(vessel).and_then(|crew| crew.get(role)).map(Vec::as_slice).unwrap_or_default()
}

/// Only a nonempty set of settled promises ends a nonterminal crew's part.
pub fn next_completion(status: &ConvoyStatus, now: DateTime<Utc>) -> Option<super::ConvoyStatusPatch> {
    if status.phase.is_terminal() {
        return None;
    }
    let landing_ready = super::ready_for_landing(status);
    status.crew_work.iter().find_map(|(vessel, crew)| {
        crew.iter().find_map(|(role, work)| {
            let promises = owned(status, vessel, role);
            let due = !work.phase.is_terminal()
                || (landing_ready
                    && work.phase == super::CrewWorkPhase::Done
                    && work.completion_authority == super::WorkCompletionAuthority::Promises);
            (due && !promises.is_empty() && promises.iter().all(|p| p.state.terminal())).then(|| super::ConvoyStatusPatch::DeriveCrewDone {
                vessel: vessel.clone(),
                role: role.clone(),
                at: now,
                engine: false,
            })
        })
    })
}

pub fn pending(status: &ConvoyStatus, vessel: &str, role: &str) -> Vec<String> {
    owned(status, vessel, role).iter().filter(|p| !p.state.terminal()).map(|p| p.id.clone()).collect()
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

pub fn apply(status: &mut ConvoyStatus, vessel: &str, role: &str, operation: &PromiseOperation) {
    if status.phase.is_terminal() {
        return;
    }
    match operation {
        PromiseOperation::Declare { id, kind, source } | PromiseOperation::Submit { id, kind, source, .. } => {
            let promises = status.promises.entry(vessel.to_string()).or_default().entry(role.to_string()).or_default();
            if !promises.iter().any(|p| p.id == *id) {
                promises.push(Promise {
                    id: id.clone(),
                    vessel: vessel.into(),
                    role: role.into(),
                    source: *source,
                    kind: *kind,
                    state: PromiseState::Open,
                    retraction_reason: None,
                    submissions: Vec::new(),
                });
            }
            let promise = promises.iter_mut().find(|p| p.id == *id).expect("inserted promise");
            if let PromiseOperation::Submit { submission, .. } = operation {
                let reused = if promise.kind == *kind && matches!(promise.state, PromiseState::Submitted | PromiseState::Kept) {
                    let Some(prior) = promise.submissions.last_mut().filter(|prior| prior.same_subject(submission, &[])) else {
                        return;
                    };
                    prior.metadata.extend(submission.metadata.clone());
                    true
                } else {
                    false
                };
                if !reused {
                    // Optimistic patches may have outlived command validation.
                    if promise.kind != *kind || promise.state.terminal() {
                        return;
                    }
                    if promise.submissions.iter().any(|prior| {
                        prior.reference == submission.reference
                            && prior.submitted_at == submission.submitted_at
                            && prior.metadata == submission.metadata
                    }) {
                        return;
                    }
                    promise.submissions.push(submission.clone());
                    promise.state = PromiseState::Submitted;
                }
            }
        }
        PromiseOperation::Retract { id, reason } => {
            let Some(promises) = status.promises.get_mut(vessel).and_then(|crew| crew.get_mut(role)) else {
                return;
            };
            if let Some(promise) = promises
                .iter_mut()
                .find(|p| p.id == *id && !p.state.terminal() && p.source == PromiseSource::Crew && p.submissions.is_empty())
            {
                promise.state = PromiseState::Retracted;
                promise.retraction_reason = Some(reason.clone());
            }
        }
        PromiseOperation::Verdict { id, reference, submitted_at, verdict } => {
            let Some(promises) = status.promises.get_mut(vessel).and_then(|crew| crew.get_mut(role)) else {
                return;
            };
            if let Some(promise) = promises.iter_mut().find(|p| p.id == *id && p.state == PromiseState::Submitted) {
                if let Some(submission) = promise
                    .submissions
                    .last_mut()
                    .filter(|s| s.reference == *reference && s.submitted_at == *submitted_at && s.verdict.is_none())
                {
                    submission.verdict = Some(verdict.clone());
                    promise.state = if verdict.accepted { PromiseState::Kept } else { PromiseState::Open };
                }
            }
        }
    }
    if let PromiseOperation::Submit { kind: PromiseKind::Pr, submission, .. } = operation {
        // A named PR also fulfils the deliverer's admission minimum. Binding
        // the same evidence atomically leaves every named obligation intact.
        if let Some(id) =
            owned(status, vessel, role).iter().find(|p| is_default_pr(p) && p.state == PromiseState::Open).map(|p| p.id.clone())
        {
            apply(
                status,
                vessel,
                role,
                &PromiseOperation::Submit { id, kind: PromiseKind::Pr, source: PromiseSource::Template, submission: submission.clone() },
            );
        }
        // Status patches apply without a Forge list: a forge-id or public
        // GitHub spelling resolves, and an existing subject in another
        // spelling of the same request is not discovered twice.
        // A submission applied here is always timed; one without a time is discovered by nothing.
        if let (Ok(subject), Some(at)) =
            (submission.subject_address(&[]).and_then(|address| crate::address::subject_for(&address)), submission.submitted_at)
        {
            if !status.produces_any(|produced| crate::address::same_subject(produced, &subject, &[])) {
                status.discover_subject(subject, flotilla_protocol::Relationship::Produces, super::SubjectDiscoverySource::Claim, at);
            }
        }
    }
}

/// The ID an old-store handoff's rename (`handoff/{sender}/{original}/{sequence}`) wrapped, one
/// level deep, as statuses stored before the engine's Reassign still hold. Role names contain no
/// `/`, so the sender is the first segment and the sequence the last.
fn handoff_origin(id: &str) -> Option<&str> {
    let (_sender, rest) = id.strip_prefix("handoff/")?.split_once('/')?;
    rest.rsplit_once('/').map(|(original, _sequence)| original)
}

/// Seeding never declares obligations for crew whose work is already finished.
fn seeds_open_promises(status: &ConvoyStatus, vessel: &str, role: &str) -> bool {
    status
        .crew_work
        .get(vessel)
        .and_then(|roles| roles.get(role))
        .is_none_or(|work| !matches!(work.phase, super::CrewWorkPhase::Done | super::CrewWorkPhase::HandedBack))
}

/// Seed the admitted, frozen template declarations. Exclusions remain in the
/// snapshot for explainability, but never become open promises.
pub fn template_declarations(status: &ConvoyStatus) -> Vec<(String, String, PromiseOperation)> {
    status
        .workflow_snapshot
        .iter()
        .flat_map(|snapshot| &snapshot.vessels)
        .flat_map(|vessel| {
            vessel.crew.iter().filter(|crew| seeds_open_promises(status, &vessel.name, &crew.role)).flat_map(move |crew| {
                [PromiseKind::Pr, PromiseKind::DecisionLedger, PromiseKind::Report]
                    .into_iter()
                    .filter(move |kind| {
                        crew.promises.iter().any(|promise| promise.kind == *kind) || (crew.deliverer && *kind == PromiseKind::Pr)
                    })
                    .filter_map(move |kind| {
                        if crew.promise_exclusions.contains(&kind) {
                            return None;
                        }
                        let name = kind.as_str();
                        let id = format!("template/{name}");
                        if owned(status, &vessel.name, &crew.role).iter().any(|p| p.id == id) {
                            return None;
                        }
                        Some((
                            vessel.name.clone(),
                            crew.role.clone(),
                            PromiseOperation::Declare { id, kind, source: PromiseSource::Template },
                        ))
                    })
            })
        })
        .collect()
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

/// The dispatched label behind any number of handoff renames.
fn dispatch_origin(mut id: &str) -> &str {
    while let Some(original) = handoff_origin(id) {
        id = original;
    }
    id
}

/// Every admitted declaration the status still lacks: the frozen template
/// declarations plus the spec's dispatch promises, all opening as `open`.
/// Idempotent: a dispatch promise already present anywhere in its vessel,
/// including after a handoff moved it to another role, is never re-declared,
/// nor is an ID its owner already holds from another source.
pub fn admitted_declarations(
    dispatch: &[DispatchPromise],
    status: &ConvoyStatus,
    standing: bool,
) -> Vec<(String, String, PromiseOperation)> {
    let mut declarations = template_declarations(status);
    declarations.extend(
        dispatch
            .iter()
            .filter(|promise| {
                status.workflow_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot
                        .vessels
                        .iter()
                        .any(|vessel| vessel.name == promise.vessel && vessel.crew.iter().any(|crew| crew.role == promise.role))
                })
            })
            .filter(|promise| seeds_open_promises(status, &promise.vessel, &promise.role))
            // Bootstrap seeds dispatch promises before any crew runs, so an
            // owner already holding this ID holds this dispatch promise: a
            // later same-ID `crew promise` is a no-op against it.
            .filter(|promise| {
                !owned(status, &promise.vessel, &promise.role).iter().any(|p| p.id == promise.label)
                    && !status.promises.get(&promise.vessel).is_some_and(|crew| {
                        crew.values().flatten().any(|p| p.source == PromiseSource::Dispatch && dispatch_origin(&p.id) == promise.label)
                    })
            })
            .map(|promise| {
                (
                    promise.vessel.clone(),
                    promise.role.clone(),
                    PromiseOperation::Declare { id: promise.label.clone(), kind: promise.kind, source: PromiseSource::Dispatch },
                )
            }),
    );
    if !standing {
        let ledgers = default_ledgers(status, &declarations);
        declarations.extend(ledgers);
    }
    declarations
}

/// Owner ruling (#3108): admission gives every agent seat of a non-standing
/// convoy a promise, so a convoy never reads Landing while one of its agents
/// owes nothing. A seat the template and dispatch declare nothing for, and
/// that owns nothing yet, owes a template decision ledger, unless its dispatch
/// excluded the template ledger. A standing convoy's seats owe nothing: it
/// stays open across tasks.
fn default_ledgers(status: &ConvoyStatus, declared: &[(String, String, PromiseOperation)]) -> Vec<(String, String, PromiseOperation)> {
    status
        .workflow_snapshot
        .iter()
        .flat_map(|snapshot| &snapshot.vessels)
        .flat_map(|vessel| {
            vessel
                .crew
                .iter()
                .filter(|crew| matches!(crew.source, crate::CrewSource::Agent { .. }))
                .filter(|crew| !crew.promise_exclusions.contains(&PromiseKind::DecisionLedger))
                .filter(|crew| seeds_open_promises(status, &vessel.name, &crew.role))
                .filter(|crew| !declared.iter().any(|(owner, role, _)| owner == &vessel.name && role == &crew.role))
                .filter(|crew| owned(status, &vessel.name, &crew.role).is_empty())
                .map(|crew| {
                    let kind = PromiseKind::DecisionLedger;
                    (
                        vessel.name.clone(),
                        crew.role.clone(),
                        PromiseOperation::Declare { id: format!("template/{}", kind.as_str()), kind, source: PromiseSource::Template },
                    )
                })
        })
        .collect()
}

/// Discovery and explicit claim attribution share the same submission transition.
pub fn discovered_submission(
    status: &ConvoyStatus,
    vessel: &str,
    role: &str,
    subject: &flotilla_protocol::Subject,
    forges: &[crate::ForgeSpec],
    now: DateTime<Utc>,
) -> Option<PromiseOperation> {
    let address = crate::address::subject_address(subject, forges).ok()?;
    if status.promises.values().flat_map(BTreeMap::values).flatten().any(|p| p.submissions.iter().any(|s| s.names(&address, forges))) {
        return None;
    }
    let reference = crate::address::submission_subject_text(&address).ok()?;
    let open = submission_candidates(owned(status, vessel, role), PromiseKind::Pr);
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

/// The first of [`due_observations`].
pub fn next_observation(
    status: &ConvoyStatus,
    convoy: &str,
    change_requests: &BTreeMap<String, crate::ResourceObject<crate::ChangeRequest>>,
    artifacts: &BTreeMap<String, crate::ResourceObject<crate::Artifact>>,
    forges: &[crate::ForgeSpec],
    now: DateTime<Utc>,
    stale_after: std::time::Duration,
) -> Option<super::ConvoyStatusPatch> {
    due_observations(status, convoy, change_requests, artifacts, forges, now, stale_after).into_iter().next()
}

/// Every observation due on `status`, each an edge of its own: at most one per promise, and a
/// discovered submission only for the discovery owner's seat when none of its promises has one
/// due, since a submission names the promise it lands on. Each edit is made against the record
/// as it then is, so one pass applies them all.
pub fn due_observations(
    status: &ConvoyStatus,
    convoy: &str,
    change_requests: &BTreeMap<String, crate::ResourceObject<crate::ChangeRequest>>,
    artifacts: &BTreeMap<String, crate::ResourceObject<crate::Artifact>>,
    forges: &[crate::ForgeSpec],
    now: DateTime<Utc>,
    stale_after: std::time::Duration,
) -> Vec<super::ConvoyStatusPatch> {
    if status.phase.is_terminal() {
        return Vec::new();
    }
    let patch = |vessel: &str, role: &str, operation| super::ConvoyStatusPatch::ObservePromise {
        vessel: vessel.into(),
        role: role.into(),
        operation,
    };
    let mut due = Vec::new();
    let mut seats = BTreeSet::new();
    for (vessel, crew) in &status.promises {
        for (role, promises) in crew {
            for promise in promises {
                let operation = ledger_submission(promise, convoy, role, artifacts, now)
                    .or_else(|| observed_verdict(promise, role, change_requests, artifacts, forges, now, Some(stale_after)));
                if let Some(operation) = operation {
                    seats.insert((vessel.as_str(), role.as_str()));
                    due.push(patch(vessel, role, operation));
                }
            }
        }
    }
    // Every produced PR participates. Explicit submissions retain their owner;
    // branch discovery uses the workflow's PR owner when it is unambiguous.
    let Some((vessel, role)) = discovery_owner(status) else { return due };
    if seats.contains(&(vessel, role)) {
        return due;
    }
    for subject in status.subjects.iter().filter(|s| {
        s.relationship == flotilla_protocol::Relationship::Produces && s.subject.kind == flotilla_protocol::SubjectKind::ChangeRequest
    }) {
        if let Some(mut operation) = discovered_submission(status, vessel, role, &subject.subject, forges, now) {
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
            due.push(patch(vessel, role, operation));
            break;
        }
    }
    due
}

/// The change requests an ended convoy's Submitted pr promises name, each its current submission's
/// (#3108 ruling 1): the world still resolves them, and until it does they hold the convoy. None
/// for a convoy still open, whose observations [`next_observation`] makes.
pub fn ended_submissions(status: &ConvoyStatus, forges: &[crate::ForgeSpec]) -> BTreeSet<Address> {
    if !status.phase.is_terminal() {
        return BTreeSet::new();
    }
    status
        .promises
        .values()
        .flat_map(BTreeMap::values)
        .flatten()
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
    status: &ConvoyStatus,
    change_requests: &BTreeMap<String, crate::ResourceObject<crate::ChangeRequest>>,
    forges: &[crate::ForgeSpec],
    now: DateTime<Utc>,
) -> Option<super::ConvoyStatusPatch> {
    if !status.phase.is_terminal() {
        return None;
    }
    let artifacts = BTreeMap::new();
    status.promises.iter().find_map(|(vessel, crew)| {
        crew.iter().find_map(|(role, promises)| {
            promises.iter().filter(|promise| promise.kind == PromiseKind::Pr).find_map(|promise| {
                let operation = observed_verdict(promise, role, change_requests, &artifacts, forges, now, None)?;
                Some(super::ConvoyStatusPatch::ObservePromise { vessel: vessel.clone(), role: role.clone(), operation })
            })
        })
    })
}

/// The artifacts [`next_observation`] reads for `convoy`'s decision ledger and report promises:
/// each open ledger promise's slot, and each submitted ledger's or report's submitted artifact.
pub fn ledger_artifact_names(status: &ConvoyStatus, convoy: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if status.phase.is_terminal() {
        return names;
    }
    for crew in status.promises.values() {
        for (role, promises) in crew {
            for promise in promises.iter().filter(|promise| matches!(promise.kind, PromiseKind::DecisionLedger | PromiseKind::Report)) {
                match promise.state {
                    PromiseState::Open if promise.kind == PromiseKind::DecisionLedger => {
                        names.extend(crate::address::artifact_slot_record_name(convoy, role, "decision-ledger", convoy).ok())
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

fn discovery_owner(status: &ConvoyStatus) -> Option<(&str, &str)> {
    let candidates = status
        .promises
        .iter()
        .flat_map(|(vessel, crew)| {
            crew.iter().filter(|(_, ps)| ps.iter().any(|p| p.kind == PromiseKind::Pr)).map(move |(role, _)| (vessel, role))
        })
        .collect::<Vec<_>>();
    let fallback = status.crew_work.iter().flat_map(|(vessel, crew)| crew.keys().map(move |role| (vessel, role))).collect::<Vec<_>>();
    let declared = status
        .workflow_snapshot
        .iter()
        .flat_map(|snapshot| &snapshot.vessels)
        .flat_map(|vessel| {
            vessel
                .crew
                .iter()
                .filter(|crew| {
                    crew.deliverer
                        || crew.completion_conditions.iter().any(|condition| {
                            matches!(
                                condition,
                                crate::CrewCompletionExpectation::Condition(crate::CompletionCondition::ChangeRequest { .. })
                            )
                        })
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
    use crate::StatusPatch;

    // Behaviour (#4968): a submitted report is kept once the store holds the Markdown artifact of
    // kind `report` its own seat put in this convoy, at the submitted digest; anything else leaves it
    // submitted, and submission is refused for the same reasons, each named.
    #[test]
    fn a_report_is_kept_on_its_seats_markdown_report_artifact() {
        use crate::{Artifact, ArtifactSpec, ConvoyPhase, ObjectMeta, ResourceObject};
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
                .convoy("demo".into())
                .producer(producer.into())
                .kind(kind.into())
                .subject("demo".into())
                .digest(digest.into())
                .size(1)
                .media_type(media_type.into())
                .expires_at(crate::clock::fixed())
                .build(),
            status: None,
        };
        let mut status = ConvoyStatus { phase: ConvoyPhase::Active, ..Default::default() };
        let submission = Submission {
            reference: "artifact/artifact-report".into(),
            metadata: BTreeMap::from([("producer".into(), "worker".into()), ("digest".into(), digest.clone())]),
            submitted_at: Some(crate::clock::fixed()),
            verdict: None,
        };
        let (id, kind, source) = ("template/report".to_owned(), PromiseKind::Report, PromiseSource::Template);
        apply(&mut status, "work", "worker", &PromiseOperation::Declare { id: id.clone(), kind, source });
        apply(&mut status, "work", "worker", &PromiseOperation::Submit { id, kind, source, submission });
        let kept = |artifact: ResourceObject<Artifact>| {
            let artifacts = BTreeMap::from([(artifact.metadata.name.clone(), artifact)]);
            due_observations(&status, "demo", &BTreeMap::new(), &artifacts, &[], crate::clock::fixed(), std::time::Duration::MAX)
                .into_iter()
                .any(|patch| matches!(patch, super::super::ConvoyStatusPatch::ObservePromise { operation: PromiseOperation::Verdict { verdict, .. }, .. } if verdict.accepted))
        };
        assert!(kept(artifact("report", REPORT_MEDIA_TYPE, "worker", &digest)), "the seat's Markdown report keeps it");
        for (refused, named) in [
            (artifact("decision-ledger", REPORT_MEDIA_TYPE, "worker", &digest), "kind"),
            (artifact("report", "text/html", "worker", &digest), "Markdown"),
            (artifact("report", REPORT_MEDIA_TYPE, "coder", &digest), "put by `coder`"),
        ] {
            let refusal = report_refusal(&refused, "demo", "worker");
            assert!(refusal.as_deref().is_some_and(|refusal| refusal.contains(named)), "{refusal:?} names {named}");
            assert!(!kept(refused), "{named}: not kept");
        }
        assert!(!kept(artifact("report", REPORT_MEDIA_TYPE, "worker", &"b2".repeat(32))), "another digest is not the one submitted");
        assert!(
            report_refusal(&artifact("report", REPORT_MEDIA_TYPE, "worker", &digest), "other", "worker").is_some(),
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
    // #3586: a nonempty, wholly settled promise set ends a nonterminal role,
    // without a crew claim. Cover every promise state, role phase, empty sets,
    // multiple promises and duplicate reconciliation.
    #[hegel::test]
    fn done_is_derived_only_from_nonempty_settled_promises(tc: hegel::TestCase) {
        use crate::{ConvoyPhase, CrewWorkPhase, CrewWorkState, WorkCompletionAuthority, WorkPhase, WorkState};
        let phases = [
            CrewWorkPhase::Pending,
            CrewWorkPhase::Working,
            CrewWorkPhase::Interrupted,
            CrewWorkPhase::Stalled,
            CrewWorkPhase::Done,
            CrewWorkPhase::HandedBack,
            CrewWorkPhase::Failed,
        ];
        let variants = [PromiseState::Open, PromiseState::Submitted, PromiseState::Kept, PromiseState::Retracted];
        // Draw mixed promise sets, then cross every crew phase, empty/nonempty
        // sets, and raw/settled states. Positive paths run even in the 12-case
        // development profile rather than relying on a rare combination.
        let generated = (0..tc.draw(hegel::generators::integers::<usize>().min_value(1).max_value(4)))
            .map(|_| variants[tc.draw(hegel::generators::integers::<usize>().min_value(0).max_value(3))])
            .collect::<Vec<_>>();
        for phase in phases {
            for count in [0, generated.len()] {
                for all_settled in [false, true] {
                    let mut status = ConvoyStatus { phase: ConvoyPhase::Active, ..Default::default() };
                    status.work.insert("work".into(), WorkState::builder().phase(WorkPhase::Running).build());
                    status
                        .crew_work
                        .insert("work".into(), BTreeMap::from([("coder".into(), CrewWorkState::builder().phase(phase).build())]));
                    for (i, state) in generated.iter().copied().take(count).enumerate() {
                        apply(
                            &mut status,
                            "work",
                            "coder",
                            &PromiseOperation::Declare { id: i.to_string(), kind: PromiseKind::Pr, source: PromiseSource::Crew },
                        );
                        let state = if all_settled {
                            match state {
                                PromiseState::Open | PromiseState::Kept => PromiseState::Kept,
                                PromiseState::Submitted | PromiseState::Retracted => PromiseState::Retracted,
                            }
                        } else {
                            state
                        };
                        status.promises.get_mut("work").unwrap().get_mut("coder").unwrap()[i].state = state;
                    }
                    let expected = !phase.is_terminal() && count > 0 && owned(&status, "work", "coder").iter().all(|p| p.state.terminal());
                    let now = DateTime::from_timestamp(1, 0).unwrap();
                    let patch = next_completion(&status, now);
                    assert_eq!(patch.is_some(), expected);
                    // The patch must also reject stale, no-longer-settled promises.
                    if let Some(patch) = patch {
                        let mut concurrent = status.clone();
                        concurrent.promises.get_mut("work").unwrap().get_mut("coder").unwrap()[0].state = PromiseState::Open;
                        patch.apply(&mut concurrent);
                        assert_eq!(concurrent.crew_work["work"]["coder"].phase, phase);
                        patch.apply(&mut status);
                        let done = &status.crew_work["work"]["coder"];
                        assert_eq!(done.phase, CrewWorkPhase::Done);
                        assert_eq!(done.completion_authority, WorkCompletionAuthority::Promises);
                        assert!(done.finished_at.is_none() && done.message.is_none());
                        assert_eq!(status.phase, ConvoyPhase::Landing);
                        assert!(status.landing_entry.as_ref().unwrap().claims.is_empty(), "derived Done is not a claim");
                        let settled = status.clone();
                        patch.apply(&mut status);
                        assert_eq!(status, settled);
                        assert!(next_completion(&status, now).is_none());
                        // An explicit work override keeps its own authority even when a
                        // member previously ended through promises; it is a real claim.
                        let mut overridden = status.clone();
                        overridden.phase = ConvoyPhase::Active;
                        super::super::ConvoyStatusPatch::ForceWorkCompleted {
                            work: "work".into(),
                            finished_at: now,
                            message: Some("operator override".into()),
                        }
                        .apply(&mut overridden);
                        let claims = &overridden.landing_entry.as_ref().unwrap().claims;
                        assert_eq!(claims.len(), 1);
                        assert_eq!(claims[0].message.as_deref(), Some("operator override"));
                    }
                }
            }
        }
    }

    // #3586: admission gives deliverers a template PR promise. A kept ledger
    // cannot finish the role until a PR is submitted and merged. Explicit and
    // implicit PR declarations converge on the same slot, including retries.
    #[hegel::test]
    fn deliverer_admission_requires_a_submitted_pr_even_with_a_kept_ledger(tc: hegel::TestCase) {
        use crate::{ConvoyPhase, CrewWorkPhase, CrewWorkState, WorkflowSnapshot};
        let explicit = tc.draw(hegel::generators::booleans());
        for named in [false, true] {
            let mut workflow = crate::single_agent_workflow_spec();
            if explicit {
                workflow.vessels[0].crew[0].promises.push(crate::TemplatePromise { owner: "coder".into(), kind: PromiseKind::Pr });
            }
            let mut status = ConvoyStatus {
                phase: ConvoyPhase::Active,
                workflow_snapshot: Some(WorkflowSnapshot {
                    cascade: None,
                    stall_nudges: Default::default(),
                    supervision: None,
                    exit: workflow.exit,
                    turn_delivery: workflow.turn_delivery,
                    vessels: workflow.vessels,
                }),
                crew_work: BTreeMap::from([(
                    "work".into(),
                    BTreeMap::from([("coder".into(), CrewWorkState::builder().phase(CrewWorkPhase::Working).build())]),
                )]),
                ..Default::default()
            };
            for (vessel, role, operation) in admitted_declarations(&[], &status, false) {
                apply(&mut status, &vessel, &role, &operation);
            }
            assert_eq!(owned(&status, "work", "coder").iter().filter(|p| p.kind == PromiseKind::Pr).count(), 1);
            assert!(admitted_declarations(&[], &status, false).is_empty());
            status
                .promises
                .get_mut("work")
                .unwrap()
                .get_mut("coder")
                .unwrap()
                .iter_mut()
                .find(|p| p.kind == PromiseKind::DecisionLedger)
                .unwrap()
                .state = PromiseState::Kept;
            if named {
                apply(
                    &mut status,
                    "work",
                    "coder",
                    &PromiseOperation::Declare { id: "implementation".into(), kind: PromiseKind::Pr, source: PromiseSource::Dispatch },
                );
            }
            let now = DateTime::from_timestamp(1, 0).unwrap();
            assert!(next_completion(&status, now).is_none());
            let operation = discovered_submission(&status, "work", "coder", &pr_subject(1), &[], now).unwrap();
            apply(&mut status, "work", "coder", &operation);
            assert_eq!(owned(&status, "work", "coder").len(), if named { 3 } else { 2 });
            let pr = owned(&status, "work", "coder").iter().find(|p| p.kind == PromiseKind::Pr).unwrap();
            assert_eq!(pr.id, "template/pr");
            assert_eq!(pr.source, PromiseSource::Template);
            assert_eq!(pr.state, PromiseState::Submitted);
            assert_eq!(pr.submissions.len(), 1);
            assert!(next_completion(&status, now).is_none());
            let evidence = owned(&status, "work", "coder")
                .iter()
                .filter(|p| p.kind == PromiseKind::Pr)
                .map(|p| (p.id.clone(), p.submissions[0].clone()))
                .collect::<Vec<_>>();
            for (id, attempt) in evidence {
                apply(
                    &mut status,
                    "work",
                    "coder",
                    &PromiseOperation::Verdict {
                        id,
                        reference: attempt.reference,
                        submitted_at: attempt.submitted_at,
                        verdict: SubmissionVerdict { accepted: true, who: "forge".into(), at: now, why: "merged".into() },
                    },
                );
            }
            assert!(next_completion(&status, now).is_some());
        }
    }

    // #3586: submission history, including a rejected attempt, requires a
    // supplier's retraction decision; an unsent crew declaration is retractable.
    #[hegel::test]
    fn submitted_promises_cannot_be_unilaterally_retracted(tc: hegel::TestCase) {
        let submitted = tc.draw(hegel::generators::booleans());
        let rejected = tc.draw(hegel::generators::booleans());
        let mut status = ConvoyStatus::default();
        apply(
            &mut status,
            "work",
            "coder",
            &PromiseOperation::Declare { id: "pr".into(), kind: PromiseKind::Pr, source: PromiseSource::Crew },
        );
        if submitted {
            apply(&mut status, "work", "coder", &submit("pr", 1));
            if rejected {
                apply(&mut status, "work", "coder", &verdict("pr", 1, false));
            }
        }
        let before = owned(&status, "work", "coder")[0].clone();
        apply(&mut status, "work", "coder", &PromiseOperation::Retract { id: "pr".into(), reason: "no longer needed".into() });
        let after = &owned(&status, "work", "coder")[0];
        if submitted {
            assert_eq!(after, &before);
        } else {
            assert_eq!(after.state, PromiseState::Retracted);
        }
    }

    fn pr_subject(number: u64) -> flotilla_protocol::Subject {
        let address = crate::address::stored_change_request_address("github.com", "org/repo", number, &[]).expect("address");
        crate::address::subject_for(&address).expect("subject")
    }
    fn submit(id: &str, attempt: i64) -> PromiseOperation {
        PromiseOperation::Submit {
            id: id.into(),
            kind: PromiseKind::Pr,
            source: PromiseSource::Crew,
            submission: Submission {
                reference: format!("cr/github.com/org/repo/{attempt}"),
                metadata: BTreeMap::new(),
                submitted_at: DateTime::from_timestamp(attempt, 0),
                verdict: None,
            },
        }
    }
    fn verdict(id: &str, attempt: i64, accepted: bool) -> PromiseOperation {
        PromiseOperation::Verdict {
            id: id.into(),
            reference: format!("cr/github.com/org/repo/{attempt}"),
            submitted_at: DateTime::from_timestamp(attempt, 0),
            verdict: SubmissionVerdict {
                accepted,
                who: "forge".into(),
                at: DateTime::from_timestamp(attempt + 1, 0).unwrap(),
                why: if accepted { "merged" } else { "closed unmerged" }.into(),
            },
        }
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

    // ADR 0061 with ADR 0066: a discovered submission for a subject recorded
    // in an older spelling is the same submission, so discovery neither
    // resubmits nor adds a second produced subject for it.
    // `apply` compares a resubmission with the prior one with no Forge list,
    // because a status patch carries none. A previous-generation submission
    // spelled by an undeclared-to-`apply` host (`cr/forgejo.lab.example/...`)
    // has no address there, so it falls back to text equality: the same text
    // merges metadata, while a forge-id respelling of the same change request
    // is not recognised and leaves the prior untouched. This is a narrow,
    // accepted limitation tracked by #3370; the test pins it so a change is
    // deliberate.
    #[test]
    fn apply_matches_a_host_spelled_prior_submission_by_text_only() {
        let resubmit = |reference: &str, key: &str| PromiseOperation::Submit {
            id: "feature".into(),
            kind: PromiseKind::Pr,
            source: PromiseSource::Crew,
            submission: Submission {
                reference: reference.into(),
                metadata: BTreeMap::from([(key.to_string(), "yes".to_string())]),
                submitted_at: DateTime::from_timestamp(1, 0),
                verdict: None,
            },
        };
        let host_spelled = "cr/forgejo.lab.example/team/repo/3";
        let mut status = ConvoyStatus::default();
        apply(&mut status, "work", "coder", &resubmit(host_spelled, "first"));
        assert_eq!(owned(&status, "work", "coder")[0].state, PromiseState::Submitted);

        apply(&mut status, "work", "coder", &resubmit(host_spelled, "same-text"));
        apply(&mut status, "work", "coder", &resubmit("cr/lab/team/repo/3", "forge-id"));
        let promise = &owned(&status, "work", "coder")[0];
        assert_eq!(promise.submissions.len(), 1);
        let metadata = &promise.submissions[0].metadata;
        assert!(metadata.contains_key("first") && metadata.contains_key("same-text"), "identical text merges: {metadata:?}");
        assert!(!metadata.contains_key("forge-id"), "a respelling is not matched without Forges (#3370): {metadata:?}");
    }

    #[test]
    fn discovery_matches_older_spellings_of_one_subject() {
        let mut status = ConvoyStatus::default();
        let old = flotilla_protocol::Subject {
            kind: flotilla_protocol::SubjectKind::ChangeRequest,
            source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "Org/repo".into() },
            id: "1".into(),
        };
        status.discover_subject(
            old,
            flotilla_protocol::Relationship::Produces,
            super::super::SubjectDiscoverySource::Branch,
            crate::clock::fixed(),
        );
        let operation = discovered_submission(&status, "work", "coder", &status.subjects[0].subject.clone(), &[], crate::clock::fixed())
            .expect("submission");
        apply(&mut status, "work", "coder", &operation);
        assert_eq!(status.subjects.len(), 1, "one subject per change request");
        let old = status.subjects[0].subject.clone();
        assert!(discovered_submission(&status, "work", "coder", &old, &[], crate::clock::fixed()).is_none());
        assert!(discovered_submission(&status, "work", "coder", &pr_subject(1), &[], crate::clock::fixed()).is_none());
    }

    // ADR 0047: historical custom PR checks retain their discovery attribution
    // even when they do not map to the stock deliverer/readiness rule.
    #[test]
    fn historical_custom_check_retains_discovery_owner() {
        let mut workflow = crate::implement_review_workflow_spec();
        workflow.vessels[0].crew[0].deliverer = false;
        workflow.vessels[0].crew[1] = serde_json::from_value(serde_json::json!({
            "role": "reviewer", "selector": {"capability": "code-review"},
            "completion_conditions": [{"subject": "change-request", "field_path": ".state",
                "operator": "==", "literal": "merged", "optional_when_absent": false}]
        }))
        .expect("historical custom crew");
        let status = ConvoyStatus {
            workflow_snapshot: Some(crate::WorkflowSnapshot {
                cascade: None,
                exit: workflow.exit,
                turn_delivery: workflow.turn_delivery,
                stall_nudges: workflow.stall_nudges,
                supervision: workflow.supervision,
                vessels: workflow.vessels,
            }),
            ..Default::default()
        };
        assert_eq!(discovery_owner(&status), Some(("work", "reviewer")));
    }

    // ADR 0061: successive rejected attempts remain in history, replayed verdicts
    // cannot change later attempts, and kept promises never reopen. Generate
    // one through five rejections before acceptance and every source variant.
    #[hegel::test]
    fn rejection_history_and_replay(tc: hegel::TestCase) {
        let rejected = tc.draw(hegel::generators::integers::<i64>().min_value(1).max_value(5));
        let mut status = ConvoyStatus::default();
        for attempt in 1..=rejected {
            apply(&mut status, "work", "coder", &submit("feature", attempt));
            assert_eq!(owned(&status, "work", "coder")[0].state, PromiseState::Submitted);
            let rejection = verdict("feature", attempt, false);
            apply(&mut status, "work", "coder", &rejection);
            apply(&mut status, "work", "coder", &rejection);
            assert_eq!(pending(&status, "work", "coder"), vec!["feature"]);
            assert_eq!(owned(&status, "work", "coder")[0].submissions.len(), attempt as usize);
            assert!(owned(&status, "work", "coder")[0].submissions.iter().all(|s| s.verdict.as_ref().is_some_and(|v| !v.accepted)));
        }
        apply(&mut status, "work", "coder", &submit("feature", rejected + 1));
        apply(&mut status, "work", "coder", &verdict("feature", rejected, true));
        assert_eq!(owned(&status, "work", "coder")[0].state, PromiseState::Submitted);
        apply(&mut status, "work", "coder", &verdict("feature", rejected + 1, true));
        apply(&mut status, "work", "coder", &submit("feature", rejected + 2));
        assert!(pending(&status, "work", "coder").is_empty());
        let encoded = serde_json::to_value(&status).unwrap();
        assert_eq!(serde_json::from_value::<ConvoyStatus>(encoded).unwrap(), status);
    }
    // ADR 0061: an unpromised submission creates a crew-owned promise; a crew
    // can retract only a crew-sourced promise, with its reason retained.
    #[hegel::test]
    fn retraction_by_source(tc: hegel::TestCase) {
        let source = [PromiseSource::Template, PromiseSource::Dispatch, PromiseSource::Crew]
            [tc.draw(hegel::generators::integers::<usize>().max_value(2))];
        let mut status = ConvoyStatus::default();
        apply(&mut status, "work", "coder", &PromiseOperation::Declare { id: "feature".into(), kind: PromiseKind::Pr, source });
        apply(&mut status, "work", "coder", &PromiseOperation::Retract { id: "feature".into(), reason: "scope reduced".into() });
        let promise = &owned(&status, "work", "coder")[0];
        assert_eq!(promise.state == PromiseState::Retracted, source == PromiseSource::Crew);
        assert_eq!(promise.retraction_reason.as_deref(), (source == PromiseSource::Crew).then_some("scope reduced"));
        let mut unpromised = ConvoyStatus::default();
        apply(&mut unpromised, "work", "coder", &submit("unplanned", 1));
        assert_eq!(owned(&unpromised, "work", "coder")[0].source, PromiseSource::Crew);
        assert_eq!(owned(&unpromised, "work", "coder")[0].state, PromiseState::Submitted);
    }
    // ADR 0061: an explicit submission can enrich a branch-discovered attempt
    // without duplicating it or resetting its immutable verdict or timestamp.
    #[test]
    fn explicit_submission_enriches_discovered_attempt() {
        let mut status = ConvoyStatus::default();
        apply(&mut status, "work", "coder", &submit("feature", 1));
        let mut enriched = submit("feature", 1);
        if let PromiseOperation::Submit { submission, .. } = &mut enriched {
            submission.metadata.insert("commit".into(), "head".into());
        }
        apply(&mut status, "work", "coder", &enriched);
        assert_eq!(owned(&status, "work", "coder")[0].submissions.len(), 1);
        assert_eq!(owned(&status, "work", "coder")[0].submissions[0].metadata["commit"], "head");
        apply(&mut status, "work", "coder", &verdict("feature", 1, true));
        apply(&mut status, "work", "coder", &enriched);
        assert!(owned(&status, "work", "coder")[0].submissions[0].verdict.as_ref().unwrap().accepted);
    }
    // ADR 0021: settled history cannot propose patches that terminal status
    // ignores, including previous-generation records with unpromised subjects.
    #[test]
    fn terminal_history_has_no_observation_patch() {
        let mut status = ConvoyStatus { phase: super::super::ConvoyPhase::Landed, ..Default::default() };
        status.discover_subject(
            pr_subject(1),
            flotilla_protocol::Relationship::Produces,
            super::super::SubjectDiscoverySource::Claim,
            crate::clock::fixed(),
        );
        assert!(next_observation(
            &status,
            "convoy",
            &BTreeMap::new(),
            &BTreeMap::new(),
            &[],
            crate::clock::fixed(),
            std::time::Duration::from_secs(180)
        )
        .is_none());
    }
    // ADR 0047: missing additive fields decode as an empty promise set.
    #[test]
    fn previous_generation_decodes_without_promises() {
        let mut value = serde_json::to_value(ConvoyStatus::default()).unwrap();
        value.as_object_mut().unwrap().remove("promises");
        assert!(serde_json::from_value::<ConvoyStatus>(value).unwrap().promises.is_empty());
        let evaluation = serde_json::json!({"mode":"claim_exit", "satisfied": true, "unmet": []});
        assert!(serde_json::from_value::<crate::SettlementEvaluation>(evaluation).unwrap().promises.is_empty());
        let submission = serde_json::json!({"reference":"cr/github.com/org/repo/1", "submitted_at":"2026-01-01T00:00:00Z"});
        let decoded: Submission = serde_json::from_value(submission).unwrap();
        assert!(decoded.metadata.is_empty());
        assert!(decoded.verdict.is_none());
    }
    // ADR 0061: direct completion and landing patches cannot bypass unfinished
    // promises, even if preparation happened before the promise was declared.
    #[test]
    fn patches_recheck_promises() {
        let mut status = ConvoyStatus::default();
        apply(&mut status, "work", "coder", &submit("feature", 1));
        super::super::controller_patches::settle_with_evidence("merged".into(), Vec::new(), crate::clock::fixed(), None).apply(&mut status);
        assert_ne!(status.phase, super::super::ConvoyPhase::Landed);
    }
    // ADR 0061: ambiguous branch discovery cannot guess which declaration was
    // fulfilled. The owner explicitly binds a submission to each declared ID.
    #[test]
    fn ambiguous_discovery_keeps_declared_obligations_open() {
        let mut status = ConvoyStatus::default();
        for id in ["a", "b"] {
            apply(
                &mut status,
                "work",
                "coder",
                &PromiseOperation::Declare { id: id.into(), kind: PromiseKind::Pr, source: PromiseSource::Crew },
            );
        }
        let subject = pr_subject(1);
        let operation = discovered_submission(&status, "work", "coder", &subject, &[], crate::clock::fixed()).unwrap();
        apply(&mut status, "work", "coder", &operation);
        assert_eq!(pending(&status, "work", "coder").len(), 3);
        assert!(owned(&status, "work", "coder").iter().filter(|p| p.id == "a" || p.id == "b").all(|p| p.state == PromiseState::Open));
        for id in ["a", "b"] {
            apply(&mut status, "work", "coder", &submit(id, 1));
        }
        assert!(owned(&status, "work", "coder").iter().all(|p| p.state == PromiseState::Submitted));
    }

    // ADR 0061: optimistic preparation never admits completion over a promise,
    // and a previously prepared command cannot add work after completion won.
    #[hegel::test]
    fn promise_completion_patch_races(tc: hegel::TestCase) {
        let complete_first = tc.draw(hegel::generators::booleans());
        let mut status = ConvoyStatus::default();
        status.crew_work.insert(
            "work".into(),
            BTreeMap::from([("coder".into(), crate::CrewWorkState::builder().phase(super::super::CrewWorkPhase::Working).build())]),
        );
        let completion =
            super::super::external_patches::mark_crew_completed("work".into(), "coder".into(), crate::clock::fixed(), None, None, None);
        let submission = submit("feature", 1);
        if complete_first {
            completion.apply(&mut status);
        }
        let command =
            super::super::ConvoyStatusPatch::Promise { vessel: "work".into(), role: "coder".into(), operation: submission.clone() };
        command.apply(&mut status);
        completion.apply(&mut status);
        assert_eq!(effect_present(&status, "work", "coder", &submission), !complete_first);
        assert_eq!(status.crew_work["work"]["coder"].phase == super::super::CrewWorkPhase::Done, complete_first);
        if !complete_first {
            apply(&mut status, "work", "coder", &verdict("feature", 1, true));
            completion.apply(&mut status);
            assert_eq!(status.crew_work["work"]["coder"].phase, super::super::CrewWorkPhase::Done);
        }
        let mut retracted = ConvoyStatus::default();
        apply(
            &mut retracted,
            "work",
            "coder",
            &PromiseOperation::Declare { id: "feature".into(), kind: PromiseKind::Pr, source: PromiseSource::Crew },
        );
        apply(&mut retracted, "work", "coder", &PromiseOperation::Retract { id: "feature".into(), reason: "reduced".into() });
        apply(&mut retracted, "work", "coder", &submission);
        assert!(!effect_present(&retracted, "work", "coder", &submission));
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
        let mut status = ConvoyStatus::default();
        apply(&mut status, "work", "coder", &submit("feature", 1));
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
        let promise = &owned(&status, "work", "coder")[0];
        assert!(observed_verdict(
            promise,
            "coder",
            &BTreeMap::from([(name.clone(), record.clone())]),
            &BTreeMap::new(),
            &[],
            now,
            Some(std::time::Duration::from_secs(180))
        )
        .is_none());
        let ended = ConvoyStatus { phase: crate::ConvoyPhase::Abandoned, ..status.clone() };
        let recorded = BTreeMap::from([(name.clone(), record.clone())]);
        assert!(next_ended_observation(&ended, &recorded, &[], now).is_some(), "an ended convoy reads the record as recorded");
        record.status.as_mut().unwrap().state.observed_at = now;
        assert!(observed_verdict(
            promise,
            "coder",
            &BTreeMap::from([(name, record)]),
            &BTreeMap::new(),
            &[],
            now,
            Some(std::time::Duration::from_secs(180))
        )
        .is_some());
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

    // Owner ruling (#3108): admission gives every agent seat of a non-standing convoy a promise.
    // An agent the template and dispatch declare nothing for owes a template decision ledger; a
    // tool seat, a seat whose dispatch excluded the ledger, and a standing convoy's seats do not.
    // Seeding again adds nothing.
    #[test]
    fn an_agent_seat_owing_nothing_gets_a_template_decision_ledger() {
        let agent = |role: &str| {
            crate::CrewSpec::builder()
                .role(role.to_string())
                .source(crate::CrewSource::Agent { selector: crate::Selector::for_capability("code"), prompt: None, brief_template: None })
                .build()
        };
        let mut excluded = agent("excluded");
        excluded.promise_exclusions.push(PromiseKind::DecisionLedger);
        let tool = crate::CrewSpec::builder()
            .role("tool".to_string())
            .source(crate::CrewSource::Tool { command: "sleep infinity".into() })
            .build();
        let mut owing = agent("owing");
        owing.promises.push(crate::TemplatePromise { owner: "owing".into(), kind: PromiseKind::Pr });
        let status = ConvoyStatus {
            workflow_snapshot: Some(crate::WorkflowSnapshot {
                cascade: None,
                exit: None,
                turn_delivery: Default::default(),
                stall_nudges: Default::default(),
                supervision: None,
                vessels: vec![crate::VesselRequirement::builder()
                    .name("work".to_string())
                    .crew(vec![agent("idle"), excluded, tool, owing, agent("dispatched")])
                    .build()],
            }),
            ..Default::default()
        };
        let dispatch = vec![dispatched("notes", PromiseKind::Pr, "dispatched")];
        let seeded = |standing| {
            admitted_declarations(&dispatch, &status, standing)
                .into_iter()
                .map(|(_, role, operation)| match operation {
                    PromiseOperation::Declare { id, kind, source } => (role, id, kind, source),
                    other => panic!("{other:?}"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            seeded(false),
            vec![
                ("owing".into(), "template/pr".into(), PromiseKind::Pr, PromiseSource::Template),
                ("dispatched".into(), "notes".into(), PromiseKind::Pr, PromiseSource::Dispatch),
                ("idle".into(), "template/decision-ledger".into(), PromiseKind::DecisionLedger, PromiseSource::Template),
            ]
        );
        assert!(seeded(true).iter().all(|(role, ..)| role != "idle"), "a standing convoy's seats owe nothing by default");
        let mut admitted = status.clone();
        for (vessel, role, operation) in admitted_declarations(&dispatch, &status, false) {
            apply(&mut admitted, &vessel, &role, &operation);
        }
        assert!(admitted_declarations(&dispatch, &admitted, false).is_empty());
    }

    // ADR 0061: Bootstrap seeds frozen dispatch promises beside template ones,
    // open and dispatch-sourced, under the label the crew submits against.
    // Re-seeding is idempotent, including after handoff moves (and renames)
    // the promise, and finished crew never receive new obligations.
    #[test]
    fn bootstrap_seeds_dispatch_promises_idempotently() {
        let workflow = crate::implement_review_workflow_spec();
        let dispatch =
            vec![dispatched("api-split", PromiseKind::Pr, "coder"), dispatched("notes", PromiseKind::DecisionLedger, "reviewer")];
        let pending = || crate::CrewWorkState::builder().phase(super::super::CrewWorkPhase::Pending).build();
        let mut status = ConvoyStatus::default();
        super::super::controller_patches::bootstrap(
            crate::WorkflowSnapshot {
                cascade: None,
                exit: workflow.exit,
                turn_delivery: workflow.turn_delivery,
                stall_nudges: workflow.stall_nudges,
                supervision: workflow.supervision,
                vessels: workflow.vessels,
            },
            "implement-review".into(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::from([("work".into(), BTreeMap::from([("coder".into(), pending()), ("reviewer".into(), pending())]))]),
            dispatch.clone(),
            false,
            super::super::ConvoyPhase::Pending,
            None,
        )
        .apply(&mut status);
        let summary = |status: &ConvoyStatus, role: &str| {
            owned(status, "work", role).iter().map(|p| (p.id.clone(), p.source, p.kind, p.state)).collect::<Vec<_>>()
        };
        assert_eq!(
            summary(&status, "coder"),
            vec![
                ("template/pr".into(), PromiseSource::Template, PromiseKind::Pr, PromiseState::Open),
                ("template/decision-ledger".into(), PromiseSource::Template, PromiseKind::DecisionLedger, PromiseState::Open),
                ("api-split".into(), PromiseSource::Dispatch, PromiseKind::Pr, PromiseState::Open),
            ]
        );
        assert_eq!(
            summary(&status, "reviewer"),
            vec![
                ("template/decision-ledger".into(), PromiseSource::Template, PromiseKind::DecisionLedger, PromiseState::Open),
                ("notes".into(), PromiseSource::Dispatch, PromiseKind::DecisionLedger, PromiseState::Open),
            ]
        );
        assert!(admitted_declarations(&dispatch, &status, false).is_empty());
        // An old-store handoff renamed a moved promise that collided at its target, as statuses
        // stored before the engine's Reassign hold; it is still seeded.
        let mut collided = status.clone();
        apply(
            &mut collided,
            "work",
            "reviewer",
            &PromiseOperation::Declare { id: "api-split".into(), kind: PromiseKind::Pr, source: PromiseSource::Crew },
        );
        let crew = collided.promises.get_mut("work").unwrap();
        let coder = crew.get_mut("coder").unwrap();
        let mut moved = coder.remove(coder.iter().position(|p| p.id == "api-split").unwrap());
        (moved.id, moved.role) = ("handoff/coder/api-split/1".into(), "reviewer".into());
        crew.get_mut("reviewer").unwrap().push(moved);
        assert!(owned(&collided, "work", "reviewer")
            .iter()
            .any(|p| p.id == "handoff/coder/api-split/1" && p.source == PromiseSource::Dispatch));
        assert!(admitted_declarations(&dispatch, &collided, false)
            .iter()
            .all(|(_, _, operation)| !matches!(operation, PromiseOperation::Declare { source: PromiseSource::Dispatch, .. })));
        // Finished crew are skipped; promises outside the snapshot are ignored.
        let mut fresh = status.clone();
        fresh.promises.clear();
        fresh.crew_work.get_mut("work").unwrap().get_mut("coder").unwrap().phase = super::super::CrewWorkPhase::Done;
        let stray = DispatchPromise { label: "stray".into(), kind: PromiseKind::Pr, vessel: "work".into(), role: "designer".into() };
        let seeded = admitted_declarations(&[dispatch.clone(), vec![stray]].concat(), &fresh, false);
        assert_eq!(
            seeded.iter().map(|(vessel, role, _)| format!("{vessel}/{role}")).collect::<Vec<_>>(),
            vec!["work/reviewer", "work/reviewer"]
        );
    }

    // ADR 0061: unknown retractions/verdicts and stale replay are true no-ops,
    // preserving status equality for optimistic write suppression.
    #[hegel::test]
    fn unknown_and_stale_operations_preserve_status(tc: hegel::TestCase) {
        let target = tc.draw(hegel::generators::integers::<usize>().max_value(2));
        let retract = tc.draw(hegel::generators::booleans());
        let mut status = ConvoyStatus::default();
        apply(&mut status, "work", "coder", &submit("feature", 1));
        let (vessel, role) = [("unknown", "coder"), ("work", "unknown"), ("work", "coder")][target];
        let before = status.clone();
        let operation =
            if retract { PromiseOperation::Retract { id: "unknown".into(), reason: "unused".into() } } else { verdict("unknown", 1, true) };
        apply(&mut status, vessel, role, &operation);
        assert_eq!(status, before);
        apply(&mut status, "work", "coder", &verdict("feature", 1, true));
        let before = status.clone();
        apply(&mut status, "work", "coder", &verdict("feature", 1, true));
        assert_eq!(status, before);
    }
}
