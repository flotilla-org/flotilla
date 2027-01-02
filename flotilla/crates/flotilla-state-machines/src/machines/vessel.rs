//! Vessel: a placement lease's lifecycle (spec `machines/vessel.qnt`, ADR 0064
//! "Shared lifecycle" and "Admission grants a cap, never a reservation").
//!
//! A vessel resource is created when [`placement`](crate::placement) grants
//! its lease, so its spec is the lease ([`VesselSpec`]): the whole placement
//! request and the host it is leased on. Its machine is the shared
//! [`Lifecycle`]; this module names the kind and declares its spec.
//!
//! The stored kind is `Resource<Vessel>` (code `ve`, #3392 ruling D5). The
//! vessel is homed at the host that owns the capacity, while its convoy is
//! homed where it was admitted, so the spec refers to the convoy by a `Ref`
//! carrying the convoy's kind, name and home (#3392 G3). The lease's shape is
//! a child table, and the live vessels of a host and the vessels of a convoy
//! are indexed. The host ledger is a view over the live vessels' leases
//! ([`live_leases`], [`Ledger::restore`](crate::placement::Ledger::restore)),
//! not a table of its own, so a restart loses no lease.
//!
//! The other lifecycle kinds (Environment, Checkout, Clone, ImageBuild,
//! TerminalSession) declare their specs beside the requests that production
//! crates own, when each kind moves to this store; the engine supplies the
//! state, edge-event and attempt types they store.

use std::collections::BTreeMap;

use flotilla_schema::{Arg, Cell, CodeEnum, Described, IndexQuery, KindSpec, Stored, Text};
use serde::{Deserialize, Serialize};

use super::{
    convoy::{ConvoyId, Priority, VesselClass},
    lifecycle::{Lifecycle, LifecycleKind, LifecycleState},
};
use crate::{
    placement::{Dimension, Host, Lease, Request, VesselId},
    AttemptPolicy, Resource,
};

/// Vessels as a lifecycle kind: the spec is the granted lease.
pub struct VesselKind;

impl LifecycleKind for VesselKind {
    const NAME: &'static str = "Vessel";
    type Request = VesselSpec;
    // A vessel is no tree level: what runs on it reaches it by key for these badges.
    const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Vessel records",
            holds: "What is recorded of each vessel: the host it was given, its class and priority, and its state.",
        },
        Described::Link { table: "host", fields: &[("host", "resource.name")] },
        Described::Role { column: "host", role: "badge" },
        Described::Role { column: "class", role: "badge" },
    ];
    // Shim `vessel-hibernated-stored-default`: a vessel stored before `hibernated` reads as not
    // hibernated. Retires when every stored vessel holds the column.
    const STORED_DEFAULTS: &'static [(&'static str, &'static str, i64)] = &[("", "hibernated", 0)];
    fn launch(request: &VesselSpec) -> Option<(&str, u64)> {
        Some((&request.launch_of, request.launch))
    }
    fn numbered(request: VesselSpec, launch: u64) -> VesselSpec {
        VesselSpec { launch, ..request }
    }
    /// A vessel's home tries to make it ready under the local controllers' retry limit and
    /// backoff (`flotilla_resources::controller_retry::LOCAL_RETRY_*`), not unbounded.
    fn policy() -> AttemptPolicy {
        VESSEL_POLICY
    }
}

/// [`VesselKind::policy`]: 10 failed tries, 2 s after the first, doubling to 5 min.
pub const VESSEL_POLICY: AttemptPolicy = AttemptPolicy { max_failures: 10, base: 2 * SECOND, factor: 2, cap: 300 * SECOND };

const SECOND: i64 = 1_000_000;

/// The Vessel machine: the shared lifecycle over a lease.
pub type Vessel = Lifecycle<VesselKind>;

/// A granted lease as the vessel's spec, which declares the stored Vessel
/// (kind code `ve`): the launch it is, the request's convoy, class and
/// priority and the host as columns, and its shape as a child table. Indexed
/// for a host's live vessels (the ledger's view) and for a convoy's vessels by
/// work, in launch order.
///
/// Each vessel is a launch named `<convoy>-<work>#<n>` (owner's ruling, #3108):
/// a vessel lost to its backing is replaced by the next launch of its work in
/// the same convoy, and an ended launch is never revived. A convoy's name is
/// unique only at its own home, so its vessels are found by the convoy's
/// identity and the launch name together (`by_launch`).
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(
    kind = "Vessel",
    code = "ve",
    state = LifecycleState,
    // A host's live leases, of one realisation or (its host prefix) of every one: the lease-placing
    // write counts them against the host's cap.
    index(name = "live_by_host_realisation", eq(host, realisation), when(state in [Requested, Realised, Releasing])),
    // Live launches, oldest state first: a home's live set.
    index(name = "live", order(state_since), when(state in [Requested, Realised, Releasing])),
    // A convoy's vessels, a work's launches together in launch order: the newest is the last.
    index(name = "by_launch", eq(convoy, launch_of), order(launch))
)]
pub struct VesselSpec {
    /// The name this is a launch of, `<convoy>-<work>`, interned (domain `ln`).
    #[store(intern = "ln")]
    pub launch_of: Text,
    /// The home sequence the launch's create took; 0 until its log numbers it.
    pub launch: u64,
    /// The convoy the lease serves, at its own home.
    pub convoy: ConvoyId,
    pub class: VesselClass,
    /// Units held of its host, by capability: what the work asked for of what the host has few of.
    #[store(child)]
    pub units: BTreeMap<Dimension, u32>,
    pub priority: Priority,
    /// The placement host: the host's id as the fleet names it, interned
    /// text (`hs`). It is not a stored resource, so a plain column rather
    /// than a `Ref`.
    pub host: Host,
    /// How the lease's vessel is realised on its host, which decides whether the host's cap counts
    /// it. Shim `vessel-unstored-realisation`: None only on a lease placed before the realisation
    /// was stored. Retires when no live lease lacks one.
    pub realisation: Option<Realisation>,
    /// Its home let it go on purpose while its work still needs a crew: the work has no next launch
    /// until a wake clears this. Set before the vessel is released, so a restart finishes the
    /// release, and it hibernates from when that ends. An earlier build ignores it, and replaces
    /// the released launch.
    pub hibernated: bool,
}

/// How a lease's vessel is realised on its host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Stored)]
pub enum Realisation {
    /// Run directly on the host.
    #[store(code = "hd")]
    HostDirect,
    /// A Docker container per vessel on the host.
    #[store(code = "dv")]
    DockerPerVessel,
    /// A vessel made by a drydockd's provider instance.
    #[store(code = "dd")]
    Drydock,
}

impl VesselSpec {
    /// The live leases on `host`, of realisation `of` alone or of every realisation: through
    /// `live_by_host_realisation`, or its `host` prefix.
    pub fn live_on(host: &Host, of: Option<Realisation>) -> IndexQuery<'_, VesselSpec> {
        let host = Cell::Str(&host.0);
        let eq = match of {
            Some(of) => [host, Cell::Code(of.code().tag())].into(),
            None => [host].into(),
        };
        IndexQuery::new(<Self as KindSpec>::CODE, "live_by_host_realisation", Ok(eq))
    }

    /// Every launch of `convoy`'s works, a work's together in launch order: the leading column of
    /// `by_launch`.
    pub fn of_convoy<'q>(convoy: impl Arg<'q, ConvoyId>) -> IndexQuery<'q, VesselSpec> {
        IndexQuery::new(<Self as KindSpec>::CODE, "by_launch", convoy.cell().map(|convoy| [convoy].into()))
    }

    /// The lease the vessel was created with.
    pub fn lease(&self) -> Lease {
        let request =
            Request { convoy: self.convoy.clone(), class: self.class.clone(), shape: self.units.clone(), priority: self.priority };
        Lease { request, host: self.host.clone() }
    }
}

impl VesselSpec {
    /// The spec of a launch of `launch_of` granted `lease`, numbered when its create is logged.
    pub fn of(launch_of: impl Into<Text>, lease: Lease) -> VesselSpec {
        let Lease { request: Request { convoy, class, shape, priority }, host } = lease;
        VesselSpec {
            launch_of: launch_of.into(),
            launch: 0,
            convoy,
            class,
            units: shape,
            priority,
            host,
            realisation: None,
            hibernated: false,
        }
    }
}

/// The host ledger's view: each live vessel among `vessels` (Requested or
/// Realised) with its lease, by the vessel's name. A Gone or GaveUp vessel
/// holds no lease.
pub fn live_leases<'a>(vessels: impl IntoIterator<Item = &'a Resource<Vessel>> + 'a) -> impl Iterator<Item = (VesselId, Lease)> + 'a {
    vessels.into_iter().filter(|vessel| vessel.state().live()).map(|vessel| (VesselId::new(vessel.name()), vessel.spec().lease()))
}
