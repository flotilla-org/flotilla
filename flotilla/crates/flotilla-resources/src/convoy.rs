use crate::convoy_reads::ConvoyRead;
use rigging_alloc::held::HeapBytes;
use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use flotilla_protocol::{IssueRef, IssueState, Leaf, LeafAddress, LeafOperator, PlacementDecision, PrincipalRef, Relationship, Subject};
pub use flotilla_protocol::{StallProposedDisposition, StallReason, StallRung, TurnDeliveryRung};
use serde::{Deserialize, Serialize};

use crate::{
    stall_evidence,
    workflow_template::{parse_leaf_template, template_leaf, ExitDeclaration, SubjectVariable, TurnDeliveryRule, VesselRequirement},
    RepositoryKey,
};

pub mod admission;
pub mod engine;
pub mod promises;
#[doc(hidden)]
pub mod reconcile;
pub mod view;

pub use reconcile::{evaluate_landing_settlement, SettlementEvaluation, SettlementMode, SettlementSubject, UnmetSettlementExpectation};

/// What convoy launch `name` (`<launch_of>#<n>`) is a launch of; a name with no launch number
/// returns as is.
pub fn launch_of(name: &str) -> &str {
    crate::launch_name::LaunchName::launch_of(name)
}

/// The checkout `convoy` adopts, if admission recorded one.
pub fn adopted_checkout(convoy: &ConvoyRead) -> Option<crate::CheckoutSpec> {
    convoy.launch.admission.as_ref()?.adopted_checkout.clone().map(crate::CheckoutSpec::Observed)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VesselPlacementPin {
    pub kind_ref: String,
    pub decision: PlacementDecision,
}

pub fn vessel_placement_pin<'a>(convoy: &'a ConvoyRead, vessel: &str) -> Option<&'a VesselPlacementPin> {
    convoy.launch.admission.as_ref()?.vessel_placements.get(vessel)
}

/// The fulfilment kind work `vessel` of `convoy` is realised from: its own pin's, else its convoy's;
/// empty where neither names one.
pub fn vessel_fulfilment_kind(convoy: &ConvoyRead, vessel: &str) -> String {
    vessel_placement_pin(convoy, vessel)
        .map(|pin| pin.kind_ref.clone())
        .or_else(|| pinned_placement_ref(convoy).map(str::to_owned))
        .unwrap_or_default()
}

/// A vessel's placement decision: its pin's, else the convoy-wide one.
pub fn vessel_placement_decision<'a>(convoy: &'a ConvoyRead, vessel: &str) -> Option<&'a PlacementDecision> {
    vessel_placement_pin(convoy, vessel).map(|pin| &pin.decision).or(convoy.launch.placement())
}

/// Every placement decision the convoy holds: its own, then each vessel pin's.
pub fn placement_decisions(convoy: &ConvoyRead) -> impl Iterator<Item = &PlacementDecision> {
    let pins = convoy.launch.admission.iter().flat_map(|admission| admission.vessel_placements.values());
    convoy.launch.placement().into_iter().chain(pins.map(|pin| &pin.decision))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct ConvoySpec {
    /// Repository explicitly continued at admission. Other members use fresh branches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<RepositoryKey>,
    pub workflow_ref: String,
    /// Stable human-facing role within `project_ref`.
    #[builder(default)]
    #[serde(default)]
    pub role: String,
    /// Monotonic incarnation number within `{project_ref, role}`.
    #[builder(default)]
    #[serde(default)]
    pub generation: u64,
    #[builder(default)]
    #[serde(default)]
    pub dispatching_principal_ref: PrincipalRef,
    #[builder(default)]
    #[serde(default)]
    pub inputs: BTreeMap<String, InputValue>,
    /// A FulfilmentKind's name.
    #[serde(default)]
    pub placement_policy: Option<String>,
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<ConvoyRepositorySpec>,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    /// The [`Project`](crate::Project) the convoy belongs to, whose repository set was
    /// snapshotted at admission.
    pub project_ref: String,
    #[builder(default)]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub adopted_checkout_refs: BTreeMap<RepositoryKey, String>,
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subjects: Vec<DeclaredSubject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    /// Dispatch-supplied promises, resolved against the admitted workflow and
    /// frozen at admission (ADR 0061). Bootstrap seeds them as open promises.
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promises: Vec<promises::DispatchPromise>,
    /// The features admission fixed (#4783): the issues' labels and the dispatcher's
    /// `--feature`s, which shaped each role's model and harness draw.
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<crate::ConvoyFeature>,
    /// What people call the convoy (#4959): set at start, changed in place by `convoy rename`.
    /// The name and address never change; readers show the name when it is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The session and thread that started the convoy (#4959): absent when a person or an
    /// ensure started it. Fixed at admission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<flotilla_protocol::StartedBy>,
}

impl ConvoySpec {
    /// The repository snapshot when this convoy has exactly one repository.
    ///
    /// A single repository is the only unambiguous source for one `vcs.repo`
    /// grouping fact.
    pub fn sole_repository(&self) -> Option<&ConvoyRepositorySpec> {
        let [repository] = self.repositories.as_slice() else {
            return None;
        };
        Some(repository)
    }
}

/// Build subject parsing and presentation context from the convoy's admitted
/// repository snapshot. Resolved Repository identity wins over URL inference;
/// project aliases and Forge web roots are shared by every consumer.
pub fn convoy_reference_context<'a>(
    repositories: &[ConvoyRepositorySpec],
    project_ref: Option<&str>,
    project: Option<&crate::ProjectSpec>,
    forges: &[crate::ForgeSpec],
    repository_spec: impl Fn(&RepositoryKey) -> Option<&'a crate::RepositorySpec>,
) -> flotilla_protocol::ReferenceContext {
    let repositories = repositories
        .iter()
        .filter_map(|repository| {
            let resolved = repository_spec(&repository.repo_ref);
            let (service, scope) = match resolved.map(crate::RepositorySpec::identity) {
                Some(crate::RepositoryIdentity::Forge { forge_ref, owner, repo_name }) => {
                    (forge_ref.clone(), format!("{owner}/{repo_name}"))
                }
                _ => {
                    let source = crate::address::subject_source_for_remote(&repository.url, forges).ok()?;
                    (source.service, source.scope)
                }
            };
            let canonical = crate::canonicalize_repo_url(&repository.url).ok()?;
            let web_base = forges
                .iter()
                .find(|forge| forge.forge_id == service)
                .map(|forge| forge.https_url.trim_end_matches('/').to_string())
                .or_else(|| {
                    resolved.and_then(crate::RepositorySpec::forge).map(|forge| forge.service_url.trim_end_matches('/').to_string())
                })
                .or_else(|| canonical.strip_suffix(&format!("/{scope}")).map(str::to_string))?;
            let alias = project
                .and_then(|project| project.repositories.iter().find(|member| member.repo == repository.repo_ref))
                .and_then(|member| member.alias.clone())
                .unwrap_or_else(|| scope.rsplit('/').next().expect("rsplit always yields an item").to_string());
            Some(flotilla_protocol::RepositoryAlias {
                project: project_ref.map(str::to_string),
                alias,
                source: flotilla_protocol::IssueSource { service: service.clone(), scope },
                web_base,
                forge_alias: (service != "github.com").then_some(service),
            })
        })
        .collect();
    flotilla_protocol::ReferenceContext { repositories }
}

/// The presentation and settlement consumers read the same persisted links.
pub fn convoy_subject_rows(
    convoy: &ConvoyRead,
    context: &flotilla_protocol::ReferenceContext,
) -> Vec<flotilla_protocol::result_set::ConvoySubjectRow> {
    let mut rows = Vec::new();
    for entry in convoy.launch.declared_subjects() {
        rows.push(flotilla_protocol::result_set::ConvoySubjectRow {
            url: entry.subject.url(context),
            short: entry.subject.short(context),
            repository_key: None,
            subject: entry.subject.clone(),
            relationship: entry.relationship,
            declared: true,
        });
    }
    for entry in convoy.launch.subjects.iter() {
        if !rows.iter().any(|row| row.subject == entry.subject && row.relationship == entry.relationship) {
            rows.push(flotilla_protocol::result_set::ConvoySubjectRow {
                url: entry.subject.url(context),
                short: entry.subject.short(context),
                repository_key: None,
                subject: entry.subject.clone(),
                relationship: entry.relationship,
                declared: false,
            });
        }
    }
    rows
}

/// Different production histories for the same request need an operator's
/// judgement. Distinct requests, including two in one repository, do not.
pub fn subject_relationship_conflicts(convoy: &ConvoyRead) -> Vec<Subject> {
    let mut relationships = BTreeMap::<Subject, BTreeSet<Relationship>>::new();
    let declared = convoy.launch.declared_subjects();
    let adopted = declared
        .iter()
        .filter(|entry| entry.relationship == Relationship::Adopts)
        .map(|entry| entry.subject.clone())
        .collect::<BTreeSet<_>>();
    for entry in declared {
        relationships.entry(entry.subject.clone()).or_default().insert(entry.relationship);
    }
    for entry in convoy.launch.subjects.iter() {
        // Working on a declared adopted request also produces work on it,
        // regardless of how that work was discovered (including crew claims).
        if entry.relationship == Relationship::Produces && adopted.contains(&entry.subject) {
            continue;
        }
        relationships.entry(entry.subject.clone()).or_default().insert(entry.relationship);
    }
    relationships
        .into_iter()
        .filter_map(|(subject, relationships)| {
            (subject.kind == flotilla_protocol::SubjectKind::ChangeRequest
                && relationships.contains(&Relationship::Produces)
                && relationships.contains(&Relationship::Adopts))
            .then_some(subject)
        })
        .collect()
}

impl ConvoySpec {
    /// The issues admission carried, as their declared subjects record them.
    pub fn issues(&self) -> impl Iterator<Item = &ConvoyIssue> {
        self.subjects.iter().filter_map(|entry| entry.issue.as_ref())
    }

    /// The change request explicitly bound when the convoy was admitted, as its declared subject
    /// records it.
    pub fn change_request(&self) -> Option<&BoundChangeRequest> {
        self.subjects.iter().find_map(|entry| entry.change_request.as_ref())
    }

    /// Declare the issues admission carries and the change request it binds as subjects: each
    /// issue is worked on, and the change request is produced in the continued repository and
    /// adopted elsewhere.
    pub fn declare_subjects(&mut self, issues: Vec<ConvoyIssue>, change_request: Option<BoundChangeRequest>) -> Result<(), String> {
        for issue in issues {
            // Opaque tracker ids stay as recorded; only forge issues have an address.
            let subject = Subject {
                kind: flotilla_protocol::SubjectKind::Issue,
                source: crate::address::issue_subject_source(&issue.reference.source),
                id: issue.reference.id.clone(),
            };
            if !self.subjects.iter().any(|entry| entry.subject == subject && entry.relationship == Relationship::WorksOn) {
                self.subjects.push(DeclaredSubject {
                    subject,
                    relationship: Relationship::WorksOn,
                    issue: Some(issue),
                    change_request: None,
                });
            }
        }
        if let Some(bound) = change_request {
            let repository = self
                .repositories
                .iter()
                .find(|repo| repo.repo_ref == bound.repository_ref)
                .ok_or_else(|| format!("bound change request repository {} is absent from convoy", bound.repository_ref))?;
            let subject = crate::address::remote_change_request_subject(&repository.url, &bound.id, &[])?;
            let relationship =
                if self.continuation.as_ref() == Some(&bound.repository_ref) { Relationship::Produces } else { Relationship::Adopts };
            if !self.subjects.iter().any(|entry| entry.subject == subject && entry.relationship == relationship) {
                self.subjects.push(DeclaredSubject { subject, relationship, issue: None, change_request: Some(bound) });
            }
        }
        Ok(())
    }

    /// This spec with `issues` and `change_request` declared as its subjects.
    pub fn with_subjects(mut self, issues: Vec<ConvoyIssue>, change_request: Option<BoundChangeRequest>) -> Result<Self, String> {
        self.declare_subjects(issues, change_request)?;
        Ok(self)
    }
}

/// The checkout names the convoy expects: those its launch holds on the engine (`held`, every
/// checkout made for it, ended or not) and its adopted refs, which are declarations on the convoy
/// itself and count before anything holds them.
pub fn expected_checkout_refs<'a>(convoy: &ConvoyRead, held: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    let mut expected = convoy.launch.adopted_checkouts().values().cloned().collect::<BTreeSet<_>>();
    expected.extend(held.into_iter().map(str::to_owned));
    expected
}

/// Change requests already known through the convoy's expected checkouts: each checkout's
/// inspection names the change request its branch is associated with, and `state_of` says what
/// the forge observation of it last found. One whose state is not observed yet is not known.
/// This is a home-side fact derived from local or replicated checkout evidence.
pub fn observed_change_request_subjects(
    convoy: &ConvoyRead,
    checkouts: &BTreeMap<String, crate::checkout_records::CheckoutRecord>,
    forges: &[crate::ForgeSpec],
    state_of: &dyn Fn(&Subject) -> Option<crate::ObservedChangeRequestState>,
) -> Result<Vec<Subject>, String> {
    let expected = expected_checkout_refs(convoy, checkouts.keys().map(String::as_str));
    let adopted = convoy
        .launch
        .declared_subjects()
        .iter()
        .filter(|entry| entry.relationship == Relationship::Adopts)
        .map(|entry| entry.subject.clone())
        .collect::<Vec<_>>();
    let mut subjects = Vec::new();
    for name in expected {
        let Some(checkout) = checkouts.get(&name) else { continue };
        let Some(inspection) = checkout.inspection() else { continue };
        let Some(observed) = inspection.change_request else { continue };
        let subject = inspected_change_request_subject(convoy, &name, checkout, observed, forges)?;
        let Some(state) = state_of(&subject) else { continue };
        let terminal = !matches!(state, crate::ObservedChangeRequestState::Open | crate::ObservedChangeRequestState::Draft);
        let merged_during_checkout = inspection
            .landed_evidence
            .as_ref()
            .filter(|evidence| evidence.change_request == observed)
            .and_then(|evidence| evidence.merged_at)
            .is_some_and(|at| at >= checkout.requested_at);
        // A subject recorded in another spelling of the same request is the
        // same subject: compare addresses, not spellings.
        let same = |other: &Subject| crate::address::same_subject(other, &subject, forges);
        let already_produced = convoy.produces_any(same);
        if (!terminal || merged_during_checkout || already_produced) && !adopted.iter().any(same) && !subjects.iter().any(same) {
            subjects.push(subject);
        }
    }
    Ok(subjects)
}

/// The change request checkout `name`'s inspection names as `observed`, in its convoy repository's forge.
fn inspected_change_request_subject(
    convoy: &ConvoyRead,
    name: &str,
    checkout: &crate::checkout_records::CheckoutRecord,
    observed: impl std::fmt::Display,
    forges: &[crate::ForgeSpec],
) -> Result<Subject, String> {
    let repository = convoy
        .launch
        .repositories()
        .iter()
        .find(|repository| repository.repo_ref == *checkout.spec.repo_ref())
        .ok_or_else(|| format!("checkout {name} repository {} is absent from convoy", checkout.spec.repo_ref()))?;
    crate::address::remote_change_request_subject(&repository.url, &observed.to_string(), forges)
}

/// The ChangeRequest records a convoy's pass reads, each by its record name: the change requests
/// its expected checkouts' inspections name, those it produces, those its submitted PR promises
/// name, and those its exit binds. A subject with no address names no record and is left out;
/// the readers that need it report it.
pub fn change_request_record_names(
    convoy: &ConvoyRead,
    checkouts: &BTreeMap<String, crate::checkout_records::CheckoutRecord>,
    forges: &[crate::ForgeSpec],
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut add = |address: Result<crate::address::Address, String>| {
        let address = address.ok().filter(|address| address.kind() == crate::address::AddressKind::ChangeRequest);
        names.extend(address.and_then(|address| crate::address::record_name(&address)));
    };
    for name in expected_checkout_refs(convoy, checkouts.keys().map(String::as_str)) {
        let Some(checkout) = checkouts.get(&name) else { continue };
        let Some(observed) = checkout.inspection().and_then(|inspection| inspection.change_request) else { continue };
        if let Ok(subject) = inspected_change_request_subject(convoy, &name, checkout, observed, forges) {
            add(crate::address::subject_address(&subject, forges));
        }
    }
    names.extend(convoy_change_request_names(convoy, forges));
    names
}

/// The ChangeRequest records a convoy names itself, without its checkouts: those it produces,
/// those its submitted PR promises name, and those its exit binds. With no forges only the forge
/// id and public GitHub spellings name a record.
pub fn convoy_change_request_names(convoy: &ConvoyRead, forges: &[crate::ForgeSpec]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut add = |address: Result<crate::address::Address, String>| {
        let address = address.ok().filter(|address| address.kind() == crate::address::AddressKind::ChangeRequest);
        names.extend(address.and_then(|address| crate::address::record_name(&address)));
    };
    for subject in convoy.launch.subjects.iter().filter(|subject| {
        subject.relationship == Relationship::Produces && subject.subject.kind == flotilla_protocol::SubjectKind::ChangeRequest
    }) {
        add(crate::address::subject_address(&subject.subject, forges));
    }
    let submitted = convoy
        .promises()
        .filter(|promise| promise.kind == crate::promises::PromiseKind::Pr && promise.state == crate::promises::PromiseState::Submitted);
    for submission in submitted.filter_map(|promise| promise.submissions.last()) {
        add(submission.subject_address(forges));
    }
    for leaf in bound_change_request_addresses(convoy, forges).unwrap_or_default() {
        if let Ok(name) = crate::address::leaf_record_name(&leaf, forges) {
            names.insert(name);
        }
    }
    names
}

/// The address of a convoy's explicitly bound change request, resolving its
/// repository's remote through `forges`.
pub fn bound_change_request_address(convoy: &ConvoyRead, forges: &[crate::ForgeSpec]) -> Result<Option<flotilla_address::Address>, String> {
    let Some(bound) = convoy.launch.change_request() else { return Ok(None) };
    let repository = convoy
        .launch
        .repositories()
        .iter()
        .find(|repository| repository.repo_ref == bound.repository_ref)
        .ok_or_else(|| format!("bound change request repository {} is absent from convoy", bound.repository_ref))?;
    let number = bound.id.parse::<u64>().map_err(|_| format!("change request id `{}` is not a numeric forge number", bound.id))?;
    crate::address::remote_change_request_address(&repository.url, number, forges).map(Some)
}

/// Hardwired world-terminal leaves armed while a convoy is Landing.
///
/// The convoy's declared and discovered subject set is the sole source of
/// change-request settlement obligations.
pub fn active_change_request_subjects(convoy: &ConvoyRead) -> Vec<Subject> {
    let mut subjects = Vec::new();
    let declared = convoy.launch.declared_subjects();
    let discovered = convoy.launch.subjects.iter();
    let superseded = declared
        .iter()
        .filter(|entry| entry.relationship == Relationship::Supersedes)
        .map(|entry| entry.subject.clone())
        .chain(discovered.clone().filter(|entry| entry.relationship == Relationship::Supersedes).map(|entry| entry.subject.clone()))
        .collect::<BTreeSet<_>>();
    for (subject, relationship) in declared
        .iter()
        .map(|entry| (&entry.subject, entry.relationship))
        .chain(discovered.map(|entry| (&entry.subject, entry.relationship)))
    {
        if subject.kind != flotilla_protocol::SubjectKind::ChangeRequest
            || !matches!(relationship, Relationship::Produces | Relationship::Adopts)
            || superseded.contains(subject)
        {
            continue;
        }
        if !subjects.contains(subject) {
            subjects.push(subject.clone());
        }
    }
    subjects
}

/// An active change-request subject whose address does not resolve, such as
/// a host-spelled subject whose Forge is undeclared or removed. It cannot be
/// observed (ADR 0066 §3), so it contributes no leaf, and it holds settlement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedChangeRequestSubject {
    pub subject: Subject,
    pub error: String,
}

/// The active change-request subjects that have no address, however many others do.
pub fn unaddressed_change_requests(
    convoy: &ConvoyRead,
    forges: &[crate::ForgeSpec],
) -> Result<Vec<UnresolvedChangeRequestSubject>, String> {
    Ok(change_request_addresses(convoy, forges)?.1)
}

/// Each active change-request subject's leaf address, once each, and the subjects with none.
fn change_request_addresses(
    convoy: &ConvoyRead,
    forges: &[crate::ForgeSpec],
) -> Result<(Vec<LeafAddress>, Vec<UnresolvedChangeRequestSubject>), String> {
    let mut addresses = Vec::new();
    let mut unresolved = Vec::new();
    for subject in active_change_request_subjects(convoy) {
        match crate::address::subject_address(&subject, forges).and_then(|address| crate::address::leaf_for(&address)) {
            Ok(address) if !addresses.contains(&address) => addresses.push(address),
            Ok(_) => {}
            Err(error) => unresolved.push(UnresolvedChangeRequestSubject { subject, error }),
        }
    }
    Ok((addresses, unresolved))
}

/// The world-terminal leaves of every active change-request subject, each
/// written once in the stored spelling however its subjects are spelled.
///
/// A subject whose address does not resolve has no leaf, so one stale spelling
/// does not hide the convoy's other subjects; settlement holds on it and says
/// why. When subjects exist but none resolves, this is an error rather than an
/// empty set: an empty set means "no change request", which settlement and
/// optional completion treat differently.
pub fn expected_change_request_leaves(convoy: &ConvoyRead, forges: &[crate::ForgeSpec]) -> Result<Vec<Leaf>, String> {
    let (addresses, unresolved) = change_request_addresses(convoy, forges)?;
    if addresses.is_empty() {
        if let Some(first) = unresolved.first() {
            return Err(first.error.clone());
        }
    }
    Ok(addresses
        .into_iter()
        .flat_map(|address| {
            ["merged", "closed"].map(|literal| Leaf {
                address: address.clone(),
                field_path: ".state".to_string(),
                operator: LeafOperator::Equal,
                literal: literal.to_string(),
            })
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstantiatedExitEntry {
    pub disposition: String,
    pub template: flotilla_address::Template,
    pub leaves: Vec<Leaf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstantiatedExit {
    None,
    Claim,
    Table(Vec<InstantiatedExitEntry>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstantiatedTurnDelivery {
    pub source: String,
    pub leaf: Leaf,
    pub rule: TurnDeliveryRule,
}

pub fn instantiate_turn_delivery(
    convoy: &ConvoyRead,
    observed_change_requests: &BTreeMap<String, crate::ResourceObject<crate::ChangeRequest>>,
    forges: &[crate::ForgeSpec],
) -> Result<Vec<InstantiatedTurnDelivery>, String> {
    let snapshot = convoy.workflow();
    let change_requests = bound_change_request_addresses(convoy, forges)?;
    let rules = snapshot
        .turn_delivery
        .iter()
        .map(|(source, rule)| Ok((source, rule, SubjectVariable::of(&rule.on)?)))
        .collect::<Result<Vec<_>, String>>()?;
    let issues = if rules.iter().any(|(_, _, subject)| *subject == SubjectVariable::Issue) {
        convoy
            .launch
            .issues()
            .map(|issue| {
                crate::address::issue_reference_address(&issue.reference, forges).and_then(|address| crate::address::leaf_for(&address))
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    let mut rows: Vec<_> = rules
        .into_iter()
        .flat_map(|(source, rule, subject)| {
            let subjects = match subject {
                SubjectVariable::ChangeRequest => change_requests.clone(),
                SubjectVariable::Issue => issues.clone(),
                SubjectVariable::Artifact { producer, kind, about } => match about {
                    crate::ArtifactSubjectBinding::Convoy => {
                        vec![LeafAddress::Artifact { convoy: convoy.name().to_owned(), producer, kind, subject: convoy.name().to_owned() }]
                    }
                    crate::ArtifactSubjectBinding::ChangeRequestHead => change_requests
                        .iter()
                        .filter_map(|address| {
                            let name = crate::address::leaf_record_name(address, forges).ok()?;
                            let subject = observed_change_requests.get(&name)?.status.as_ref()?.head_sha.value.clone()?;
                            Some(LeafAddress::Artifact {
                                convoy: convoy.name().to_owned(),
                                producer: producer.clone(),
                                kind: kind.clone(),
                                subject,
                            })
                        })
                        .collect(),
                },
            };
            subjects.into_iter().map(move |address| InstantiatedTurnDelivery {
                source: source.clone(),
                leaf: template_leaf(&rule.on, address),
                rule: rule.clone(),
            })
        })
        .collect();
    {
        for promise in convoy.promises().filter(|p| p.kind == promises::PromiseKind::Pr && !p.state.terminal()) {
            let Some(submission) = promise.submissions.last() else {
                continue;
            };
            let Ok(address) = submission
                .subject_address(forges)
                .and_then(|address| crate::address::leaf_for(&address))
                .inspect_err(|error| tracing::debug!(promise = %promise.id, %error, "promise submission names no watchable subject"))
            else {
                continue;
            };
            let rule = TurnDeliveryRule::builder()
                .on(parse_leaf_template("$cr.state == closed").expect("valid rejection leaf"))
                .to(crate::TurnDeliveryTarget::builder().vessel(promise.vessel.clone()).role(promise.role.clone()).build())
                .brief(format!("Promise `{}` submission `{}` was rejected: PR closed without merging. Inspect your open promises and resubmit or propose retraction with a reason.", promise.id, submission.reference))
                .hold(crate::HoldAct::State).build();
            rows.push(InstantiatedTurnDelivery {
                source: format!("promise-rejected/{}/{}/{}/{}", promise.vessel, promise.role, promise.id, promise.submissions.len()),
                leaf: Leaf { address, field_path: ".state".into(), operator: LeafOperator::Equal, literal: "closed".into() },
                rule,
            });
        }
    }
    Ok(rows)
}

/// Instantiate the convoy's pinned exit declaration over every bound subject.
///
/// A table entry is an implicit universal over its subject role. With no bound
/// subjects its entries have no leaves; settlement collapses such a table to the
/// claim exit when the convoy expects no checkout either. An absent declaration
/// stays absent, leaving the convoy standing until an operator explicitly reaps it.
pub fn instantiate_exit(convoy: &ConvoyRead, forges: &[crate::ForgeSpec]) -> Result<InstantiatedExit, String> {
    let Some(declaration) = convoy.workflow().exit.clone() else {
        return Ok(InstantiatedExit::None);
    };
    if matches!(declaration, ExitDeclaration::Claim(_)) {
        return Ok(InstantiatedExit::Claim);
    }

    let subjects = bound_change_request_addresses(convoy, forges)?;
    let ExitDeclaration::Table(entries) = declaration else {
        unreachable!("claim declaration returned above");
    };
    for template in entries.values() {
        if SubjectVariable::of(template)? == SubjectVariable::Issue {
            return Err("issue exit leaves are not admitted".to_string());
        }
    }
    Ok(InstantiatedExit::Table(
        entries
            .into_iter()
            .map(|(disposition, template)| {
                let leaves = subjects.iter().map(|address| template_leaf(&template, address.clone())).collect();
                InstantiatedExitEntry { disposition, template, leaves }
            })
            .collect(),
    ))
}

fn bound_change_request_addresses(convoy: &ConvoyRead, forges: &[crate::ForgeSpec]) -> Result<Vec<LeafAddress>, String> {
    let leaves = expected_change_request_leaves(convoy, forges)?;
    Ok(leaves.into_iter().map(|leaf| leaf.address).fold(Vec::new(), |mut addresses, address| {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
        addresses
    }))
}

/// The workflow template admission pinned for `convoy`, else the workflow it named; none while its
/// crew has not started.
pub fn pinned_workflow_ref(convoy: &ConvoyRead) -> Option<&str> {
    convoy.launch.admission.as_ref()?.workflow_template.as_deref().or(convoy.launch.workflow_ref.as_deref())
}

pub fn pinned_placement_ref(convoy: &ConvoyRead) -> Option<&str> {
    let admission = convoy.launch.admission.as_ref()?;
    admission.placement_snapshot.as_deref().or(admission.placement_policy.as_deref())
}

/// Durable source-qualified issue context captured when a convoy is admitted.
/// The reference remains stable if the Project later changes its Issue Source;
/// the snapshot records exactly what the crew was asked to act on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvoyIssue {
    pub reference: IssueRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_ref: Option<RepositoryKey>,
    pub snapshot: IssueSnapshot,
}

impl ConvoyIssue {
    /// Tracker labels are hints: only valid ad-hoc needs affect placement.
    /// Derive warnings from the frozen snapshot so explain retains admission evidence.
    pub fn placement_needs(&self) -> (BTreeSet<crate::CapabilityNeed>, Vec<String>) {
        let mut needs = BTreeSet::new();
        let mut warnings = Vec::new();
        for label in &self.snapshot.labels {
            if let Some(value) = label.strip_prefix("needs:") {
                match crate::CapabilityNeed::parse_ad_hoc(value) {
                    Ok(need) => {
                        needs.insert(need);
                    }
                    Err(error) => warnings.push(format!(
                        "issue {} / {}#{}: skipped label `{label}`: {error}",
                        self.reference.source.service, self.reference.source.scope, self.reference.id
                    )),
                }
            }
        }
        (needs, warnings)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredSubject {
    pub subject: Subject,
    pub relationship: Relationship,
    /// Admission snapshot retained for carried-issue briefs and older readers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<ConvoyIssue>,
    /// Admission title and repository binding retained for adopted PR briefs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_request: Option<BoundChangeRequest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectDiscoverySource {
    Branch,
    Claim,
    Relay,
    Operator,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubjectDiscovery {
    pub source: SubjectDiscoverySource,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredSubject {
    pub subject: Subject,
    pub relationship: Relationship,
    pub sources: Vec<SubjectDiscovery>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueSnapshot {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    pub state: IssueState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    pub as_of: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct BoundChangeRequest {
    pub id: String,
    pub repository_ref: RepositoryKey,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct ConvoyRepositorySpec {
    pub url: String,
    pub repo_ref: RepositoryKey,
    pub source_ref: String,
    pub target_ref: String,
    pub workspace_slug: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subpaths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InputValue {
    // Keep inputs untagged so today's plain strings serialize naturally while leaving room
    // for future structured input sources without changing the field shape.
    String(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LeafMaker {
    Observed {
        refresher: String,
        external_party: String,
    },
    Actor {
        vessel: String,
        role: String,
    },
    Supervisor {
        convoy: String,
        vessel: String,
        role: String,
    },
    /// An absent name identifies the resource carrying this condition.
    Controller {
        resource_kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        retry: crate::ControllerRetry,
        #[serde(default)]
        ceiling: crate::RetryCeiling,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
#[serde(rename_all = "snake_case")]
pub enum StallEvidenceSource {
    Screen,
    Hook,
    Observation,
    Session,
    LeafEngine,
    Crew,
}

/// Machine-readable cause for controller-owned waits. Previous-generation
/// stored conditions omit it and remain decodable (ADR 0047).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
#[serde(rename_all = "snake_case")]
pub enum StallCause {
    Capacity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct StallSupervisor {
    pub convoy: String,
    pub vessel: String,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct StallNudge {
    pub at: DateTime<Utc>,
    pub row: Leaf,
}

/// Durable supervision accounting for one actor row and its unmet leaves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, HeapBytes)]
pub struct NudgeObligation {
    pub maker: LeafMaker,
    pub leaves: Vec<Leaf>,
    #[builder(default)]
    pub history: Vec<StallNudge>,
    #[builder(default)]
    pub progress: BTreeMap<String, String>,
    // Stored-data compatibility: defaults may be removed one fleet roll later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_after: Option<DateTime<Utc>>,
    pub message_id: Option<String>,
    pub delivered_message_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct StalledCondition {
    pub leaves: Vec<Leaf>,
    pub maker: Option<LeafMaker>,
    pub evidence: String,
    pub source: StallEvidenceSource,
    /// Remove this decoder default one fleet roll after the field is written everywhere (ADR 0047).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<StallCause>,
    pub began_at: DateTime<Utc>,
    pub rung: StallRung,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervisor: Option<StallSupervisor>,
    /// Canonical receiver-homed escalation identity, available before replication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervision_message: Option<flotilla_protocol::ResourceRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervision_index: Option<usize>,
    #[serde(default)]
    pub supervision_exhausted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<StallReason>,
    /// Remove this decoder default one fleet roll after the field is written everywhere (ADR 0047).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_disposition: Option<StallProposedDisposition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nudge_history: Vec<StallNudge>,
}

impl StalledCondition {
    /// The seat `(work, role)` the stall is about: the first crew phase among its leaves.
    pub fn seat(&self) -> Option<(&str, &str)> {
        leaves_seat(&self.leaves)
    }

    /// Whether its seat's agent was observed to wait for a person at a prompt, which only an answer
    /// there ends (#6051).
    pub fn at_prompt(&self) -> bool {
        self.source != StallEvidenceSource::Crew && stall_evidence::asked(&self.evidence).is_some()
    }

    /// Whether any of its leaves is seat `(work, role)`'s crew phase.
    pub fn names_seat(&self, work: &str, role: &str) -> bool {
        self.leaves.iter().any(|leaf| {
            matches!(&leaf.address, LeafAddress::Work { work: named, .. } if named == work)
                && leaf.field_path.strip_prefix(".crew.").and_then(|path| path.strip_suffix(".phase")) == Some(role)
        })
    }
}

/// The seat `(work, role)` a stall judged from `leaves` is about: the first crew phase among
/// them. Inferred leaves, such as a work's own phase, may come before it.
pub fn leaves_seat(leaves: &[Leaf]) -> Option<(&str, &str)> {
    leaves.iter().find_map(|leaf| {
        let LeafAddress::Work { work, .. } = &leaf.address else { return None };
        let role = leaf.field_path.strip_prefix(".crew.")?.strip_suffix(".phase")?;
        Some((work.as_str(), role))
    })
}

/// A launch's open stalls: at most one about each seat, and one about no seat (a cause no crew
/// owns, such as capacity or an unable observer). Each climbs its own supervision ladder, so one
/// seat's stall never replaces another's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
#[serde(transparent)]
pub struct Stalls(Vec<StalledCondition>);

impl Stalls {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, StalledCondition> {
        self.0.iter()
    }

    /// The stall about `seat`; about no seat for `None`.
    pub fn about(&self, seat: Option<(&str, &str)>) -> Option<&StalledCondition> {
        self.0.iter().find(|stall| stall.seat() == seat)
    }

    /// The stall naming seat `(work, role)` among its leaves.
    pub fn naming(&self, work: &str, role: &str) -> Option<&StalledCondition> {
        self.0.iter().find(|stall| stall.names_seat(work, role))
    }

    /// Notes `condition` in place of the stall about its seat.
    pub fn set(&mut self, condition: StalledCondition) {
        self.0.retain(|stall| stall.seat() != condition.seat());
        self.0.push(condition);
        self.0.sort_by(|left, right| left.seat().cmp(&right.seat()));
    }

    /// Ends the stall about `seat`.
    pub fn end(&mut self, seat: Option<(&str, &str)>) {
        self.0.retain(|stall| stall.seat() != seat);
    }

    pub fn retain(&mut self, keep: impl FnMut(&StalledCondition) -> bool) {
        self.0.retain(keep);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The oldest: what a reader asking whether the launch is stalled at all reads.
    pub fn oldest(&self) -> Option<&StalledCondition> {
        self.0.iter().min_by_key(|stall| stall.began_at)
    }
}

impl FromIterator<StalledCondition> for Stalls {
    fn from_iter<I: IntoIterator<Item = StalledCondition>>(conditions: I) -> Self {
        let mut stalls = Self::default();
        for condition in conditions {
            stalls.set(condition);
        }
        stalls
    }
}

impl<'a> IntoIterator for &'a Stalls {
    type Item = &'a StalledCondition;
    type IntoIter = std::slice::Iter<'a, StalledCondition>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, HeapBytes)]
pub struct TargetMismatch {
    pub repo_ref: RepositoryKey,
    pub change_request_id: String,
    pub declared_target_ref: String,
    pub observed_target_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorkflowSnapshot {
    // Decode snapshots stored before #2719; remove default after one fleet roll.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cascade: Option<Box<crate::ResolvedCascade>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<ExitDeclaration>,
    #[serde(default, skip_serializing_if = "indexmap::IndexMap::is_empty")]
    pub turn_delivery: indexmap::IndexMap<String, TurnDeliveryRule>,
    #[serde(default, skip_serializing_if = "indexmap::IndexMap::is_empty")]
    pub stall_nudges: indexmap::IndexMap<String, crate::StallNudgePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervision: Option<Vec<crate::SupervisionTarget>>,
    pub vessels: Vec<VesselRequirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, HeapBytes)]
pub struct TurnDeliveryStatus {
    /// State-only automatic delivery hold. Remove the decoder default one roll after #2758.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<ConvoyAttention>,
    /// Remove this decoder default one fleet roll after delivery failures are stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<TurnDeliveryFailure>,
    #[serde(default)]
    pub episodes: Vec<TurnDeliveryEpisode>,
}

impl TurnDeliveryStatus {
    /// Retained episodes per source. The episode limit judges only the latest
    /// run at one revision, so older rounds are kept for dedupe and explanation
    /// and then dropped; a convoy with many review rounds stays bounded. It must
    /// hold the leaf engine's longest run (episode limit + 1), which its constructor asserts.
    pub const EPISODE_HISTORY: usize = 32;

    /// Appends a new episode (one per subject revision) and drops the oldest past the bound.
    pub fn record_episode(&mut self, episode: &TurnDeliveryEpisode) {
        if self.episodes.iter().rev().any(|existing| existing.subject_revision == episode.subject_revision) {
            return;
        }
        self.episodes.push(episode.clone());
        let excess = self.episodes.len().saturating_sub(Self::EPISODE_HISTORY);
        self.episodes.drain(..excess);
    }

    /// The source's standing hold.
    pub fn held(&self) -> Option<ConvoyAttention> {
        self.hold.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
#[serde(rename_all = "kebab-case")]
pub enum TurnDeliveryFailureKind {
    Permanent,
    Transient,
}

/// A parked permanent failure or a transient retry with a durable deadline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, HeapBytes)]
pub struct TurnDeliveryFailure {
    pub reason: String,
    pub failed_at: DateTime<Utc>,
    pub kind: TurnDeliveryFailureKind,
    pub attempts: u32,
    pub retry_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, HeapBytes)]
pub struct TurnDeliveryEpisode {
    pub subject_revision: String,
    pub evidence_at: DateTime<Utc>,
    pub judged_claim_at: DateTime<Utc>,
    pub outcome: TurnDeliveryOutcome,
    /// Whether the turn asked its target to act: its rule's [`owes`](crate::TurnDeliveryRule::owes)
    /// as it fired (run 4). A turn that only informed (checks passed) leaves a seat that has
    /// submitted every promise owing nothing. Episodes recorded without it asked to act.
    #[serde(default = "asked_to_act")]
    #[builder(default = true)]
    pub owes: bool,
}

/// An episode recorded before [`TurnDeliveryEpisode::owes`] asked its target to act.
fn asked_to_act() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TurnDeliveryOutcome {
    /// Producer admission evidence only. The referenced receiver-homed Message
    /// owns delivery status, retries and attention; this is a workflow latch.
    MessageAccepted {
        /// False for duplicate/suppressed admissions: record the latch without
        /// opening another workflow turn. This variant first ships with Message.
        new_turn: bool,
        message: flotilla_protocol::ResourceRef,
        rung: TurnDeliveryRung,
        accepted_at: DateTime<Utc>,
    },
    /// Accepted into the terminal FIFO; no agent turn has been confirmed yet.
    Queued {
        rung: TurnDeliveryRung,
        queued_at: DateTime<Utc>,
        vessel: String,
        role: String,
        message_id: String,
        blocking_reason: String,
    },
    Delivered {
        rung: TurnDeliveryRung,
        delivered_at: DateTime<Utc>,
    },
    Refused {
        reason: String,
        refused_at: DateTime<Utc>,
        hold_executed: bool,
    },
}

/// One terminal receipt/readiness observation, applied with its convoy peers in one write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedTurnObservation {
    pub source: String,
    pub subject_revision: String,
    pub confirmed: bool,
    pub blocking_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, HeapBytes)]
pub struct ConvoyAttention {
    pub source: String,
    pub reason: String,
    pub raised_at: DateTime<Utc>,
}

impl TurnDeliveryOutcome {
    /// Allow startup, readiness observation and replica propagation before asking a supervisor.
    pub const QUEUED_BOUND: chrono::Duration = chrono::Duration::minutes(5);
}

impl ConvoyAttention {
    pub const QUEUED_TURN_SOURCE: &'static str = "queued-turn-delivery";
    pub const MISSING_TURN_HOOK_SOURCE: &'static str = "missing-turn-hook";
    pub const LAUNCH_PROGRESS_SOURCE: &'static str = "launch-progress";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ConvoyPhase {
    #[default]
    Pending,
    Active,
    Interrupted,
    Landing,
    Landed,
    Failed,
    Abandoned,
    /// Ended, where how it ended is not held here: a retired launch restored without its end's
    /// log entry.
    Ended,
}

impl ConvoyPhase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Landed | Self::Failed | Self::Abandoned | Self::Ended)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct WorkState {
    pub phase: WorkPhase,
    /// Authority responsible for settling this work at the roll-up level.
    #[builder(default)]
    #[serde(default, skip_serializing_if = "WorkCompletionAuthority::is_crew_rollup")]
    pub completion_authority: WorkCompletionAuthority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    // Retired with the vessel's move onto the engine (#3108): `provisioning_retry`, now the
    // vessel requester's replacement backoff. Retired unwritten: `placement`. Earlier records
    // carrying either decode and drop it.
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkPhase {
    Pending,
    Ready,
    Launching,
    Running,
    Stalled,
    Interrupted,
    Complete,
    Failed,
    Cancelled,
    Abandoned,
}

impl WorkPhase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Complete | Self::Failed | Self::Cancelled | Self::Abandoned)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WorkCompletionAuthority {
    #[default]
    CrewRollup,
    HumanOverride,
    Promises,
    Principal(PrincipalRef),
    Unattributed,
}

impl WorkCompletionAuthority {
    fn is_crew_rollup(&self) -> bool {
        *self == Self::CrewRollup
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct CrewWorkState {
    /// A task was handed to this role after launch. Launch alone leaves a
    /// claim-less standing role available, even though its phase is Working.
    /// ADR 0047: remove this decoder default one fleet roll after deployment.
    #[builder(default)]
    #[serde(default)]
    pub task_assigned: bool,
    /// Workflow continuation awaiting a turn boundary; payload and delivery
    /// remain in Message. Remove the decoder default after one fleet roll.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_follow_up: Option<flotilla_protocol::ResourceRef>,
    pub phase: CrewWorkPhase,
    /// Authority for this role's terminal state, including promise settlement
    /// and convoy abandonment. Defaults to crew rollup, matching vessel work. Keep this default while
    /// serialization omits CrewRollup; it also decodes prior records (ADR 0047).
    #[builder(default)]
    #[serde(default, skip_serializing_if = "WorkCompletionAuthority::is_crew_rollup")]
    pub completion_authority: WorkCompletionAuthority,
    /// A resumed stalled crew is in grace until its new brief is delivered and
    /// a later idle observation ends that turn. The default decodes prior
    /// stored statuses; remove it one fleet roll after this change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_at: Option<DateTime<Utc>>,
    /// ID of the operator brief that opened this turn. Older stored statuses
    /// omit it; remove the compatibility default one roll after deployment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_brief_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// A stalled seat's declared reason and proposed disposition as its stall record carries them
    /// to every home (#3108); none where no crew declared the stall. Where the home notes the stall
    /// itself, its condition holds them. Remove the decoder defaults one fleet roll after this
    /// change (ADR 0047).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_reason: Option<StallReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_proposed_disposition: Option<StallProposedDisposition>,
    /// Optional pointer to the PR projection of the claim's decision ledger.
    /// The crew's convoy-bound decision-ledger artifact satisfies the ledger expectation;
    /// this pointer is additional evidence and is absent for PR-less claims.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_ledger_ref: Option<String>,
}

/// Machine-readable remedies, independent of the human-facing expectation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CrewCompletionRefusalCause {
    ConflictingChangeRequest { service: String, scope: String, number: u64 },
    MissingChangeRequestObservation { service: String, scope: String, number: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CrewWorkPhase {
    #[default]
    Pending,
    Working,
    Interrupted,
    Stalled,
    Done,
    HandedBack,
    Failed,
    /// The launch ended before the seat finished: derived by the engine's view from the end, with
    /// the end's reason or disposition as its message. Nothing stores it.
    Ended,
}

impl CrewWorkPhase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::HandedBack | Self::Failed | Self::Ended)
    }

    /// Whether a crew member of a live convoy can be sent a message: its work began, and it neither
    /// failed nor handed it back.
    pub fn takes_messages(self) -> bool {
        matches!(self, Self::Working | Self::Interrupted | Self::Stalled | Self::Done)
    }
}

/// Whether resume is ordinary information or an explicit request for new work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeIntent {
    Reminder,
    Reopen,
    /// New work from a turn that is not guidance, such as a peer's handoff: it reopens the
    /// seat as [`Self::Reopen`] does, but the seat's stall stays. Only a supervisor's or the
    /// operator's guidance, or the stalled crew's own progress, ends a stall.
    Turn,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn linked(subject: &Subject, relationship: Relationship) -> DiscoveredSubject {
        let source = SubjectDiscovery { source: SubjectDiscoverySource::Claim, at: crate::clock::fixed() };
        DiscoveredSubject { subject: subject.clone(), relationship, sources: vec![source] }
    }

    // Glue: web roots are normalized consistently across configured Forge
    // and resolved Repository inputs. This pinned SSH installation makes the
    // transport URL's canonical root different from the public web root, so
    // using URL fallback instead of the resolved service_url cannot pass.
    #[test]
    fn convoy_reference_context_normalizes_and_reuses_public_web_root() {
        let forge = crate::ForgeSpec {
            forge_id: "lab".into(),
            kind: crate::ForgeKind::Forgejo,
            hosts: BTreeSet::from(["transport.example".into()]),
            https_url: "https://forge.example/install/".into(),
            git_ssh_host: "transport.example".into(),
        };
        let resolved = crate::RepositorySpec::remote("https://forge.example/install/team/repo")
            .expect("repository")
            .on_forge(&forge)
            .expect("forge repository");
        let snapshot = ConvoyRepositorySpec::builder()
            .repo_ref(resolved.key())
            .url("git@transport.example:install/team/repo.git".into())
            .source_ref("main".into())
            .target_ref("main".into())
            .workspace_slug("repo".into())
            .subpaths(Vec::new())
            .build();
        let configured =
            convoy_reference_context(std::slice::from_ref(&snapshot), None, None, std::slice::from_ref(&forge), |_| Some(&resolved));
        let from_repository = convoy_reference_context(std::slice::from_ref(&snapshot), None, None, &[], |_| Some(&resolved));
        // Stored records may predate constructor normalization. Both sources
        // must still yield the same normalized public root for those records.
        let simple_forge = crate::ForgeSpec { https_url: "https://forge.example/".into(), ..forge.clone() };
        let simple = crate::RepositorySpec::remote("https://forge.example/team/repo")
            .expect("repository")
            .on_forge(&simple_forge)
            .expect("forge repository");
        let mut stored = serde_json::to_value(&simple).expect("serialized repository");
        stored["forge"]["service_url"] = serde_json::json!("https://forge.example/");
        let legacy = serde_json::from_value::<crate::RepositorySpec>(stored).expect("legacy repository");
        let mut simple_snapshot = snapshot.clone();
        simple_snapshot.url = "git@transport.example:team/repo.git".into();
        let simple_configured =
            convoy_reference_context(std::slice::from_ref(&simple_snapshot), None, None, std::slice::from_ref(&simple_forge), |_| {
                Some(&simple)
            });
        let from_legacy = convoy_reference_context(std::slice::from_ref(&simple_snapshot), None, None, &[], |_| Some(&legacy));
        assert_eq!(simple_configured.repositories, from_legacy.repositories);
        assert_eq!(from_legacy.repositories[0].web_base, "https://forge.example");
        assert_eq!(configured.repositories.len(), 1);
        assert_eq!(configured.repositories, from_repository.repositories);
        assert_eq!(configured.repositories[0].web_base, "https://forge.example/install");
        let subject = configured.parse("https://forge.example/install/team/repo/pulls/7").expect("public PR URL");
        assert_eq!(subject.url(&from_repository).as_deref(), Some("https://forge.example/install/team/repo/pulls/7"));
    }

    // #2202: every caller builds the same source, alias, and URL context
    // whether it has a resolved Repository or only the admitted URL and Forge.
    #[hegel::test]
    fn convoy_reference_context_agrees_across_inputs(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Span GitHub and a named Forgejo installation, HTTPS/SSH aliases,
        // project aliases/default names, empty lists, duplicates and invalid URLs.
        let custom_forge = tc.draw(gs::booleans());
        let ssh = tc.draw(gs::booleans());
        let project_alias = tc.draw(gs::booleans());
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
        let invalid = tc.draw(gs::booleans());
        let forge = crate::ForgeSpec {
            forge_id: if custom_forge { "lab" } else { "github.com" }.into(),
            kind: if custom_forge { crate::ForgeKind::Forgejo } else { crate::ForgeKind::Github },
            hosts: BTreeSet::from(["git-alias.example".into()]),
            https_url: if custom_forge { "https://forge.example/install" } else { "https://github.com" }.into(),
            git_ssh_host: "git-alias.example".into(),
        };
        let url = if ssh { "git@git-alias.example:team/repo.git".to_string() } else { format!("{}/team/repo", forge.https_url) };
        // For an installation prefix, the SSH path includes that prefix too.
        let url = if ssh && custom_forge { "git@git-alias.example:install/team/repo.git".into() } else { url };
        let resolved = crate::RepositorySpec::remote(format!("{}/team/repo", forge.https_url))
            .expect("repository")
            .on_forge(&forge)
            .expect("forge repository");
        let snapshot = ConvoyRepositorySpec {
            repo_ref: resolved.key(),
            url,
            source_ref: "main".into(),
            target_ref: "main".into(),
            workspace_slug: "repo".into(),
            subpaths: Vec::new(),
        };
        let project = crate::ProjectSpec::builder()
            .display_name("Project".into())
            .default_workflow_ref("workflow".into())
            .repositories(vec![crate::ProjectRepositorySpec::builder()
                .repo(resolved.key())
                .maybe_alias(project_alias.then(|| "code".into()))
                .build()])
            .build();
        let mut snapshots = vec![snapshot; count];
        if invalid {
            snapshots.push(ConvoyRepositorySpec {
                repo_ref: RepositoryKey("invalid".into()),
                url: "invalid".into(),
                source_ref: "main".into(),
                target_ref: "main".into(),
                workspace_slug: "invalid".into(),
                subpaths: Vec::new(),
            });
        }
        let inferred = convoy_reference_context(&snapshots, Some("project"), Some(&project), std::slice::from_ref(&forge), |_| None);
        let from_records =
            convoy_reference_context(&snapshots, Some("project"), Some(&project), &[], |key| (*key == resolved.key()).then_some(&resolved));
        assert_eq!(inferred.repositories, from_records.repositories);
        assert_eq!(inferred.repositories.len(), count);
        for alias in &inferred.repositories {
            assert_eq!(alias.alias, if project_alias { "code" } else { "repo" });
            assert_eq!(alias.source.service, forge.forge_id);
            assert_eq!(alias.source.scope, "team/repo");
            assert_eq!(alias.web_base, forge.https_url);
            let url = format!("{}/team/repo/{}/7", forge.https_url, if custom_forge { "pulls" } else { "pull" });
            let subject = inferred.parse(&url).expect("parse forge PR");
            assert_eq!(subject.url(&inferred), Some(url));
        }
    }

    // A host-spelled subject whose Forge is undeclared (or was removed) has no
    // address and cannot be observed (ADR 0066 §3). It must not hide the
    // convoy's other subjects: its leaves are skipped and it is reported. A
    // convoy whose subjects all fail to resolve is an error, not "no change
    // request", so optional completion and discovery do not treat it as absent.
    #[test]
    fn an_unresolvable_change_request_subject_has_no_leaf_and_is_listed_unaddressed() {
        let request = |service: &str, scope: &str, id: &str| Subject {
            kind: flotilla_protocol::SubjectKind::ChangeRequest,
            source: flotilla_protocol::IssueSource { service: service.into(), scope: scope.into() },
            id: id.into(),
        };
        let resolvable = request("github.com", "flotilla-org/flotilla", "2372");
        let undeclared = request("forgejo.lab.example", "team/repo", "3");
        let convoy_with = |subjects: &[&Subject]| {
            let mut convoy = crate::convoy_reads::sample("mixed#1", crate::convoy_reads::sample_workflow(&["coder"]));
            convoy.launch.subjects = subjects.iter().map(|subject| linked(subject, Relationship::Produces)).collect();
            convoy
        };

        let mixed = convoy_with(&[&undeclared, &resolvable]);
        let leaves = expected_change_request_leaves(&mixed, &[]).expect("resolvable subject yields leaves");
        let expected = crate::address::leaf_for(&crate::address::subject_address(&resolvable, &[]).expect("address")).expect("leaf");
        assert_eq!(leaves.len(), 2, "merged and closed for the one resolvable subject");
        assert!(leaves.iter().all(|leaf| leaf.address == expected));
        let unaddressed = unaddressed_change_requests(&mixed, &[]).expect("subjects");
        assert_eq!(unaddressed.iter().map(|unresolved| &unresolved.subject).collect::<Vec<_>>(), [&undeclared]);

        let only_undeclared = convoy_with(&[&undeclared]);
        assert!(expected_change_request_leaves(&only_undeclared, &[]).is_err(), "no resolvable subject is not an empty set");
        assert_eq!(unaddressed_change_requests(&only_undeclared, &[]).expect("subjects").len(), 1);
    }

    #[test]
    fn settlement_uses_every_active_change_request_subject() {
        let request = |scope: &str, id: &str| Subject {
            kind: flotilla_protocol::SubjectKind::ChangeRequest,
            source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: scope.into() },
            id: id.into(),
        };
        let first = request("flotilla-org/flotilla", "2372");
        let followup = request("flotilla-org/flotilla", "2394");
        let other_repo = request("flotilla-org/cleat", "281");
        let superseded = request("flotilla-org/flotilla", "2339");
        let mut convoy = crate::convoy_reads::sample("multi-cr#1", crate::convoy_reads::sample_workflow(&["coder"]));
        convoy.launch.subjects =
            [&first, &followup, &other_repo, &superseded].into_iter().map(|subject| linked(subject, Relationship::Produces)).collect();
        convoy.launch.subjects.push(linked(&superseded, Relationship::Supersedes));
        let addresses =
            expected_change_request_leaves(&convoy, &[]).expect("subject leaves").into_iter().map(|leaf| leaf.address).collect::<Vec<_>>();
        assert_eq!(addresses.len(), 6);
        for subject in [&first, &followup, &other_repo] {
            let address = crate::address::subject_address(subject, &[]).expect("subject address");
            assert!(addresses.contains(&crate::address::leaf_for(&address).expect("subject leaf")));
        }
        assert!(subject_relationship_conflicts(&convoy).is_empty(), "plural production is normal");
        let mut adopted = convoy.clone();
        adopted.launch.admission_mut().expect("started").subjects.push(DeclaredSubject {
            subject: first.clone(),
            relationship: Relationship::Adopts,
            issue: None,
            change_request: None,
        });
        assert!(subject_relationship_conflicts(&adopted).is_empty(), "declared adoption permits production");
        let mut conflicting = convoy.clone();
        conflicting.launch.subjects.push(linked(&first, Relationship::Adopts));
        assert_eq!(subject_relationship_conflicts(&conflicting), vec![first]);
    }

    // ADR 0047: previous-generation specs carry no dispatch promises and still
    // decode; empty sets stay unwritten, and frozen promises round-trip.
    #[test]
    fn dispatch_promises_are_an_additive_spec_field() {
        let old = serde_json::json!({"workflow_ref": "implement-review", "project_ref": "flotilla", "role": "api", "instruction": "Split the API"});
        let spec: ConvoySpec = serde_json::from_value(old.clone()).expect("previous-generation spec decodes");
        assert!(spec.promises.is_empty());
        assert_eq!(serde_json::to_value(&spec).expect("write").get("promises"), None);
        let promised = ConvoySpec {
            promises: vec![promises::DispatchPromise {
                label: "api-split".into(),
                kind: promises::PromiseKind::Pr,
                vessel: "work".into(),
                role: "coder".into(),
            }],
            ..spec
        };
        let written = serde_json::to_value(&promised).expect("write promises");
        assert_eq!(written["promises"], serde_json::json!([{"label": "api-split", "kind": "pr", "vessel": "work", "role": "coder"}]));
        assert_eq!(serde_json::from_value::<ConvoySpec>(written).expect("read promises"), promised);
    }

    fn episode(revision: &str, outcome: TurnDeliveryOutcome) -> TurnDeliveryEpisode {
        let at = DateTime::<Utc>::UNIX_EPOCH;
        TurnDeliveryEpisode::builder().subject_revision(revision.into()).evidence_at(at).judged_claim_at(at).outcome(outcome).build()
    }

    // Review rounds no longer latch, so episode history is bounded by count:
    // the newest rounds survive and a repeated revision is still one episode.
    #[test]
    fn episode_history_keeps_the_newest_rounds() {
        let at = DateTime::<Utc>::UNIX_EPOCH;
        let accepted = || TurnDeliveryOutcome::MessageAccepted {
            new_turn: true,
            message: flotilla_protocol::ResourceRef::new("flotilla.work/v1", "Message", "flotilla", "turn"),
            rung: TurnDeliveryRung::WarmSession,
            accepted_at: at,
        };
        let mut delivery = TurnDeliveryStatus::default();
        let rounds = TurnDeliveryStatus::EPISODE_HISTORY + 5;
        for round in 0..rounds {
            delivery.record_episode(&episode(&format!("head-{round}"), accepted()));
            delivery.record_episode(&episode(&format!("head-{round}"), accepted()));
        }
        assert_eq!(delivery.episodes.len(), TurnDeliveryStatus::EPISODE_HISTORY);
        assert_eq!(delivery.episodes.first().expect("oldest").subject_revision, "head-5");
        assert_eq!(delivery.episodes.last().expect("newest").subject_revision, format!("head-{}", rounds - 1));
    }
}

#[cfg(test)]
mod issue_placement_label_tests {
    use super::*;

    // #3645: labels that cannot be ad-hoc needs never change placement; valid
    // needs still compose. Duplicates deduplicate needs, not skipped-label evidence.
    #[hegel::test]
    fn issue_labels_partition_into_needs_and_warnings(tc: hegel::TestCase) {
        // Cover empty and repeated input, all reported triage labels, an empty
        // suffix, and the workflow-only matrix placeholder.
        let invalid = ["multi-host", "live-repro", "quiet-window", "owner-machine", "macos", "cloud-credentials", "", "platform:$matrix"];
        let invalid = invalid[tc.draw(hegel::generators::integers::<usize>().min_value(0).max_value(invalid.len() - 1))];
        let copies = tc.draw(hegel::generators::integers::<usize>().min_value(0).max_value(3));
        let valid = tc.draw(hegel::generators::booleans());
        let mut labels = vec![format!("needs:{invalid}"); copies];
        labels.push("bug".into());
        if valid {
            labels.extend(["needs:platform:windows".into(), "needs:platform:windows".into()]);
        }
        let issue = ConvoyIssue {
            reference: IssueRef {
                source: flotilla_protocol::IssueSource { service: "https://github.com".into(), scope: "flotilla-org/flotilla".into() },
                id: "3397".into(),
            },
            repository_ref: None,
            snapshot: IssueSnapshot { title: "Example".into(), body: None, state: IssueState::Open, labels, as_of: crate::clock::fixed() },
        };
        let (needs, warnings) = issue.placement_needs();
        let expected = if valid { BTreeSet::from([crate::CapabilityNeed::Platform("windows".into())]) } else { BTreeSet::new() };
        assert_eq!(needs, expected);
        assert_eq!(warnings.len(), copies);
        for warning in &warnings {
            assert!(warning.contains("https://github.com / flotilla-org/flotilla#3397"), "{warning}");
            assert!(warning.contains(&format!("skipped label `needs:{invalid}`")), "{warning}");
            assert!(warning.contains(&crate::CapabilityNeed::parse_ad_hoc(invalid).unwrap_err()), "{warning}");
        }
        // Existing frozen issue data is sufficient to reproduce explain warnings.
        let frozen: ConvoyIssue = serde_json::from_value(serde_json::to_value(&issue).unwrap()).unwrap();
        assert_eq!(frozen.placement_needs(), (needs, warnings));
        assert!(crate::CapabilityNeed::parse_ad_hoc(invalid).is_err());
    }
}
