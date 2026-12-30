//! Convoy: admitted work that ends when its obligations are met (spec
//! `machines/convoy.qnt`; scenarios `convoy_deliver`, `admission_placement`;
//! ADR 0064 "A convoy ends when its work is delivered", "Records").
//!
//! A convoy owns promises and duties, held by its seats. A promise is
//! `Pending → Submitted → Kept | Retracted`: its owner seat submits durable
//! references, the kind's keeping observation or an attributed verdict keeps
//! it, and retraction follows its source (#3587 spec ruling). A
//! convoy-lifetime duty holds delivery until it is retired. `Deliver` needs
//! nothing open and no lifetime duty holding.
//!
//! The work record is stored as the spec's `records` (seats, and promises
//! with their submissions nested under them) and the state's data (the
//! retired duties), as the layer 3 look-over approved
//! (#3627). Records change only through edges: an effect writes them as
//! [`ConvoyWrite`]s, which the home applies once the log takes the edge and a
//! store log writes as the edge's rows. Promise ids and seat names stay
//! reserved for the convoy's life. A standing role keeps one convoy: a roll or
//! a failure relaunches its crew inside it ([`Relaunch`], #4957), and a roll
//! replaces the workflow, frozen promise kinds and admission document in
//! place, the log keeping each earlier one. The project and priority never
//! change. The admission document is opaque here ([`AdmissionBytes`]): the
//! machine never reads it.
//!
//! A standing role's convoy may open before its crew can be worked out (#5633): it has no seats,
//! duties, workflow or admission document, only the configuration its role wants ([`Want`]).
//! [`Start`] gives it all of them at once, and it delivers nothing before that. Its declaration's
//! later changes wait in `wanted` until a configuration is applied, and `failures` counts its
//! crew's failures in a row ([`CountFailures`]) until one is, or a person has it tried again.
//!
//! Subjects linked after admission (a change request a crew claims, one an
//! operator links, one a relay links) are records: an unlink marks its row
//! and a relink appends another, so the history stays. A seat's Fail verdict
//! is a record on the seat, with its reason. A delivered convoy records its
//! disposition, and an abandoned one its cause: its work failed, or an
//! operator decided.
//!
//! No role name, vessel class or promise kind appears here: a seat's role, a
//! vessel's class and a promise's kind are interned text, and the kinds'
//! rules are the frozen document admission used. The project and a promise's
//! target are addresses (#3392 G1, ADR 0066). Admission reads the project
//! through the recording admission handle and refuses one that does not
//! exist; gates read authorisation and durability through the world, as
//! recorded inputs. A convoy holds no capacity: limits on what a convoy uses
//! and costs come from telemetry, elsewhere.
//!
//! The identifiers placement shares with the convoy ([`ConvoyId`],
//! [`VesselClass`] and [`Priority`]) are defined here once.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use flotilla_address::Template;
use flotilla_schema::{
    adapt::{Adapter, AsColumns, AsOptionalFrozen, AsOptionalInterned},
    Address, Arg, Cell, ColumnOf, Described, Edge as StoredEdge, EdgeError, Freezable, Frozen, IndexQuery, KindSpec, Part, Position,
    Records, RecordsFull, RecordsOf, Rule, State, Stored, Text, Timestamp,
};
use rigging_alloc::held::HeapBytes;
use serde::{Deserialize, Serialize};

use super::agent_session::StartedBy;
use crate::{
    edges, states, Admission, EdgeDef, Ended, Handle, Kind, Machine, MachineDef, RecordWrite, Ref, Resource, Source, StoredWrite, Table,
    Version, WrongState,
};

/// A convoy: a reference to the convoy resource, by its name at its home
/// (#3392 G3). Placement and vessels name convoys homed on other hosts, so the
/// home is part of the reference.
pub type ConvoyId = flotilla_schema::Ref<Resource<Convoy>>;

/// A promise's key within one convoy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored, HeapBytes)]
pub struct PromiseId(pub u32);

/// A vessel class as placement counts it: interned text in its own domain, as a
/// seat's role and discriminator are, so the store and its views name the
/// class (#3627 look-over ruling 4).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored)]
#[store(intern = "vc")]
pub struct VesselClass(pub Text);

impl VesselClass {
    pub fn new(class: impl Into<Text>) -> Self {
        VesselClass(class.into())
    }
}

/// A convoy's priority; its vessels' placement requests carry it. Higher
/// places first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored, HeapBytes)]
pub struct Priority(pub u32);

/// A duty's key within one convoy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored, HeapBytes)]
pub struct DutyId(pub u32);

/// A seat by name within its convoy: its role, and its discriminator, the
/// fan-out key, which is empty when the role has one seat (#3574 decision 3).
/// Its address names role and seat, never the vessel.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored, HeapBytes)]
pub struct SeatName {
    #[store(intern = "rl")]
    pub role: Text,
    #[store(intern = "st")]
    pub seat: Text,
}

impl SeatName {
    pub fn new(role: impl Into<Text>, seat: impl Into<Text>) -> Self {
        SeatName { role: role.into(), seat: seat.into() }
    }
}

/// One occupied instance of a role in the convoy, named by its role and seat
/// (a [`SeatName`] spelled out, so its columns read `role` and `seat`). It owns promises and
/// duties; its session binding and inbox are elsewhere. `parent` is the seat
/// it was created under, and its address nests under the parent's;
/// `supervised_by` is resolved when the seat is created (a template override,
/// then the parent seat, then the convoy's supervisor role) and changes only
/// by an edge (#3587 seat-relations ruling). Authority checks read this field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored, HeapBytes)]
pub struct Seat {
    #[store(intern = "rl")]
    pub role: Text,
    #[store(intern = "st")]
    pub seat: Text,
    #[store(flatten)]
    pub parent: Option<SeatName>,
    pub supervised_by: Address,
    /// A supervisor's or operator's Fail verdict on the seat, its reason;
    /// final for the seat.
    pub failed: Option<Text>,
    pub retired: bool,
    pub replacements: u32,
}

impl Seat {
    pub fn name(&self) -> SeatName {
        SeatName::new(&self.role, &self.seat)
    }
}

/// Where a promise came from, recorded when it is created; retraction and
/// verdict authority follow it (#3587 spec ruling 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored, HeapBytes)]
pub enum PromiseSource {
    #[store(code = "tp")]
    Template,
    #[store(code = "dp")]
    Dispatch,
    #[store(code = "cr")]
    Crew,
}

/// A promise's progress (spec `PromiseState`). `Kept` and `Retracted` are
/// final. "Ready" is not a state: it is a view of the kind's rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored)]
pub enum Progress {
    #[store(code = "pe")]
    Pending,
    #[store(code = "su")]
    Submitted,
    #[store(code = "ke")]
    Kept,
    #[store(code = "rt")]
    Retracted,
}

/// A reference the caller recorded as durable for the promise's kind (a
/// pushed ref at a commit, a stored object at its digest, a posted artifact),
/// at its revision (ADR 0066), and the seat that submitted it. Its position
/// among the promise's submissions is what observed evidence names.
///
/// Indexed by address (#3627 look-over ruling 5): each observation of a
/// change request (merged, closed unmerged) finds the promises that submitted
/// it, so the lookup runs once per event. The index cannot be partial on Open
/// convoys: SQLite's partial-index predicate reads only the indexed table's
/// columns, and the convoy's label is on its root row. A lookup joins the root
/// to keep Open convoys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
#[store(index(name = "by_address", eq(address)))]
pub struct Submission {
    pub address: Address,
    /// Opaque: compared, never interpreted.
    pub revision: Text,
    #[store(flatten)]
    pub by: SeatName,
}

/// One promise of the convoy: what is promised (an opaque kind and the
/// target's address, which need not exist yet), where it came from, the seat
/// that owns it, its progress and its submissions. `id` is the spec's promise
/// id; a `Reassign` changes only `owner`. `label` is the name crews and views
/// use (`template/pr`, `l2-quint`): per-convoy instance data like a seat name,
/// unique within the convoy (#3587 layer 6 labels ruling).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
#[store(index(name = "by_label", eq(label), unique))]
pub struct Promise {
    pub id: PromiseId,
    #[store(intern = "pl")]
    pub label: Text,
    #[store(intern = "pk")]
    pub kind: Text,
    pub target: Address,
    pub source: PromiseSource,
    #[store(flatten)]
    pub owner: SeatName,
    #[store(state)]
    pub progress: State<Progress>,
    #[store(records)]
    pub submissions: Records<Submission>,
}

/// How long a duty lasts. A lifetime duty holds `Deliver` until it is retired;
/// a duty while some promises are open has no edges and ends with them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored, HeapBytes)]
pub enum DutyScope {
    #[store(code = "lt")]
    Lifetime,
    #[store(code = "wo")]
    WhileOpen {
        #[store(child)]
        promises: BTreeSet<PromiseId>,
    },
}

/// A duty's terms: what its owner keeps doing, such as answering within a
/// time or keeping a heartbeat. The machine never reads them; a breach is a
/// message to the supervisor. An inline document, so terms gain shapes
/// without a schema change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct Terms {
    /// Answer each message within this many microseconds.
    pub reply_within: Option<u64>,
    /// Show activity at least this often, in microseconds.
    pub heartbeat: Option<u64>,
    /// Anything else, as prose for the owner.
    pub note: Option<String>,
}

/// A continuing commitment beside the promises: never kept (#3574 decision 9).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored, HeapBytes)]
pub struct Duty {
    #[store(flatten)]
    pub owner: SeatName,
    pub scope: DutyScope,
    #[store(cbor)]
    pub terms: Terms,
}

/// The promise kinds admission used, frozen into the convoy so a charter
/// edited mid-flight never changes a running convoy's rules (#3587 kinds
/// ruling). Each kind composes the code-owned condition vocabulary into its
/// durable, ready and kept rules; [`crate::kinds::Catalog::freeze`] builds it
/// from the stock and charter definitions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct PromiseKinds {
    pub kinds: BTreeMap<String, PromiseKind>,
}

/// One promise kind's three rules, each a list of condition templates whose
/// variable is the submission.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct PromiseKind {
    pub durable: Vec<Template>,
    pub ready: Vec<Template>,
    pub kept: Vec<Template>,
}

/// How a subject came to be linked to the convoy after admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored)]
pub enum LinkSource {
    /// A crew member claimed it as its work.
    #[store(code = "cl")]
    Claim,
    /// An operator linked it.
    #[store(code = "op")]
    Operator,
    /// A relay linked it on an observed event.
    #[store(code = "rl")]
    Relay,
    /// The convoy's home found it on one of the convoy's branches.
    #[store(code = "br")]
    Branch,
}

/// One subject link, such as a change request: an unlink marks the row, and a
/// relink appends another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
// The convoys linked to a subject: admission's continuation guard reads them by key.
#[store(index(name = "by_subject", eq(subject)))]
pub struct SubjectLink {
    pub subject: Address,
    pub source: LinkSource,
    pub unlinked: bool,
}

/// A branch the convoy works on in one of its repositories, fixed at admission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored, HeapBytes)]
// The convoys holding a branch: admission's branch guard reads them by key.
#[store(index(name = "by_branch", eq(repository, branch)))]
pub struct HeldBranch {
    /// The repository's key, interned (domain `rp`).
    #[store(intern = "rp")]
    pub repository: Text,
    /// The branch, interned (domain `br`).
    #[store(intern = "br")]
    pub branch: Text,
}

/// Where one of a convoy's features came from (#4783). A name both sources give is the
/// dispatcher's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored, HeapBytes)]
pub enum FeatureSource {
    /// One of the issue's labels at dispatch.
    #[store(code = "lb")]
    Label,
    /// The dispatcher named it (`--feature`).
    #[store(code = "dp")]
    Dispatcher,
}

/// Why a convoy ended without delivering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored)]
pub enum AbandonCause {
    /// Its work failed, such as a failed vessel.
    #[store(code = "fa")]
    Failed,
    /// An operator decided; the log entry names who.
    #[store(code = "op")]
    Operator,
    /// Its project no longer declares its standing role (#5633).
    #[store(code = "nd")]
    NotDeclared,
}

/// A convoy's admission document as canonical CBOR (#3108), or the configuration its standing role
/// wants (#5633). The machine stores them and never reads them: `flotilla_resources` owns their
/// encodings (`AdmissionDocument` and `StandingConfiguration`), and every writer and reader goes
/// through those. Serde sees a byte string.
#[derive(Clone, PartialEq, Eq, HeapBytes)]
pub struct AdmissionBytes(Vec<u8>);

impl AdmissionBytes {
    pub fn new(bytes: Vec<u8>) -> AdmissionBytes {
        AdmissionBytes(bytes)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Resource<Convoy> {
    /// The admission document as `decode` reads it from its bytes. None while its crew has not
    /// started.
    pub fn admission<T, E>(&self, decode: impl FnOnce(&[u8]) -> Result<T, E>) -> Result<Option<T>, E> {
        self.spec().admission.as_ref().map(|admission| decode(admission.value().bytes())).transpose()
    }
}

impl fmt::Debug for AdmissionBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("AdmissionBytes").field(&self.0).finish()
    }
}

impl Serialize for AdmissionBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for AdmissionBytes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<AdmissionBytes, D::Error> {
        struct Bytes;
        impl<'de> serde::de::Visitor<'de> for Bytes {
            type Value = AdmissionBytes;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("admission document bytes")
            }
            fn visit_bytes<E: serde::de::Error>(self, bytes: &[u8]) -> Result<AdmissionBytes, E> {
                Ok(AdmissionBytes::new(bytes.to_vec()))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, bytes: Vec<u8>) -> Result<AdmissionBytes, E> {
                Ok(AdmissionBytes::new(bytes))
            }
            // A text format such as JSON writes bytes as a list of numbers.
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<AdmissionBytes, A::Error> {
                let mut bytes = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(byte) = seq.next_element()? {
                    bytes.push(byte);
                }
                Ok(AdmissionBytes::new(bytes))
            }
        }
        deserializer.deserialize_bytes(Bytes)
    }
}

impl ConvoySpec {
    /// Every launch in `project` at every home, ended or not: the leading column of `by_launch`,
    /// ordered by name launched, then launch.
    pub fn of_project<'q>(project: impl Arg<'q, Address>) -> IndexQuery<'q, ConvoySpec> {
        IndexQuery::new(<Self as KindSpec>::CODE, "by_launch", project.cell().map(|project| [project].into()))
    }

    /// The convoys holding `branch` of `repository`: through [`HeldBranch`]'s `by_branch` index.
    pub fn holding_branch<'q>(repository: &'q str, branch: &'q str) -> IndexQuery<'q, ConvoySpec> {
        IndexQuery::new(<Self as KindSpec>::CODE, "by_branch", Ok([Cell::Str(repository), Cell::Str(branch)].into()))
    }

    /// The convoys holding a link of `subject`, an unlinked one included: through
    /// [`SubjectLink`]'s `by_subject` index, each convoy once.
    pub fn linked_to<'q>(subject: impl Arg<'q, Address>) -> IndexQuery<'q, ConvoySpec> {
        IndexQuery::new(<Self as KindSpec>::CODE, "by_subject", subject.cell().map(|subject| [subject].into()))
    }
}

/// What admission fixes, and the records edges change. It declares the
/// stored Convoy (kind code `cv`), indexed for a project's open convoys and
/// for a name's launches. Subjects, seats and promises are records in the
/// order they arrived, so a row's position is fixed for the convoy's life.
///
/// Each convoy is a launch named `<launch_of>#<n>` ([`Machine::launch`]): a
/// finite convoy is the one launch of its name, and a standing role's convoy
/// is a launch of the role's name, admitted again only once a person ended
/// the last or it delivered (#4957).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
#[store(
    kind = "Convoy",
    code = "cv",
    state = ConvoyState,
    // Launches not retired, oldest state first: a home's controller start set.
    index(name = "unretired", order(state_since), when(state in [Open, Delivered, Abandoned])),
    index(name = "open_by_project", eq(project), when(state in [Open])),
    // A project's open convoys of a role: admission's identity guard reads them by key.
    index(name = "open_by_role", eq(project, role), when(state in [Open])),
    // A name's launches in launch order: the newest is the last.
    index(name = "by_launch", eq(project, launch_of), order(launch))
)]
pub struct ConvoySpec {
    /// The name this is a launch of, interned (domain `ln`).
    #[store(intern = "ln")]
    pub launch_of: Text,
    /// The home sequence the launch's create took; 0 until its log numbers it.
    pub launch: u64,
    /// The role admission froze, interned (domain `rl`). Shim `convoy-unstored-role`: None only on
    /// a launch admitted before the role was stored. Retires, with the `Option` and the readers
    /// taking the role from the admission document, when no open convoy lacks one.
    #[store(intern = "rl")]
    #[serde(default)]
    pub role: Option<Text>,
    /// The workflow template admission resolved. Absent, as `admission` and `kinds` are, while the
    /// convoy's crew has not started (#5633).
    #[store(intern = "wf")]
    pub workflow_ref: Option<Text>,
    /// What else admission froze, opaque here: the machine stores it and never reads it.
    #[store(frozen)]
    pub admission: Option<Frozen<AdmissionBytes>>,
    pub project: Address,
    pub priority: Priority,
    /// Absent too from a convoy whose promises are records of their own (`machines/promise.rs`), which
    /// this build reads and does not write.
    #[store(frozen)]
    pub kinds: Option<Frozen<PromiseKinds>>,
    /// What its standing role's declaration asks for when that is not what the convoy runs
    /// (#5633), opaque here as `admission` is. Absent when nothing newer is declared.
    #[store(frozen)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wanted: Option<Frozen<AdmissionBytes>>,
    /// How many times in a row its crew has failed (#5633).
    #[serde(default)]
    pub failures: u32,
    /// When the last counted failure happened: a later one is not counted yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure_at: Option<Timestamp>,
    #[store(records)]
    pub subjects: Records<SubjectLink>,
    /// The branches it holds. Shim `convoy-unstored-branches`: empty on a launch admitted before
    /// branches were stored. Retires when no open convoy lacks them.
    #[store(records)]
    #[serde(default)]
    pub branches: Records<HeldBranch>,
    #[store(child)]
    pub duties: BTreeMap<DutyId, Duty>,
    #[store(records)]
    pub seats: Records<Seat>,
    #[store(records)]
    pub promises: Records<Promise>,
    /// The features admission fixed, by name, each with where it came from (#4783): the issue's
    /// labels at dispatch and the dispatcher's `--feature`s. A name with no row in the dispatch
    /// weights multiplies by 1. Empty on a launch admitted before features were stored.
    #[store(child)]
    #[serde(default)]
    pub features: BTreeMap<Text, FeatureSource>,
    /// What people call the convoy (#4959): set at start and changed in place by a rename; the
    /// name and address never change. Readers show the name when it is absent. Additive: absent
    /// on a launch an older build admitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<Text>,
    /// The session and thread that started the convoy (#4959), fixed at admission: absent when a
    /// person or an ensure started it, and on a launch an older build admitted.
    #[store(flatten)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<StartedBy>,
}

states! {
    /// The spec's `State`, with its work record's state data on every label
    /// until it retires: the lifetime duties retired. Retired keeps only why
    /// the convoy was abandoned: a fleet's list looks through the retired
    /// convoys for those that failed. Its Deliver or Abandon event keeps the
    /// rest of how it ended.
    pub enum ConvoyState => ConvoyLabel {
        Open {
            #[store(child)] retired_duties: BTreeSet<DutyId>,
        } = "op",
        Delivered {
            #[store(child)] retired_duties: BTreeSet<DutyId>,
            disposition: Text,
        } = "de",
        Abandoned {
            #[store(child)] retired_duties: BTreeSet<DutyId>,
            cause: AbandonCause,
            reason: Text,
        } = "ab",
        Retired {
            /// Absent where it was delivered, and where a build that kept no cause retired it.
            cause: Option<AbandonCause>,
        } = "re",
    }
}

static NO_DUTIES: BTreeSet<DutyId> = BTreeSet::new();

impl ConvoyState {
    /// The lifetime duties retired so far; none once the convoy retired.
    pub fn retired(&self) -> &BTreeSet<DutyId> {
        match self {
            ConvoyState::Open { retired_duties, .. }
            | ConvoyState::Delivered { retired_duties, .. }
            | ConvoyState::Abandoned { retired_duties, .. } => retired_duties,
            ConvoyState::Retired { .. } => &NO_DUTIES,
        }
    }

    /// The decision's reason, once Abandoned.
    pub fn reason(&self) -> Option<&str> {
        match self {
            ConvoyState::Abandoned { reason, .. } => Some(reason),
            _ => None,
        }
    }

    /// Why it was abandoned, once Abandoned, and kept once Retired.
    pub fn cause(&self) -> Option<AbandonCause> {
        match self {
            ConvoyState::Abandoned { cause, .. } => Some(*cause),
            ConvoyState::Retired { cause } => *cause,
            ConvoyState::Open { .. } | ConvoyState::Delivered { .. } => None,
        }
    }

    /// How the work was delivered, once Delivered.
    pub fn disposition(&self) -> Option<&str> {
        match self {
            ConvoyState::Delivered { disposition, .. } => Some(disposition),
            _ => None,
        }
    }
}

impl Promise {
    /// Pending or Submitted.
    pub fn open(&self) -> bool {
        matches!(self.progress.value, Progress::Pending | Progress::Submitted)
    }
}

impl ConvoySpec {
    /// Whether its crew has been worked out and started: every convoy's is, but a standing role's
    /// may be waiting (#5633).
    pub fn started(&self) -> bool {
        self.admission.is_some()
    }

    /// A promise's row, by its id.
    pub fn promise(&self, id: PromiseId) -> Option<(Position, &Promise)> {
        self.promises.iter().find(|row| row.record.id == id).map(|row| (row.position, &row.record))
    }

    /// A seat's row, by its name.
    pub fn seat(&self, name: &SeatName) -> Option<(Position, &Seat)> {
        self.seats.iter().find(|row| row.record.role == name.role && row.record.seat == name.seat).map(|row| (row.position, &row.record))
    }

    /// The promises still Pending or Submitted.
    pub fn outstanding(&self) -> BTreeSet<PromiseId> {
        self.promises.iter().filter(|row| row.record.open()).map(|row| row.record.id).collect()
    }

    /// The subjects linked now: those with a row not marked unlinked.
    pub fn linked(&self) -> BTreeSet<&Address> {
        self.subjects.iter().filter(|row| !row.record.unlinked).map(|row| &row.record.subject).collect()
    }

    /// The convoy-lifetime duties not yet retired: each holds `Deliver`.
    pub fn holding(&self, retired: &BTreeSet<DutyId>) -> BTreeSet<DutyId> {
        self.duties.iter().filter(|(id, duty)| duty.scope == DutyScope::Lifetime && !retired.contains(id)).map(|(id, _)| *id).collect()
    }
}

/// A promise as admission takes it: what is promised, where it came from and
/// the seat that owns it. It starts Pending with no submissions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct AdmittedPromise {
    pub label: String,
    pub kind: String,
    pub target: Address,
    pub source: PromiseSource,
    pub owner: SeatName,
}

/// The spec's `ConvoyRequest`: what a caller asks to admit. It is also the
/// typed body of a convoy request message to admission; serde sees its maps
/// as lists of pairs, since a frozen document's map keys are text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct ConvoyRequest {
    /// The name the convoy is a launch of; its log numbers the launch.
    pub launch_of: String,
    /// The role admission froze. Shim `convoy-request-role-default`: empty for a request an older
    /// build stored in a Message. Retires when no stored Message holds such a request.
    #[serde(default)]
    pub role: String,
    /// The workflow template the caller resolved. Absent, with `admission`, `kinds`, the seats,
    /// duties and promises, from a request for a standing convoy whose crew cannot start yet: it
    /// has `wanted` instead (#5633).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_ref: Option<String>,
    /// The caller's admission document, stored as given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission: Option<Frozen<AdmissionBytes>>,
    /// The configuration a standing role's convoy waits to start with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wanted: Option<Frozen<AdmissionBytes>>,
    /// The project's address; admission refuses one that does not exist.
    pub project: Address,
    #[serde(with = "pairs")]
    pub promises: BTreeMap<PromiseId, AdmittedPromise>,
    #[serde(with = "pairs")]
    pub duties: BTreeMap<DutyId, Duty>,
    /// The seats admission creates, parents before the seats under them.
    pub seats: Vec<Seat>,
    pub priority: Priority,
    /// The promise kinds in force at admission, frozen into the convoy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Frozen<PromiseKinds>>,
    /// The branches it works on, one per repository. Shim `convoy-request-branches-default`: empty
    /// for a request an older build stored in a Message. Retires when no stored Message holds such a
    /// request.
    #[serde(default)]
    pub branches: Vec<HeldBranch>,
    /// The features admission fixed, by name (#4783). Additive: empty in a request an older build
    /// stored in a Message.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub features: BTreeMap<String, FeatureSource>,
    /// What people call the convoy (#4959). Additive: absent in a request an older build stored in
    /// a Message, and from one started without a title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The session and thread that started it (#4959): absent when a person or an ensure did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<StartedBy>,
}

/// The authority class a caller works out from seat relations, as the spec's
/// `authority`; the machine checks it against the promise's source (#3587
/// spec ruling 5), and the owner class against the promise's owner seat. It
/// is the caller's claim, carried in the edge's payload: seat relations stay
/// outside the machine (spec ruling), so nothing here resolves a class, and a
/// supervisor need not be a seat of this convoy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Authority {
    Operator,
    ConvoySupervisor,
    Dispatcher,
    Owner,
    OwnerSupervisor,
}

/// The crew declares a promise while the convoy is Open; its source is Crew.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declare {
    pub promise: PromiseId,
    pub label: String,
    pub kind: String,
    pub target: Address,
    pub owner: SeatName,
}

/// The owner seat submits a reference; `durable` names the caller's record
/// of whether it is durable for the promise's kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submit {
    pub promise: PromiseId,
    pub by: SeatName,
    pub address: Address,
    pub revision: String,
    pub durable: Ref<Durable>,
}

/// A Submitted promise returns to Pending: its submission was closed unmerged
/// or turned down.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reject {
    pub promise: PromiseId,
}

/// Observed: the kind's keeping observation, naming the submission it saw by
/// its number (the first is 1). Verdict: an attributed decision with a reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Keep {
    Observed { promise: PromiseId, submission: u32 },
    Verdict { promise: PromiseId, by: SeatName, authority: Authority, reason: String },
}

/// An attributed retraction, its authority checked against the promise's
/// source. `by` is the deciding seat, or the role of a decider outside the
/// convoy (an operator).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retract {
    pub promise: PromiseId,
    pub by: SeatName,
    pub authority: Authority,
    pub reason: String,
}

/// Handoff: a Pending or Submitted promise moves to another seat with its
/// submissions. `to` must be a seat; `by` is the deciding seat, or the role of
/// a decider outside the convoy (an operator).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reassign {
    pub promise: PromiseId,
    pub to: SeatName,
    pub by: SeatName,
    pub authority: Authority,
}

/// An authorised retirement of a lifetime duty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireDuty {
    pub duty: DutyId,
    pub by: SeatName,
    pub authority: Ref<Authorisation>,
}

/// Fan-out: an authorised seat is created under an existing one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddSeat {
    pub seat: SeatName,
    pub parent: SeatName,
    pub supervised_by: Address,
    pub by: SeatName,
    pub authority: Ref<Authorisation>,
}

/// An authorised change of who supervises a seat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resupervise {
    pub seat: SeatName,
    pub supervised_by: Address,
    pub by: SeatName,
    pub authority: Ref<Authorisation>,
}

/// Retires an unoccupied seat; its name stays reserved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireSeat {
    pub seat: SeatName,
    pub by: SeatName,
    pub authority: Ref<Authorisation>,
}

/// An authorised Fail verdict on a seat, with its reason: final for the seat,
/// and a record only. What follows from it (the convoy failing) is the
/// caller's decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailSeat {
    pub seat: SeatName,
    pub reason: String,
    pub by: SeatName,
    pub authority: Ref<Authorisation>,
}

/// An authorised link of a subject not linked now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub subject: Address,
    pub source: LinkSource,
    /// Shim `convoy-edge-by`: absent where a later build wrote the edge, whose change says who
    /// asked (#5696).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<SeatName>,
    pub authority: Ref<Authorisation>,
}

/// An authorised unlink of a subject linked now; its row stays, marked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unlink {
    pub subject: Address,
    /// Shim `convoy-edge-by`: absent where a later build wrote the edge, whose change says who
    /// asked (#5696).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<SeatName>,
    pub authority: Ref<Authorisation>,
}

/// An authorised change of the convoy's title, in place (#4959): its name and address never
/// change. An empty title removes it, and readers show the name again. Its writer submits none
/// to the title the convoy has, so the rename verb is idempotent without a write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rename {
    pub title: String,
    /// Shim `convoy-edge-by`: absent where a later build wrote the edge, whose change says who
    /// asked (#5696).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<SeatName>,
    pub authority: Ref<Authorisation>,
}

impl Rename {
    /// The title the convoy holds after the rename.
    pub fn titled(&self) -> Option<Text> {
        (!self.title.is_empty()).then(|| Text::from(self.title.as_str()))
    }
}

/// Records permission for one replacement before the caller requests its vessel.
/// Like the spec, this edge has no actor authority: only trusted engine callers may
/// submit it. There is currently no external command or production caller for it;
/// any future replacement command must authorise the caller before applying it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaceSeat(pub SeatName);

/// Why a standing convoy's crew is relaunched in place (#4957).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelaunchCause {
    /// An operator rolled the convoy onto its declared configuration.
    Roll,
    /// Its last launch failed, and the standing role's backoff has passed.
    Failure,
    /// A person released the role's hold, or forced it on.
    Resume,
}

/// The configuration a roll applies in place: the workflow, admission document and promise kinds
/// replace the admitted ones (the log keeps each earlier one), the seats a new crew member needs
/// are created and those its configuration dropped retire, and the branches of repositories it
/// added are held. A branch already held stays held.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Configuration {
    pub workflow_ref: String,
    pub admission: Frozen<AdmissionBytes>,
    pub kinds: Frozen<PromiseKinds>,
    /// New seats, parents before the seats under them.
    pub seats: Vec<Seat>,
    /// Seats the configuration no longer has: each is retired.
    pub retire: Vec<SeatName>,
    pub branches: Vec<HeldBranch>,
}

/// A standing convoy's crew relaunched inside the convoy (#4957): each seat's next vessel is
/// requested in place of its current one (its `replacements` counts the relaunches), and a Fail
/// verdict on it is cleared, since the next occupant has not failed. A roll carries the
/// configuration it applies. Like [`ReplaceSeat`] it has no actor authority: the standing role's
/// controller submits it, and its strike run, backoff and hold are the bound, so no replacement
/// limit applies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relaunch {
    pub seats: Vec<SeatName>,
    pub cause: RelaunchCause,
    /// What the relaunch answers: the roll's changes, or the failure's reason.
    pub reason: String,
    pub configuration: Option<Configuration>,
}

/// The crew of a standing role's convoy that opened without one starts (#5633): the configuration
/// gives the convoy its workflow, admission document, kinds, seats and branches, and `duties` the
/// standing duty that holds it open. Nothing is wanted beyond it. Like [`Relaunch`], the standing
/// role's controller submits it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    pub configuration: Configuration,
    #[serde(with = "pairs")]
    pub duties: BTreeMap<DutyId, Duty>,
}

/// The configuration the standing role's declaration asks for when the convoy does not run it, or
/// none when it does (#5633). A convoy whose crew has not started always wants one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Want {
    pub wanted: Option<Frozen<AdmissionBytes>>,
}

/// The crew's failures in a row, as the standing role's controller counts them (#5633), and the
/// time of the last one counted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountFailures {
    pub failures: u32,
    pub last_failure_at: Option<Timestamp>,
}

/// Nothing is Pending or Submitted, no lifetime duty holds, and a landing's
/// claims cover every message to its seats. The disposition says how the work
/// was delivered, such as `merged`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deliver {
    pub disposition: String,
    /// The messages a landing's claims do not cover, as its home read them. None where a
    /// person or its own crew ended it, which waits for no message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncovered: Option<Ref<Uncovered>>,
}

/// An authorised decision to stop, with its cause and reason. Nothing
/// abandons a convoy automatically.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Abandon {
    /// Shim `convoy-edge-by`: absent where a later build wrote the edge, whose change says who
    /// asked (#5696).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<SeatName>,
    pub cause: AbandonCause,
    pub reason: String,
    pub authority: Ref<Authorisation>,
}

/// An ended convoy that nothing holds any more retires: its end is the
/// convoy's last edge, and what it carried leaves with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retire {
    /// The holds its home read, recorded with the edge.
    pub holds: Ref<Holds>,
}

/// A map in a document as a list of `(key, value)` pairs: the stored CBOR
/// profile (ADR 0063) takes text map keys only.
mod pairs {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<K: Serialize, V: Serialize, S: Serializer>(map: &BTreeMap<K, V>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(map)
    }

    pub fn deserialize<'de, K, V, D>(deserializer: D) -> Result<BTreeMap<K, V>, D::Error>
    where
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Vec::<(K, V)>::deserialize(deserializer).map(|pairs| pairs.into_iter().collect())
    }
}

edges! {
    /// The spec's events. Codes keep the earlier machine's where the edge
    /// survives (`ke`, `rt`, `de`, `ab`).
    pub enum ConvoyEdge => ConvoyEdgeKind {
        Declare(Declare) = "dc",
        Submit(Submit) = "su",
        Reject(Reject) = "rj",
        Keep(Keep) = "ke",
        Retract(Retract) = "rt",
        Reassign(Reassign) = "rs",
        RetireDuty(RetireDuty) = "rd",
        AddSeat(AddSeat) = "as",
        Resupervise(Resupervise) = "sv",
        RetireSeat(RetireSeat) = "sr",
        FailSeat(FailSeat) = "fs",
        ReplaceSeat(ReplaceSeat) = "rp",
        Relaunch(Relaunch) = "rl",
        Start(Start) = "st",
        Want(Want) = "wt",
        CountFailures(CountFailures) = "cf",
        Link(Link) = "lk",
        Unlink(Unlink) = "ul",
        Deliver(Deliver) = "de",
        Abandon(Abandon) = "ab",
        Retire(Retire) = "re",
        Rename(Rename) = "rn",
    }
}

/// A write to the convoy's records: a promise, seat or subject link appended,
/// a submission appended under a promise, or one field of an existing row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConvoyWrite {
    Promise(Promise),
    Submission {
        promise: Position,
        submission: Submission,
    },
    Progress {
        promise: Position,
        progress: State<Progress>,
    },
    Owner {
        promise: Position,
        owner: SeatName,
    },
    Seat(Seat),
    Supervisor {
        seat: Position,
        supervised_by: Address,
    },
    Retired {
        seat: Position,
    },
    Replaced {
        seat: Position,
        count: u32,
    },
    /// A relaunch: the seat's relaunch count, and its Fail verdict cleared.
    Relaunched {
        seat: Position,
        count: u32,
    },
    Failed {
        seat: Position,
        reason: String,
    },
    /// A roll's configuration, replacing the admitted one.
    Configured {
        workflow_ref: Text,
        admission: Frozen<AdmissionBytes>,
        kinds: Frozen<PromiseKinds>,
    },
    /// The standing duty a started convoy takes, beside none before.
    Duties(BTreeMap<DutyId, Duty>),
    Wanted(Option<Frozen<AdmissionBytes>>),
    Failures {
        failures: u32,
        last_failure_at: Option<Timestamp>,
    },
    Branch(HeldBranch),
    Subject(SubjectLink),
    Unlinked {
        subject: Position,
    },
    /// The convoy's title, set in place (#4959).
    Title(Option<Text>),
}

impl RecordWrite<ConvoySpec> for ConvoyWrite {
    fn field(&self) -> &'static str {
        match self {
            ConvoyWrite::Seat(_)
            | ConvoyWrite::Supervisor { .. }
            | ConvoyWrite::Retired { .. }
            | ConvoyWrite::Replaced { .. }
            | ConvoyWrite::Relaunched { .. }
            | ConvoyWrite::Failed { .. } => "seats",
            ConvoyWrite::Configured { .. } => "admission",
            ConvoyWrite::Duties(_) => "duties",
            ConvoyWrite::Wanted(_) => "wanted",
            ConvoyWrite::Failures { .. } => "failures",
            ConvoyWrite::Branch(_) => "branches",
            ConvoyWrite::Subject(_) | ConvoyWrite::Unlinked { .. } => "subjects",
            ConvoyWrite::Title(_) => "title",
            _ => "promises",
        }
    }

    fn apply(&self, spec: &mut ConvoySpec, version: u64) -> Result<(), RecordsFull> {
        match self {
            ConvoyWrite::Retired { seat } => {
                if let Some(row) = spec.seats.get_mut(*seat) {
                    row.retired = true;
                }
                Ok(())
            }
            ConvoyWrite::Replaced { seat, count } => {
                if let Some(row) = spec.seats.get_mut(*seat) {
                    row.replacements = *count;
                }
                Ok(())
            }
            ConvoyWrite::Relaunched { seat, count } => {
                if let Some(row) = spec.seats.get_mut(*seat) {
                    row.replacements = *count;
                    row.failed = None;
                }
                Ok(())
            }
            ConvoyWrite::Failed { seat, reason } => {
                if let Some(row) = spec.seats.get_mut(*seat) {
                    row.failed = Some(reason.as_str().into());
                }
                Ok(())
            }
            ConvoyWrite::Configured { workflow_ref, admission, kinds } => {
                spec.workflow_ref = Some(workflow_ref.clone());
                spec.admission = Some(admission.clone());
                spec.kinds = Some(kinds.clone());
                Ok(())
            }
            ConvoyWrite::Duties(duties) => {
                spec.duties = duties.clone();
                Ok(())
            }
            ConvoyWrite::Wanted(wanted) => {
                spec.wanted = wanted.clone();
                Ok(())
            }
            ConvoyWrite::Failures { failures, last_failure_at } => {
                spec.failures = *failures;
                spec.last_failure_at = *last_failure_at;
                Ok(())
            }
            ConvoyWrite::Branch(branch) => spec.branches.append(version, branch.clone()).map(drop),
            ConvoyWrite::Subject(link) => spec.subjects.append(version, link.clone()).map(drop),
            ConvoyWrite::Unlinked { subject } => {
                if let Some(row) = spec.subjects.get_mut(*subject) {
                    row.unlinked = true;
                }
                Ok(())
            }
            ConvoyWrite::Promise(promise) => spec.promises.append(version, promise.clone()).map(drop),
            ConvoyWrite::Seat(seat) => spec.seats.append(version, seat.clone()).map(drop),
            ConvoyWrite::Submission { promise, submission } => match spec.promises.get_mut(*promise) {
                Some(row) => row.submissions.append(version, submission.clone()).map(drop),
                None => Ok(()),
            },
            ConvoyWrite::Progress { promise, progress } => {
                if let Some(row) = spec.promises.get_mut(*promise) {
                    row.progress = *progress;
                }
                Ok(())
            }
            ConvoyWrite::Owner { promise, owner } => {
                if let Some(row) = spec.promises.get_mut(*promise) {
                    row.owner = owner.clone();
                }
                Ok(())
            }
            ConvoyWrite::Supervisor { seat, supervised_by } => {
                if let Some(row) = spec.seats.get_mut(*seat) {
                    row.supervised_by = supervised_by.clone();
                }
                Ok(())
            }
            ConvoyWrite::Title(title) => {
                spec.title = title.clone();
                Ok(())
            }
        }
    }
}

/// The convoy's records, as a stored edge addresses them.
const PROMISES: RecordsOf<Resource<Convoy>, Promise> = RecordsOf::new("promises");
const SEATS: RecordsOf<Resource<Convoy>, Seat> = RecordsOf::new("seats");
const SUBJECTS: RecordsOf<Resource<Convoy>, SubjectLink> = RecordsOf::new("subjects");
/// The title, the one root column an edge sets (#4959).
const TITLE: ColumnOf<Resource<Convoy>, Option<Text>> =
    ColumnOf::new("title", <AsColumns as Adapter<Option<Text>>>::TABLES, <AsColumns as Adapter<Option<Text>>>::encode);
const BRANCHES: RecordsOf<Resource<Convoy>, HeldBranch> = RecordsOf::new("branches");

/// The spec fields a roll replaces in place (#4957), as a stored edge sets them. A spec's fields
/// have no derived edge handles, since most change only by a spec edit; these change only
/// by [`Relaunch`] and [`Start`], and each handle lays its field out as the spec's attribute does.
const WORKFLOW_REF: ColumnOf<Resource<Convoy>, Option<Text>> = ColumnOf::new(
    "workflow_ref",
    <AsOptionalInterned as Adapter<Option<Text>>>::TABLES,
    <AsOptionalInterned as Adapter<Option<Text>>>::encode,
);
const ADMISSION: ColumnOf<Resource<Convoy>, Option<Frozen<AdmissionBytes>>> = document("admission");
const KINDS: ColumnOf<Resource<Convoy>, Option<Frozen<PromiseKinds>>> = document("kinds");
/// What a standing role wants of its convoy, and its crew's failures (#5633).
const WANTED: ColumnOf<Resource<Convoy>, Option<Frozen<AdmissionBytes>>> = document("wanted");
const FAILURES: ColumnOf<Resource<Convoy>, u32> =
    ColumnOf::new("failures", <AsColumns as Adapter<u32>>::TABLES, <AsColumns as Adapter<u32>>::encode);
const LAST_FAILURE_AT: ColumnOf<Resource<Convoy>, Option<Timestamp>> =
    ColumnOf::new("last_failure_at", <AsColumns as Adapter<Option<Timestamp>>>::TABLES, <AsColumns as Adapter<Option<Timestamp>>>::encode);

const fn document<T: Freezable>(name: &'static str) -> ColumnOf<Resource<Convoy>, Option<Frozen<T>>> {
    ColumnOf::new(name, <AsOptionalFrozen as Adapter<Option<Frozen<T>>>>::TABLES, <AsOptionalFrozen as Adapter<Option<Frozen<T>>>>::encode)
}

impl StoredWrite<Resource<Convoy>> for ConvoyWrite {
    fn store(&self, edge: StoredEdge<Resource<Convoy>>) -> Result<StoredEdge<Resource<Convoy>>, EdgeError> {
        match self {
            ConvoyWrite::Retired { seat } => edge.set_in(SEATS, *seat, Seat::RETIRED, &true),
            ConvoyWrite::Replaced { seat, count } => edge.set_in(SEATS, *seat, Seat::REPLACEMENTS, count),
            ConvoyWrite::Relaunched { seat, count } => {
                edge.set_in(SEATS, *seat, Seat::REPLACEMENTS, count)?.set_in(SEATS, *seat, Seat::FAILED, &None)
            }
            ConvoyWrite::Failed { seat, reason } => edge.set_in(SEATS, *seat, Seat::FAILED, &Some(reason.as_str().into())),
            ConvoyWrite::Configured { workflow_ref, admission, kinds } => edge
                .set(WORKFLOW_REF, &Some(workflow_ref.clone()))?
                .set(ADMISSION, &Some(admission.clone()))?
                .set(KINDS, &Some(kinds.clone())),
            ConvoyWrite::Duties(duties) => edge.replace_children("duties", &BTreeMap::new(), duties),
            ConvoyWrite::Wanted(wanted) => edge.set(WANTED, wanted),
            ConvoyWrite::Failures { failures, last_failure_at } => edge.set(FAILURES, failures)?.set(LAST_FAILURE_AT, last_failure_at),
            ConvoyWrite::Branch(branch) => edge.append(BRANCHES, branch),
            ConvoyWrite::Subject(link) => edge.append(SUBJECTS, link),
            ConvoyWrite::Unlinked { subject } => edge.set_in(SUBJECTS, *subject, SubjectLink::UNLINKED, &true),
            ConvoyWrite::Promise(promise) => edge.append(PROMISES, promise),
            ConvoyWrite::Seat(seat) => edge.append(SEATS, seat),
            ConvoyWrite::Submission { promise, submission } => edge.append_in(PROMISES, *promise, Promise::SUBMISSIONS, submission),
            ConvoyWrite::Progress { promise, progress } => edge.set_in(PROMISES, *promise, Promise::PROGRESS, progress),
            ConvoyWrite::Owner { promise, owner } => edge.set_in(PROMISES, *promise, Promise::OWNER, owner),
            ConvoyWrite::Supervisor { seat, supervised_by } => edge.set_in(SEATS, *seat, Seat::SUPERVISED_BY, supervised_by),
            ConvoyWrite::Title(title) => edge.set(TITLE, title),
        }
    }
}

/// The spec's `Refusal`, variant for variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConvoyRefusal {
    /// Neither a promise nor a convoy-lifetime duty: delivery would hold
    /// trivially.
    NoObligations,
    /// Admission read the request's project and found none (#3392 G1); the
    /// spec's `projectKnown` is that read.
    UnknownProject,
    /// The convoy has ended (Delivered or Abandoned) or retired.
    NotOpen,
    UnknownPromise,
    PromiseSettled,
    PromisesOutstanding(BTreeSet<PromiseId>),
    Unauthorised,
    PromiseExists,
    NotOwner,
    NotDurable,
    NotSubmitted,
    StaleEvidence,
    UnknownDuty,
    DutyHolds(BTreeSet<DutyId>),
    UnknownSeat,
    SeatExists,
    SeatRetired,
    SeatsFull,
    ReplacementsExhausted,
    /// The seat already has a Fail verdict.
    SeatFailed,
    /// The subject is linked now.
    SubjectLinked,
    /// The subject is not linked now.
    UnknownSubject,
    /// Admission's seats are not a tree: a seat is above itself.
    SeatCycle,
    /// Retire on an Open convoy: only an ended one retires.
    NotEnded,
    /// Retire while these dependents still hold the convoy.
    Held(BTreeSet<String>),
    /// Retire without the holds read: absent is not "nothing holds it".
    HoldsUnread,
    /// Landing while these messages are covered by no claim.
    WorkUncovered(BTreeSet<String>),
    /// Landing without them read: absent is not "every message is covered".
    UncoveredUnread,
    /// The convoy's crew has not started (#5633).
    NotStarted,
    /// Start on a convoy whose crew has started.
    Started,
}

impl From<Ended<ConvoyLabel>> for ConvoyRefusal {
    fn from(_: Ended<ConvoyLabel>) -> Self {
        ConvoyRefusal::NotOpen
    }
}

impl From<WrongState<ConvoyLabel, ConvoyEdgeKind>> for ConvoyRefusal {
    fn from(wrong: WrongState<ConvoyLabel, ConvoyEdgeKind>) -> Self {
        match wrong.edge {
            ConvoyEdgeKind::Retire => ConvoyRefusal::NotEnded,
            _ => ConvoyRefusal::NotOpen,
        }
    }
}

/// A decision by an authorised party (retiring a duty, fan-out, a supervision
/// change, a seat verdict, a subject link, abandoning); reads `true` when it is authorised. The
/// caller works it out from seat relations, as the spec's `authorised`.
pub struct Authorisation;
impl Kind for Authorisation {
    const NAME: &'static str = "authority";
    type Value = bool;
}

/// Whether a submitted reference is durable for its promise's kind, as the
/// caller recorded it (the spec's `durable`); reads `true` when it is.
pub struct Durable;
impl Kind for Durable {
    const NAME: &'static str = "durable";
    type Value = bool;
}

/// A project, read by address for its existence alone: a definitions-class
/// kind outside the new store. It is read under the address's canonical text
/// (`project:flotilla`), never the bare project name, so a `Source<Project>`
/// keys its projects by that text.
pub struct Project;
impl Kind for Project {
    const NAME: &'static str = "project";
    type Value = ();
}

/// Configured machine constants, never stored per convoy.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub seats: usize,
    pub replacements: u32,
}
impl Limits {
    fn reference() -> Ref<ConvoyLimits> {
        Ref::new("configured")
    }
    fn read(value: Option<&Self>) -> Self {
        value.copied().unwrap_or_default()
    }
}
impl Default for Limits {
    fn default() -> Self {
        Self { seats: 64, replacements: 3 }
    }
}
/// Recorded world input supplying the configured convoy limits.
pub struct ConvoyLimits;
impl Kind for ConvoyLimits {
    const NAME: &'static str = "convoy-limits";
    type Value = Limits;
}

/// What still holds an ended convoy, as its home read the hold indexes: one
/// entry per dependent record, named `kind:name`. Empty when nothing holds it;
/// absent when the holds were not read.
pub struct Holds;
impl Kind for Holds {
    const NAME: &'static str = "holds";
    type Value = BTreeSet<String>;
}

/// The messages from people and agents to a convoy's running seats that no completion claim
/// covers, by name: those not taken up, and those taken up since the claim in a turn still under
/// way. Empty when the claims cover them all; absent when they were not read.
pub struct Uncovered;
impl Kind for Uncovered {
    const NAME: &'static str = "uncovered";
    type Value = BTreeSet<String>;
}

/// What convoy admission and gates read.
pub trait ConvoyWorld:
    Source<Authorisation> + Source<Durable> + Source<Project> + Source<ConvoyLimits> + Source<Holds> + Source<Uncovered>
{
}
impl<T: Source<Authorisation> + Source<Durable> + Source<Project> + Source<ConvoyLimits> + Source<Holds> + Source<Uncovered> + ?Sized>
    ConvoyWorld for T
{
}

/// An in-memory convoy world, for tests, replay and conformance.
#[derive(Clone, Default)]
pub struct MemoryConvoyWorld {
    pub authority: Table<Authorisation>,
    pub durable: Table<Durable>,
    pub projects: Table<Project>,
    pub limits: Table<ConvoyLimits>,
    pub holds: Table<Holds>,
    pub uncovered: Table<Uncovered>,
}

impl Source<ConvoyLimits> for MemoryConvoyWorld {
    fn lookup(&self, reference: &Ref<ConvoyLimits>) -> Option<(Version, &Limits)> {
        self.limits.lookup(reference)
    }
}
impl MemoryConvoyWorld {
    pub fn with_limits(mut self, seats: usize, replacements: u32) -> Self {
        self.limits.put(&Limits::reference(), Limits { seats, replacements });
        self
    }

    /// Makes `project` exist.
    pub fn with_project(mut self, project: &Address) -> Self {
        self.projects.put(&Ref::new(project.as_str()), ());
        self
    }
}

impl Source<Project> for MemoryConvoyWorld {
    fn lookup(&self, reference: &Ref<Project>) -> Option<(Version, &())> {
        self.projects.lookup(reference)
    }
}

impl Source<Authorisation> for MemoryConvoyWorld {
    fn lookup(&self, reference: &Ref<Authorisation>) -> Option<(Version, &bool)> {
        self.authority.lookup(reference)
    }
}

impl Source<Durable> for MemoryConvoyWorld {
    fn lookup(&self, reference: &Ref<Durable>) -> Option<(Version, &bool)> {
        self.durable.lookup(reference)
    }
}

impl Source<Holds> for MemoryConvoyWorld {
    fn lookup(&self, reference: &Ref<Holds>) -> Option<(Version, &BTreeSet<String>)> {
        self.holds.lookup(reference)
    }
}

impl Source<Uncovered> for MemoryConvoyWorld {
    fn lookup(&self, reference: &Ref<Uncovered>) -> Option<(Version, &BTreeSet<String>)> {
        self.uncovered.lookup(reference)
    }
}

/// The Convoy machine.
pub struct Convoy;

impl Machine for Convoy {
    const NAME: &'static str = "Convoy";
    // A convoy an earlier build wrote counted no failures.
    const STORED_DEFAULTS: &'static [(&'static str, &'static str, i64)] = &[("", "failures", 0)];
    // Its crew has started, with its workflow and document, or it wants a configuration. A started
    // one has no `kinds` where a later build wrote it, whose promises are records of their own (#5904).
    const ROW_RULES: &'static [Rule] = &[
        Rule::Together(&["admission", "workflow_ref"]),
        Rule::AnyOf(&["admission", "wanted"]),
        Rule::Counted { count: "failures", needs: "last_failure_at" },
    ];
    const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Convoy records",
            holds: "What is recorded of each convoy: how it started, its priority, its state and how it ended.",
        },
        Described::Link { table: "workflow_template", fields: &[("workflow_ref", "resource.name")] },
        Described::Link { table: "projects", fields: &[("project", "address")] },
        // What people call it (#4959): its title, else the name it is a launch of.
        Described::Computed {
            column: "named",
            parts: &[Part::Otherwise { field: "title", parts: &[Part::Field { field: "launch_of", after: "", until: None }] }],
        },
        Described::Role { column: "named", role: "caption" },
        // What started it (#4959): the starter's session row, so "what did this start" is a
        // filter on the starter's address, derived on read.
        Described::Parent { column: "started_by_session", table: "agent_session", key: "address" },
        Described::Retired { column: "state", state: "Retired" },
    ];
    // A subject link is a row under its convoy's subject row, named by its address. An unlinked
    // link is history, not a subject.
    const DESCRIBED_CHILDREN: &'static [(&'static str, &'static [Described])] = &[
        (
            "subjects",
            &[
                Described::Parent { column: "resource.name", table: "convoys", key: "metadata.name" },
                // `flotilla-org/flotilla!4546`, not its address.
                Described::Computed { column: "reference", parts: &[Part::Reference("subject")] },
                Described::Role { column: "reference", role: "caption" },
                Described::Role { column: "source", role: "badge" },
                Described::Withdrawn { column: "unlinked" },
            ],
        ),
        ("branches", &[Described::Link { table: "repository", fields: &[("repository", "resource.name")] }]),
    ];
    // Its issues and change requests: one subject linked to two convoys is two rows, one under each.
    const SUBJECT_CHILDREN: &'static [(&'static str, &'static str)] = &[("subjects", "subject")];
    type Request = ConvoyRequest;
    type Spec = ConvoySpec;
    type State = ConvoyState;
    type Edge = ConvoyEdge;
    type Write = ConvoyWrite;
    type Refusal = ConvoyRefusal;
    type World = dyn ConvoyWorld;

    fn launch(spec: &ConvoySpec) -> Option<(&str, u64)> {
        Some((&spec.launch_of, spec.launch))
    }

    fn numbered(spec: ConvoySpec, launch: u64) -> ConvoySpec {
        ConvoySpec { launch, ..spec }
    }

    fn definition() -> MachineDef<Self> {
        use ConvoyLabel::*;
        MachineDef::new(Open)
            .edge(
                EdgeDef::<Self, Declare>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["promises"])
                    .gate("a new promise id, owned by a seat", gate_declare)
                    .effect(declare),
            )
            .edge(
                EdgeDef::<Self, Submit>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["promises"])
                    .gate("the owner submits a durable reference to an open promise", gate_submit)
                    .effect(submit),
            )
            // An abandoned convoy's submitted promise still resolves by the world (#3108
            // ruling 1): a rejection or an observed keep, its phase unchanged.
            .edge(
                EdgeDef::<Self, Reject>::new()
                    .from([Open, Abandoned])
                    .stays()
                    .writes(["promises"])
                    .gate("the promise is Submitted", gate_reject)
                    .effect(|h, state, reject| progress(h, state, reject.promise, Progress::Pending)),
            )
            .edge(
                EdgeDef::<Self, Keep>::new()
                    .from([Open, Abandoned])
                    .stays()
                    .writes(["promises"])
                    .gate("evidence of the current submission, or an authorised verdict with a reason; an operator's once ended", gate_keep)
                    .effect(|h, state, keep| {
                        let promise = match keep {
                            Keep::Observed { promise, .. } | Keep::Verdict { promise, .. } => *promise,
                        };
                        progress(h, state, promise, Progress::Kept)
                    }),
            )
            // An operator still decides an abandoned convoy's unsettled promise, as nothing else
            // may: its verdict releases what the promise holds.
            .edge(
                EdgeDef::<Self, Retract>::new()
                    .from([Open, Abandoned])
                    .stays()
                    .writes(["promises"])
                    .gate("the promise's source authority retracts it, with a reason; an operator's once ended", gate_retract)
                    .effect(|h, state, retract| progress(h, state, retract.promise, Progress::Retracted)),
            )
            .edge(
                EdgeDef::<Self, Reassign>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["promises"])
                    .gate("the owner, its supervisor or an operator hands an open promise to a seat", gate_reassign)
                    .effect(reassign),
            )
            .edge(
                EdgeDef::<Self, RetireDuty>::new()
                    .from([Open])
                    .to([Open])
                    .changes(["retired_duties"])
                    .gate("an authorised retirement of a holding lifetime duty", gate_retire_duty)
                    .effect(retire_duty),
            )
            .edge(
                EdgeDef::<Self, AddSeat>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["seats"])
                    .gate("an authorised new seat under an existing one", gate_add_seat)
                    .effect(add_seat),
            )
            .edge(
                EdgeDef::<Self, Resupervise>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["seats"])
                    .gate("an authorised change of a seat's supervisor", gate_resupervise)
                    .effect(resupervise),
            )
            .edge(
                EdgeDef::<Self, RetireSeat>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["seats"])
                    .gate("authorised, known, live, with no open promises or live duties", gate_retire_seat)
                    .effect(|h, state, retire| {
                        if let Some((seat, _)) = h.spec().seat(&retire.seat) {
                            h.write(ConvoyWrite::Retired { seat });
                        }
                        state
                    }),
            )
            .edge(
                EdgeDef::<Self, ReplaceSeat>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["seats"])
                    .gate("a live seat below its replacement limit", gate_replace_seat)
                    .effect(|h, state, replace| {
                        if let Some((seat, row)) = h.spec().seat(&replace.0) {
                            h.write(ConvoyWrite::Replaced { seat, count: row.replacements + 1 });
                        }
                        state
                    }),
            )
            .edge(
                EdgeDef::<Self, Relaunch>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["seats", "admission", "branches", "wanted", "failures"])
                    .gate("started, live seats, and a configuration whose new seats are new and parented", gate_relaunch)
                    .effect(relaunch),
            )
            .edge(
                EdgeDef::<Self, Start>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["seats", "admission", "duties", "branches", "wanted"])
                    .gate("not started, with a lifetime duty its new seats own", gate_start)
                    .effect(start),
            )
            .edge(
                EdgeDef::<Self, Want>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["wanted"])
                    .gate("something is wanted while the crew has not started", gate_want)
                    .effect(|h, state, want| {
                        h.write(ConvoyWrite::Wanted(want.wanted.clone()));
                        state
                    }),
            )
            .edge(
                EdgeDef::<Self, CountFailures>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["failures"])
                    .gate("a counted failure has its time", gate_count_failures)
                    .effect(|h, state, count| {
                        h.write(ConvoyWrite::Failures { failures: count.failures, last_failure_at: count.last_failure_at });
                        state
                    }),
            )
            .edge(
                EdgeDef::<Self, FailSeat>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["seats"])
                    .gate("an authorised verdict with a reason on a known seat not yet failed", gate_fail_seat)
                    .effect(|h, state, fail| {
                        if let Some((seat, _)) = h.spec().seat(&fail.seat) {
                            h.write(ConvoyWrite::Failed { seat, reason: fail.reason.clone() });
                        }
                        state
                    }),
            )
            .edge(
                EdgeDef::<Self, Link>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["subjects"])
                    .gate("an authorised link of a subject not linked now", gate_link)
                    .effect(|h, state, link| {
                        h.write(ConvoyWrite::Subject(SubjectLink { subject: link.subject.clone(), source: link.source, unlinked: false }));
                        state
                    }),
            )
            .edge(
                EdgeDef::<Self, Unlink>::new()
                    .from([Open])
                    .to([Open])
                    .writes(["subjects"])
                    .gate("an authorised unlink of a subject linked now", gate_unlink)
                    .effect(unlink),
            )
            .edge(
                EdgeDef::<Self, Deliver>::new()
                    .from([Open])
                    .to([Delivered])
                    .changes(["disposition"])
                    .gate("started, nothing open, no lifetime duty holding and, landing, no message uncovered", gate_deliver)
                    .effect(deliver),
            )
            .edge(
                EdgeDef::<Self, Abandon>::new()
                    .from([Open])
                    .to([Abandoned])
                    .changes(["cause", "reason"])
                    .gate("an authorised decision with a reason", gate_abandon)
                    .effect(abandon),
            )
            // A title is what people call the convoy, so an ended one is renamed too.
            .edge(
                EdgeDef::<Self, Rename>::new()
                    .from([Open, Delivered, Abandoned])
                    .stays()
                    .writes(["title"])
                    .gate("an authorised change of title", gate_rename)
                    .effect(|h, state, rename| {
                        h.write(ConvoyWrite::Title(rename.titled()));
                        state
                    }),
            )
            .edge(
                EdgeDef::<Self, Retire>::new()
                    .from([Delivered, Abandoned])
                    .to([Retired])
                    .changes(["cause"])
                    .gate("ended, and nothing holds it", gate_retire)
                    .effect(|_, state, _| ConvoyState::Retired { cause: state.cause() }),
            )
            .end(Retired, "the convoy ended and nothing holds it")
    }

    /// A convoy needs an obligation: a promise or a convoy-lifetime duty.
    /// Its project must exist, read by address, and every owner and parent
    /// must be one of its seats. Promises start Pending. A standing role's convoy whose crew
    /// cannot start yet has none of these, only what it wants (#5633).
    fn admit(admission: &mut Admission<'_, Convoy>, request: ConvoyRequest) -> Result<(ConvoySpec, ConvoyState), ConvoyRefusal> {
        let started = request.admission.is_some();
        if started != request.workflow_ref.is_some() || started != request.kinds.is_some() {
            return Err(ConvoyRefusal::NotStarted);
        }
        if started {
            if request.promises.is_empty() && !request.duties.values().any(|duty| duty.scope == DutyScope::Lifetime) {
                return Err(ConvoyRefusal::NoObligations);
            }
        } else if request.wanted.is_none() || !(request.promises.is_empty() && request.duties.is_empty() && request.seats.is_empty()) {
            // Without a crew there is no one to oblige, only a configuration to wait for.
            return Err(ConvoyRefusal::NotStarted);
        }
        if admission.read(&Ref::<Project>::new(request.project.as_str())).is_none() {
            return Err(ConvoyRefusal::UnknownProject);
        }
        let seats: BTreeSet<SeatName> = request.seats.iter().map(Seat::name).collect();
        let closed = request.promises.values().all(|promise| seats.contains(&promise.owner))
            && request.duties.values().all(|duty| seats.contains(&duty.owner))
            && request.seats.iter().all(|seat| seat.parent.as_ref().is_none_or(|parent| seats.contains(parent)))
            && seats.len() == request.seats.len();
        if !closed {
            return Err(ConvoyRefusal::UnknownSeat);
        }
        if !acyclic(&request.seats) {
            return Err(ConvoyRefusal::SeatCycle);
        }
        let limits = Limits::read(admission.read(&Limits::reference()));
        // Admission already includes every incoming seat.
        if seats.len() > limits.seats {
            return Err(ConvoyRefusal::SeatsFull);
        }
        let now = admission.now();
        let mut spec = ConvoySpec {
            launch_of: request.launch_of.into(),
            launch: 0,
            role: Some(request.role.into()),
            workflow_ref: request.workflow_ref.map(Text::from),
            admission: request.admission,
            project: request.project,
            priority: request.priority,
            kinds: request.kinds,
            wanted: request.wanted,
            failures: 0,
            last_failure_at: None,
            subjects: Records::new(),
            branches: Records::new(),
            duties: request.duties,
            seats: Records::new(),
            promises: Records::new(),
            features: request.features.into_iter().map(|(name, source)| (name.into(), source)).collect(),
            title: request.title.filter(|title| !title.is_empty()).map(Text::from),
            started_by: request.started_by,
        };
        for branch in request.branches {
            spec.branches.append(0, branch).expect("a request holds fewer than 2^32 branches");
        }
        for mut seat in request.seats {
            seat.failed = None;
            seat.retired = false;
            seat.replacements = 0;
            spec.seats.append(0, seat).expect("a request holds fewer than 2^32 seats");
        }
        for (id, promise) in request.promises {
            let row = Promise {
                id,
                label: promise.label.into(),
                kind: promise.kind.into(),
                target: promise.target,
                source: promise.source,
                owner: promise.owner,
                progress: State::new(Progress::Pending, now),
                submissions: Records::new(),
            };
            spec.promises.append(0, row).expect("a request holds fewer than 2^32 promises");
        }
        Ok((spec, ConvoyState::Open { retired_duties: BTreeSet::new() }))
    }
}

/// No seat is above itself: following parents from any seat ends at the root
/// within as many steps as there are seats. Parents are known seats here.
fn acyclic(seats: &[Seat]) -> bool {
    let parent: BTreeMap<SeatName, Option<&SeatName>> = seats.iter().map(|seat| (seat.name(), seat.parent.as_ref())).collect();
    seats.iter().all(|seat| {
        let mut at = seat.parent.as_ref();
        for _ in 0..seats.len() {
            match at {
                None => return true,
                Some(name) => at = parent.get(name).copied().flatten(),
            }
        }
        at.is_none()
    })
}

fn authorised(h: &mut Handle<'_, Convoy>, authority: &Ref<Authorisation>) -> bool {
    h.read(authority).copied().unwrap_or(false)
}

/// Spec order for an existing promise: unknown, then settled; the edge's own
/// rule follows.
fn open_promise<'a>(h: &Handle<'a, Convoy>, id: PromiseId) -> Result<&'a Promise, ConvoyRefusal> {
    match h.spec().promise(id) {
        None => Err(ConvoyRefusal::UnknownPromise),
        Some((_, promise)) if promise.open() => Ok(promise),
        Some(_) => Err(ConvoyRefusal::PromiseSettled),
    }
}

/// Retraction authority by source; an operator may retract anything. A
/// crew-declared promise is its owner's alone before any submission, and its
/// owner's supervisor's after.
fn may_retract(promise: &Promise, by: &SeatName, authority: Authority) -> bool {
    match authority {
        Authority::Operator => true,
        Authority::ConvoySupervisor => promise.source == PromiseSource::Template,
        Authority::Dispatcher => promise.source == PromiseSource::Dispatch,
        Authority::Owner => promise.source == PromiseSource::Crew && *by == promise.owner && promise.submissions.is_empty(),
        Authority::OwnerSupervisor => promise.source == PromiseSource::Crew && !promise.submissions.is_empty(),
    }
}

/// A verdict that keeps follows the same source rule, except that an owner
/// never keeps its own promise, and the owner's supervisor may keep a
/// crew-declared promise before anything is submitted.
fn may_keep(promise: &Promise, authority: Authority) -> bool {
    match authority {
        Authority::Operator => true,
        Authority::ConvoySupervisor => promise.source == PromiseSource::Template,
        Authority::Dispatcher => promise.source == PromiseSource::Dispatch,
        Authority::Owner => false,
        Authority::OwnerSupervisor => promise.source == PromiseSource::Crew,
    }
}

/// Handoff: the owner, its supervisor or an operator.
fn may_reassign(promise: &Promise, by: &SeatName, authority: Authority) -> bool {
    match authority {
        Authority::Operator | Authority::OwnerSupervisor => true,
        Authority::Owner => *by == promise.owner,
        Authority::ConvoySupervisor | Authority::Dispatcher => false,
    }
}

// The kind is opaque here, as in the spec: the write path declares only a
// kind the convoy froze (`crate::kinds`).
fn gate_declare(h: &mut Handle<'_, Convoy>, declare: &Declare) -> Result<(), ConvoyRefusal> {
    if h.spec().promise(declare.promise).is_some() {
        return Err(ConvoyRefusal::PromiseExists);
    }
    let (_, owner) = h.spec().seat(&declare.owner).ok_or(ConvoyRefusal::UnknownSeat)?;
    if owner.retired {
        return Err(ConvoyRefusal::SeatRetired);
    }
    Ok(())
}

fn gate_submit(h: &mut Handle<'_, Convoy>, submit: &Submit) -> Result<(), ConvoyRefusal> {
    let promise = open_promise(h, submit.promise)?;
    if submit.by != promise.owner {
        return Err(ConvoyRefusal::NotOwner);
    }
    if !h.read(&submit.durable).copied().unwrap_or(false) {
        return Err(ConvoyRefusal::NotDurable);
    }
    Ok(())
}

fn gate_reject(h: &mut Handle<'_, Convoy>, reject: &Reject) -> Result<(), ConvoyRefusal> {
    if open_promise(h, reject.promise)?.progress.value != Progress::Submitted {
        return Err(ConvoyRefusal::NotSubmitted);
    }
    Ok(())
}

// Observed evidence must name the current submission of a Submitted promise.
fn gate_keep(h: &mut Handle<'_, Convoy>, keep: &Keep) -> Result<(), ConvoyRefusal> {
    match keep {
        Keep::Observed { promise, submission } => {
            let promise = open_promise(h, *promise)?;
            // Saturating is exact: record positions are u32, so no promise
            // holds more submissions than u32::MAX.
            let current = u32::try_from(promise.submissions.len()).unwrap_or(u32::MAX);
            if promise.progress.value != Progress::Submitted || *submission != current {
                return Err(ConvoyRefusal::StaleEvidence);
            }
            Ok(())
        }
        Keep::Verdict { promise, authority, reason, .. } => {
            // Once the convoy ended, only an operator decides.
            if !matches!(h.state(), ConvoyState::Open { .. }) && *authority != Authority::Operator {
                return Err(ConvoyRefusal::NotOpen);
            }
            if !may_keep(open_promise(h, *promise)?, *authority) || reason.is_empty() {
                return Err(ConvoyRefusal::Unauthorised);
            }
            Ok(())
        }
    }
}

fn gate_retract(h: &mut Handle<'_, Convoy>, retract: &Retract) -> Result<(), ConvoyRefusal> {
    if !matches!(h.state(), ConvoyState::Open { .. }) && retract.authority != Authority::Operator {
        return Err(ConvoyRefusal::NotOpen);
    }
    if !may_retract(open_promise(h, retract.promise)?, &retract.by, retract.authority) || retract.reason.is_empty() {
        return Err(ConvoyRefusal::Unauthorised);
    }
    Ok(())
}

fn gate_reassign(h: &mut Handle<'_, Convoy>, reassign: &Reassign) -> Result<(), ConvoyRefusal> {
    if !may_reassign(open_promise(h, reassign.promise)?, &reassign.by, reassign.authority) {
        return Err(ConvoyRefusal::Unauthorised);
    }
    let (_, owner) = h.spec().seat(&reassign.to).ok_or(ConvoyRefusal::UnknownSeat)?;
    if owner.retired {
        return Err(ConvoyRefusal::SeatRetired);
    }
    Ok(())
}

fn gate_retire_duty(h: &mut Handle<'_, Convoy>, retire: &RetireDuty) -> Result<(), ConvoyRefusal> {
    if !authorised(h, &retire.authority) {
        return Err(ConvoyRefusal::Unauthorised);
    }
    if !h.spec().holding(h.state().retired()).contains(&retire.duty) {
        return Err(ConvoyRefusal::UnknownDuty);
    }
    Ok(())
}

fn gate_add_seat(h: &mut Handle<'_, Convoy>, add: &AddSeat) -> Result<(), ConvoyRefusal> {
    if !authorised(h, &add.authority) {
        return Err(ConvoyRefusal::Unauthorised);
    }
    if h.spec().seat(&add.seat).is_some() {
        return Err(ConvoyRefusal::SeatExists);
    }
    let (_, parent) = h.spec().seat(&add.parent).ok_or(ConvoyRefusal::UnknownSeat)?;
    if parent.retired {
        return Err(ConvoyRefusal::SeatRetired);
    }
    let limit = Limits::read(h.read(&Limits::reference())).seats;
    // Unlike admission, the incoming seat is not in the table yet.
    if h.spec().seats.len() + 1 > limit {
        return Err(ConvoyRefusal::SeatsFull);
    }
    Ok(())
}

fn gate_resupervise(h: &mut Handle<'_, Convoy>, change: &Resupervise) -> Result<(), ConvoyRefusal> {
    if !authorised(h, &change.authority) {
        return Err(ConvoyRefusal::Unauthorised);
    }
    if h.spec().seat(&change.seat).is_none() {
        return Err(ConvoyRefusal::UnknownSeat);
    }
    Ok(())
}

fn gate_deliver(h: &mut Handle<'_, Convoy>, deliver: &Deliver) -> Result<(), ConvoyRefusal> {
    if !h.spec().started() {
        return Err(ConvoyRefusal::NotStarted);
    }
    let outstanding = h.spec().outstanding();
    if !outstanding.is_empty() {
        return Err(ConvoyRefusal::PromisesOutstanding(outstanding));
    }
    let holding = h.spec().holding(h.state().retired());
    if !holding.is_empty() {
        return Err(ConvoyRefusal::DutyHolds(holding));
    }
    let Some(uncovered) = &deliver.uncovered else { return Ok(()) };
    match h.read(uncovered) {
        None => Err(ConvoyRefusal::UncoveredUnread),
        Some(uncovered) if !uncovered.is_empty() => Err(ConvoyRefusal::WorkUncovered(uncovered.clone())),
        Some(_) => Ok(()),
    }
}

// Spec: an unauthorised verdict and an empty reason both refuse `Unauthorised`.
fn gate_fail_seat(h: &mut Handle<'_, Convoy>, fail: &FailSeat) -> Result<(), ConvoyRefusal> {
    if !authorised(h, &fail.authority) || fail.reason.is_empty() {
        return Err(ConvoyRefusal::Unauthorised);
    }
    let (_, seat) = h.spec().seat(&fail.seat).ok_or(ConvoyRefusal::UnknownSeat)?;
    if seat.failed.is_some() {
        return Err(ConvoyRefusal::SeatFailed);
    }
    Ok(())
}

fn gate_link(h: &mut Handle<'_, Convoy>, link: &Link) -> Result<(), ConvoyRefusal> {
    if !authorised(h, &link.authority) {
        return Err(ConvoyRefusal::Unauthorised);
    }
    if h.spec().linked().contains(&link.subject) {
        return Err(ConvoyRefusal::SubjectLinked);
    }
    Ok(())
}

fn gate_unlink(h: &mut Handle<'_, Convoy>, unlink: &Unlink) -> Result<(), ConvoyRefusal> {
    if !authorised(h, &unlink.authority) {
        return Err(ConvoyRefusal::Unauthorised);
    }
    if !h.spec().linked().contains(&unlink.subject) {
        return Err(ConvoyRefusal::UnknownSubject);
    }
    Ok(())
}

fn gate_rename(h: &mut Handle<'_, Convoy>, rename: &Rename) -> Result<(), ConvoyRefusal> {
    if !authorised(h, &rename.authority) {
        return Err(ConvoyRefusal::Unauthorised);
    }
    Ok(())
}

// Spec: an unauthorised decision and an empty reason both refuse `Unauthorised`.
fn gate_abandon(h: &mut Handle<'_, Convoy>, abandon: &Abandon) -> Result<(), ConvoyRefusal> {
    if !authorised(h, &abandon.authority) || abandon.reason.is_empty() {
        Err(ConvoyRefusal::Unauthorised)
    } else {
        Ok(())
    }
}

fn gate_retire(h: &mut Handle<'_, Convoy>, retire: &Retire) -> Result<(), ConvoyRefusal> {
    match h.read(&retire.holds) {
        None => Err(ConvoyRefusal::HoldsUnread),
        Some(holds) if !holds.is_empty() => Err(ConvoyRefusal::Held(holds.clone())),
        Some(_) => Ok(()),
    }
}

// Record effects write rows and leave the state as it is. Every effect below
// is declared from Open only, so the engine hands it an Open state; any other
// state is returned as given, which the engine refuses as a fault (its label
// is not a declared target) rather than store.

fn declare(h: &mut Handle<'_, Convoy>, state: ConvoyState, declare: &Declare) -> ConvoyState {
    let row = Promise {
        id: declare.promise,
        label: declare.label.as_str().into(),
        kind: declare.kind.as_str().into(),
        target: declare.target.clone(),
        source: PromiseSource::Crew,
        owner: declare.owner.clone(),
        progress: State::new(Progress::Pending, h.now()),
        submissions: Records::new(),
    };
    h.write(ConvoyWrite::Promise(row));
    state
}

// Submitting again replaces the current submission: the earlier one stays as
// a row, and the promise stays Submitted.
fn submit(h: &mut Handle<'_, Convoy>, state: ConvoyState, submit: &Submit) -> ConvoyState {
    if let Some((position, promise)) = h.spec().promise(submit.promise) {
        let submission = Submission { address: submit.address.clone(), revision: submit.revision.as_str().into(), by: submit.by.clone() };
        h.write(ConvoyWrite::Submission { promise: position, submission });
        if promise.progress.value != Progress::Submitted {
            h.write(ConvoyWrite::Progress { promise: position, progress: State::new(Progress::Submitted, h.now()) });
        }
    }
    state
}

fn progress(h: &mut Handle<'_, Convoy>, state: ConvoyState, promise: PromiseId, to: Progress) -> ConvoyState {
    if let Some((position, _)) = h.spec().promise(promise) {
        h.write(ConvoyWrite::Progress { promise: position, progress: State::new(to, h.now()) });
    }
    state
}

// Reassigning to the current owner is an accepted edge that writes nothing.
fn reassign(h: &mut Handle<'_, Convoy>, state: ConvoyState, reassign: &Reassign) -> ConvoyState {
    if let Some((position, promise)) = h.spec().promise(reassign.promise) {
        if promise.owner != reassign.to {
            h.write(ConvoyWrite::Owner { promise: position, owner: reassign.to.clone() });
        }
    }
    state
}

fn add_seat(h: &mut Handle<'_, Convoy>, state: ConvoyState, add: &AddSeat) -> ConvoyState {
    let seat = Seat {
        role: add.seat.role.clone(),
        seat: add.seat.seat.clone(),
        parent: Some(add.parent.clone()),
        supervised_by: add.supervised_by.clone(),
        failed: None,
        retired: false,
        replacements: 0,
    };
    h.write(ConvoyWrite::Seat(seat));
    state
}

// Re-pointing to the current supervisor is an accepted edge that writes nothing.
fn resupervise(h: &mut Handle<'_, Convoy>, state: ConvoyState, change: &Resupervise) -> ConvoyState {
    if let Some((position, seat)) = h.spec().seat(&change.seat) {
        if seat.supervised_by != change.supervised_by {
            h.write(ConvoyWrite::Supervisor { seat: position, supervised_by: change.supervised_by.clone() });
        }
    }
    state
}

fn retire_duty(_: &mut Handle<'_, Convoy>, state: ConvoyState, retire: &RetireDuty) -> ConvoyState {
    match state {
        ConvoyState::Open { mut retired_duties } => {
            retired_duties.insert(retire.duty);
            ConvoyState::Open { retired_duties }
        }
        other => other,
    }
}

// Only one row of a subject is linked at a time; the gate saw it.
fn unlink(h: &mut Handle<'_, Convoy>, state: ConvoyState, unlink: &Unlink) -> ConvoyState {
    let linked: Vec<Position> = h
        .spec()
        .subjects
        .iter()
        .filter(|row| !row.record.unlinked && row.record.subject == unlink.subject)
        .map(|row| row.position)
        .collect();
    for subject in linked {
        h.write(ConvoyWrite::Unlinked { subject });
    }
    state
}

fn deliver(_: &mut Handle<'_, Convoy>, state: ConvoyState, deliver: &Deliver) -> ConvoyState {
    match state {
        ConvoyState::Open { retired_duties } => ConvoyState::Delivered { retired_duties, disposition: deliver.disposition.as_str().into() },
        other => other,
    }
}

fn abandon(_: &mut Handle<'_, Convoy>, state: ConvoyState, abandon: &Abandon) -> ConvoyState {
    match state {
        ConvoyState::Open { retired_duties } => {
            ConvoyState::Abandoned { retired_duties, cause: abandon.cause, reason: abandon.reason.as_str().into() }
        }
        other => other,
    }
}

fn gate_retire_seat(h: &mut Handle<'_, Convoy>, retire: &RetireSeat) -> Result<(), ConvoyRefusal> {
    if !authorised(h, &retire.authority) {
        return Err(ConvoyRefusal::Unauthorised);
    }
    let (_, seat) = h.spec().seat(&retire.seat).ok_or(ConvoyRefusal::UnknownSeat)?;
    if seat.retired {
        return Err(ConvoyRefusal::SeatRetired);
    }
    let outstanding: BTreeSet<_> =
        h.spec().promises.iter().filter(|r| r.record.owner == retire.seat && r.record.open()).map(|r| r.record.id).collect();
    if !outstanding.is_empty() {
        return Err(ConvoyRefusal::PromisesOutstanding(outstanding));
    }
    let duties: BTreeSet<_> = h
        .spec()
        .duties
        .iter()
        .filter(|(id, d)| {
            d.owner == retire.seat
                && match &d.scope {
                    DutyScope::Lifetime => !h.state().retired().contains(id),
                    DutyScope::WhileOpen { promises } => promises.iter().any(|p| h.spec().promise(*p).is_some_and(|(_, p)| p.open())),
                }
        })
        .map(|(id, _)| *id)
        .collect();
    if !duties.is_empty() {
        return Err(ConvoyRefusal::DutyHolds(duties));
    }
    Ok(())
}

fn gate_replace_seat(h: &mut Handle<'_, Convoy>, replace: &ReplaceSeat) -> Result<(), ConvoyRefusal> {
    let (_, seat) = h.spec().seat(&replace.0).ok_or(ConvoyRefusal::UnknownSeat)?;
    if seat.retired {
        return Err(ConvoyRefusal::SeatRetired);
    }
    let count = seat.replacements;
    let limit = Limits::read(h.read(&Limits::reference())).replacements;
    if count >= limit {
        return Err(ConvoyRefusal::ReplacementsExhausted);
    }
    Ok(())
}

fn gate_relaunch(h: &mut Handle<'_, Convoy>, relaunch: &Relaunch) -> Result<(), ConvoyRefusal> {
    if !h.spec().started() {
        return Err(ConvoyRefusal::NotStarted);
    }
    let retiring: BTreeSet<&SeatName> = relaunch.configuration.iter().flat_map(|configuration| &configuration.retire).collect();
    let mut named = BTreeSet::new();
    for name in &relaunch.seats {
        if !named.insert(name.clone()) {
            return Err(ConvoyRefusal::SeatExists);
        }
        let (_, seat) = h.spec().seat(name).ok_or(ConvoyRefusal::UnknownSeat)?;
        if seat.retired || retiring.contains(name) {
            return Err(ConvoyRefusal::SeatRetired);
        }
    }
    match &relaunch.configuration {
        Some(configuration) => gate_configuration(h, configuration),
        None => Ok(()),
    }
}

/// The configuration's seats: each retired one is known, the live ones fit the limit, and each new
/// one is new, its parent known and staying.
fn gate_configuration(h: &mut Handle<'_, Convoy>, configuration: &Configuration) -> Result<(), ConvoyRefusal> {
    let retiring: BTreeSet<&SeatName> = configuration.retire.iter().collect();
    for name in &configuration.retire {
        h.spec().seat(name).ok_or(ConvoyRefusal::UnknownSeat)?;
    }
    let live = h.spec().seats.iter().filter(|row| !row.record.retired && !retiring.contains(&row.record.name())).count();
    if live + configuration.seats.len() > Limits::read(h.read(&Limits::reference())).seats {
        return Err(ConvoyRefusal::SeatsFull);
    }
    let mut known: BTreeSet<SeatName> = h.spec().seats.iter().map(|row| row.record.name()).collect();
    for seat in &configuration.seats {
        if seat.parent.as_ref().is_some_and(|parent| !known.contains(parent) || retiring.contains(parent)) {
            return Err(ConvoyRefusal::UnknownSeat);
        }
        if !known.insert(seat.name()) {
            return Err(ConvoyRefusal::SeatExists);
        }
    }
    Ok(())
}

// A lifetime duty owned by one of the seats the configuration brings holds the convoy open, as
// admission asks of any other.
fn gate_start(h: &mut Handle<'_, Convoy>, start: &Start) -> Result<(), ConvoyRefusal> {
    if h.spec().started() {
        return Err(ConvoyRefusal::Started);
    }
    if !start.duties.values().any(|duty| duty.scope == DutyScope::Lifetime) {
        return Err(ConvoyRefusal::NoObligations);
    }
    gate_configuration(h, &start.configuration)?;
    let seats: BTreeSet<SeatName> = start.configuration.seats.iter().map(Seat::name).collect();
    if !start.duties.values().all(|duty| seats.contains(&duty.owner)) {
        return Err(ConvoyRefusal::UnknownSeat);
    }
    Ok(())
}

fn gate_want(h: &mut Handle<'_, Convoy>, want: &Want) -> Result<(), ConvoyRefusal> {
    if !h.spec().started() && want.wanted.is_none() {
        return Err(ConvoyRefusal::NotStarted);
    }
    Ok(())
}

fn gate_count_failures(h: &mut Handle<'_, Convoy>, count: &CountFailures) -> Result<(), ConvoyRefusal> {
    if !h.spec().started() {
        return Err(ConvoyRefusal::NotStarted);
    }
    if count.failures > 0 && count.last_failure_at.is_none() {
        return Err(ConvoyRefusal::StaleEvidence);
    }
    Ok(())
}

/// Applies `configuration`: nothing newer is wanted, and no failure counts against it yet.
fn configure(h: &mut Handle<'_, Convoy>, configuration: &Configuration) {
    h.write(ConvoyWrite::Configured {
        workflow_ref: configuration.workflow_ref.as_str().into(),
        admission: configuration.admission.clone(),
        kinds: configuration.kinds.clone(),
    });
    if h.spec().wanted.is_some() {
        h.write(ConvoyWrite::Wanted(None));
    }
    for name in &configuration.retire {
        if let Some((seat, row)) = h.spec().seat(name) {
            if !row.retired {
                h.write(ConvoyWrite::Retired { seat });
            }
        }
    }
    for seat in &configuration.seats {
        h.write(ConvoyWrite::Seat(Seat { failed: None, retired: false, replacements: 0, ..seat.clone() }));
    }
    let held: BTreeSet<(Text, Text)> =
        h.spec().branches.iter().map(|row| (row.record.repository.clone(), row.record.branch.clone())).collect();
    for branch in &configuration.branches {
        if !held.contains(&(branch.repository.clone(), branch.branch.clone())) {
            h.write(ConvoyWrite::Branch(branch.clone()));
        }
    }
}

/// Forgets the failures counted so far; those up to the last one stay counted.
fn forgive(h: &mut Handle<'_, Convoy>) {
    if h.spec().failures > 0 {
        h.write(ConvoyWrite::Failures { failures: 0, last_failure_at: h.spec().last_failure_at });
    }
}

fn start(h: &mut Handle<'_, Convoy>, state: ConvoyState, start: &Start) -> ConvoyState {
    configure(h, &start.configuration);
    h.write(ConvoyWrite::Duties(start.duties.clone()));
    state
}

fn relaunch(h: &mut Handle<'_, Convoy>, state: ConvoyState, relaunch: &Relaunch) -> ConvoyState {
    if let Some(configuration) = &relaunch.configuration {
        configure(h, configuration);
    }
    if relaunch.configuration.is_some() || relaunch.cause == RelaunchCause::Resume {
        forgive(h);
    }
    for name in &relaunch.seats {
        if let Some((seat, row)) = h.spec().seat(name) {
            h.write(ConvoyWrite::Relaunched { seat, count: row.replacements + 1 });
        }
    }
    state
}
