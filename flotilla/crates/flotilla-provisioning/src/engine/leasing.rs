//! What a host's home decides inside each lease's create: the host's free-space floor, its vessel
//! cap, and the units the lease asks for.
//!
//! Every lease on a host is placed at the host's home, which also writes that host's
//! observation. So both are read in the create's transaction: the free-space judgement from the
//! observation this home last made of the host, and the live leases from this home's vessels
//! through `live_by_host_realisation`, one walk for each realisation the cap counts. The
//! units a host allows are read there too, from its record. No other lease can be placed in between,
//! and a lease ending frees its slot and its units. There is no counter.

use std::{ops::ControlFlow, sync::Arc};

use flotilla_engine_store::store::{StoreError, StoreHandle, Write};
use flotilla_engine_store::{
    deciding::{walk_every, Decide, DecidingLog, Rules},
    unreadable::Kept,
};
use flotilla_resources::vessel_records::{HostCap, LeaseHold, LeaseRealisation};
use flotilla_schema::{Kind, NewChange, Timestamp};
use flotilla_state_machines::{
    machines::{
        lifecycle::Lifecycle,
        vessel::{Realisation, Vessel, VesselKind, VesselSpec},
    },
    placement::Units,
    LogError, Resource,
};

use crate::stored::host::{HostObservation, HostRecord};

/// A lease its host's home refused: nothing is written, and the convoy waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub host: String,
    pub hold: LeaseHold,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "placement refused on host `{}`: {}", self.host, self.hold)
    }
}

impl std::error::Error for Refused {}

/// The refusal, when `error` is a lease its host's home refused.
pub fn refused(error: &LogError) -> Option<&Refused> {
    error.source().downcast_ref::<Refused>()
}

/// What a lease's create decides of its host: the free-space floor and the units the lease holds
/// always, and the host's cap when it has one.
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
        let below_floor = loaded::<HostObservation>(write, &host.0, home)?.and_then(|observation| observation.below_free_space_floor);
        if let Some(hold) = LeaseHold::of_free_space(below_floor) {
            return Err(refuse(write, &host.0, home, hold)?);
        }
        if let Some(hold) = units_held(write, resource.spec(), home)? {
            return Err(refuse(write, &host.0, home, hold)?);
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
            return Err(refuse(write, &host.0, home, LeaseHold::Full { limit: cap.limit })?);
        }
        Ok(())
    }
}

/// The hold on `lease` for units the live leases on its host hold, if any.
fn units_held(write: &mut Write<'_>, lease: &VesselSpec, home: &str) -> Result<Option<LeaseHold>, LogError> {
    if lease.units.is_empty() {
        return Ok(None);
    }
    let allowed = loaded::<HostRecord>(write, &lease.host.0, home)?.map(|host| host.units).unwrap_or_default();
    let mut held = Units::new();
    let mut unreadable = false;
    walk_every(write, &VesselSpec::live_on(&lease.host, None), |kept: Kept<Resource<Vessel>>| {
        match kept {
            Kept::Read(vessel) if vessel.home == home && vessel.value.state().live() => {
                for (unit, count) in &vessel.value.spec().units {
                    let held = held.entry(unit.clone()).or_default();
                    *held = held.saturating_add(*count);
                }
            }
            Kept::Read(_) => {}
            // What it holds cannot be told, so it holds every unit.
            Kept::Unreadable(lease) => unreadable |= lease.identity.home == home,
        }
        if unreadable {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .map_err(LogError::new)?;
    Ok(lease.units.iter().find_map(|(unit, wanted)| {
        let held = if unreadable { u32::MAX } else { held.get(unit).copied().unwrap_or(0) };
        LeaseHold::of_units(&unit.0, *wanted, held, allowed.get(&unit.0).copied())
    }))
}

/// The refusal of a lease on `host`, naming the host as people do.
fn refuse(write: &mut Write<'_>, host: &str, home: &str, hold: LeaseHold) -> Result<LogError, LogError> {
    let host = loaded::<HostRecord>(write, host, home)?.map_or_else(|| host.to_owned(), |host| host.display_name.to_string());
    Ok(LogError::new(Refused { host, hold }))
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
