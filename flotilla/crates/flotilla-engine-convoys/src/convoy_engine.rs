//! The engine-first Convoy writer (#3587 layer 6).
//!
//! [`ConvoyEngine`] implements the old-shaped port
//! ([`flotilla_resources::convoy::engine::EngineConvoys`]) over this home's
//! engine Convoys ([`super::convoys::Convoys`]). Each method maps the old
//! crew and promise names through [`super::convoy_map`], records what the
//! gates take as given (a project's existence, a reference's durability, an
//! operator's authority) in the world, applies the edges under one writer
//! lock, and returns the machine's refusal to the caller. Readers see the
//! engine's promises in the old shape through [`EngineConvoys::promises`]
//! (#3587 layer 8): one keyed read of this home's record, or of the replica
//! of another home's in the decided store. Nothing is written to the old
//! status for them; each edit publishes the convoy's name instead
//! ([`EngineConvoys::changes`]), so its followers run again.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_protocol::Subject;
use flotilla_provisioning::engine::account::LaunchBindings;
use flotilla_resources::account_access::PendingBinding;
use flotilla_resources::{
    address::subject_address,
    convoy::engine::{
        Actor, ConvoyEnder, CrewRelaunch, Delivery, EngineConvoys, OldPromises, RelaunchCause as OldCause, SettlementEvidence,
        VerdictScope, ENDED_DISPOSITION,
    },
    promises::{PromiseKind as OldKind, PromiseOperation, PromiseSource as OldSource},
    relaunches::launch_name,
    Convoy as OldConvoy, Forge, ForgeSpec, ResourceObject, SubjectDiscoverySource,
};
use flotilla_schema::{reads::carry, Identity, Kind, Timestamp};
use flotilla_state_machines::{
    machines::convoy::{
        AbandonCause, AddSeat, Authority, Configuration, Convoy, ConvoyEdge, ConvoyLabel, ConvoyRequest, ConvoyState, Declare, Deliver,
        FailSeat, Keep, Link, LinkSource, Progress, Promise, PromiseId, PromiseSource, Reassign, Reject, Relaunch, RelaunchCause, Rename,
        RetireDuty, Retract, SeatName, Submit, Unlink,
    },
    Ref, Resource, WriteError,
};
use flotilla_store::kind_ports::KindListed;

use super::{
    admitting::{Held, Uniqueness},
    convoy_map::{self as map, Crews},
    convoys::{Convoys, EditError, Retirement},
};

/// The role a decider outside the convoy is named by in an edge's `by`.
const OPERATOR: &str = "operator";

/// This home's engine-first Convoy writer, in the old shape.
pub struct ConvoyEngine {
    convoys: Arc<Convoys>,
    /// The declared Forges a subject's spelling resolves through.
    forges: Arc<dyn KindListed<Forge>>,
    clock: Arc<dyn flotilla_resources::Clock>,
    changes: tokio::sync::broadcast::Sender<String>,
}

/// How many changed-convoy names a slow follower may fall behind by; a
/// follower that lags further misses names, and the reconciler's resync
/// covers them.
const CHANGES: usize = 1024;

impl ConvoyEngine {
    pub fn new(convoys: Arc<Convoys>, forges: Arc<dyn KindListed<Forge>>, clock: Arc<dyn flotilla_resources::Clock>) -> Self {
        Self { convoys, forges, clock, changes: tokio::sync::broadcast::channel(CHANGES).0 }
    }

    /// What `convoy`'s launch must hold alone among this home's open convoys: its project's role,
    /// its branches and, for a continuation, the change requests it continues.
    async fn uniqueness(&self, convoy: &ResourceObject<OldConvoy>, request: &ConvoyRequest) -> Result<Uniqueness, String> {
        let produced: Vec<Subject> = match convoy.spec.continuation {
            Some(_) => convoy
                .spec
                .subjects
                .clone()
                .into_iter()
                .filter(|entry| entry.relationship == flotilla_protocol::Relationship::Produces)
                .map(|entry| entry.subject)
                .collect(),
            None => Vec::new(),
        };
        let forges = if produced.is_empty() { Vec::new() } else { self.forges(&convoy.metadata.namespace).await? };
        Ok(Uniqueness {
            project: request.project.clone(),
            role: (!request.role.is_empty()).then(|| request.role.as_str().into()),
            address: flotilla_resources::convoy_address::convoy_address(&convoy.spec.role, &convoy.spec.project_ref),
            continues: produced.iter().map(|subject| subject_address(subject, &forges)).collect::<Result<_, _>>()?,
            branches: request.branches.clone(),
            continuation: convoy.spec.continuation.is_some(),
        })
    }

    /// The engine record of `convoy` at `home` (`None` for this one): one keyed read.
    fn engine_record(&self, convoy: &ResourceObject<OldConvoy>, home: Option<&str>) -> Result<Option<Resource<Convoy>>, String> {
        // This home named as the convoy's home is deliberately the local read: its views hold
        // every write made here, and its own records are never replicas here.
        Ok(match home.filter(|home| *home != self.convoys.home()) {
            None => match self.convoys.launch(&convoy.metadata.name)? {
                Some(launch) => Some(launch),
                None => self.convoys.get(&map::engine_name(convoy)?)?,
            },
            Some(home) => self
                .convoys
                .replica(&map::engine_name(convoy)?, &map::project(convoy)?, home)
                .map_err(|error| format!("convoy `{}` at {home}: the engine replica did not read: {error}", convoy.metadata.name))?,
        })
    }

    fn changed(&self, name: &str) {
        // No follower is no error: the reconciler may not be running yet.
        let _ = self.changes.send(name.to_owned());
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// Applies the edges `plan` works out, off the async workers, then
    /// publishes the change whenever any edge applied, a partial edit
    /// included. A refusal comes back as the error; the plan's other output
    /// as the value.
    async fn edit<T: Send + 'static>(
        &self,
        convoy: &ResourceObject<OldConvoy>,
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
        convoy: &ResourceObject<OldConvoy>,
        bindings: LaunchBindings,
        plan: impl FnMut(
                &Resource<Convoy>,
                &mut flotilla_state_machines::machines::convoy::MemoryConvoyWorld,
            ) -> Result<(Vec<ConvoyEdge>, T), String>
            + Send
            + 'static,
    ) -> Result<T, String> {
        let convoys = Arc::clone(&self.convoys);
        let name = self.target(convoy)?;
        let now = self.now();
        let edited = tokio::task::spawn_blocking(carry(move || convoys.edit_opening(&name, now, bindings, plan)))
            .await
            .map_err(|error| error.to_string())?;
        let applied = match &edited {
            Ok((applied, _)) => *applied,
            Err(error) => error.applied(),
        };
        if applied > 0 {
            self.changed(&convoy.metadata.name);
        }
        edited.map(|(_, output)| output).map_err(|error: EditError| error.to_string())
    }

    /// The launch an edit of `convoy` writes: the launch it is named by, read from the engine, else
    /// (an old record) the newest launch of what it is a launch of.
    fn target(&self, convoy: &ResourceObject<OldConvoy>) -> Result<String, String> {
        if self.convoys.launch(&convoy.metadata.name)?.is_some() {
            return Ok(convoy.metadata.name.clone());
        }
        map::engine_name(convoy)
    }

    /// The launch held here that `convoy` reads as, when one is.
    fn held(&self, convoy: &ResourceObject<OldConvoy>) -> Result<Option<Resource<Convoy>>, String> {
        if let Some(launch) = self.convoys.launch(&convoy.metadata.name)? {
            return Ok(Some(launch));
        }
        let Ok(name) = map::engine_name(convoy) else { return Ok(None) };
        Ok(self.convoys.get(&name)?.filter(|current| holds_generation(convoy, current)))
    }

    async fn forges(&self, namespace: &str) -> Result<Vec<ForgeSpec>, String> {
        Ok(self.forges.definitions(namespace).await.map_err(|error| error.to_string())?.into_iter().map(|forge| forge.spec).collect())
    }
}

/// The configuration a roll's `request` applies to the convoy `spec` holds: its workflow, kinds
/// and admission, the seats it adds (fresh, parents first, as the request orders them), the live
/// seats it no longer names, and its branches (the machine holds those not held yet).
fn relaunched_configuration(spec: &flotilla_state_machines::machines::convoy::ConvoySpec, request: &ConvoyRequest) -> Configuration {
    let named: BTreeSet<SeatName> = request.seats.iter().map(|seat| seat.name()).collect();
    Configuration {
        workflow_ref: request.workflow_ref.clone(),
        admission: request.admission.clone(),
        kinds: request.kinds.clone(),
        seats: request.seats.iter().filter(|seat| spec.seat(&seat.name()).is_none()).cloned().collect(),
        retire: spec
            .seats
            .iter()
            .filter(|row| !row.record.retired && !named.contains(&row.record.name()))
            .map(|row| row.record.name())
            .collect(),
        branches: request.branches.clone(),
    }
}

fn crews(convoy: &ResourceObject<OldConvoy>) -> Crews {
    convoy.status.as_ref().map(Crews::of).unwrap_or_default()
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

// A new standing generation must reach admission when its stable record has
// ended; terminal old records still read the engine view. Admission and routing
// use the same predicate so they cannot disagree about a held generation.
fn holds_generation(convoy: &ResourceObject<OldConvoy>, current: &Resource<Convoy>) -> bool {
    !flotilla_resources::convoy::reconcile::is_ensured(convoy)
        || current.label() == ConvoyLabel::Open
        || convoy.status.as_ref().is_some_and(|status| status.phase.is_terminal())
}

impl ConvoyEngine {
    /// Ends `convoy` without delivering it, for `cause`; an ended convoy is left as it is.
    async fn end(&self, convoy: &ResourceObject<OldConvoy>, principal: &str, reason: &str, cause: AbandonCause) -> Result<(), String> {
        let (name, by, reason) = (map::engine_name(convoy)?, operator(principal), reason.to_owned());
        self.edit(convoy, move |current, world| {
            // An ended engine convoy has nothing left to abandon.
            if current.label() != ConvoyLabel::Open {
                return Ok((Vec::new(), ()));
            }
            let authority = input(&name, if cause == AbandonCause::Failed { "fail" } else { "abandon" });
            world.authority.put(&Ref::new(authority.as_str()), true);
            let abandon = flotilla_state_machines::machines::convoy::Abandon {
                by: by.clone(),
                cause,
                reason: reason.clone(),
                authority: Ref::new(authority),
            };
            Ok((vec![abandon.into()], ()))
        })
        .await
    }

    /// Retires `convoy` in the deleter's call when it has ended and nothing holds it, so a read
    /// after the delete does not still list it, and returns what still holds it; one still held
    /// is left to the home's retirement follower ([`super::retire`]), which tries it again as its
    /// holds release. A failed try is left to the follower too, and returns no holds: the end has
    /// been written.
    async fn retire(&self, convoy: &ResourceObject<OldConvoy>) -> BTreeSet<String> {
        let name = match self.held(convoy) {
            Ok(Some(launch)) => launch.name().to_owned(),
            Ok(None) => return BTreeSet::new(),
            Err(error) => {
                tracing::warn!(convoy = %convoy.metadata.name, %error, "an ended convoy was not read; its home's follower tries it again");
                return BTreeSet::new();
            }
        };
        let (convoys, now, named) = (Arc::clone(&self.convoys), self.now(), name.clone());
        match tokio::task::spawn_blocking(carry(move || convoys.retire(&named, now))).await {
            Ok(Ok(Retirement::Held(holds))) => holds,
            Ok(Ok(Retirement::NotEnded | Retirement::Retired)) => BTreeSet::new(),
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
    fn holds(&self, convoy: &ResourceObject<OldConvoy>) -> bool {
        // Fail closed: route an invalid identity to this writer, whose edits return
        // the naming error, rather than falling back to the legacy writer.
        map::engine_name(convoy).is_err() || !matches!(self.held(convoy), Ok(None))
    }

    async fn reserve(&self, launch_of: &str) -> Result<String, String> {
        let (convoys, of, now) = (Arc::clone(&self.convoys), launch_of.to_owned(), self.now());
        tokio::task::spawn_blocking(carry(move || convoys.reserve(&of, now)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| format!("reserve a launch of `{launch_of}`: {error:?}"))
    }

    async fn admit_reserved(&self, convoy: &ResourceObject<OldConvoy>, bindings: &[PendingBinding]) -> Result<(), String> {
        let launch = convoy.metadata.name.clone();
        let request = map::request(convoy)?;
        if let Some(clash) = map::clash(&request) {
            return Err(format!("convoy `{launch}`: {clash}"));
        }
        let rule = self.uniqueness(convoy, &request).await?;
        let project = request.project.clone();
        let (convoys, now) = (Arc::clone(&self.convoys), self.now());
        let named = launch.clone();
        let bindings = LaunchBindings::of(bindings);
        let admitted = tokio::task::spawn_blocking(carry(move || {
            // Admission read the project; the engine's gate reads that record.
            convoys.world(|world| world.projects.put(&Ref::new(project.as_str()), ()));
            convoys.create_reserved_opening(&named, request, rule, bindings, now)
        }))
        .await
        .map_err(|error| error.to_string())?;
        match admitted {
            Ok(()) => {
                self.changed(&launch);
                Ok(())
            }
            Err(WriteError::Log(error)) if error.source().downcast_ref::<Held>().is_some() => Err(error.to_string()),
            Err(error) => match error.refusal() {
                Some(refusal) => Err(format!("the engine refused convoy `{launch}`: {refusal:?}")),
                None => Err(format!("convoy `{launch}` engine admission: {error:?}")),
            },
        }
    }

    async fn promise(
        &self,
        convoy: &ResourceObject<OldConvoy>,
        vessel: &str,
        role: &str,
        operation: &PromiseOperation,
        actor: Actor,
    ) -> Result<(), String> {
        let name = convoy.metadata.name.clone();
        let seat = crews(convoy).seat(vessel, role);
        let target = map::address(convoy)?;
        let submitted = match operation {
            PromiseOperation::Submit { kind, submission, .. } => {
                let forges = if *kind == OldKind::Pr { self.forges(&convoy.metadata.namespace).await? } else { Vec::new() };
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

    async fn reassign(
        &self,
        convoy: &ResourceObject<OldConvoy>,
        from: (&str, &str),
        to: (&str, &str),
        promises: &[String],
    ) -> Result<(), String> {
        let crews = crews(convoy);
        let (from, to) = (crews.seat(from.0, from.1), crews.seat(to.0, to.1));
        let name = map::engine_name(convoy)?;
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
        convoy: &ResourceObject<OldConvoy>,
        scope: &VerdictScope,
        principal: &str,
        reason: &str,
    ) -> Result<Vec<String>, String> {
        let crews = crews(convoy);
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

    async fn verdict(
        &self,
        convoy: &ResourceObject<OldConvoy>,
        label: &str,
        keep: bool,
        principal: &str,
        reason: &str,
    ) -> Result<(), String> {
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

    async fn deliver(
        &self,
        convoy: &ResourceObject<OldConvoy>,
        disposition: &str,
        evidence: &SettlementEvidence,
    ) -> Result<Delivery, String> {
        let convoys = Arc::clone(&self.convoys);
        let (name, now, disposition, evidence) = (self.target(convoy)?, self.now(), disposition.to_owned(), evidence.clone());
        let delivered = tokio::task::spawn_blocking(carry(move || convoys.deliver(&name, now, &disposition, evidence)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        if delivered == Delivery::Delivered {
            self.changed(&convoy.metadata.name);
        }
        Ok(delivered)
    }

    fn delivered(&self, convoy: &ResourceObject<OldConvoy>) -> Option<String> {
        let held = match self.held(convoy) {
            Ok(held) => held?,
            Err(error) => {
                tracing::warn!(convoy = %convoy.metadata.name, %error, "the convoy's delivery was not read");
                return None;
            }
        };
        match held.state() {
            ConvoyState::Delivered { disposition, .. } => Some(disposition.to_string()),
            _ => None,
        }
    }

    async fn abandon(&self, convoy: &ResourceObject<OldConvoy>, principal: &str, reason: &str) -> Result<(), String> {
        self.end(convoy, principal, reason, AbandonCause::Operator).await
    }

    async fn end_delivered(&self, convoy: &ResourceObject<OldConvoy>, ender: &ConvoyEnder, reason: &str) -> Result<(), String> {
        let (name, crews, ender, reason) = (map::engine_name(convoy)?, crews(convoy), ender.clone(), reason.to_owned());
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
            edges.push(Deliver { disposition: ENDED_DISPOSITION.to_owned() }.into());
            Ok((edges, ()))
        })
        .await
    }

    async fn delete(&self, convoy: &ResourceObject<OldConvoy>, principal: &str) -> Result<BTreeSet<String>, String> {
        self.end(convoy, principal, "deleted", AbandonCause::Operator).await?;
        Ok(self.retire(convoy).await)
    }

    async fn fail(&self, convoy: &ResourceObject<OldConvoy>, principal: &str, reason: &str) -> Result<(), String> {
        self.end(convoy, principal, reason, AbandonCause::Failed).await
    }

    async fn fail_seat(
        &self,
        convoy: &ResourceObject<OldConvoy>,
        vessel: &str,
        role: &str,
        principal: &str,
        reason: &str,
    ) -> Result<(), String> {
        let (name, seat, by, reason) =
            (map::engine_name(convoy)?, crews(convoy).seat(vessel, role), operator(principal), reason.to_owned());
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

    async fn link(
        &self,
        convoy: &ResourceObject<OldConvoy>,
        subject: &Subject,
        source: SubjectDiscoverySource,
        principal: &str,
    ) -> Result<(), String> {
        let source = match source {
            SubjectDiscoverySource::Claim => LinkSource::Claim,
            SubjectDiscoverySource::Operator => LinkSource::Operator,
            SubjectDiscoverySource::Relay => LinkSource::Relay,
            SubjectDiscoverySource::Branch => LinkSource::Branch,
        };
        let address = subject_address(subject, &self.forges(&convoy.metadata.namespace).await?)?;
        let (name, by) = (map::engine_name(convoy)?, operator(principal));
        self.edit(convoy, move |current, world| {
            if current.spec().linked().contains(&&address) {
                return Ok((Vec::new(), ()));
            }
            let authority = input(&name, "link");
            world.authority.put(&Ref::new(authority.as_str()), true);
            Ok((vec![Link { subject: address.clone(), source, by: by.clone(), authority: Ref::new(authority) }.into()], ()))
        })
        .await
    }

    async fn unlink(&self, convoy: &ResourceObject<OldConvoy>, subject: &Subject, principal: &str) -> Result<(), String> {
        let address = subject_address(subject, &self.forges(&convoy.metadata.namespace).await?)?;
        let (name, by) = (map::engine_name(convoy)?, operator(principal));
        self.edit(convoy, move |current, world| {
            if !current.spec().linked().contains(&&address) {
                return Ok((Vec::new(), ()));
            }
            let authority = input(&name, "unlink");
            world.authority.put(&Ref::new(authority.as_str()), true);
            Ok((vec![Unlink { subject: address.clone(), by: by.clone(), authority: Ref::new(authority) }.into()], ()))
        })
        .await
    }

    async fn rename(&self, convoy: &ResourceObject<OldConvoy>, title: &str, principal: &str) -> Result<(), String> {
        let (name, by, title) = (map::engine_name(convoy)?, operator(principal), title.trim().to_owned());
        self.edit(convoy, move |current, world| {
            let rename = Rename { title: title.clone(), by: by.clone(), authority: Ref::new(input(&name, "rename")) };
            // Renaming to the title it has writes nothing, so a repeat is done again.
            if current.spec().title == rename.titled() {
                return Ok((Vec::new(), ()));
            }
            world.authority.put(&rename.authority, true);
            Ok((vec![rename.into()], ()))
        })
        .await
    }

    fn changes(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.changes.subscribe()
    }

    fn memory(&self) -> &flotilla_resources::convoy_records::ConvoyMemory {
        self.convoys.memory()
    }

    fn promises(&self, convoy: &ResourceObject<OldConvoy>, home: Option<&str>) -> Result<Option<OldPromises>, String> {
        Ok(self.engine_record(convoy, home)?.map(|engine| map::old_promises(&engine, &crews(convoy), None)))
    }

    async fn relaunch(
        &self,
        convoy: &ResourceObject<OldConvoy>,
        works: &[String],
        cause: OldCause,
        reason: &str,
        configured: Option<&ResourceObject<OldConvoy>>,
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
        let after = crews(configured.unwrap_or(convoy));
        let works: BTreeSet<String> = works.iter().cloned().collect();
        let reason = reason.to_owned();
        self.edit_opening(convoy, bindings, move |current, _| {
            let spec = current.spec();
            let live = |name: &SeatName| spec.seat(name).is_some_and(|(_, seat)| !seat.retired);
            let configuration = request.as_ref().map(|request| relaunched_configuration(spec, request));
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

    fn relaunches(&self, convoy: &ResourceObject<OldConvoy>, home: Option<&str>) -> Result<Vec<CrewRelaunch>, String> {
        let Some(engine) = self.engine_record(convoy, home)? else { return Ok(Vec::new()) };
        let at = home.unwrap_or(self.convoys.home()).to_owned();
        let identity = Identity { kind: <Resource<Convoy> as Kind>::CODE, name: engine.name().to_owned(), home: at.clone() };
        let crews = crews(convoy);
        flotilla_engine_store::views::Views::of(&self.convoys.service().store())
            .and_then(|views| views.history(&identity, |log| crate::convoy_records::relaunch_history(log, &crews)))
            .map_err(|error| format!("convoy `{}` at {at}: its relaunches' log entries did not read: {error}", convoy.metadata.name))
    }

    fn recorded_promises(&self, convoy: &ResourceObject<OldConvoy>, home: Option<&str>) -> Result<Option<OldPromises>, String> {
        let Some(engine) = self.engine_record(convoy, home)? else { return Ok(None) };
        let at = home.unwrap_or(self.convoys.home()).to_owned();
        let identity = Identity { kind: <Resource<Convoy> as Kind>::CODE, name: engine.name().to_owned(), home: at.clone() };
        let history = flotilla_engine_store::views::Views::of(&self.convoys.service().store())
            .and_then(|views| views.history(&identity, |log| crate::convoy_records::promise_history(log, &engine)))
            .map(Some)
            .map_err(|error| format!("convoy `{}` at {at}: its promises' log entries did not read: {error}", convoy.metadata.name))?;
        Ok(Some(map::old_promises(&engine, &crews(convoy), history.as_ref())))
    }
}
