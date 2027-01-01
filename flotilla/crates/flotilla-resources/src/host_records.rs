//! Hosts as the planners read them (#4413): the port the convoy planner takes, served by the
//! engine's Host records.
//!
//! A placement names its host by the canonical Host name admission resolved it to, so the port
//! reads one host by that name. There is no list: the later placement auction replaces what serves
//! this port without touching the planners.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use futures::stream::BoxStream;

use crate::lifecycle_reads::RecordChange;
use crate::{
    vessel_records::{HostCap, LeaseRealisation},
    HostConnection, HostStatus,
};

/// A Host as the planners read it: its cap and what it last observed.
#[derive(Clone, Debug, PartialEq)]
pub struct HostFacts {
    /// Its resource name.
    pub name: String,
    pub connection: HostConnection,
    /// The vessels it declares it can hold, if it is capped.
    pub max_vessels: Option<u32>,
    /// How many of each capability its leases may hold together, where it says.
    pub units: BTreeMap<String, u32>,
    /// The home that holds it, which places its leases.
    pub home: String,
    /// Whether that home is this one, which is never silent to itself.
    pub here: bool,
    /// What its home last observed there, judged as of the read: readiness, sleep and fulfilment
    /// facts.
    pub status: Option<HostStatus>,
}

impl HostFacts {
    /// The cap a lease of `realisation` here counts against; none is unbounded.
    pub fn lease_cap(&self, realisation: Option<LeaseRealisation>) -> Option<HostCap> {
        crate::host::lease_cap(&self.connection, self.max_vessels, realisation)
    }

    /// When this host goes silent unless it is heard from again; none for this home's own.
    pub fn silent_at(&self) -> Option<DateTime<Utc>> {
        self.status.as_ref().filter(|_| !self.here)?.heartbeat_stale_at()
    }
}

/// How many changes a slow follower of a [`HostRecords`] may fall behind by: more than a fleet's
/// hosts, each of which writes one now and then. One that lags wakes every waiter, as a rescan does.
pub const HOST_CHANGES: usize = 32;

/// The Host port the planners take. Every read is by name.
pub trait HostRecords: Send + Sync {
    /// The host named `name`, if one is held.
    fn get(&self, name: &str) -> Result<Option<HostFacts>, String>;
    /// The hosts' changes from now on, as their records are written or replicated here, and as a
    /// home that had gone silent is heard from again: its hosts are ready with nothing written.
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange>;
}

/// A daemon's own Host as the election of a forge source's observer reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObserverHost {
    /// The home that holds it, which would observe.
    pub home: String,
    /// When that home was last heard from; none for a Host with no observation yet.
    pub heard: Option<DateTime<Utc>>,
    /// Whether one of its conditions keeps it from observing forges.
    pub withdrawn: bool,
}

/// What the election of a forge source's observer reads of the Hosts, and what tells that an
/// election made before may no longer hold.
#[async_trait::async_trait]
pub trait ObserverHosts: Send + Sync {
    /// Every home's daemon Hosts that this build can read.
    fn observers(&self) -> Result<Vec<ObserverHost>, String>;
    /// Moves with each write that changes who may observe (a daemon's Host appearing or going, its
    /// first observation, a condition that withdraws it), with each write of a declaration an
    /// election reads (Forge, Project, Repository and what they are made of), and with each home
    /// heard from again after it had gone silent, which writes nothing. Every write made here
    /// before the call is in it. A Host's other writes leave it as it is.
    fn told(&self) -> Result<u64, String>;
    /// One item each time the Hosts may have changed.
    async fn changes(&self) -> Result<BoxStream<'static, ()>, String>;
}
