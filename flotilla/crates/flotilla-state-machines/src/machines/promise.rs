//! Promise: one thing somebody owes a convoy, as a record of its own (spec
//! `machines/promises.qnt`; #5904).
//!
//! `Pending → Submitted → Kept | Dropped`. A promise says who owes it, who
//! asked for it, and the conditions that say when it is met. Each try at it is
//! kept, with the answers given to it. It is kept when all its conditions are
//! true at the same time for its latest try, or when somebody decides that it
//! is, saying why ([`Decide`]). A kept or dropped promise never changes again.
//!
//! A condition is a filter on a table. The machine never reads the filter: the
//! world answers whether it holds for a try ([`Holds`]), and one it can't answer
//! is not met. A condition that waits on somebody needs more than its filter:
//! their latest answer to the latest try must be a yes, and a change request
//! must still be at the commit they accepted ([`Head`]). A try at anything else
//! has no commit that can move.
//!
//! `met_since` is what was last recorded of a condition ([`Look`]), for its
//! owner to be told what is left. [`Keep`] never rests on it: it judges every
//! condition again. So one kept by its conditions has them all recorded as met,
//! and one kept by a decision has none: a decision rests on no condition, and
//! clears what was recorded ([`decided`]). Who decided and why is in the log.
//!
//! Who may take an edge is not among the machine's rules: what takes the
//! command checks it. A drop's or a decision's reason, like every edge's arguments, is in the
//! log.
//!
//! The stored kind is `Resource<Promise>` (code `pm`), declared by
//! [`PromiseSpec`]. This build follows, copies and archives the ones another
//! home's later build writes, and writes none: the convoy's own promises
//! (`machines/convoy.rs`) are the ones its commands and views use.

use std::collections::BTreeSet;

use flotilla_schema::{
    adapt::{Adapter, AsColumns},
    Address, AddressKind, ColumnOf, Described, Edge as StoredEdge, EdgeError, Position, RecordRow, Records, RecordsFull, RecordsOf, Stored,
    Text, Timestamp,
};
use serde::{Deserialize, Serialize};

use crate::{
    edges, machines::convoy::ConvoyId, states, Admission, EdgeDef, Ended, Handle, Kind, Machine, MachineDef, RecordWrite, Ref, Resource,
    Source, StoredWrite, Table, Version, WrongState,
};

/// One of the things that must be true for the promise to be kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub struct Condition {
    /// What people call it, such as `merged`.
    #[store(intern = "cn")]
    pub name: Text,
    /// Whose answer it needs, if anybody's.
    pub waits_on: Option<Address>,
    /// The table the filter is on.
    #[store(intern = "tb")]
    pub table: Text,
    /// The filter, in the tables' own `where` language.
    pub r#where: Text,
    /// Since when it has been seen to hold for the latest try; absent while it hasn't, and on a
    /// promise kept by a decision.
    pub met_since: Option<Timestamp>,
}

/// What was said of a try.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub enum Verdict {
    #[store(code = "ac")]
    Accepted { note: Option<Text> },
    /// The reason goes to the owner, who still owes the promise.
    #[store(code = "sb")]
    SentBack { note: Text },
}

/// One answer to a try, and who gave it. Somebody's later answer to the same try replaces their earlier one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub struct Answer {
    pub by: Address,
    pub answer: Verdict,
}

/// What was handed in, at its revision, by whom, and what was said of it.
/// Indexed by address: each observation of a change request finds the promises it was handed in for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
#[store(index(name = "by_address", eq(address)))]
pub struct Try {
    pub address: Address,
    /// For a change request, its commit. Compared, never interpreted.
    pub revision: Text,
    pub by: Address,
    #[store(records)]
    pub answers: Records<Answer>,
}

/// The promise as asked for, with the tries at it since.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(
    kind = "Promise",
    code = "pm",
    state = PromiseState,
    index(name = "by_label", eq(convoy, label)),
    index(name = "by_owner", eq(owner), when(state in [Pending, Submitted]))
)]
pub struct PromiseSpec {
    pub convoy: ConvoyId,
    /// The name crews use, unique within the convoy: the record's name is made of both ([`record_name`]).
    #[store(intern = "pl")]
    pub label: Text,
    pub owner: Address,
    pub asked_by: Address,
    #[store(child)]
    pub conditions: Vec<Condition>,
    #[store(records)]
    pub tries: Records<Try>,
}

impl PromiseSpec {
    /// The latest try: the only one that can be answered, and the one the conditions are about.
    pub fn latest(&self) -> Option<&RecordRow<Try>> {
        self.tries.last()
    }
}

states! {
    /// The spec's `Progress`, less `NotAsked`, which is a promise with no record.
    pub enum PromiseState => PromiseLabel {
        Pending = "pe",
        Submitted = "su",
        #[store(level = "ok")]
        Kept = "ke",
        #[store(level = "neutral")]
        Dropped = "dr",
    }
}

/// The name of the promise `label` of `convoy`: a home holds one record of a name, so a second
/// promise with the label is refused. An index can't say it: rows of other homes are in the same
/// table, so the store's derive allows no unique index on a kind's own rows.
pub fn record_name(convoy: &ConvoyId, label: &str) -> String {
    format!("{}/{label}", convoy.name)
}

/// Asks for a promise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub convoy: ConvoyId,
    pub label: Text,
    pub owner: Address,
    pub asked_by: Address,
    pub conditions: Vec<Wanted>,
}

/// A condition as asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub name: Text,
    pub waits_on: Option<Address>,
    pub table: Text,
    pub r#where: Text,
}

/// Hands something in, as the promise's next try.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submit {
    pub address: Address,
    pub revision: Text,
    pub by: Address,
}

/// Accepts the try at `at`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accept {
    pub at: Position,
    pub by: Address,
    pub note: Option<Text>,
}

/// Sends the try at `at` back to the promise's owner, saying why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendBack {
    pub at: Position,
    pub by: Address,
    pub reason: Text,
}

/// Records which conditions hold now for the latest try.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look;

/// Keeps the promise: all its conditions hold now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keep;

/// Keeps the promise by somebody's decision, whatever was handed in and whichever conditions hold.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decide {
    pub by: Address,
    pub reason: Text,
}

/// Moves the promise to another owner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Give {
    pub to: Address,
    pub by: Address,
}

/// Drops the promise: nobody owes it any more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drop {
    pub by: Address,
    pub reason: Text,
}

edges! {
    pub enum PromiseEdge => PromiseEdgeKind {
        Submit(Submit) = "su",
        Accept(Accept) = "ac",
        SendBack(SendBack) = "sb",
        Look(Look) = "lo",
        Keep(Keep) = "ke",
        Decide(Decide) = "de",
        Give(Give) = "gi",
        Drop(Drop) = "dr",
    }
}

/// Whether a convoy is open, by [`open`]'s key.
pub struct ConvoyOpen;
impl Kind for ConvoyOpen {
    const NAME: &'static str = "convoy_open";
    type Value = bool;
}

pub fn open(convoy: &ConvoyId) -> Ref<ConvoyOpen> {
    Ref::new(format!("{}@{}", convoy.name, convoy.home))
}

/// Whether a condition's filter holds for a try, by [`holds`]'s key; absent when it can't be answered yet.
pub struct Holds;
impl Kind for Holds {
    const NAME: &'static str = "holds";
    type Value = bool;
}

/// The filter of `condition`, asked of `handed_in`.
pub fn holds(condition: &Condition, handed_in: &Try) -> Ref<Holds> {
    Ref::new(format!("{}\n{}\n{}\n{}", condition.table, condition.r#where, handed_in.address, handed_in.revision))
}

/// The commit a change request was last seen at, by [`head`]'s key; absent before it is seen.
pub struct Head;
impl Kind for Head {
    const NAME: &'static str = "head";
    type Value = Text;
}

pub fn head(change_request: &Address) -> Ref<Head> {
    Ref::new(change_request.as_str())
}

/// Why a promise's write was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromiseRefusal {
    /// The convoy isn't open, or isn't known here.
    ConvoyClosed,
    /// With no conditions it would be kept by any try.
    NoConditions,
    /// It is kept or dropped.
    Settled,
    /// Nothing is handed in that hasn't been sent back.
    NotSubmitted,
    /// The answer isn't about the latest try.
    NotLatest,
    NoReason,
    /// These conditions don't hold, by their place in the list.
    Left(BTreeSet<usize>),
    /// What holds is what was recorded last.
    Unchanged,
}

impl From<Ended<PromiseLabel>> for PromiseRefusal {
    fn from(_: Ended<PromiseLabel>) -> Self {
        PromiseRefusal::Settled
    }
}

/// Only Pending has edges missing, each of which needs a submitted try.
impl From<WrongState<PromiseLabel, PromiseEdgeKind>> for PromiseRefusal {
    fn from(_: WrongState<PromiseLabel, PromiseEdgeKind>) -> Self {
        PromiseRefusal::NotSubmitted
    }
}

/// What promise gates read.
pub trait PromiseWorld: Source<ConvoyOpen> + Source<Holds> + Source<Head> {}
impl<T: Source<ConvoyOpen> + Source<Holds> + Source<Head> + ?Sized> PromiseWorld for T {}

/// An in-memory promise world, for tests and replay.
#[derive(Default)]
pub struct MemoryPromiseWorld {
    pub open: Table<ConvoyOpen>,
    pub holds: Table<Holds>,
    pub heads: Table<Head>,
}

impl Source<ConvoyOpen> for MemoryPromiseWorld {
    fn lookup(&self, reference: &Ref<ConvoyOpen>) -> Option<(Version, &bool)> {
        self.open.lookup(reference)
    }
}

impl Source<Holds> for MemoryPromiseWorld {
    fn lookup(&self, reference: &Ref<Holds>) -> Option<(Version, &bool)> {
        self.holds.lookup(reference)
    }
}

impl Source<Head> for MemoryPromiseWorld {
    fn lookup(&self, reference: &Ref<Head>) -> Option<(Version, &Text)> {
        self.heads.lookup(reference)
    }
}

/// A write to the promise's own rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromiseWrite {
    Try(Try),
    Answer { at: Position, answer: Answer },
    Conditions { before: Vec<Condition>, after: Vec<Condition> },
    Owner(Address),
}

impl RecordWrite<PromiseSpec> for PromiseWrite {
    fn field(&self) -> &'static str {
        match self {
            PromiseWrite::Try(_) | PromiseWrite::Answer { .. } => "tries",
            PromiseWrite::Conditions { .. } => "conditions",
            PromiseWrite::Owner(_) => "owner",
        }
    }

    fn apply(&self, spec: &mut PromiseSpec, version: u64) -> Result<(), RecordsFull> {
        match self {
            PromiseWrite::Try(handed_in) => spec.tries.append(version, handed_in.clone()).map(drop),
            PromiseWrite::Answer { at, answer } => match spec.tries.get_mut(*at) {
                Some(row) => row.answers.append(version, answer.clone()).map(drop),
                None => Ok(()),
            },
            PromiseWrite::Conditions { after, .. } => {
                spec.conditions.clone_from(after);
                Ok(())
            }
            PromiseWrite::Owner(owner) => {
                spec.owner = owner.clone();
                Ok(())
            }
        }
    }
}

const TRIES: RecordsOf<Resource<Promise>, Try> = RecordsOf::new("tries");
/// The one root column an edge sets, beside the state.
const OWNER: ColumnOf<Resource<Promise>, Address> =
    ColumnOf::new("owner", <AsColumns as Adapter<Address>>::TABLES, <AsColumns as Adapter<Address>>::encode);

impl StoredWrite<Resource<Promise>> for PromiseWrite {
    fn store(&self, edge: StoredEdge<Resource<Promise>>) -> Result<StoredEdge<Resource<Promise>>, EdgeError> {
        match self {
            PromiseWrite::Try(handed_in) => edge.append(TRIES, handed_in),
            PromiseWrite::Answer { at, answer } => edge.append_in(TRIES, *at, Try::ANSWERS, answer),
            PromiseWrite::Conditions { before, after } => edge.replace_children("conditions", before, after),
            PromiseWrite::Owner(owner) => edge.set(OWNER, owner),
        }
    }
}

/// The Promise machine.
pub struct Promise;

impl Machine for Promise {
    const NAME: &'static str = "Promise";
    const DESCRIBED: &'static [Described] = &[Described::Titled {
        title: "Promises",
        holds: "What each convoy still owes or has kept, on hosts that record promises on their own. One kept by \
                somebody's decision has no condition with a met_since, and a Decide entry in its log.",
    }];
    type Request = Ask;
    type Spec = PromiseSpec;
    type State = PromiseState;
    type Edge = PromiseEdge;
    type Write = PromiseWrite;
    type Refusal = PromiseRefusal;
    type World = dyn PromiseWorld;

    fn definition() -> MachineDef<Self> {
        use PromiseLabel::*;
        MachineDef::new(Pending)
            .edge(
                EdgeDef::<Self, Submit>::new()
                    .from([Pending, Submitted])
                    .to([Submitted])
                    .writes(["tries", "conditions"])
                    .ungated("anything can be handed in while the promise is owed: its conditions judge it")
                    .effect(submit),
            )
            .edge(
                EdgeDef::<Self, Accept>::new()
                    .from([Submitted])
                    .to([Submitted])
                    .writes(["tries"])
                    .gate("the answer is about the latest try", |h, accept| about_latest(h, accept.at))
                    .effect(accept),
            )
            .edge(
                EdgeDef::<Self, SendBack>::new()
                    .from([Submitted])
                    .to([Pending])
                    .writes(["tries", "conditions"])
                    .gate("the answer is about the latest try, and says why", gate_send_back)
                    .effect(send_back),
            )
            .edge(
                EdgeDef::<Self, Look>::new()
                    .from([Submitted])
                    .to([Submitted])
                    .writes(["conditions"])
                    .gate("a condition holds that wasn't recorded, or no longer holds", gate_look)
                    .effect(|h, _, _| {
                        record(h);
                        PromiseState::Submitted
                    }),
            )
            .edge(
                EdgeDef::<Self, Keep>::new()
                    .from([Submitted])
                    .to([Kept])
                    .writes(["conditions"])
                    .gate("every condition holds now for the latest try", gate_keep)
                    .effect(|h, _, _| {
                        record(h);
                        PromiseState::Kept
                    }),
            )
            .edge(
                EdgeDef::<Self, Decide>::new()
                    .from([Pending, Submitted])
                    .to([Kept])
                    .writes(["conditions"])
                    .gate("a reason is given", |_, decide| reason_given(&decide.reason))
                    .effect(|h, _, _| {
                        forget(h);
                        PromiseState::Kept
                    }),
            )
            .edge(
                EdgeDef::<Self, Give>::new()
                    .from([Pending, Submitted])
                    .stays()
                    .writes(["owner"])
                    .gate("the new owner isn't the owner already", |h, give| {
                        if give.to == h.spec().owner {
                            Err(PromiseRefusal::Unchanged)
                        } else {
                            Ok(())
                        }
                    })
                    .effect(|h, state, give| {
                        h.write(PromiseWrite::Owner(give.to.clone()));
                        state
                    }),
            )
            .edge(
                EdgeDef::<Self, Drop>::new()
                    .from([Pending, Submitted])
                    .to([Dropped])
                    .gate("a reason is given", |_, drop| reason_given(&drop.reason))
                    .effect(|_, _, _| PromiseState::Dropped),
            )
            .end(Kept, "the promise was kept")
            .end(Dropped, "the promise was dropped")
    }

    fn admit(admission: &mut Admission<'_, Promise>, ask: Ask) -> Result<(PromiseSpec, PromiseState), PromiseRefusal> {
        if !admission.read(&open(&ask.convoy)).copied().unwrap_or(false) {
            return Err(PromiseRefusal::ConvoyClosed);
        }
        if ask.conditions.is_empty() {
            return Err(PromiseRefusal::NoConditions);
        }
        let conditions = ask.conditions.into_iter().map(|wanted| Condition {
            name: wanted.name,
            waits_on: wanted.waits_on,
            table: wanted.table,
            r#where: wanted.r#where,
            met_since: None,
        });
        let spec = PromiseSpec {
            convoy: ask.convoy,
            label: ask.label,
            owner: ask.owner,
            asked_by: ask.asked_by,
            conditions: conditions.collect(),
            tries: Records::new(),
        };
        Ok((spec, PromiseState::Pending))
    }
}

/// Whether the promise was kept by somebody's decision, not by its conditions, as its rows tell it.
pub fn decided(promise: &Resource<Promise>) -> bool {
    *promise.state() == PromiseState::Kept && promise.spec().conditions.iter().any(|condition| condition.met_since.is_none())
}

/// The conditions that don't hold now for the latest try, by their place in the list: what is left.
pub fn left(h: &mut Handle<'_, Promise>) -> BTreeSet<usize> {
    let spec = h.spec();
    let Some(latest) = spec.latest() else { return (0..spec.conditions.len()).collect() };
    let unmet = spec.conditions.iter().enumerate().filter(|(_, condition)| !met(h, condition, &latest.record));
    unmet.map(|(place, _)| place).collect()
}

fn met(h: &mut Handle<'_, Promise>, condition: &Condition, latest: &Try) -> bool {
    let filter = h.read(&holds(condition, latest)).copied().unwrap_or(false);
    filter && condition.waits_on.as_ref().is_none_or(|who| accepted(h, who, latest))
}

/// Whether `who`'s yes to `latest` counts now: it is their latest answer, and a change request is
/// still at the commit it was given for.
fn accepted(h: &mut Handle<'_, Promise>, who: &Address, latest: &Try) -> bool {
    let answer = latest.answers.rows().iter().rev().find(|row| row.record.by == *who);
    answer.is_some_and(|row| matches!(row.record.answer, Verdict::Accepted { .. }))
        && (latest.address.kind() != AddressKind::ChangeRequest || h.read(&head(&latest.address)) == Some(&latest.revision))
}

fn about_latest(h: &Handle<'_, Promise>, at: Position) -> Result<(), PromiseRefusal> {
    if h.spec().latest().is_some_and(|latest| latest.position == at) {
        Ok(())
    } else {
        Err(PromiseRefusal::NotLatest)
    }
}

fn reason_given(reason: &Text) -> Result<(), PromiseRefusal> {
    if reason.trim().is_empty() {
        Err(PromiseRefusal::NoReason)
    } else {
        Ok(())
    }
}

fn gate_send_back(h: &mut Handle<'_, Promise>, send_back: &SendBack) -> Result<(), PromiseRefusal> {
    about_latest(h, send_back.at)?;
    reason_given(&send_back.reason)
}

fn gate_look(h: &mut Handle<'_, Promise>, _: &Look) -> Result<(), PromiseRefusal> {
    let left = left(h);
    let recorded = h.spec().conditions.iter().enumerate().filter(|(_, condition)| condition.met_since.is_none());
    if recorded.map(|(place, _)| place).eq(left.iter().copied()) {
        Err(PromiseRefusal::Unchanged)
    } else {
        Ok(())
    }
}

fn gate_keep(h: &mut Handle<'_, Promise>, _: &Keep) -> Result<(), PromiseRefusal> {
    let left = left(h);
    if left.is_empty() {
        Ok(())
    } else {
        Err(PromiseRefusal::Left(left))
    }
}

fn submit(h: &mut Handle<'_, Promise>, _: PromiseState, submit: &Submit) -> PromiseState {
    h.write(PromiseWrite::Try(Try {
        address: submit.address.clone(),
        revision: submit.revision.clone(),
        by: submit.by.clone(),
        answers: Records::new(),
    }));
    forget(h);
    PromiseState::Submitted
}

fn accept(h: &mut Handle<'_, Promise>, _: PromiseState, accept: &Accept) -> PromiseState {
    let answer = Answer { by: accept.by.clone(), answer: Verdict::Accepted { note: accept.note.clone() } };
    h.write(PromiseWrite::Answer { at: accept.at, answer });
    PromiseState::Submitted
}

fn send_back(h: &mut Handle<'_, Promise>, _: PromiseState, send_back: &SendBack) -> PromiseState {
    let answer = Answer { by: send_back.by.clone(), answer: Verdict::SentBack { note: send_back.reason.clone() } };
    h.write(PromiseWrite::Answer { at: send_back.at, answer });
    forget(h);
    PromiseState::Pending
}

/// Records which conditions hold now, keeping since when for those that already did.
fn record(h: &mut Handle<'_, Promise>) {
    let (left, now) = (left(h), h.now());
    set_met(h, |place, condition| (!left.contains(&place)).then(|| condition.met_since.unwrap_or(now)));
}

/// Records no condition as holding: none is known to for a try not looked at yet, nor for one sent
/// back, and a decision rests on none.
fn forget(h: &mut Handle<'_, Promise>) {
    set_met(h, |_, _| None);
}

fn set_met(h: &mut Handle<'_, Promise>, since: impl Fn(usize, &Condition) -> Option<Timestamp>) {
    let before = &h.spec().conditions;
    let of = |(place, condition): (usize, &Condition)| Condition { met_since: since(place, condition), ..condition.clone() };
    let after: Vec<Condition> = before.iter().enumerate().map(of).collect();
    if *before != after {
        h.write(PromiseWrite::Conditions { before: before.clone(), after });
    }
}
