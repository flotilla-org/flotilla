//! This home's Convoy writer (#3587 layer 6).
//!
//! [`ConvoyEngine`] implements [`flotilla_resources::convoy::engine::EngineConvoys`] over this
//! home's engine Convoys ([`super::convoys::Convoys`]). Each method maps the crew `(vessel, role)`
//! and promise ids its callers use through [`super::convoy_map`], records what the gates take as
//! given (a project's existence, a reference's durability, an operator's authority) in the world,
//! applies the edges under one writer lock, and returns the machine's refusal to the caller.
//! Its followers hear of each edit from the log.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_address::Address;
use flotilla_protocol::Subject;
use flotilla_provisioning::engine::account::LaunchBindings;
use flotilla_resources::account_access::PendingBinding;
use flotilla_resources::{
    address::subject_address,
    convoy::engine::{
        Actor, ConvoyEnder, CrewRelaunch, Delivery, EngineConvoys, OpenStanding, RelaunchCause as OldCause, SettlementEvidence,
        VerdictScope, ENDED_DISPOSITION,
    },
    convoy_records::{ConvoyEnd, ConvoyRecord},
    promises::{PromiseKind as OldKind, PromiseOperation, PromiseSource as OldSource, Promises as OldPromises},
    relaunches::launch_name,
    standing_branch, Forge, ForgeSpec, StandingConfiguration, SubjectDiscoverySource,
};
use flotilla_schema::{reads::carry, Frozen, Identity, Kind, Timestamp};
use flotilla_state_machines::{
    machines::convoy::{
        AbandonCause, AddSeat, AdmissionBytes, Authority, Configuration, Convoy, ConvoyEdge, ConvoyLabel, ConvoyRequest, ConvoyState,
        CountFailures, Declare, Deliver, FailSeat, HeldBranch, Keep, Link, LinkSource, Priority, Progress, Promise, PromiseId,
        PromiseSource, Reassign, Reject, Relaunch, RelaunchCause, Rename, RetireDuty, Retract, SeatName, Start, Submit, Unlink, Want,
    },
    Ref, Resource, WriteError,
};
use flotilla_store::kind_ports::KindListed;

use super::{
    admitting::{Held, Uniqueness},
    convoy_map::{self as map, Crews},
    convoy_records::end_held,
    convoys::{Convoys, EditError, Retirement},
};

/// The role a decider outside the convoy is named by in an edge's `by`.
const OPERATOR: &str = "operator";

/// This home's engine-first Convoy writer, in the old shape.
pub struct ConvoyEngine {
    convoys: Arc<Convoys>,
    /// The declared Forges a subject's spelling resolves through.
    forges: Arc<dyn KindListed<Forge>>,
    /// The namespace they are declared in.
    namespace: String,
    clock: Arc<dyn flotilla_resources::Clock>,
}

impl ConvoyEngine {
    /// The writer of `convoys`, resolving subjects through the `forges` declared in `namespace`.
    pub fn new(
        convoys: Arc<Convoys>,
        forges: Arc<dyn KindListed<Forge>>,
        namespace: &str,
        clock: Arc<dyn flotilla_resources::Clock>,
    ) -> Self {
        Self { convoys, forges, namespace: namespace.to_owned(), clock }
    }

    /// What `convoy`'s launch must hold alone among this home's open convoys: its project's role,
    /// its branches and, for a continuation, the change requests it continues.
    async fn uniqueness(&self, convoy: &ConvoyRecord, request: &ConvoyRequest) -> Result<Uniqueness, String> {
        let continuation = convoy.admission.as_ref().is_some_and(|admission| admission.continuation.is_some());
        let continues = convoy.declared_subjects().iter().filter(|entry| entry.relationship == flotilla_protocol::Relationship::Produces);
        let produced: Vec<&Subject> = continues.filter(|_| continuation).map(|entry| &entry.subject).collect();
        let forges = if produced.is_empty() { Vec::new() } else { self.forges().await? };
        Ok(Uniqueness {
            project: request.project.clone(),
            role: (!request.role.is_empty()).then(|| request.role.as_str().into()),
            address: flotilla_resources::convoy_address::convoy_address(&request.role, &convoy.project),
            continues: produced.into_iter().map(|subject| subject_address(subject, &forges)).collect::<Result<_, _>>()?,
            branches: request.branches.clone(),
            continuation,
        })
    }

    /// The engine's own record of launch `convoy`, at its home or as replicated from it: one keyed
    /// read, and the name its log is kept under.
    fn engine_record(&self, convoy: &ConvoyRecord) -> Result<Option<(Resource<Convoy>, Identity)>, String> {
        // This home's own launch is read as its writer holds it, every write made here in it.
        let record = match convoy.home == self.convoys.home() {
            true => self.convoys.launch(&convoy.name)?,
            false => self.convoys.replica(&convoy.name, &convoy.home)?,
        };
        let identity = Identity { kind: <Resource<Convoy> as Kind>::CODE, name: convoy.name.clone(), home: convoy.home.clone() };
        Ok(record.map(|record| (record, identity)))
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// Applies the edges `plan` works out, off the async workers. A refusal comes back as the error;
    /// the plan's other output as the value.
    async fn edit<T: Send + 'static>(
        &self,
        convoy: &ConvoyRecord,
        plan: impl FnMut(
                &Resource<Convoy>,
                &mut flotilla_state_machines::machines::convoy::MemoryConvoyWorld,
            ) -> Result<(Vec<ConvoyEdge>, T), String>
            + Send
            + 'static,
    ) -> Result<T, String> {
        self.edit_opening(convoy, LaunchBindings::default(), plan).await
    }

    /// [`ConvoyEngine::edit`], opening `bindings` with its first edge ([`Convoys::edit_opening`]).
    async fn edit_opening<T: Send + 'static>(
        &self,
        convoy: &ConvoyRecord,
        bindings: LaunchBindings,
        plan: impl FnMut(
                &Resource<Convoy>,
                &mut flotilla_state_machines::machines::convoy::MemoryConvoyWorld,
            ) -> Result<(Vec<ConvoyEdge>, T), String>
            + Send
            + 'static,
    ) -> Result<T, String> {
        let convoys = Arc::clone(&self.convoys);
        let name = convoy.name.clone();
        let now = self.now();
        let edited = tokio::task::spawn_blocking(carry(move || convoys.edit_opening(&name, now, bindings, plan)))
            .await
            .map_err(|error| error.to_string())?;
        edited.map(|(_, output)| output).map_err(|error: EditError| error.to_string())
    }

    /// Creates reserved launch `launch` as `request` asks, alone in what `rule` says, opening `bindings`
    /// with it.
    async fn create(
        &self,
        launch: &str,
        request: ConvoyRequest,
        rule: impl FnOnce(&ConvoyRequest) -> Uniqueness,
        bindings: LaunchBindings,
    ) -> Result<(), String> {
        let rule = rule(&request);
        let project = request.project.clone();
        let (convoys, now, named) = (Arc::clone(&self.convoys), self.now(), launch.to_owned());
        let created = tokio::task::spawn_blocking(carry(move || {
            // Its caller read the project; the engine's gate reads that record.
            convoys.world(|world| world.projects.put(&Ref::new(project.as_str()), ()));
            convoys.create_reserved_opening(&named, request, rule, bindings, now)
        }))
        .await
        .map_err(|error| error.to_string())?;
        match created {
            Ok(()) => Ok(()),
            Err(WriteError::Log(error)) if error.source().downcast_ref::<Held>().is_some() => Err(error.to_string()),
            Err(error) => match error.refusal() {
                Some(refusal) => Err(format!("the engine refused convoy `{launch}`: {refusal:?}")),
                None => Err(format!("convoy `{launch}` engine admission: {error:?}")),
            },
        }
    }

    async fn forges(&self) -> Result<Vec<ForgeSpec>, String> {
        Ok(self.forges.definitions(&self.namespace).await.map_err(|error| error.to_string())?.into_iter().map(|forge| forge.spec).collect())
    }
}

/// The configuration a roll's `request` applies to the convoy `spec` holds: its workflow, kinds
/// and admission, the seats it adds (fresh, parents first, as the request orders them), the live
/// seats it no longer names, and its branches (the machine holds those not held yet). None for a
/// request that configures no crew.
fn relaunched_configuration(
    spec: &flotilla_state_machines::machines::convoy::ConvoySpec,
    request: &ConvoyRequest,
) -> Option<Configuration> {
    let named: BTreeSet<SeatName> = request.seats.iter().map(|seat| seat.name()).collect();
    Some(Configuration {
        workflow_ref: request.workflow_ref.clone()?,
        admission: request.admission.clone()?,
        kinds: request.kinds.clone()?,
        seats: request.seats.iter().filter(|seat| spec.seat(&seat.name()).is_none()).cloned().collect(),
        retire: spec
            .seats
            .iter()
            .filter(|row| !row.record.retired && !named.contains(&row.record.name()))
            .map(|row| row.record.name())
            .collect(),
        branches: request.branches.clone(),
    })
}

/// `configuration` as a convoy stores what it wants.
fn wanted(configuration: &StandingConfiguration) -> Result<Frozen<AdmissionBytes>, String> {
    Frozen::new(AdmissionBytes::new(configuration.encode()?)).map_err(|error| error.to_string())
}

fn operator(principal: &str) -> SeatName {
    SeatName::new(OPERATOR, principal)
}

/// The next unused promise id: ids are never reused, retracted ones included.
fn next_id(convoy: &Resource<Convoy>) -> Result<PromiseId, String> {
    let spec = convoy.spec();
    let next = spec.promises.iter().map(|row| u64::from(row.record.id.0) + 1).max().unwrap_or(0);
    u32::try_from(next).map(PromiseId).map_err(|_| "convoy promise ids exhausted".into())
}

/// The world key an edge's recorded input is read under.
fn input(convoy: &str, what: &str) -> String {
    format!("{convoy}/{what}")
}

fn open(promise: &Promise) -> bool {
    matches!(promise.progress.value, Progress::Pending | Progress::Submitted)
}

/// How `convoy`, which has ended, did: as `current` holds it, or, once that has retired and holds it
/// no longer, as `convoy` was read.
fn how_ended(current: &ConvoyState, convoy: &ConvoyRecord) -> String {
    let read = || convoy.ended.as_ref().and_then(|ending| ending.held()).map(|(end, _)| end.clone());
    match end_held(current).or_else(read) {
        Some(ConvoyEnd::Delivered { disposition }) => format!("delivered: {disposition}"),
        Some(ConvoyEnd::Failed { reason }) => format!("failed: {reason}"),
        Some(ConvoyEnd::Abandoned { reason } | ConvoyEnd::NotDeclared { reason }) => format!("abandoned: {reason}"),
        None => "retired".into(),
    }
}

impl ConvoyEngine {
    /// Ends `convoy` without delivering it, for `cause`. One that had already ended is left as it
    /// is, and how it ended is answered.
    async fn end(&self, convoy: &ConvoyRecord, principal: &str, reason: &str, cause: AbandonCause) -> Result<Option<String>, String> {
        let (name, by, reason, read) = (convoy.name.clone(), operator(principal), reason.to_owned(), convoy.clone());
        self.edit(convoy, move |current, world| {
            if current.label() != ConvoyLabel::Open {
                return Ok((Vec::new(), Some(how_ended(current.state(), &read))));
            }
            let authority = input(&name, if cause == AbandonCause::Failed { "fail" } else { "abandon" });
            world.authority.put(&Ref::new(authority.as_str()), true);
            let abandon = flotilla_state_machines::machines::convoy::Abandon {
                by: Some(by.clone()),
                cause,
                reason: reason.clone(),
                authority: Ref::new(authority),
            };
            Ok((vec![abandon.into()], None))
        })
        .await
    }

    /// Retires `convoy` in the deleter's call when it has ended and nothing holds it, so a read
    /// after the delete does not still list it, and returns what still holds it; one still held
    /// is left to the home's retirement follower ([`super::retire`]), which tries it again as its
    /// holds release. A failed try is left to the follower too, and returns no holds: the end has
    /// been written.
    async fn retire(&self, convoy: &ConvoyRecord) -> BTreeSet<String> {
        let name = convoy.name.clone();
        let (convoys, now, named) = (Arc::clone(&self.convoys), self.now(), name.clone());
        match tokio::task::spawn_blocking(carry(move || convoys.retire(&named, now))).await {
            Ok(Ok(Retirement::Held(holds))) => holds,
            Ok(Ok(Retirement::NotEnded | Retirement::Retired | Retirement::Gone)) => BTreeSet::new(),
            Ok(Err(error)) => {
                tracing::warn!(convoy = %name, %error, "an ended convoy was not retired; its home's follower tries it again");
                BTreeSet::new()
            }
            Err(error) => {
                tracing::warn!(convoy = %name, %error, "retiring an ended convoy did not finish");
                BTreeSet::new()
            }
        }
    }
}

#[async_trait]
impl EngineConvoys for ConvoyEngine {
    fn holds(&self, convoy: &ConvoyRecord) -> bool {
        // A launch that cannot be read is held: the edit it is routed to returns why.
        convoy.home == self.convoys.home() && !matches!(self.convoys.launch(&convoy.name), Ok(None))
    }

    async fn reserve(&self, launch_of: &str) -> Result<String, String> {
        let (convoys, of, now) = (Arc::clone(&self.convoys), launch_of.to_owned(), self.now());
        tokio::task::spawn_blocking(carry(move || convoys.reserve(&of, now)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| format!("reserve a launch of `{launch_of}`: {error:?}"))
    }

    async fn admit_reserved(&self, convoy: &ConvoyRecord, bindings: &[PendingBinding]) -> Result<(), String> {
        let launch = convoy.name.clone();
        let request = map::request(convoy)?;
        if let Some(clash) = map::clash(&request) {
            return Err(format!("convoy `{launch}`: {clash}"));
        }
        let rule = self.uniqueness(convoy, &request).await?;
        self.create(&launch, request, |_| rule, LaunchBindings::of(bindings)).await
    }

    async fn promise(
        &self,
        convoy: &ConvoyRecord,
        vessel: &str,
        role: &str,
        operation: &PromiseOperation,
        actor: Actor,
    ) -> Result<(), String> {
        let name = convoy.name.clone();
        let seat = Crews::of(convoy).seat(vessel, role);
        let target = map::address(convoy)?;
        let submitted = match operation {
            PromiseOperation::Submit { kind, submission, .. } => {
                let forges = if *kind == OldKind::Pr { self.forges().await? } else { Vec::new() };
                Some(map::submission(&name, role, *kind, submission, &forges)?)
            }
            _ => None,
        };
        let operation = operation.clone();
        self.edit(convoy, move |current, world| {
            let found = |id: &str| map::find(current, &seat, id).cloned();
            // A new promise is named for what it delivers; a label already taken is refused.
            let declare = |id: &str, kind: OldKind, source: OldSource| {
                let label = map::label(&seat, id, kind, source);
                match map::taken(current, &label) {
                    Some(refusal) => Err(refusal),
                    None => Ok(Declare {
                        promise: next_id(current)?,
                        label,
                        kind: kind.as_str().to_owned(),
                        target: target.clone(),
                        owner: seat.clone(),
                    }),
                }
            };
            // An operator decides with its own authority; a crew's verbs are its seat's.
            let (decider, authority) = match &actor {
                Actor::Operator { principal } => (operator(principal), Authority::Operator),
                Actor::Crew | Actor::Observer => (seat.clone(), Authority::Owner),
            };
            let edges = match (operation.clone(), submitted.clone()) {
                (PromiseOperation::Declare { id, kind, source }, _) => match found(&id) {
                    Some(_) => Vec::new(),
                    None => vec![declare(&id, kind, source)?.into()],
                },
                (PromiseOperation::Submit { id, kind, source, .. }, Some((address, mut revision))) => {
                    let mut edges = Vec::new();
                    let (promise, owner) = match found(&id) {
                        Some(promise) => {
                            // The same reference again is the submission already made: a kept
                            // promise takes it as a no-op. A submitted one takes it from its crew
                            // as a submission again at the current revision, when it brings no
                            // newer one: the crew's answer to a turn it was handed, which the stall
                            // judge reads by its time (GitHub run GH2-1). From anyone else it is a
                            // no-op.
                            let current = promise.submissions.iter().last().map(|row| &row.record);
                            let same = current.is_some_and(|last| last.address == address);
                            let newer = current.is_some_and(|last| !revision.is_empty() && last.revision != revision);
                            match promise.progress.value {
                                Progress::Kept if same => return Ok((Vec::new(), ())),
                                Progress::Submitted if same && !newer && actor != Actor::Crew => return Ok((Vec::new(), ())),
                                Progress::Submitted if same && !newer => {
                                    revision = current.map(|last| last.revision.to_string()).unwrap_or_default();
                                }
                                _ => {}
                            }
                            (promise.id, promise.owner.clone())
                        }
                        None => {
                            let declared = declare(&id, kind, source)?;
                            let promise = declared.promise;
                            edges.push(declared.into());
                            (promise, seat.clone())
                        }
                    };
                    // Only the owner submits: discovery and an operator submit on its behalf.
                    let by = if actor == Actor::Crew { seat.clone() } else { owner };
                    let durable = input(&format!("{address}@{revision}"), "durable");
                    world.durable.put(&Ref::new(durable.as_str()), true);
                    edges.push(Submit { promise, by, address, revision, durable: Ref::new(durable) }.into());
                    edges
                }
                (PromiseOperation::Submit { id, .. }, None) => return Err(format!("promise `{id}`: the submission has no address")),
                (PromiseOperation::Retract { id, reason }, _) => {
                    let promise = found(&id).ok_or_else(|| format!("unknown promise `{id}`"))?;
                    vec![Retract { promise: promise.id, by: decider, authority, reason }.into()]
                }
                (PromiseOperation::Verdict { id, verdict, .. }, _) => {
                    let promise = found(&id).ok_or_else(|| format!("unknown promise `{id}`"))?;
                    match (verdict.accepted, &actor) {
                        (true, Actor::Operator { .. }) => {
                            vec![Keep::Verdict { promise: promise.id, by: decider, authority, reason: verdict.why }.into()]
                        }
                        (true, _) => {
                            let submission = u32::try_from(promise.submissions.len()).unwrap_or(u32::MAX);
                            vec![Keep::Observed { promise: promise.id, submission }.into()]
                        }
                        (false, _) => vec![Reject { promise: promise.id }.into()],
                    }
                }
            };
            Ok((edges, ()))
        })
        .await
    }

    async fn reassign(&self, convoy: &ConvoyRecord, from: (&str, &str), to: (&str, &str), promises: &[String]) -> Result<(), String> {
        let crews = Crews::of(convoy);
        let (from, to) = (crews.seat(from.0, from.1), crews.seat(to.0, to.1));
        let name = convoy.name.clone();
        let promises = promises.to_vec();
        self.edit(convoy, move |current, world| {
            let mut edges: Vec<ConvoyEdge> = Vec::new();
            if from == to {
                return Ok((edges, ()));
            }
            if current.spec().seat(&to).is_none() {
                // A handoff to a crew the convoy has no seat for fans it out under the sender.
                let (_, sender) = current.spec().seat(&from).ok_or_else(|| format!("seat {from:?} is not in convoy `{name}`"))?;
                let authority = input(&name, "handoff");
                world.authority.put(&Ref::new(authority.as_str()), true);
                edges.push(
                    AddSeat {
                        seat: to.clone(),
                        parent: from.clone(),
                        supervised_by: sender.supervised_by.clone(),
                        by: from.clone(),
                        authority: Ref::new(authority),
                    }
                    .into(),
                );
            }
            // A crew keeps its own promises (#3574 decision 3): the handoff moves only those the
            // sender names, each its own and open.
            for id in &promises {
                let promise = current
                    .spec()
                    .promises
                    .iter()
                    .map(|row| &row.record)
                    .find(|promise| promise.owner == from && map::old_id(promise) == *id)
                    .ok_or_else(|| format!("promise `{id}` is not {}'s to reassign", from.role))?;
                if !open(promise) {
                    return Err(format!("promise `{id}` is {:?}, not open, and cannot be reassigned", promise.progress.value));
                }
                edges.push(Reassign { promise: promise.id, to: to.clone(), by: from.clone(), authority: Authority::Owner }.into());
            }
            Ok((edges, ()))
        })
        .await
    }

    async fn keep_by_verdict(
        &self,
        convoy: &ConvoyRecord,
        scope: &VerdictScope,
        principal: &str,
        reason: &str,
    ) -> Result<Vec<String>, String> {
        let crews = Crews::of(convoy);
        let scope = scope.clone();
        let by = operator(principal);
        let reason = reason.to_owned();
        self.edit(convoy, move |current, _| {
            let in_scope = |seat: &SeatName| {
                crews
                    .crew(seat)
                    .is_some_and(|(vessel, role)| vessel == scope.vessel && scope.role.as_deref().is_none_or(|named| named == role))
            };
            let promises: Vec<&Promise> =
                current.spec().promises.iter().map(|row| &row.record).filter(|promise| open(promise) && in_scope(&promise.owner)).collect();
            let labels = promises.iter().map(|promise| promise.label.to_string()).collect();
            let edges = promises
                .into_iter()
                .map(|promise| {
                    Keep::Verdict { promise: promise.id, by: by.clone(), authority: Authority::Operator, reason: reason.clone() }.into()
                })
                .collect();
            Ok((edges, labels))
        })
        .await
    }

    async fn verdict(&self, convoy: &ConvoyRecord, label: &str, keep: bool, principal: &str, reason: &str) -> Result<(), String> {
        let (label, by, reason) = (label.to_owned(), operator(principal), reason.to_owned());
        self.edit(convoy, move |current, _| {
            let promises: Vec<&Promise> = current.spec().promises.iter().map(|row| &row.record).collect();
            // An exact label names one promise; a bare old id must name exactly one.
            let promise = match promises.iter().find(|promise| promise.label == label) {
                Some(promise) => *promise,
                None => match promises.iter().filter(|promise| map::old_id(promise) == label).collect::<Vec<_>>().as_slice() {
                    [promise] => **promise,
                    [] => return Err(format!("no promise labelled `{label}`")),
                    several => {
                        let labels = several.iter().map(|promise| format!("`{}`", promise.label)).collect::<Vec<_>>().join(", ");
                        return Err(format!("`{label}` names several promises; give one of the labels {labels}"));
                    }
                },
            };
            let edge: ConvoyEdge = if keep {
                Keep::Verdict { promise: promise.id, by: by.clone(), authority: Authority::Operator, reason: reason.clone() }.into()
            } else {
                Retract { promise: promise.id, by: by.clone(), authority: Authority::Operator, reason: reason.clone() }.into()
            };
            Ok((vec![edge], ()))
        })
        .await
    }

    fn position(&self) -> Result<std::collections::BTreeMap<String, u64>, String> {
        self.convoys.position()
    }

    async fn deliver(&self, convoy: &ConvoyRecord, disposition: &str, evidence: &SettlementEvidence) -> Result<Delivery, String> {
        let convoys = Arc::clone(&self.convoys);
        let (name, now, disposition, evidence) = (convoy.name.clone(), self.now(), disposition.to_owned(), evidence.clone());
        tokio::task::spawn_blocking(carry(move || convoys.deliver(&name, now, &disposition, evidence)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())
    }

    fn delivered(&self, convoy: &ConvoyRecord) -> Option<String> {
        let held = match self.convoys.launch(&convoy.name) {
            Ok(held) => held?,
            Err(error) => {
                tracing::warn!(convoy = %convoy.name, %error, "the convoy's delivery was not read");
                return None;
            }
        };
        match held.state() {
            ConvoyState::Delivered { disposition, .. } => Some(disposition.to_string()),
            _ => None,
        }
    }

    async fn abandon(&self, convoy: &ConvoyRecord, principal: &str, reason: &str) -> Result<(), String> {
        match self.end(convoy, principal, reason, AbandonCause::Operator).await? {
            None => Ok(()),
            Some(ended) => Err(format!("convoy `{}` has already ended ({ended}); there is nothing to abandon", convoy.name)),
        }
    }

    async fn end_delivered(&self, convoy: &ConvoyRecord, ender: &ConvoyEnder, reason: &str) -> Result<(), String> {
        let (name, crews, ender, reason) = (convoy.name.clone(), Crews::of(convoy), ender.clone(), reason.to_owned());
        self.edit(convoy, move |current, world| {
            match current.label() {
                // Ending an ended convoy changes nothing.
                ConvoyLabel::Delivered | ConvoyLabel::Retired => return Ok((Vec::new(), ())),
                ConvoyLabel::Abandoned => return Err(format!("convoy `{name}` was abandoned; it cannot also end")),
                ConvoyLabel::Open => {}
            }
            let (by, authority) = match &ender {
                ConvoyEnder::Operator { principal } => (operator(principal), Authority::Operator),
                ConvoyEnder::Crew { vessel, role } => (crews.seat(vessel, role), Authority::Owner),
            };
            let spec = current.spec();
            let mut edges: Vec<ConvoyEdge> = Vec::new();
            let mut kept_open = Vec::new();
            for promise in spec.promises.iter().map(|row| &row.record).filter(|promise| promise.open()) {
                // The crew's own: one it declared and has submitted nothing under, as the
                // machine's Owner rule lets it retract.
                let retractable = authority == Authority::Operator
                    || (promise.source == PromiseSource::Crew && promise.owner == by && promise.submissions.is_empty());
                if retractable {
                    edges.push(Retract { promise: promise.id, by: by.clone(), authority, reason: reason.clone() }.into());
                } else {
                    kept_open.push(format!("{} ({})", promise.label.as_str(), promise.kind.as_str()));
                }
            }
            if !kept_open.is_empty() {
                return Err(format!(
                    "convoy `{name}` still holds open promises its crew cannot retract: {}; keep them, or ask an operator to end it",
                    kept_open.join(", ")
                ));
            }
            let holding = spec.holding(current.state().retired());
            if !holding.is_empty() {
                // A crew retires only the duties its own seat holds: a conversation's crew holds
                // the one keeping it open (#4958).
                let others = holding.iter().filter(|duty| spec.duties.get(duty).is_some_and(|held| held.owner != by)).count();
                if authority == Authority::Owner && others > 0 {
                    return Err(format!("convoy `{name}` has duties of other seats holding its delivery; ask an operator to end it"));
                }
                let authority = input(&name, "end");
                world.authority.put(&Ref::new(authority.as_str()), true);
                for duty in holding {
                    edges.push(RetireDuty { duty, by: by.clone(), authority: Ref::new(authority.as_str()) }.into());
                }
            }
            edges.push(Deliver { disposition: ENDED_DISPOSITION.to_owned(), uncovered: None }.into());
            Ok((edges, ()))
        })
        .await
    }

    async fn delete(&self, convoy: &ConvoyRecord, principal: &str) -> Result<BTreeSet<String>, String> {
        self.end(convoy, principal, "deleted", AbandonCause::Operator).await?;
        Ok(self.retire(convoy).await)
    }

    async fn fail(&self, convoy: &ConvoyRecord, principal: &str, reason: &str) -> Result<(), String> {
        self.end(convoy, principal, reason, AbandonCause::Failed).await.map(drop)
    }

    async fn fail_seat(&self, convoy: &ConvoyRecord, vessel: &str, role: &str, principal: &str, reason: &str) -> Result<(), String> {
        let (name, seat, by, reason) = (convoy.name.clone(), Crews::of(convoy).seat(vessel, role), operator(principal), reason.to_owned());
        self.edit(convoy, move |current, world| {
            if current.spec().seat(&seat).is_some_and(|(_, seat)| seat.failed.is_some()) {
                return Ok((Vec::new(), ()));
            }
            let authority = input(&name, "fail-seat");
            world.authority.put(&Ref::new(authority.as_str()), true);
            let fail = FailSeat { seat: seat.clone(), reason: reason.clone(), by: by.clone(), authority: Ref::new(authority) };
            Ok((vec![fail.into()], ()))
        })
        .await
    }

    async fn link(&self, convoy: &ConvoyRecord, subject: &Subject, source: SubjectDiscoverySource, principal: &str) -> Result<(), String> {
        let source = match source {
            SubjectDiscoverySource::Claim => LinkSource::Claim,
            SubjectDiscoverySource::Operator => LinkSource::Operator,
            SubjectDiscoverySource::Relay => LinkSource::Relay,
            SubjectDiscoverySource::Branch => LinkSource::Branch,
        };
        let address = subject_address(subject, &self.forges().await?)?;
        let (name, by) = (convoy.name.clone(), operator(principal));
        self.edit(convoy, move |current, world| {
            if current.spec().linked().contains(&&address) {
                return Ok((Vec::new(), ()));
            }
            let authority = input(&name, "link");
            world.authority.put(&Ref::new(authority.as_str()), true);
            Ok((vec![Link { subject: address.clone(), source, by: Some(by.clone()), authority: Ref::new(authority) }.into()], ()))
        })
        .await
    }

    async fn unlink(&self, convoy: &ConvoyRecord, subject: &Subject, principal: &str) -> Result<(), String> {
        let address = subject_address(subject, &self.forges().await?)?;
        let (name, by) = (convoy.name.clone(), operator(principal));
        self.edit(convoy, move |current, world| {
            if !current.spec().linked().contains(&&address) {
                return Ok((Vec::new(), ()));
            }
            let authority = input(&name, "unlink");
            world.authority.put(&Ref::new(authority.as_str()), true);
            Ok((vec![Unlink { subject: address.clone(), by: Some(by.clone()), authority: Ref::new(authority) }.into()], ()))
        })
        .await
    }

    async fn rename(&self, convoy: &ConvoyRecord, title: &str, principal: &str) -> Result<(), String> {
        let (name, by, title) = (convoy.name.clone(), operator(principal), title.trim().to_owned());
        self.edit(convoy, move |current, world| {
            let rename = Rename { title: title.clone(), by: Some(by.clone()), authority: Ref::new(input(&name, "rename")) };
            // Renaming to the title it has writes nothing, so a repeat is done again.
            if current.spec().title == rename.titled() {
                return Ok((Vec::new(), ()));
            }
            world.authority.put(&rename.authority, true);
            Ok((vec![rename.into()], ()))
        })
        .await
    }

    fn memory(&self) -> &flotilla_resources::convoy_records::ConvoyMemory {
        self.convoys.memory()
    }

    async fn relaunch(
        &self,
        convoy: &ConvoyRecord,
        works: &[String],
        cause: OldCause,
        reason: &str,
        configured: Option<&ConvoyRecord>,
        bindings: &[PendingBinding],
    ) -> Result<Vec<String>, String> {
        let bindings = LaunchBindings::of(bindings);
        let cause = match cause {
            OldCause::Roll => RelaunchCause::Roll,
            OldCause::Failure => RelaunchCause::Failure,
            OldCause::Resume => RelaunchCause::Resume,
        };
        // The crew as the convoy will run it: a roll's configuration's, else its own.
        let request = configured.map(map::request).transpose()?;
        let after = Crews::of(configured.unwrap_or(convoy));
        let works: BTreeSet<String> = works.iter().cloned().collect();
        let reason = reason.to_owned();
        self.edit_opening(convoy, bindings, move |current, _| {
            let spec = current.spec();
            let live = |name: &SeatName| spec.seat(name).is_some_and(|(_, seat)| !seat.retired);
            let configuration = request.as_ref().and_then(|request| relaunched_configuration(spec, request));
            let wanted: BTreeSet<SeatName> = request.as_ref().map_or_else(
                || spec.seats.iter().map(|row| row.record.name()).collect(),
                |request| request.seats.iter().map(|seat| seat.name()).collect(),
            );
            // Each live seat of the works named that the convoy keeps; a roll's new seats start fresh.
            let seats: Vec<SeatName> = after
                .seats()
                .filter(|((vessel, _), seat)| works.contains(vessel) && live(seat) && wanted.contains(seat))
                .map(|(_, seat)| seat.clone())
                .collect();
            let mut launched: BTreeMap<String, u32> = BTreeMap::new();
            for ((vessel, _), seat) in after.seats().filter(|(_, seat)| seats.contains(seat)) {
                let count = spec.seat(seat).map_or(0, |(_, seat)| seat.replacements) + 1;
                let at = launched.entry(vessel.clone()).or_default();
                *at = (*at).max(count);
            }
            let launches = launched.into_iter().map(|(work, count)| launch_name(&work, count + 1)).collect();
            if seats.is_empty() && configuration.is_none() {
                return Ok((Vec::new(), launches));
            }
            Ok((vec![Relaunch { seats, cause, reason: reason.clone(), configuration }.into()], launches))
        })
        .await
    }

    async fn open_standing(&self, open: &OpenStanding) -> Result<String, String> {
        let OpenStanding { project, declared } = open;
        let (role, configuration) = (&declared.role, &declared.configuration);
        let launch_of = flotilla_resources::convoy::engine::standing_name(project, role)?;
        let address = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        let branch = standing_branch(project, role);
        let branches = configuration
            .repositories
            .iter()
            .map(|repository| HeldBranch { repository: repository.to_string().into(), branch: branch.as_str().into() });
        let request = ConvoyRequest {
            title: declared.title.clone().filter(|title| !title.is_empty()),
            started_by: None,
            branches: branches.collect(),
            launch_of: launch_of.clone(),
            role: role.clone(),
            workflow_ref: None,
            admission: None,
            wanted: Some(wanted(configuration)?),
            project: address,
            promises: BTreeMap::new(),
            duties: BTreeMap::new(),
            seats: Vec::new(),
            priority: Priority(0),
            kinds: None,
            features: BTreeMap::new(),
        };
        let name = self.reserve(&launch_of).await?;
        self.create(
            &name,
            request,
            |request| Uniqueness { address: flotilla_resources::convoy_address::convoy_address(role, project), ..Uniqueness::of(request) },
            LaunchBindings::default(),
        )
        .await?;
        Ok(name)
    }

    async fn start(&self, convoy: &ConvoyRecord, configured: &ConvoyRecord, bindings: &[PendingBinding]) -> Result<(), String> {
        let request = map::request(configured)?;
        self.edit_opening(convoy, LaunchBindings::of(bindings), move |current, _| {
            let configuration = relaunched_configuration(current.spec(), &request).ok_or("its admission configures no crew")?;
            // What its workflow promises is declared as the crew starts, as admission fixes it for any
            // other convoy.
            let promises = request.promises.iter().map(|(&promise, promised)| {
                Declare {
                    promise,
                    label: promised.label.clone(),
                    kind: promised.kind.clone(),
                    target: promised.target.clone(),
                    owner: promised.owner.clone(),
                }
                .into()
            });
            let start = Start { configuration, duties: request.duties.clone() }.into();
            Ok((std::iter::once(start).chain(promises).collect(), ()))
        })
        .await
    }

    async fn want(&self, convoy: &ConvoyRecord, configuration: Option<&StandingConfiguration>) -> Result<(), String> {
        let wanted = configuration.map(wanted).transpose()?;
        self.edit(convoy, move |current, _| {
            let edges = if current.spec().wanted == wanted { Vec::new() } else { vec![Want { wanted: wanted.clone() }.into()] };
            Ok((edges, ()))
        })
        .await
    }

    async fn count_failures(&self, convoy: &ConvoyRecord, failures: u32, last: chrono::DateTime<chrono::Utc>) -> Result<(), String> {
        let last = Some(Timestamp::from_datetime(&last));
        self.edit(convoy, move |_, _| Ok((vec![CountFailures { failures, last_failure_at: last }.into()], ()))).await
    }

    async fn withdraw(&self, convoy: &ConvoyRecord, reason: &str) -> Result<BTreeSet<String>, String> {
        self.end(convoy, "standing", reason, AbandonCause::NotDeclared).await?;
        self.convoys.withdraw(&convoy.name);
        Ok(self.retire(convoy).await)
    }

    fn withdrawn(&self, convoy: &ConvoyRecord) -> bool {
        convoy.home == self.convoys.home() && self.convoys.withdrawn(&convoy.name)
    }

    fn relaunches(&self, convoy: &ConvoyRecord) -> Result<Vec<CrewRelaunch>, String> {
        let Some((_, identity)) = self.engine_record(convoy)? else { return Ok(Vec::new()) };
        let crews = Crews::of(convoy);
        flotilla_engine_store::views::Views::of(&self.convoys.service().store())
            .and_then(|views| views.history(&identity, |log| crate::convoy_records::relaunch_history(log, &crews)))
            .map_err(|error| format!("convoy `{}` at {}: its relaunches' log entries did not read: {error}", convoy.name, convoy.home))
    }

    fn recorded_promises(&self, convoy: &ConvoyRecord) -> Result<Option<OldPromises>, String> {
        let Some((engine, identity)) = self.engine_record(convoy)? else { return Ok(None) };
        let history = flotilla_engine_store::views::Views::of(&self.convoys.service().store())
            .and_then(|views| views.history(&identity, |log| crate::convoy_records::promise_history(log, &engine)))
            .map_err(|error| format!("convoy `{}` at {}: its promises' log entries did not read: {error}", convoy.name, convoy.home))?;
        Ok(Some(map::old_promises(&engine, &Crews::of(convoy), Some(&history))))
    }
}
