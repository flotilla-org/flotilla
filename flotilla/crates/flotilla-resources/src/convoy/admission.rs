//! The admission document an engine Convoy carries (#3108): everything admission froze about a
//! convoy that no engine column or record holds. The engine machine stores it as opaque
//! canonical CBOR bytes and never reads it; this type owns the one encoding, so admission writes
//! only through [`AdmissionDocument::encode`] and readers only through
//! [`AdmissionDocument::decode`].
//!
//! It is stored data: each generation must decode what the previous one wrote (ADR 0047). The
//! pinned sample in `fixtures/admission-document-v1.cbor` holds that; add a decoder shim when
//! it fails, never regenerate it to make a change pass.

use std::collections::BTreeMap;

use flotilla_protocol::{CanonicalHostId, ConvoyNaming, PlacementDecision, Subject};
use serde::{Deserialize, Serialize};

use super::{
    BoundChangeRequest, ConvoyIssue, ConvoyRepositorySpec, ConvoySpec, DeclaredSubject, InputValue, VesselPlacementPin, WorkflowSnapshot,
};
use crate::{convoy_records::WorkPlacement, ObservedCheckoutSpec, RepositoryKey, StandingAdmission};

/// What admission froze about one convoy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmissionDocument {
    /// The workflow as admitted: crew, vessels, turn-delivery and supervision rules.
    pub workflow_snapshot: WorkflowSnapshot,
    /// Where admission placed the convoy's vessels, when it pinned them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_decision: Option<PlacementDecision>,
    /// The FulfilmentKind admission placed vessels by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_policy: Option<String>,
    /// The role it was admitted for: a standing convoy's role is `standing`'s.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    /// The standing role and configuration a standing convoy's crew was started with.
    #[serde(default, rename = "ensure_admission", skip_serializing_if = "Option::is_none")]
    pub standing: Option<StandingAdmission>,
    /// How the convoy's name was chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming: Option<ConvoyNaming>,
    /// The person who asked for a launch an earlier build admitted. Shim
    /// `admission-dispatching-principal`: read and never written, as a record says who made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatching_principal_ref: Option<EarlierDispatcher>,
    /// The repository continued at admission; the others start fresh branches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<RepositoryKey>,
    /// The inputs the workflow was interpolated with.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, InputValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<ConvoyRepositorySpec>,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub adopted_checkout_refs: BTreeMap<RepositoryKey, String>,
    /// The declared subjects, carried issues and a bound change request among them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subjects: Vec<DeclaredSubject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    /// The prepared WorkflowTemplate snapshot admission pinned, for readers of the whole template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_template: Option<String>,
    /// The prepared FulfilmentKind snapshot admission placed the convoy by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_snapshot: Option<String>,
    /// Each vessel's composed-image placement, when its vessels resolve to different images.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vessel_placements: BTreeMap<String, VesselPlacementPin>,
    /// Whether admission wrote its crews' brief artifacts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub brief_artifacts: bool,
    /// The checkout it adopts, as admission found it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_checkout: Option<ObservedCheckoutSpec>,
    /// The provenance admission recorded with it, as annotations.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provenance: BTreeMap<String, String>,
    // `admitted_from` (the old record a launch was admitted from) is retired: a launch is named
    // before admission writes anything, so nothing maps an old record to it. Unknown keys are
    // dropped on decode, which accepts documents that carry it; nothing to remove one roll on.
}

/// A person as an earlier build's document names them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlierDispatcher {
    pub namespace: String,
    pub name: String,
}

impl AdmissionDocument {
    /// The document of launch `name`, asked for as `spec`, over the `workflow` frozen for it. What
    /// admission decides or writes for the launch beside those is absent. A convoy asked for with
    /// no role is known by its name.
    pub fn of(name: &str, spec: &ConvoySpec, workflow: WorkflowSnapshot) -> Self {
        Self {
            workflow_snapshot: workflow,
            placement_decision: None,
            placement_policy: spec.placement_policy.clone(),
            role: if spec.role.is_empty() { name.to_owned() } else { spec.role.clone() },
            standing: None,
            naming: None,
            dispatching_principal_ref: None,
            continuation: spec.continuation.clone(),
            inputs: spec.inputs.clone(),
            repositories: spec.repositories.clone(),
            r#ref: spec.r#ref.clone(),
            adopted_checkout_refs: spec.adopted_checkout_refs.clone(),
            subjects: spec.subjects.clone(),
            instruction: spec.instruction.clone(),
            workflow_template: None,
            placement_snapshot: None,
            vessel_placements: BTreeMap::new(),
            brief_artifacts: false,
            adopted_checkout: None,
            provenance: BTreeMap::new(),
        }
    }

    /// The issues admission carried, as its declared subjects record them.
    pub fn issues(&self) -> impl Iterator<Item = &ConvoyIssue> {
        self.subjects.iter().filter_map(|entry| entry.issue.as_ref())
    }

    /// The change request admission bound explicitly, as its declared subject records it.
    pub fn change_request(&self) -> Option<&BoundChangeRequest> {
        self.subjects.iter().find_map(|entry| entry.change_request.as_ref())
    }

    /// Its repository, when it has exactly one: the only unambiguous source for one `vcs.repo`
    /// grouping fact.
    pub fn sole_repository(&self) -> Option<&ConvoyRepositorySpec> {
        match self.repositories.as_slice() {
            [repository] => Some(repository),
            _ => None,
        }
    }
}

/// What an admission document says of the standing role its convoy is a run of. The rest is passed
/// over.
#[derive(Deserialize)]
struct Standing {
    #[serde(default)]
    ensure_admission: Option<StandingRole>,
}

#[derive(Deserialize)]
struct StandingRole {
    role: String,
}

/// The role admission `document` says its convoy was admitted for: the standing role it is a run of,
/// where it is one's. `None` when it does not decode.
pub fn admitted_role(document: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Admitted {
        role: String,
        #[serde(default)]
        ensure_admission: Option<StandingRole>,
    }
    let read: Admitted = flotilla_cbor::from_slice(document, &flotilla_cbor::DEFAULT_LIMITS).ok()?;
    Some(read.ensure_admission.map_or(read.role, |standing| standing.role))
}

/// The subjects admission `document` declared, in its order: the issues the convoy was started on, and
/// a change request it continues or adopts. `None` when it does not decode. Nothing else of the
/// document is kept.
pub fn admitted_subjects(document: &[u8]) -> Option<Vec<Subject>> {
    #[derive(Deserialize)]
    struct Admitted {
        #[serde(default)]
        subjects: Vec<Declared>,
    }
    #[derive(Deserialize)]
    struct Declared {
        subject: Subject,
    }
    let read: Admitted = flotilla_cbor::from_slice(document, &flotilla_cbor::DEFAULT_LIMITS).ok()?;
    Some(read.subjects.into_iter().map(|declared| declared.subject).collect())
}

/// Each work of the workflow admission `document` froze and the canonical host it is placed on: its
/// own pin's, else the convoy's. `None` when it does not decode. Nothing else of the document is
/// kept.
pub fn admitted_works(document: &[u8]) -> Option<Vec<WorkPlacement>> {
    #[derive(Deserialize)]
    struct Admitted {
        workflow_snapshot: Works,
        #[serde(default)]
        placement_decision: Option<Decision>,
        #[serde(default)]
        vessel_placements: BTreeMap<String, Pin>,
    }
    #[derive(Deserialize)]
    struct Works {
        #[serde(default)]
        vessels: Vec<Work>,
    }
    #[derive(Deserialize)]
    struct Work {
        name: String,
    }
    #[derive(Deserialize)]
    struct Pin {
        decision: Decision,
    }
    #[derive(Deserialize)]
    struct Decision {
        target_host: Target,
    }
    #[derive(Deserialize)]
    struct Target {
        #[serde(rename = "ref")]
        reference: CanonicalHostId,
    }
    let mut read: Admitted = flotilla_cbor::from_slice(document, &flotilla_cbor::DEFAULT_LIMITS).ok()?;
    let convoy = read.placement_decision.map(|decision| decision.target_host.reference);
    let works = read.workflow_snapshot.vessels.into_iter().map(|work| WorkPlacement {
        host: read.vessel_placements.remove(&work.name).map(|pin| pin.decision.target_host.reference).or_else(|| convoy.clone()),
        name: work.name,
    });
    Some(works.collect())
}

impl AdmissionDocument {
    /// Whether `stored`, an admission document or bytes holding one, may be a standing run's: its key
    /// is written as its own bytes, so one without them is not, and need not be decoded.
    pub fn may_name_standing_role(stored: &[u8]) -> bool {
        memchr::memmem::find(stored, b"ensure_admission").is_some()
    }

    /// Reads the standing role from `convoy`'s admission `document`, and nothing else; `None` when it
    /// is no standing role's.
    pub fn standing_role_in(convoy: &str, document: &[u8]) -> Result<Option<String>, AdmissionDocumentError> {
        let read: Standing = flotilla_cbor::from_slice(document, &flotilla_cbor::DEFAULT_LIMITS)
            .map_err(|error| AdmissionDocumentError::Decode { convoy: convoy.to_owned(), reason: error.to_string() })?;
        Ok(read.ensure_admission.map(|standing| standing.role))
    }
}

/// An admission document that could not be encoded, or a convoy whose document does not decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionDocumentError {
    Encode(String),
    /// Never read as an absent document: the convoy's admission is unreadable.
    Decode {
        convoy: String,
        reason: String,
    },
}

impl std::fmt::Display for AdmissionDocumentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdmissionDocumentError::Encode(reason) => write!(f, "admission document has no canonical CBOR form: {reason}"),
            AdmissionDocumentError::Decode { convoy, reason } => write!(f, "convoy {convoy}: admission document does not decode: {reason}"),
        }
    }
}

impl std::error::Error for AdmissionDocumentError {}

impl AdmissionDocument {
    /// The document's canonical CBOR (ADR 0063), as the engine Convoy stores it.
    pub fn encode(&self) -> Result<Vec<u8>, AdmissionDocumentError> {
        flotilla_cbor::to_vec(self, &flotilla_cbor::DEFAULT_LIMITS).map_err(|error| AdmissionDocumentError::Encode(error.to_string()))
    }

    /// Decodes `convoy`'s stored admission document.
    pub fn decode(convoy: &str, bytes: &[u8]) -> Result<AdmissionDocument, AdmissionDocumentError> {
        flotilla_cbor::from_slice(bytes, &flotilla_cbor::DEFAULT_LIMITS)
            .map_err(|error| AdmissionDocumentError::Decode { convoy: convoy.to_owned(), reason: error.to_string() })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use flotilla_protocol::{IssueSource, Relationship, Subject, SubjectKind};

    use super::{AdmissionDocument, AdmissionDocumentError, EarlierDispatcher};
    use crate::{
        convoy::{ConvoyRepositorySpec, DeclaredSubject, InputValue, WorkflowSnapshot},
        workflow_template::single_agent_workflow_spec,
        RepositoryKey,
    };

    const PINNED: &[u8] = include_bytes!("fixtures/admission-document-v1.cbor");

    fn snapshot() -> WorkflowSnapshot {
        let workflow = single_agent_workflow_spec();
        WorkflowSnapshot {
            cascade: None,
            exit: workflow.exit,
            turn_delivery: workflow.turn_delivery,
            vessels: workflow.vessels,
            stall_nudges: workflow.stall_nudges,
            supervision: workflow.supervision,
        }
    }

    fn document() -> AdmissionDocument {
        let repo = RepositoryKey("flotilla".into());
        AdmissionDocument {
            workflow_snapshot: snapshot(),
            placement_decision: None,
            placement_policy: Some("docker-on-kiwi".into()),
            role: String::new(),
            standing: None,
            naming: None,
            dispatching_principal_ref: Some(EarlierDispatcher { namespace: "flotilla".into(), name: "robert".into() }),
            continuation: Some(repo.clone()),
            inputs: BTreeMap::from([("goal".into(), InputValue::String("fix it".into()))]),
            repositories: vec![ConvoyRepositorySpec {
                url: "https://github.com/flotilla-org/flotilla".into(),
                repo_ref: repo.clone(),
                source_ref: "main".into(),
                target_ref: "main".into(),
                workspace_slug: "flotilla".into(),
                subpaths: Vec::new(),
            }],
            r#ref: Some("fix-it".into()),
            adopted_checkout_refs: BTreeMap::from([(repo, "checkout-1".into())]),
            subjects: vec![DeclaredSubject {
                subject: Subject {
                    kind: SubjectKind::Issue,
                    source: IssueSource { service: "github.com".into(), scope: "flotilla-org/flotilla".into() },
                    id: "3108".into(),
                },
                relationship: Relationship::WorksOn,
                issue: None,
                change_request: None,
            }],
            instruction: Some("land it".into()),
            workflow_template: None,
            placement_snapshot: None,
            vessel_placements: BTreeMap::new(),
            brief_artifacts: false,
            adopted_checkout: None,
            provenance: BTreeMap::new(),
        }
    }

    // Behaviour: the encoding is canonical, so a document encodes to the same bytes every time
    // and decodes back to itself.
    #[test]
    fn a_document_round_trips_through_its_canonical_bytes() {
        let document = document();
        let bytes = document.encode().expect("canonical");
        assert_eq!(document.encode().expect("canonical again"), bytes);
        assert_eq!(AdmissionDocument::decode("c", &bytes).expect("decodes"), document);
        let pinned = AdmissionDocument {
            workflow_template: Some("workflow-snapshot-1".into()),
            placement_snapshot: Some("placement-snapshot-1".into()),
            brief_artifacts: true,
            ..document
        };
        assert_eq!(AdmissionDocument::decode("c", &pinned.encode().expect("canonical")).expect("decodes"), pinned);
    }

    // Behaviour (ADR 0047): a document written while launches named the old record they were
    // admitted from still decodes, without it.
    #[test]
    fn a_document_naming_its_old_record_still_decodes() {
        #[derive(serde::Serialize)]
        struct Earlier {
            #[serde(flatten)]
            document: AdmissionDocument,
            admitted_from: String,
        }
        let earlier = Earlier { document: document(), admitted_from: "convoy-1".into() };
        let bytes = flotilla_cbor::to_vec(&earlier, &flotilla_cbor::DEFAULT_LIMITS).expect("encodes");
        assert_eq!(AdmissionDocument::decode("c", &bytes).expect("decodes"), document());
    }

    // Behaviour (#5696): a later build's document names no dispatching principal. It reads with none,
    // and encodes again without one.
    #[test]
    fn a_document_without_its_dispatching_principal_decodes() {
        let later = AdmissionDocument { dispatching_principal_ref: None, ..document() };
        let bytes = later.encode().expect("encodes");
        let fields: serde_json::Value = flotilla_cbor::from_slice(&bytes, &flotilla_cbor::DEFAULT_LIMITS).expect("reads");
        assert!(fields.get("dispatching_principal_ref").is_none(), "{fields}");
        assert_eq!(AdmissionDocument::decode("c", &bytes).expect("decodes"), later);
    }

    // Behaviour (ADR 0047): bytes the first generation wrote still decode to the same document
    // and re-encode unchanged. They predate turn rules' `owes` (run 4): their frozen rules ask
    // the crew to act on every turn, as they did.
    #[test]
    fn the_first_generations_bytes_still_decode() {
        let decoded = AdmissionDocument::decode("c", PINNED).expect("pinned document decodes");
        let mut first = document();
        for rule in first.workflow_snapshot.turn_delivery.values_mut() {
            rule.owes = None;
        }
        assert_eq!(decoded, first);
        assert_eq!(decoded.encode().expect("canonical"), PINNED);
    }

    // Behaviour: a document that does not decode is an error naming the convoy, never an
    // absent document.
    #[test]
    fn an_undecodable_document_names_its_convoy() {
        let error = AdmissionDocument::decode("fleet-c", &[0xff]).expect_err("refused");
        assert!(matches!(&error, AdmissionDocumentError::Decode { convoy, .. } if convoy == "fleet-c"), "{error}");
        assert!(error.to_string().contains("fleet-c"));
    }
}
