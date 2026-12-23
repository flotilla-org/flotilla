//! Hosts as the planners read them (#4413): the port the convoy planner takes, served by the
//! engine's Host records.
//!
//! A placement names its host by the canonical Host name admission resolved it to, so the port
//! reads one host by that name. There is no list: the later placement auction replaces what serves
//! this port without touching the planners.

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
    /// What its home last observed there, judged as of the read: readiness, sleep and fulfilment
    /// facts.
    pub status: Option<HostStatus>,
}

impl HostFacts {
    /// The cap a lease of `realisation` here counts against: every live lease on an SSH host, and
    /// a daemon's host's leases with an environment of their own ([`LeaseRealisation::PER_VESSEL`]).
    /// None is unbounded.
    pub fn lease_cap(&self, realisation: Option<LeaseRealisation>) -> Option<HostCap> {
        let of = match (&self.connection, realisation) {
            (HostConnection::SshHost { .. }, _) => None,
            (_, Some(realisation)) if LeaseRealisation::PER_VESSEL.contains(&realisation) => Some(LeaseRealisation::PER_VESSEL),
            _ => return None,
        };
        self.max_vessels.map(|limit| HostCap { limit, of })
    }
}

/// How many changes a slow follower of a [`HostRecords`] may fall behind by; one that lags wakes
/// every waiter, as a rescan does.
pub const HOST_CHANGES: usize = 256;

/// The Host port the planners take. Every read is by name.
pub trait HostRecords: Send + Sync {
    /// The host named `name`, if one is held.
    fn get(&self, name: &str) -> Result<Option<HostFacts>, String>;
    /// The hosts' changes from now on, as their records are written or replicated here.
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange>;
}
