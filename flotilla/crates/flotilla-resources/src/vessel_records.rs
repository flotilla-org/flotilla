//! Vessels as the engine holds them (#3108): the port every vessel reader and writer uses, served
//! over the decided store.
//!
//! A vessel is a placement lease on one host for one work of a convoy. Each lease is a launch of
//! its own (`<convoy>-<work>#<n>`): a launch that ended (lost, failed, released) is never revived,
//! and the next one is a new request. A convoy's name is unique only at its own home, so a work's
//! launches are found by the convoy's name and home together with the name they are launches of.
//! A launch's number is ordered within the home that holds it.
//!
//! Whatever names a vessel (an environment's or terminal session's holder, a crew's context) names
//! the launch, so a replacement launch does not keep its predecessor's dependents. What a
//! vessel is joined with for its readers is in [`crate::vessel_reads`].

use crate::lifecycle_reads::RecordChange;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use chrono::{DateTime, Utc};
use flotilla_protocol::LifecycleReading;

pub use crate::clone_records::launched;
use crate::{
    convoy_reads::ConvoyRead,
    crew_sessions::{self, newest_launches, CrewLaunch},
    unreadable, CrewSource, VesselPhase, VesselRequirement,
};

/// One launch of a vessel as a reader sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VesselRecord {
    /// The launch: `<convoy>-<work>#<n>`.
    pub name: String,
    /// The home that holds the lease.
    pub home: String,
    /// The convoy whose work it serves, and that convoy's home.
    pub convoy: String,
    pub convoy_home: String,
    /// What it is a launch of: `<convoy>-<work>`.
    pub launch_of: String,
    /// The host the lease is on.
    pub host: String,
    /// When this launch was requested.
    pub requested_at: DateTime<Utc>,
    /// When it entered its current state.
    pub since: DateTime<Utc>,
    pub reading: LifecycleReading,
    /// How its vessel is realised on its host. Shim `vessel-unstored-realisation`: None only on a
    /// lease placed before the realisation was stored.
    pub realisation: Option<LeaseRealisation>,
    /// The units it holds of its host while it lives.
    pub units: BTreeMap<String, u32>,
}

/// The work a vessel launch of `launch_of` serves in convoy `convoy`: the inverse of
/// [`crate::vessel_resource_name`].
pub fn work_of<'a>(convoy: &str, launch_of: &'a str) -> &'a str {
    launch_of.strip_prefix(crate::convoy::launch_of(convoy)).and_then(|rest| rest.strip_prefix('-')).unwrap_or(launch_of)
}

impl VesselRecord {
    /// The work it serves in its convoy.
    pub fn work(&self) -> &str {
        work_of(&self.convoy, &self.launch_of)
    }

    /// The phase its reading shows ([`VesselPhase::from_reading`]).
    pub fn phase(&self) -> VesselPhase {
        VesselPhase::from_reading(&self.reading)
    }

    /// Whether it is leased away from its convoy's home.
    pub fn away_from_convoy(&self) -> bool {
        self.convoy_home != self.home
    }

    /// The environment it was realised in, while it is.
    pub fn environment(&self) -> Option<&str> {
        match &self.reading {
            LifecycleReading::Ready { identity } => Some(identity),
            _ => None,
        }
    }

    /// Its launch number, ordered within its home.
    pub fn launch_number(&self) -> u64 {
        crate::launch_name::LaunchName::number_of(&self.name)
    }

    /// The crew agents of `requirement` wanted running (`active`, by crew index) whose session
    /// stopped, by role, each with what became of it ([`interrupted_message`]). A seat's newest launch
    /// among `launches` (every launch of each session held for this launch) exited, failed, was lost
    /// or was released, or is relaunching. While this launch is ready, any one interrupts it until
    /// the next session runs.
    pub fn interrupted_roles(
        &self,
        requirement: &VesselRequirement,
        launches: &[CrewLaunch],
        active: impl Fn(usize) -> bool,
    ) -> BTreeMap<String, String> {
        let newest = newest_launches(launches.iter().cloned());
        let mut interrupted = BTreeMap::new();
        for (index, member) in requirement.crew.iter().enumerate() {
            if !matches!(member.source, CrewSource::Agent { .. }) || !active(index) {
                continue;
            }
            let Some(launch) = newest.values().find(|launch| launch.role() == member.role) else { continue };
            let stopped =
                matches!(launch.reading(), LifecycleReading::Lost { .. } | LifecycleReading::Failed { .. } | LifecycleReading::Released);
            let relaunching = !launch.is_running()
                && launches.iter().any(|earlier| {
                    earlier.home() == launch.home() && earlier.session() == launch.session() && earlier.name() != launch.name()
                });
            if stopped || relaunching {
                interrupted.insert(member.role.clone(), stopped_message(launch));
            }
        }
        interrupted
    }

    /// Its phase, a ready launch Interrupted while `interrupted` names a stopped crew session.
    pub fn phase_with(&self, interrupted: &BTreeMap<String, String>) -> VesselPhase {
        match self.phase() {
            VesselPhase::Ready if !interrupted.is_empty() => VesselPhase::Interrupted,
            phase => phase,
        }
    }
}

/// What became of an agent's stopped `launch`: why it failed, or that it is relaunched.
fn stopped_message(launch: &CrewLaunch) -> String {
    match launch.reading().failure() {
        Some(reason) => format!("{} failed: {reason}", launch.described()),
        None => format!("crew {} disappeared; relaunching from its durable brief", launch.described()),
    }
}

/// Why a launch is Interrupted: what became of the first of `interrupted`'s stopped sessions.
pub fn interrupted_message(interrupted: &BTreeMap<String, String>) -> Option<String> {
    interrupted.values().next().cloned()
}

/// What a vessel's home asks of its next launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VesselLaunchRequest {
    /// The convoy and its home.
    pub convoy: String,
    pub convoy_home: String,
    /// The work it serves in that convoy.
    pub work: String,
    /// The host it is leased on.
    pub host: String,
    /// How its vessel is realised there, as its work's fulfilment kind says.
    pub realisation: Option<LeaseRealisation>,
    /// The host's cap on the leases it counts, when it declares one.
    pub cap: Option<HostCap>,
    /// The units it holds of its host while it lives, by the capability a unit gives.
    pub units: BTreeMap<String, u32>,
}

/// How many units of a capability the leases on a host may hold together where the host does not
/// say: something scarce is one lease's at a time until its host says it is shared.
pub const UNITS_UNLESS_SAID: u32 = 1;

/// Why a host holds a lease back: nothing is written, and the convoy waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaseHold {
    /// Its free space is below the admission floor.
    BelowFloor,
    /// Its free space is not known.
    FreeSpaceUnknown,
    /// Its vessel cap of this many is filled.
    Full { limit: u32 },
    /// The leases on it hold all it allows of a capability.
    UnitsHeld { unit: String, allowed: u32 },
}

impl LeaseHold {
    /// The hold on a lease wanting `wanted` of `unit`, where the live leases hold `held` and the
    /// host allows `allowed`; a host that does not say allows [`UNITS_UNLESS_SAID`].
    pub fn of_units(unit: &str, wanted: u32, held: u32, allowed: Option<u32>) -> Option<Self> {
        let allowed = allowed.unwrap_or(UNITS_UNLESS_SAID);
        (held.saturating_add(wanted) > allowed).then(|| Self::UnitsHeld { unit: unit.to_owned(), allowed })
    }

    /// The hold a host's free-space judgement gives, if any.
    pub fn of_free_space(below_floor: Option<bool>) -> Option<Self> {
        match below_floor {
            Some(false) => None,
            Some(true) => Some(Self::BelowFloor),
            None => Some(Self::FreeSpaceUnknown),
        }
    }
}

/// A host as its leases are judged: what it allows and what its home last observed of it.
#[derive(Clone, Copy, Debug)]
pub struct LeasingHost<'a> {
    pub below_floor: Option<bool>,
    pub units: &'a BTreeMap<String, u32>,
    pub cap: Option<HostCap>,
}

impl LeaseHold {
    /// The hold as the refusal of a lease on `host`, named as people name it.
    pub fn refusal(&self, host: &str) -> String {
        format!("placement refused on host `{host}`: {self}")
    }

    /// Why `host` holds a lease of `units`, judged from its live `leases` as they are read here. Its
    /// home decides in the lease's own transaction, in this order; this tells a reader why.
    pub fn judged(host: LeasingHost<'_>, units: &BTreeMap<String, u32>, leases: &[VesselRecord]) -> Option<Self> {
        let held = |unit: &str| leases.iter().filter_map(|lease| lease.units.get(unit)).fold(0u32, |sum, held| sum.saturating_add(*held));
        Self::of_free_space(host.below_floor)
            .or_else(|| units.iter().find_map(|(unit, wanted)| Self::of_units(unit, *wanted, held(unit), host.units.get(unit).copied())))
            .or_else(|| {
                let cap = host.cap?;
                // A lease that stores no realisation counts against no cap of some realisations.
                let counted =
                    leases.iter().filter(|lease| cap.of.is_none_or(|of| lease.realisation.is_some_and(|held| of.contains(&held))));
                (counted.count() >= cap.limit as usize).then_some(Self::Full { limit: cap.limit })
            })
    }
}

/// A work of a convoy that waits for a vessel: it runs on one now, and has no live launch.
#[derive(Clone, Debug)]
pub struct WaitingWork<'a> {
    pub requirement: &'a VesselRequirement,
    /// Where it was placed.
    pub decision: &'a flotilla_protocol::PlacementDecision,
    convoy: &'a ConvoyRead,
}

impl<'a> WaitingWork<'a> {
    /// The placed works of `convoy` that wait, given its own `launches`.
    pub fn of(convoy: &'a ConvoyRead, launches: &[VesselRecord]) -> Vec<Self> {
        use crate::WorkPhase;
        let runs = |vessel: &str| {
            let phase = convoy.work.get(vessel).map(|work| work.phase);
            matches!(phase, Some(WorkPhase::Ready | WorkPhase::Launching | WorkPhase::Interrupted))
        };
        convoy
            .workflow()
            .vessels
            .iter()
            .filter(|requirement| !convoy.is_over() && runs(&requirement.name))
            .filter_map(|requirement| {
                let decision = crate::vessel_placement_decision(convoy, &requirement.name)?;
                Some(Self { requirement, decision, convoy })
            })
            .filter(|work| !launches.iter().any(|launch| !launch.reading.ended() && work.serves(launch)))
            .collect()
    }

    /// The fulfilment kind its vessel is realised from, as its host's home reads it.
    pub fn kind(&self) -> String {
        crate::convoy::vessel_fulfilment_kind(self.convoy, &self.requirement.name)
    }

    fn serves(&self, launch: &VesselRecord) -> bool {
        launch.convoy == self.convoy.name() && launch.convoy_home == self.convoy.launch.home && launch.work() == self.requirement.name
    }

    /// Why its `host` holds its lease of `units`, judged from the live `leases` there. None where
    /// one of them is its own, granted since its launches were read.
    pub fn held_by(&self, host: LeasingHost<'_>, units: &BTreeMap<String, u32>, leases: &[VesselRecord]) -> Option<LeaseHold> {
        if leases.iter().any(|lease| self.serves(lease)) {
            return None;
        }
        LeaseHold::judged(host, units, leases)
    }
}

/// Which of `convoy`'s own `launches` wait for room (#6089): each live launch whose environment
/// its provider had no room for, by its work, with the host and what the provider said.
pub fn room_waits(
    reads: &dyn crate::lifecycle_reads::LifecycleReads,
    convoy: &ConvoyRead,
    launches: &[VesselRecord],
) -> Result<BTreeMap<String, String>, String> {
    let mut waits = BTreeMap::new();
    for launch in launches.iter().filter(|launch| !launch.reading.ended() && launch.convoy_home == convoy.launch.home) {
        let environments = reads.environments()?.held(&launch.name)?;
        let why = environments.into_iter().filter(|held| held.home == launch.home).find_map(|held| held.room_wait);
        let Some((why, decision)) = why.zip(crate::vessel_placement_decision(convoy, launch.work())) else { continue };
        waits.insert(launch.work().to_owned(), format!("no room on host `{}`: {why}", decision.target_host.display_name));
    }
    Ok(waits)
}

impl std::fmt::Display for LeaseHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BelowFloor => f.write_str(
                "free space is below the admission floor; reap settled convoys, run `buck2 clean` in checkouts, or pick another host",
            ),
            Self::FreeSpaceUnknown => f.write_str("free space is unavailable"),
            Self::Full { limit } => write!(f, "all {limit} of its vessel slots are leased"),
            Self::UnitsHeld { unit, allowed } => write!(f, "it allows {allowed} of `{unit}` at a time, and its vessels leave too few free"),
        }
    }
}

/// How a lease's vessel is realised on its host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LeaseRealisation {
    HostDirect,
    DockerPerVessel,
    Drydock,
}

impl LeaseRealisation {
    /// None for a retired realisation, which places nothing.
    pub fn of(realisation: &crate::FulfilmentRealisation) -> Option<LeaseRealisation> {
        match realisation {
            crate::FulfilmentRealisation::HostDirect => Some(LeaseRealisation::HostDirect),
            crate::FulfilmentRealisation::DockerPerVessel { .. } => Some(LeaseRealisation::DockerPerVessel),
            crate::FulfilmentRealisation::Drydock { .. } => Some(LeaseRealisation::Drydock),
            crate::FulfilmentRealisation::RetiredCloudSandbox => None,
        }
    }

    /// The realisations that make a vessel's own environment, flotilla's Docker provider's and a
    /// drydockd's: a daemon's host caps them together, whichever made a vessel.
    pub const PER_VESSEL: &'static [LeaseRealisation] = &[LeaseRealisation::DockerPerVessel, LeaseRealisation::Drydock];
}

/// A host's cap: at most `limit` live leases on it, of the realisations in `of` together, or of
/// every realisation when `of` is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostCap {
    pub limit: u32,
    pub of: Option<&'static [LeaseRealisation]>,
}

impl VesselLaunchRequest {
    /// What its launches are launches of: `<convoy launch_of>-<work>`. Every launch of a standing
    /// convoy's work is a launch of the same thing; `convoy` tells them apart.
    pub fn launch_of(&self) -> String {
        crate::vessel_resource_name(crate::convoy::launch_of(&self.convoy), &self.work)
    }
}

/// An edge its home writes on one of its launches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VesselStep {
    /// Ready, in the environment named.
    Realised { environment: String },
    /// One try at making it ready failed. It gives up with this cause once the kind's tries are
    /// spent, or at once when trying again cannot succeed.
    Failed { cause: String, retryable: bool },
    /// The environment it was ready in disappeared, for `reason`.
    Lost { reason: String },
    /// It ended failed after it was ready.
    Broke { reason: String },
    /// Its convoy no longer needs it. While the checkouts held for its convoy are live it is not
    /// written, and the launch reads as it did.
    Released,
    /// Its standing convoy relaunched its crew in place (#4957): it is released at once, and the
    /// checkouts held for the convoy stay for the work's next launch.
    Replaced,
}

/// The vessel port, served by the engine's [`crate::lifecycle_reads::LifecycleReads`]. Each read
/// is keyed or indexed. [`VesselRecords::request`] and [`VesselRecords::step`] are the only
/// writes, and only at this home: a vessel's home is its single writer.
pub trait VesselRecords: Send + Sync {
    /// The stored kinds these launches are read from: a log entry of any other kind changes none.
    fn codes(&self) -> Vec<flotilla_schema::KindCode>;
    /// This home.
    fn home(&self) -> &str;
    /// Launch `name` held at `home`, or at this home when `None`.
    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<VesselRecord>, String>;
    /// The launches of `launch_of` for convoy `convoy` homed at `convoy_home`, held at `home`
    /// (this home when `None`), oldest first.
    fn launches(&self, convoy: &str, convoy_home: &str, launch_of: &str, home: Option<&str>) -> Result<Vec<VesselRecord>, String>;
    /// The newest of [`VesselRecords::launches`].
    fn newest(&self, convoy: &str, convoy_home: &str, launch_of: &str, home: Option<&str>) -> Result<Option<VesselRecord>, String> {
        Ok(self.launches(convoy, convoy_home, launch_of, home)?.pop())
    }
    /// For each `(convoy_home, launch_of)` of convoy `convoy`, its newest launch at each home
    /// holding one, in one read: a work replaced at another home has a launch at each.
    fn newest_of_each(&self, convoy: &str, launches: &[(String, String)]) -> Result<Vec<VesselRecord>, String> {
        let mut newest = BTreeMap::<(String, String, String), VesselRecord>::new();
        for record in self.of_convoy(convoy)? {
            if !launches.iter().any(|(convoy_home, launch_of)| record.convoy_home == *convoy_home && record.launch_of == *launch_of) {
                continue;
            }
            let key = (record.convoy_home.clone(), record.launch_of.clone(), record.home.clone());
            match newest.get(&key) {
                Some(held) if held.launch_number() >= record.launch_number() => {}
                _ => {
                    newest.insert(key, record);
                }
            }
        }
        Ok(newest.into_values().collect())
    }
    /// Every launch held at `home`, ended or not; refused while one of them cannot be read.
    fn at(&self, home: &str) -> Result<Vec<VesselRecord>, String>;
    /// Every live launch leased on `host` by `home` that can be read. A host's home counts the
    /// leases it wrote: one that moved home may have its earlier home's held here too.
    fn live_on(&self, host: &str, home: &str) -> Result<Vec<VesselRecord>, String> {
        Ok(self.readable_at(home)?.into_iter().filter(|record| record.host == host && !record.reading.ended()).collect())
    }
    /// Every launch that has not ended, at every home this store holds, that can be read.
    fn live(&self) -> Result<Vec<VesselRecord>, String> {
        Ok(self.every()?.into_iter().filter(|record| !record.reading.ended()).collect())
    }
    /// Every launch at every home this store holds that can be read.
    fn every(&self) -> Result<Vec<VesselRecord>, String>;
    /// Those of [`VesselRecords::every`] held at `home`.
    fn readable_at(&self, home: &str) -> Result<Vec<VesselRecord>, String> {
        Ok(self.every()?.into_iter().filter(|record| record.home == home).collect())
    }
    /// Those of [`VesselRecords::every`] of the works of the convoys named in `convoys`.
    fn every_of(&self, convoys: &HashSet<String>) -> Result<Vec<VesselRecord>, String> {
        Ok(self.every()?.into_iter().filter(|record| convoys.contains(&record.convoy)).collect())
    }
    /// Launch `name` at this home, else at whichever home holds it.
    fn find(&self, name: &str) -> Result<Option<VesselRecord>, String> {
        match self.get(name, None)? {
            Some(record) => Ok(Some(record)),
            None => Ok(self.every()?.into_iter().find(|record| record.name == name)),
        }
    }
    /// The convoy of launch `name` as [`VesselRecords::find`] finds it, read without the rest of it
    /// where the port can.
    fn convoy_of(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.find(name)?.map(|record| record.convoy))
    }
    /// Every launch of convoy `convoy`'s works, at every home, ended or not.
    fn of_convoy(&self, convoy: &str) -> Result<Vec<VesselRecord>, String> {
        Ok(self.every()?.into_iter().filter(|record| record.convoy == convoy).collect())
    }
    /// The launch that serves `request` at this home: the newest launch when that has not ended,
    /// else the next launch, requested now. None while the host holds it: its disk is below the
    /// free-space floor, its live leases fill its cap, or they hold units the request needs.
    fn request(&self, request: &VesselLaunchRequest) -> Result<Option<String>, String>;
    /// Writes `step` on launch `name` at this home; returns the launch as it now reads.
    fn step(&self, name: &str, step: &VesselStep) -> Result<VesselRecord, String>;
    /// Stores `realisation` on launch `name` at this home, which stores none: a lease placed
    /// before its realisation was stored, so its host's cap counts it from now on. A launch that
    /// stores one keeps it. Shim `vessel-unstored-realisation`.
    fn realise(&self, name: &str, realisation: LeaseRealisation) -> Result<(), String>;
    /// The vessels' changes from now on, as their records are written or replicated here. Where
    /// none are followed, the channel is closed.
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        tokio::sync::broadcast::channel(1).1
    }
    /// A cursor over the vessels' changes from now on, read from the log; none where no log is
    /// held, and a reader then reads everything afresh.
    fn cursor(&self) -> Option<Box<dyn crate::lifecycle_reads::ChangeCursor<RecordChange>>> {
        None
    }
}

/// A vessel at this home in an environment there, as its frozen requirement asks for it.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentVessel {
    /// The launch.
    pub name: String,
    pub convoy: String,
    /// The environment its read view names.
    pub environment: String,
    /// Its work's requirement in its convoy's admitted workflow.
    pub requirement: VesselRequirement,
    /// Its convoy's project, if it has one.
    pub project: Option<String>,
    /// Whether an agent crew of it is starting or running in that environment.
    pub live: bool,
    /// The trackers its convoy's issues come from: the issues it was admitted to work on.
    pub issue_sources: Vec<flotilla_protocol::IssueSource>,
}

/// What [`environment_vessels`] reads: the vessels, and those left out because their convoy's
/// record is missing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EnvironmentVessels {
    pub vessels: Vec<EnvironmentVessel>,
    pub without_convoy: Vec<VesselWithoutConvoy>,
    /// Why what stands in an environment is not wholly known, by environment: a record of what
    /// does is held here and does not read (#5339).
    pub unread: BTreeMap<String, String>,
    /// Such a record that names no environment: it may stand in any.
    pub unread_anywhere: Option<String>,
}

impl EnvironmentVessels {
    /// Why what stands in `environment` is not wholly known, if it is not.
    pub fn unread_in(&self, environment: &str) -> Option<&String> {
        self.unread.get(environment).or(self.unread_anywhere.as_ref())
    }
}

/// A vessel launch whose convoy's record is not held: nothing says what its work requires.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VesselWithoutConvoy {
    /// The launch.
    pub vessel: String,
    pub convoy: String,
    pub convoy_home: String,
}

/// The vessels at this home that the Vessel listing shows in `environments` (or in any
/// environment), each with its convoy's requirement for it, read from the records without
/// composing a view: each work's newest launch here, unless it was released, or it ended and its
/// convoy's phase is terminal. A vessel's environment is the one it was realised in, else the
/// unended one it holds.
///
/// For named environments only that environment's records are read: the vessel holding it and
/// the vessels of the crew launches in it. A host's own environment is shared and
/// held by no vessel; a vessel realised in it seats its crews there before it is ready, so their
/// launches name it.
///
/// A vessel whose convoy's record is missing is left out and named in
/// [`EnvironmentVessels::without_convoy`]; the others are still read. One that does not read, or
/// whose convoy does not, is left out too, and [`EnvironmentVessels::unread_in`] says so.
pub fn environment_vessels(
    reads: &dyn crate::lifecycle_reads::LifecycleReads,
    environments: Option<&BTreeSet<String>>,
) -> Result<EnvironmentVessels, String> {
    let vessels = reads.vessels()?;
    let environment_records = reads.environments()?;
    let here = vessels.home().to_owned();
    let running_agent = |launch: &CrewLaunch| {
        let vessel = launch.vessel().filter(|_| launch.is_agent() && launch.is_live())?;
        Some((vessel.to_owned(), launch.environment().to_owned()))
    };
    let mut found = EnvironmentVessels::default();
    // A session's earlier launches have all ended, so a live launch is its newest.
    let mut live = BTreeSet::new();
    let mut newest = BTreeMap::<(String, String, String), VesselRecord>::new();
    let mut keep = |record: VesselRecord| {
        let work = (record.convoy.clone(), record.convoy_home.clone(), record.launch_of.clone());
        if newest.get(&work).is_none_or(|held| held.launch_number() < record.launch_number()) {
            newest.insert(work, record);
        }
    };
    match environments {
        None => {
            live.extend(crew_sessions::live_launches(reads)?.iter().filter_map(running_agent));
            vessels.every()?.into_iter().filter(|vessel| vessel.home == here).for_each(&mut keep);
        }
        Some(environments) => {
            let mut held = BTreeSet::new();
            for environment in environments {
                match environment_records.get(environment, None) {
                    Ok(record) => held.extend(record.and_then(|record| record.vessel)),
                    Err(error) => drop(found.unread.insert(environment.clone(), error)),
                }
                for launch in crew_sessions::launches_in(reads, environment)? {
                    live.extend(running_agent(&launch));
                    held.extend(launch.vessel().map(str::to_owned));
                }
            }
            for name in held {
                // One that does not read is told below, with where it stands.
                let Ok(Some(record)) = vessels.get(&name, None) else { continue };
                let newer = vessels.newest(&record.convoy, &record.convoy_home, &record.launch_of, None).unwrap_or_default();
                keep(newer.unwrap_or(record));
            }
        }
    }
    for unread in reads.unreadable(&unreadable::crew_codes(reads))?.into_iter().filter(|unread| unread.home == here) {
        let mut standing: BTreeSet<String> = unread.texts.get("environment").cloned().into_iter().collect();
        if vessels.codes().contains(&unread.code) {
            standing.extend(environment_records.held(&unread.name).unwrap_or_default().into_iter().map(|held| held.name));
            let aboard = crew_sessions::launches_aboard(reads, &unread.name).unwrap_or_default();
            standing.extend(aboard.iter().map(|launch| launch.environment().to_owned()));
        }
        let reason = unread.to_string();
        if standing.is_empty() {
            found.unread_anywhere.get_or_insert(reason);
        } else {
            found.unread.extend(standing.into_iter().map(|environment| (environment, reason.clone())));
        }
    }
    let convoys = reads.convoys()?;
    let mut convoy_records = BTreeMap::new();
    for record in newest.into_values() {
        if record.reading == LifecycleReading::Released {
            continue;
        }
        let environment = match record.environment() {
            Some(identity) => Some(identity.to_owned()),
            None => {
                let held = environment_records.held(&record.name)?.into_iter();
                held.filter(|held| held.home == record.home).find(|held| !held.reading.ended()).map(|held| held.name)
            }
        };
        let Some(environment) = environment.filter(|environment| environments.is_none_or(|set| set.contains(environment))) else {
            continue;
        };
        let key = (record.convoy.clone(), record.convoy_home.clone());
        if !convoy_records.contains_key(&key) {
            match convoys.get(&record.convoy, Some(&record.convoy_home)) {
                Ok(convoy) => drop(convoy_records.insert(key.clone(), convoy)),
                Err(error) => {
                    found.unread.insert(environment, error);
                    continue;
                }
            }
        }
        let Some(convoy) = &convoy_records[&key] else {
            found.without_convoy.push(VesselWithoutConvoy { vessel: record.name, convoy: record.convoy, convoy_home: record.convoy_home });
            continue;
        };
        if record.reading.ended() {
            match vessels.of_convoy(&convoy.name) {
                Ok(vessels) if convoy.is_terminal(&vessels) => continue,
                Ok(_) => {}
                Err(error) => {
                    found.unread.insert(environment, error);
                    continue;
                }
            }
        }
        let Some(requirement) = convoy.workflow().vessels.iter().find(|requirement| requirement.name == record.work()) else {
            continue;
        };
        found.vessels.push(EnvironmentVessel {
            live: live.contains(&(record.name.clone(), environment.clone())),
            requirement: requirement.clone(),
            project: (!convoy.project.is_empty()).then(|| convoy.project.clone()),
            issue_sources: worked_issue_sources(convoy.declared_subjects()),
            convoy: record.convoy.clone(),
            name: record.name,
            environment,
        });
    }
    Ok(found)
}

/// The trackers of the issues `subjects` declare worked on, as dispatched: an issue's admission
/// snapshot keeps the source it was dispatched with, a bare subject its normalised one.
fn worked_issue_sources(subjects: &[crate::DeclaredSubject]) -> Vec<flotilla_protocol::IssueSource> {
    let mut sources = Vec::new();
    for declared in subjects {
        if declared.subject.kind != flotilla_protocol::SubjectKind::Issue
            || declared.relationship != flotilla_protocol::Relationship::WorksOn
        {
            continue;
        }
        let source = declared.issue.as_ref().map_or(&declared.subject.source, |issue| &issue.reference.source);
        if !sources.contains(source) {
            sources.push(source.clone());
        }
    }
    sources
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn at(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(seconds, 0).single().expect("time")
    }

    fn record(home: &str, reading: LifecycleReading) -> VesselRecord {
        VesselRecord {
            name: "c-work#2".into(),
            home: home.into(),
            convoy: "c".into(),
            convoy_home: "kiwi".into(),
            launch_of: "c-work".into(),
            host: home.into(),
            requested_at: at(10),
            since: at(20),
            reading,
            realisation: None,
            units: Default::default(),
        }
    }

    // The engine's reading decides the phase.
    #[test]
    fn the_reading_decides_the_phase() {
        for (reading, phase) in [
            (LifecycleReading::InProgress, VesselPhase::Provisioning),
            (LifecycleReading::Retrying { failures: 1, next: at(0), cause: "c".into() }, VesselPhase::Provisioning),
            (LifecycleReading::Exhausted { cause: "c".into(), may_pass: false }, VesselPhase::Failed),
            (LifecycleReading::Ready { identity: "env".into() }, VesselPhase::Ready),
            (LifecycleReading::Lost { reason: None }, VesselPhase::Lost),
            (LifecycleReading::Released, VesselPhase::Released),
            (LifecycleReading::Failed { reason: "boom".into() }, VesselPhase::Failed),
            (LifecycleReading::GaveUp { cause: "host gone".into(), may_pass: false }, VesselPhase::Failed),
        ] {
            assert_eq!(record("kiwi", reading.clone()).phase(), phase, "{reading:?}");
        }
    }

    // Behaviour (#3108, decision 86): a standing convoy's generations launch one work under one
    // name, told apart by their convoy; the work reads back from either.
    #[test]
    fn a_works_launches_are_of_its_convoys_launch_of() {
        let request = |convoy: &str| VesselLaunchRequest {
            convoy: convoy.into(),
            convoy_home: "kiwi".into(),
            work: "build".into(),
            host: "pear".into(),
            realisation: None,
            cap: None,
            units: Default::default(),
        };
        assert_eq!(request("project:P/convoy:coder#3").launch_of(), "project:P/convoy:coder-build");
        assert_eq!(request("project:P/convoy:coder#4").launch_of(), "project:P/convoy:coder-build");
        assert_eq!(request("convoy-1").launch_of(), "convoy-1-build");
        assert_eq!(work_of("project:P/convoy:coder#4", "project:P/convoy:coder-build"), "build");
        assert_eq!(work_of("convoy-1", "convoy-1-build"), "build");
    }
}
