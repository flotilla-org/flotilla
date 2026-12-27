//! What a host's home decides inside each lease's create: the host's free-space floor and its
//! vessel cap.
//!
//! Every lease on a host is placed at the host's home, which also writes that host's
//! observation. So both are read in the create's transaction: the free-space judgement from the
//! observation this home last made of the host, and the live leases from this home's vessels
//! through `live_by_host_realisation`, one walk for each realisation the cap counts. No other lease can be placed in between, and a lease
//! ending frees its slot. There is no counter.

use std::{ops::ControlFlow, sync::Arc};

use flotilla_engine_store::store::{StoreError, StoreHandle, Write};
use flotilla_engine_store::{
    deciding::{walk_every, Decide, DecidingLog, Rules},
    unreadable::Kept,
};
use flotilla_resources::vessel_records::{HostCap, LeaseRealisation};
use flotilla_schema::{Kind, NewChange, Timestamp};
use flotilla_state_machines::{
    machines::{
        lifecycle::Lifecycle,
        vessel::{Realisation, Vessel, VesselKind, VesselSpec},
    },
    LogError, Resource,
};

use crate::stored::host::{HostObservation, HostRecord};

/// A lease its host's home refused: nothing is written, and the convoy waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// The refusal, when `error` is a lease its host's home refused.
pub fn refused(error: &LogError) -> Option<&Refused> {
    error.source().downcast_ref::<Refused>()
}

/// What a lease's create decides of its host: the free-space floor always, and the host's cap
/// when it has one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Leasing {
    pub cap: Option<HostCap>,
}

/// The store's log of vessels, each armed lease decided in its create.
pub type LeasingLog = DecidingLog<Vessel, Leasing>;

/// Arms a lease's rules for its create, under the lease's launch name.
pub type Caps = Rules<Vessel, Leasing>;

impl Decide<Vessel> for Leasing {
    type Key = String;

    fn key(resource: &Resource<Vessel>, _: Option<u64>) -> Option<String> {
        Some(resource.spec().launch_of.to_string())
    }

    fn decide(&self, write: &mut Write<'_>, home: &str, resource: &Resource<Vessel>) -> Result<(), LogError> {
        let host = &resource.spec().host;
        let observed = loaded::<HostObservation>(write, &host.0, home)?;
        if observed.as_ref().and_then(|observation| observation.below_free_space_floor) != Some(false) {
            let name = loaded::<HostRecord>(write, &host.0, home)?.map_or_else(|| host.0.to_string(), |host| host.display_name.to_string());
            let why = match observed.and_then(|observation| observation.below_free_space_floor) {
                Some(_) => {
                    "free space is below the admission floor; reap settled convoys, run `buck2 clean` in checkouts, or pick another host"
                }
                None => "free space is unavailable",
            };
            return Err(LogError::new(Refused(format!("placement refused on host `{name}`: {why}"))));
        }
        let Some(cap) = self.cap else { return Ok(()) };
        let counted = match cap.of {
            Some(realisations) => realisations.iter().map(|of| Some(realisation(*of))).collect(),
            None => vec![None],
        };
        let mut live = 0;
        for of in counted {
            // The rows are live leases, so one this build cannot decode holds its slot.
            walk_every(write, &VesselSpec::live_on(host, of), |kept: Kept<Resource<Vessel>>| {
                live += u32::from(match kept {
                    Kept::Read(vessel) => vessel.home == home && vessel.value.state().live(),
                    Kept::Unreadable(held) => held.identity.home == home,
                });
                if live >= cap.limit {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .map_err(LogError::new)?;
        }
        if live >= cap.limit {
            return Err(LogError::new(Refused(format!("host {}'s {} vessel slots are all leased", host.0, cap.limit))));
        }
        Ok(())
    }
}

/// The `K` record named `name` at `home`, read in `write`.
fn loaded<K: Kind>(write: &mut Write<'_>, name: &str, home: &str) -> Result<Option<K>, LogError> {
    let Some(id) = write.resolve(K::CODE, name, home).map_err(LogError::new)? else { return Ok(None) };
    Ok(write.load::<K>(id).map_err(LogError::new)?.map(|loaded| loaded.value))
}

impl super::LiveLog<VesselKind> for LeasingLog {
    fn live(&self) -> Result<Vec<Arc<Resource<Lifecycle<VesselKind>>>>, LogError> {
        super::LiveLog::<VesselKind>::live(self.log())
    }
}

/// How a lease the engine realises as `of` is realised.
pub fn leased(of: Realisation) -> LeaseRealisation {
    match of {
        Realisation::HostDirect => LeaseRealisation::HostDirect,
        Realisation::DockerPerVessel => LeaseRealisation::DockerPerVessel,
        Realisation::Drydock => LeaseRealisation::Drydock,
    }
}

/// Stores `of` on lease `name` at `home`, the writer, where it stores no realisation: one placed
/// before the realisation was stored. A spec edit, logged and replicated as any write; a lease that
/// stores one, or none of that name, is left as it is. Shim `vessel-unstored-realisation`.
pub fn realise(store: &StoreHandle, home: &str, name: &str, of: Realisation, at: Timestamp) -> Result<(), StoreError> {
    let mut store = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut write = store.write()?;
    let Some(id) = write.resolve(<Resource<Vessel> as Kind>::CODE, name, home)? else { return Ok(()) };
    let Some(current) = write.load::<Resource<Vessel>>(id)? else { return Ok(()) };
    if current.value.spec().realisation.is_some() {
        return Ok(());
    }
    let next = current.value.clone().with_spec(VesselSpec { realisation: Some(of), ..current.value.spec().clone() });
    let change = write.open_change(&NewChange::new(home, at))?;
    write.update(&current, &next, change)?;
    write.commit()
}

/// The engine's realisation of a lease realised as `of`.
pub fn realisation(of: LeaseRealisation) -> Realisation {
    match of {
        LeaseRealisation::HostDirect => Realisation::HostDirect,
        LeaseRealisation::DockerPerVessel => Realisation::DockerPerVessel,
        LeaseRealisation::Drydock => Realisation::Drydock,
    }
}
