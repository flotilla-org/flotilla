//! A host's vessel cap, decided by the host's home inside each lease's create.
//!
//! Every lease on a host is placed at the host's home, so its live leases are read from this
//! home's vessels through `live_by_host_realisation` in the create's transaction: no other lease
//! can be placed in between, and a lease ending frees its slot. There is no counter.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

use flotilla_engine_store::StoreLog;
use flotilla_schema::Timestamp;
use flotilla_schema_sqlite::{StoreError, Write};
use flotilla_state_machines::{
    machines::{
        lifecycle::Lifecycle,
        vessel::{Realisation, Vessel, VesselKind, VesselSpec},
    },
    placement::Host,
    EdgeEventOf, InputRead, Log, LogError, Resource, StoredState, Version,
};

/// A host's cap: at most `limit` live leases on it, of realisation `of` alone, or of every
/// realisation when `of` is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cap {
    pub limit: u32,
    pub of: Option<Realisation>,
}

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

/// The store's log of vessels, with each armed lease's [`Cap`] decided in its create.
pub struct LeasingLog {
    log: StoreLog,
    caps: Arc<Mutex<BTreeMap<String, Cap>>>,
}

/// Arms the cap of a lease of a launch name for its create; disarmed once the create returns.
#[derive(Clone)]
pub struct Caps(Arc<Mutex<BTreeMap<String, Cap>>>);

impl Caps {
    pub fn arm(&self, launch_of: &str, cap: Cap) -> Armed<'_> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(launch_of.to_owned(), cap);
        Armed { caps: self, launch_of: launch_of.to_owned() }
    }
}

/// A cap armed for one create.
pub struct Armed<'a> {
    caps: &'a Caps,
    launch_of: String,
}

impl Drop for Armed<'_> {
    fn drop(&mut self) {
        self.caps.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.launch_of);
    }
}

impl LeasingLog {
    pub fn new(log: StoreLog) -> (Self, Caps) {
        let caps = Arc::default();
        (Self { log, caps: Arc::clone(&caps) }, Caps(caps))
    }

    fn cap(&self, launch_of: &str) -> Option<Cap> {
        self.caps.lock().unwrap_or_else(PoisonError::into_inner).get(launch_of).copied()
    }
}

impl Log<Vessel> for LeasingLog {
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<Vessel>>>, LogError> {
        Log::<Vessel>::get(&self.log, name)
    }

    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<Vessel>>>, LogError> {
        Log::<Vessel>::newest_launch(&self.log, of, before)
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<Vessel>>>, LogError> {
        Log::<Vessel>::resources(&self.log)
    }

    fn create(&self, writer: &str, at: Timestamp, resource: &Resource<Vessel>, reads: &[InputRead]) -> Result<Version, LogError> {
        Log::<Vessel>::create(&self.log, writer, at, resource, reads)
    }

    fn create_resource(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<Vessel>,
        reads: &[InputRead],
    ) -> Result<Resource<Vessel>, LogError> {
        let Some(cap) = self.cap(&resource.spec().launch_of) else {
            return Log::<Vessel>::create_resource(&self.log, writer, at, resource, reads);
        };
        let (home, host) = (self.log.home().to_owned(), resource.spec().host.clone());
        self.log.create_resource_and(writer, at, resource, reads, |write| decide(write, &home, &host, cap))
    }

    fn reserve(&self, writer: &str, at: Timestamp) -> Result<u64, LogError> {
        Log::<Vessel>::reserve(&self.log, writer, at)
    }

    fn create_reserved(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<Vessel>,
        n: u64,
        reads: &[InputRead],
    ) -> Result<Resource<Vessel>, LogError> {
        Log::<Vessel>::create_reserved(&self.log, writer, at, resource, n, reads)
    }

    fn edge(
        &self,
        writer: &str,
        previous: &StoredState<Vessel>,
        next: &Resource<Vessel>,
        event: &EdgeEventOf<Vessel>,
    ) -> Result<Version, LogError> {
        Log::<Vessel>::edge(&self.log, writer, previous, next, event)
    }

    fn edge_with_writes(
        &self,
        writer: &str,
        previous: &StoredState<Vessel>,
        next: &Resource<Vessel>,
        event: &EdgeEventOf<Vessel>,
        writes: &[<Vessel as flotilla_state_machines::Machine>::Write],
    ) -> Result<Version, LogError> {
        Log::<Vessel>::edge_with_writes(&self.log, writer, previous, next, event, writes)
    }
}

impl super::LiveLog<VesselKind> for LeasingLog {
    fn live(&self) -> Result<Vec<Arc<Resource<Lifecycle<VesselKind>>>>, LogError> {
        super::LiveLog::<VesselKind>::live(&self.log)
    }
}

/// Refuses a lease on `host` when `home`'s live leases there that `cap` counts fill it.
fn decide(write: &mut Write<'_>, home: &str, host: &Host, cap: Cap) -> Result<(), LogError> {
    let live = live_leases(write, home, host, cap).map_err(LogError::new)?;
    if live >= cap.limit {
        return Err(LogError::new(AtCap { host: host.0.to_string(), limit: cap.limit }));
    }
    Ok(())
}

/// How many of `home`'s live leases on `host` `cap` counts, up to its limit.
fn live_leases(write: &mut Write<'_>, home: &str, host: &Host, cap: Cap) -> Result<u32, StoreError> {
    let query = VesselSpec::live_on(host, cap.of);
    let (mut after, mut live) = (None, 0);
    loop {
        let page = write.page(&query, after.as_ref(), 64)?;
        for id in page.ids {
            let Some(vessel) = write.load::<Resource<Vessel>>(id)? else { continue };
            if vessel.home == home && vessel.value.state().live() {
                live += 1;
                if live >= cap.limit {
                    return Ok(live);
                }
            }
        }
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(live),
        }
    }
}
