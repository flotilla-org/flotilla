//! A host's vessel cap, decided by the host's home inside each lease's create.
//!
//! Every lease on a host is placed at the host's home, so its live leases are read from this
//! home's vessels through `live_by_host_realisation` in the create's transaction: no other lease
//! can be placed in between, and a lease ending frees its slot. There is no counter.

use std::{ops::ControlFlow, sync::Arc};

use flotilla_engine_store::deciding::{walk, Decide, DecidingLog, Rules};
use flotilla_resources::vessel_records::{HostCap, LeaseRealisation};
use flotilla_schema_sqlite::Write;
use flotilla_state_machines::{
    machines::{
        lifecycle::Lifecycle,
        vessel::{Realisation, Vessel, VesselKind, VesselSpec},
    },
    LogError, Resource,
};

/// A lease refused because the host's live leases fill its cap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtCap {
    pub host: String,
    pub limit: u32,
}

impl std::fmt::Display for AtCap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "host {}'s {} vessel slots are all leased", self.host, self.limit)
    }
}

impl std::error::Error for AtCap {}

/// Whether `error` is a lease the host's cap refused.
pub fn at_cap(error: &LogError) -> bool {
    error.source().is::<AtCap>()
}

/// A host's cap on a lease, decided in the lease's create.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leasing(pub HostCap);

/// The store's log of vessels, each armed lease's host cap decided in its create.
pub type LeasingLog = DecidingLog<Vessel, Leasing>;

/// Arms a lease's host cap for its create, under the lease's launch name.
pub type Caps = Rules<Vessel, Leasing>;

impl Decide<Vessel> for Leasing {
    type Key = String;

    fn key(resource: &Resource<Vessel>, _: Option<u64>) -> Option<String> {
        Some(resource.spec().launch_of.to_string())
    }

    /// Refuses a lease on its host when `home`'s live leases there that the cap counts fill it.
    fn decide(&self, write: &mut Write<'_>, home: &str, resource: &Resource<Vessel>) -> Result<(), LogError> {
        let Leasing(cap) = *self;
        let host = &resource.spec().host;
        let query = VesselSpec::live_on(host, cap.of.map(realisation));
        let mut live = 0;
        walk(write, home, &query, |vessel: Resource<Vessel>| {
            live += u32::from(vessel.state().live());
            if live >= cap.limit {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .map_err(LogError::new)?;
        if live >= cap.limit {
            return Err(LogError::new(AtCap { host: host.0.to_string(), limit: cap.limit }));
        }
        Ok(())
    }
}

impl super::LiveLog<VesselKind> for LeasingLog {
    fn live(&self) -> Result<Vec<Arc<Resource<Lifecycle<VesselKind>>>>, LogError> {
        super::LiveLog::<VesselKind>::live(self.log())
    }
}

/// The engine's realisation of a lease realised as `of`.
pub fn realisation(of: LeaseRealisation) -> Realisation {
    match of {
        LeaseRealisation::HostDirect => Realisation::HostDirect,
        LeaseRealisation::DockerPerVessel => Realisation::DockerPerVessel,
        LeaseRealisation::Drydock => Realisation::Drydock,
    }
}
