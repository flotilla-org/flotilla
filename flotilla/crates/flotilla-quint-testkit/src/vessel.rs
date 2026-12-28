//! The production vessel composition ([`Placements`]) against `conformance/vessel.qnt`, over any
//! log: the engine's memory log, or the decided store's (#3629 layer 6).
//!
//! The spec's vessel is one state, `Waiting(request) | Leased({placement, lifecycle}) |
//! Gone(placement)`. [`Placements`] keeps it in two parts: the placement [`Ledger`], where the
//! request waits and the lease is held, and the stored Vessel (the lease as its spec) created when
//! the lease is granted. Event mapping:
//! - `Place(evidence)` on Waiting is [`Placements::place`] on placements built so the ledger's
//!   snapshot is the probe's evidence (below); a grant creates the vessel resource, Requested.
//! - `Realise{present, matches}`, `BeginRelease{holderEnded, unblocked}`, `Release{complete}` and
//!   `Vanish{absent}` on Leased are
//!   [`Placements::apply`] lifecycle edges (identity `"vessel"`), with the lifecycle evidence
//!   mapping; any lifecycle refusal is the spec's `MissingEvidence`, and so is `Place` on Leased.
//!   Reaching Gone frees the lease at the ledger.
//! - Anything on Gone, and anything but `Place` on Waiting, is `WrongState`.
//!
//! The placements for a placement on host `h` hold `h` with capacity `available` and one waiting
//! request per entry of `waiting`.
//!
//! State mapping: Waiting is the request before any grant; Leased is the stored vessel's lease
//! (its spec, the spec's `Placement = {request, host}`), which must equal the ledger's, with the
//! lifecycle state (the current graph probes no attempt events); Gone is the stored lease of a Gone vessel,
//! which the ledger no longer holds.

use std::marker::PhantomData;

use flotilla_schema::Timestamp;
use flotilla_state_machines::{
    machines::{
        convoy::{ConvoyId, Priority, VesselClass},
        lifecycle::{LifecycleEdge, LifecycleState, MemoryLifecycleWorld, Observed, Realise, Release, Vanish},
        vessel::Vessel,
    },
    placement::{Dimension, Evidence, Host, Lease, Placements, Request, Units, Vessel as Placed, VesselId},
    Home, Log, Ref,
};
use serde_json::{json, Value};

use crate::{
    graph::{refusal, tick, Conformance, Step},
    itf::{boolean, int, map_of, number, pairs, payload, set, tag, variant},
};

const NAME: &str = "v";
const IDENTITY: &str = "vessel";

/// The spec's host `n`: its id is the number's text. The spec numbers its hosts, so this adaptor
/// names them by number and parses a lease's host back as one; production hosts are fleet ids.
fn spec_host(n: u32) -> Host {
    Host::new(n.to_string())
}

/// Where a run's vessel resources are written: a fresh log per subject.
pub trait VesselLogs: 'static {
    type Log: Log<Vessel>;
    fn log() -> Self::Log;
    /// Checks a subject's stored state against what its home holds (a store's row, say).
    fn check(_home: &Home<Vessel, Self::Log>) {}
}

fn count(v: &Value) -> u32 {
    u32::try_from(number(v)).expect("model count")
}

fn units(v: &Value) -> Units {
    pairs(v).iter().map(|p| (Dimension::new(count(&p[0]).to_string()), count(&p[1]))).collect()
}

fn request_of(v: &Value) -> Request {
    Request {
        convoy: ConvoyId::new(count(&v["convoy"]).to_string(), "home"),
        class: VesselClass::new(count(&v["class"]).to_string()),
        shape: units(&v["shape"]),
        priority: Priority(count(&v["priority"])),
    }
}

fn units_value(units: &Units) -> Value {
    map_of(units.iter().map(|(d, n)| (int(d.0.parse().expect("model dimension")), int((*n).into()))))
}

fn request_value(r: &Request) -> Value {
    let convoy: i64 = r.convoy.name.parse().expect("conformance convoy name");
    json!({ "convoy": int(convoy), "class": int(r.class.0.parse().expect("model class")), "shape": units_value(&r.shape), "priority": int(r.priority.0.into()) })
}

fn placement_value(lease: &Lease) -> Value {
    json!({ "request": request_value(&lease.request), "host": int(lease.host.0.parse::<i64>().expect("a spec host is a number")) })
}

fn refusal_name(r: flotilla_state_machines::placement::PlacementRefusal) -> &'static str {
    use flotilla_state_machines::placement::PlacementRefusal;
    match r {
        PlacementRefusal::WrongState => "WrongState",
        PlacementRefusal::DoesNotFit => "DoesNotFit",
        PlacementRefusal::HigherPriorityWaiting => "HigherPriorityWaiting",
        PlacementRefusal::MissingEvidence => "MissingEvidence",
    }
}

/// The lifecycle state in the current vessel graph, whose event domain has no attempt probes.
fn lifecycle_value(state: &LifecycleState) -> Value {
    match state {
        LifecycleState::Requested { failures, .. } => {
            assert_eq!(*failures, 0, "the vessel graph has no attempt probes");
            variant("Requested", Value::Array(vec![]))
        }
        LifecycleState::Realised { identity } => variant("Realised", Value::from(identity.as_str())),
        LifecycleState::Releasing { identity } => variant("Releasing", crate::lifecycle::releasing_value(identity.as_deref())),
        LifecycleState::Gone { ending } => variant("Gone", crate::lifecycle::ending_value(ending)),
        LifecycleState::GaveUp { cause } => variant("GaveUp", Value::from(cause.detail.as_str())),
    }
}

/// One vessel: its request until a grant, then the placements holding its lease and resource,
/// named by the launch the grant created.
pub struct Composed<F: VesselLogs> {
    id: VesselId,
    request: Request,
    placements: Option<Placements<F::Log>>,
}

impl<F: VesselLogs> Composed<F> {
    fn vessel(&self) -> Option<std::sync::Arc<flotilla_state_machines::Resource<Vessel>>> {
        self.placements.as_ref().and_then(|placements| placements.get(&self.id).expect("the log reads"))
    }

    /// Placements whose snapshot for placing the vessel on `evidence.host` is `evidence`.
    fn placements_for(&self, evidence: &Evidence) -> Placements<F::Log> {
        let home = Home::with_log("home", F::log()).expect("valid declaration");
        let (mut placements, unplaced) = Placements::new(home, [(evidence.host.clone(), evidence.available.clone())]).expect("new hosts");
        assert!(unplaced.is_empty());
        for (index, waiting) in evidence.waiting.iter().enumerate() {
            placements.request(VesselId::new(format!("waiting{index}")), waiting.clone()).expect("a new vessel");
        }
        placements.request(self.id.clone(), self.request.clone()).expect("a new vessel");
        assert_eq!(
            placements.ledger().evidence(&self.id, evidence.host.clone()).as_ref(),
            Ok(evidence),
            "the ledger presents the probe's evidence"
        );
        placements
    }

    fn place(&mut self, evidence: Evidence) -> Step {
        let mut placements = self.placements_for(&evidence);
        match placements.place(&self.id, evidence.host.clone(), Timestamp(0)) {
            Ok(vessel) => {
                // The ledger holds the lease under the launch's name from here on.
                self.id = VesselId::new(vessel.name());
                F::check(placements.home());
                self.placements = Some(placements);
                Step::Accepted
            }
            Err(error) => match error.refusal() {
                Some(r) => refusal(refusal_name(r)),
                None => panic!("placing on the probe's ledger: {error:?}"),
            },
        }
    }

    fn lifecycle_edge(&mut self, edge: LifecycleEdge, world: &MemoryLifecycleWorld) -> Step {
        let Some(placements) = self.placements.as_mut() else { return refusal("WrongState") };
        match placements.apply(&self.id, edge, world, tick(1)) {
            Ok(_) => {
                F::check(placements.home());
                Step::Accepted
            }
            Err(error) => match error.refusal() {
                Some(_) => refusal("MissingEvidence"),
                None => panic!("a lifecycle edge on a leased vessel: {error:?}"),
            },
        }
    }
}

/// `vessel.qnt` against [`Placements`] over `F`'s logs.
pub struct VesselConformance<F>(PhantomData<F>);

impl<F: VesselLogs> Conformance for VesselConformance<F> {
    const MACHINE: &'static str = "vessel";
    type Subject = Composed<F>;

    fn create(state: &Value) -> Composed<F> {
        Composed { id: VesselId::new(NAME), request: request_of(payload(state)), placements: None }
    }

    fn apply(v: &mut Composed<F>, event: &Value) -> Step {
        let o = payload(event);
        match (v.vessel().map(|vessel| vessel.state().clone()), tag(event)) {
            (Some(LifecycleState::Gone { .. } | LifecycleState::GaveUp { .. }), _) => refusal("WrongState"),
            (None, "Place") => v.place(Evidence {
                host: spec_host(count(&o["host"])),
                available: units(&o["available"]),
                waiting: set(&o["waiting"]).iter().map(request_of).collect(),
            }),
            (None, _) => refusal("WrongState"),
            (Some(_), "Place") => refusal("MissingEvidence"),
            (Some(_), "Realise") => {
                let mut world = MemoryLifecycleWorld::default();
                if boolean(&o["present"]) {
                    let seen = if boolean(&o["matches"]) { IDENTITY.to_string() } else { format!("not-{IDENTITY}") };
                    world.realisations.put(&Ref::new(NAME), Observed { identity: seen });
                }
                v.lifecycle_edge(Realise { identity: IDENTITY.into(), observed: Ref::new(NAME) }.into(), &world)
            }
            (Some(_), "BeginRelease") => {
                let (edge, world) = crate::lifecycle::begin_release(NAME, o);
                v.lifecycle_edge(edge.into(), &world)
            }
            (Some(_), "Release") => {
                let mut world = MemoryLifecycleWorld::default();
                world.teardowns.put(&Ref::new(NAME), boolean(&o["complete"]));
                v.lifecycle_edge(Release { teardown: Ref::new(NAME) }.into(), &world)
            }
            (Some(_), "Vanish") => {
                let mut world = MemoryLifecycleWorld::default();
                world.absences.put(&Ref::new(NAME), boolean(&o["absent"]));
                v.lifecycle_edge(Vanish { cause: crate::lifecycle::vanish_cause(&o["cause"]), observed: Ref::new(NAME) }.into(), &world)
            }
            (_, other) => panic!("vessel event {other}"),
        }
    }

    fn encode(v: &Composed<F>) -> Value {
        let Some(placements) = &v.placements else { return variant("Waiting", request_value(&v.request)) };
        let vessel = placements.get(&v.id).expect("the log reads").expect("a granted lease has its vessel");
        let lease = vessel.spec().lease();
        match (vessel.state(), placements.ledger().vessel(&v.id)) {
            (LifecycleState::Gone { .. } | LifecycleState::GaveUp { .. }, None) => variant("Gone", placement_value(&lease)),
            (lifecycle, Some(Placed::Leased(held))) => {
                assert_eq!(held, &lease, "the stored vessel holds the ledger's lease");
                variant("Leased", json!({ "placement": placement_value(&lease), "lifecycle": lifecycle_value(lifecycle) }))
            }
            (lifecycle, held) => panic!("an inconsistent composite: lifecycle {lifecycle:?}, ledger {held:?}"),
        }
    }

    /// The vessel resource's version: 0 before its grant.
    fn version(v: &Composed<F>) -> u64 {
        v.vessel().map_or(0, |vessel| vessel.version().0)
    }
}
