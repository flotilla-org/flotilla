//! The live Vessel and crew session launches the reads join, held once per read port (#3108).
//!
//! A listing of crew sessions and the Message path's role holders read Vessel launches and
//! session launches (each with its launch facts) from here: the first read fills [`HeldJoins`] with
//! one read of each kind, and each pass after decodes each launch that changed once, by name and
//! home.
//!
//! It holds live work, not history: an ended launch is evicted once nothing held is joined to it.
//! It is kept while it is:
//! - a session launch whose Vessel launch is live: a listing shows what became of it;
//! - a Vessel launch any session launch held names, whose holder it is;
//! - the newest launch of a session at a home until no older one is held, so an older launch
//!   never stands in for it.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Mutex, MutexGuard, PoisonError},
};

use crate::{
    crew_sessions::{self, CrewLaunch},
    lifecycle_reads::{ChangeCursor, LifecycleReads, RecordChange, Told},
    vessel_records::VesselRecord,
};

/// A launch, by name and home.
type Key = (String, String);

/// The launches the reads join, held once for a read port.
#[derive(Default)]
pub struct HeldJoins {
    state: Mutex<Option<Held>>,
}

/// How many launches are held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeldCount {
    pub vessels: usize,
    pub sessions: usize,
}

struct Held {
    /// Where the next pass reads the changes from; none where the port holds no log, and each
    /// pass then reads every launch afresh.
    cursors: Option<Cursors>,
    /// Every Vessel launch held, by name and home.
    vessels: BTreeMap<Key, VesselRecord>,
    /// The Vessel launches held of each convoy, by name and home.
    by_convoy: BTreeMap<String, BTreeSet<Key>>,
    /// Every session launch held, by name and home.
    sessions: BTreeMap<Key, CrewLaunch>,
    /// The sessions held for each Vessel launch name, by name and home.
    by_vessel: BTreeMap<String, Vec<Key>>,
    /// The ended launches held: those an eviction looks at.
    ended_vessels: BTreeSet<Key>,
    ended_sessions: BTreeSet<Key>,
    /// The commits the cursors were told of before the last pass or full read that completed:
    /// while the count has not moved, a pass would read nothing, and none is made.
    passed: Option<u64>,
    /// Something changed that may let an ended launch go.
    unchecked: bool,
    /// This home, as the vessels port names it.
    here: String,
}

struct Cursors {
    vessels: Option<Box<dyn ChangeCursor<RecordChange>>>,
    sessions: Option<Box<dyn ChangeCursor<RecordChange>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl HeldJoins {
    /// Reads what is held, once the changes since the last pass are taken in: filled on first use.
    /// Runs on the caller's thread, and reads the store while it passes.
    /// A read made while no commit was counted since the last pass completed makes no pass: the
    /// count is read before the pass, which then reads every commit counted.
    pub fn read<T>(&self, reads: &dyn LifecycleReads, read: impl FnOnce(Joins<'_>) -> T) -> Result<T, String> {
        let mut state = locked(&self.state);
        let held = match state.as_mut() {
            Some(current) => {
                let told = current.cursors.as_ref().and_then(Cursors::told);
                if told.is_none() || current.passed != told {
                    if let Err(error) = current.pass(reads) {
                        tracing::warn!(%error, "held joins: a change did not read; reading them all again");
                        current.refill(reads)?;
                    }
                    current.passed = told;
                }
                current
            }
            None => {
                // Follow before filling, so no change between the fill and the first pass is missed.
                let cursors = Cursors::start(reads);
                let mut filled = Held {
                    passed: cursors.as_ref().and_then(Cursors::told),
                    cursors,
                    vessels: BTreeMap::new(),
                    by_convoy: BTreeMap::new(),
                    sessions: BTreeMap::new(),
                    by_vessel: BTreeMap::new(),
                    ended_vessels: BTreeSet::new(),
                    ended_sessions: BTreeSet::new(),
                    unchecked: false,
                    here: reads.vessels().map(|vessels| vessels.home().to_owned()).unwrap_or_default(),
                };
                filled.refill(reads)?;
                state.insert(filled)
            }
        };
        held.evict();
        Ok(read(Joins { held }))
    }

    /// How many launches are held.
    pub fn held(&self) -> HeldCount {
        let state = locked(&self.state);
        state.as_ref().map_or_else(HeldCount::default, |held| HeldCount { vessels: held.vessels.len(), sessions: held.sessions.len() })
    }
}

impl Cursors {
    fn start(reads: &dyn LifecycleReads) -> Option<Self> {
        let vessels = match reads.vessels() {
            Ok(vessels) => Some(vessels.cursor()?),
            Err(_) => None,
        };
        let sessions = match crew_sessions::cursor(reads) {
            Ok(sessions) => Some(sessions?),
            Err(_) => None,
        };
        Some(Self { vessels, sessions })
    }

    /// The commits the cursors were told of, summed; none where any cannot tell.
    fn told(&self) -> Option<u64> {
        let vessels = self.vessels.as_ref().map(|cursor| cursor.told());
        let sessions = self.sessions.as_ref().map(|cursor| cursor.told());
        let told: Option<Vec<Told>> = [vessels, sessions].into_iter().flatten().collect();
        told.map(|told| told.iter().map(Told::get).fold(0, u64::saturating_add))
    }
}

impl Held {
    /// Takes in the changes since the last pass, each changed launch read once.
    fn pass(&mut self, reads: &dyn LifecycleReads) -> Result<(), String> {
        let Some(cursors) = self.cursors.as_mut() else { return self.refill(reads) };
        let mut vessels = Vec::new();
        let mut sessions = Vec::new();
        let mut rescanned = false;
        if let Some(cursor) = cursors.vessels.as_mut() {
            for change in cursor.pass()? {
                match change {
                    RecordChange::Changed { name, home } => vessels.push((name, home)),
                    RecordChange::Rescanned => rescanned = true,
                }
            }
        }
        if let Some(cursor) = cursors.sessions.as_mut() {
            for change in cursor.pass()? {
                match change {
                    RecordChange::Changed { name, home } => sessions.push((name, home)),
                    RecordChange::Rescanned => rescanned = true,
                }
            }
        }
        if rescanned {
            return self.refill(reads);
        }
        if !vessels.is_empty() {
            let port = reads.vessels()?;
            for (name, home) in vessels {
                let record = port.get(&name, Some(&home))?;
                self.set_vessel((name, home), record);
            }
        }
        for (name, home) in sessions {
            let launch = crew_sessions::launch(reads, &name, Some(&home))?;
            // One that did not read until now (#5339) kept no hold on its ended vessel launch.
            let vessel = launch.as_ref().and_then(CrewLaunch::vessel);
            if let Some(vessel) = vessel.filter(|vessel| self.named_vessels(vessel).next().is_none()) {
                if let Some(vessel) = reads.vessels().ok().map(|vessels| vessels.find(vessel)).transpose()?.flatten() {
                    self.hold_vessel(vessel);
                }
            }
            self.set_session((name, home), launch);
        }
        Ok(())
    }

    /// Reads every launch again: each kind once.
    fn refill(&mut self, reads: &dyn LifecycleReads) -> Result<(), String> {
        let vessels = match reads.vessels() {
            Ok(port) => port.every()?,
            Err(_) => Vec::new(),
        };
        let sessions = match crew_sessions::codes(reads) {
            Ok(_) => crew_sessions::every_launch(reads)?,
            Err(_) => Vec::new(),
        };
        self.vessels.clear();
        self.by_convoy.clear();
        self.sessions.clear();
        self.by_vessel.clear();
        self.ended_vessels.clear();
        self.ended_sessions.clear();
        self.unchecked = true;
        for record in vessels {
            self.hold_vessel(record);
        }
        for launch in sessions {
            self.hold_session(launch);
        }
        Ok(())
    }

    fn set_vessel(&mut self, key: Key, record: Option<VesselRecord>) {
        self.drop_vessel(&key);
        if let Some(record) = record {
            self.hold_vessel(record);
        }
        self.unchecked = true;
    }

    fn set_session(&mut self, key: Key, launch: Option<CrewLaunch>) {
        self.drop_session(&key);
        if let Some(launch) = launch {
            self.hold_session(launch);
        }
        self.unchecked = true;
    }

    fn hold_vessel(&mut self, record: VesselRecord) {
        let key = (record.name.clone(), record.home.clone());
        if record.reading.ended() {
            self.ended_vessels.insert(key.clone());
        }
        self.by_convoy.entry(record.convoy.clone()).or_default().insert(key.clone());
        self.vessels.insert(key, record);
    }

    fn hold_session(&mut self, launch: CrewLaunch) {
        let key = (launch.name().to_owned(), launch.home().to_owned());
        if let Some(vessel) = launch.vessel() {
            self.by_vessel.entry(vessel.to_owned()).or_default().push(key.clone());
        }
        if launch.reading().ended() {
            self.ended_sessions.insert(key.clone());
        }
        self.sessions.insert(key, launch);
    }

    /// Stops holding Vessel launch `key`.
    fn drop_vessel(&mut self, key: &Key) {
        let Some(held) = self.vessels.remove(key) else { return };
        if let Some(launches) = self.by_convoy.get_mut(&held.convoy) {
            launches.remove(key);
            if launches.is_empty() {
                self.by_convoy.remove(&held.convoy);
            }
        }
        self.ended_vessels.remove(key);
    }

    fn drop_session(&mut self, key: &Key) {
        let Some(held) = self.sessions.remove(key) else { return };
        if let Some(vessel) = held.vessel() {
            remove_key(&mut self.by_vessel, vessel, key);
        }
        self.ended_sessions.remove(key);
    }

    /// Evicts each ended launch nothing held is joined to.
    fn evict(&mut self) {
        if !std::mem::take(&mut self.unchecked) {
            return;
        }
        // A launch evicted can let another go: a newest launch once no older one is held, a
        // Vessel launch once no session names it.
        loop {
            let sessions = unneeded(&self.ended_sessions, &self.sessions, |launch| self.session_needed(launch));
            sessions.iter().for_each(|key| self.drop_session(key));
            let vessels = unneeded(&self.ended_vessels, &self.vessels, |launch| self.vessel_needed(launch));
            vessels.iter().for_each(|key| self.drop_vessel(key));
            if sessions.is_empty() && vessels.is_empty() {
                break;
            }
        }
    }

    /// Whether ended session launch `launch` is still read.
    fn session_needed(&self, launch: &CrewLaunch) -> bool {
        // A live Vessel launch's sessions are all listed.
        if launch.vessel().is_some_and(|vessel| self.named_vessels(vessel).any(|(_, held)| !held.reading.ended())) {
            return true;
        }
        let mut others = self.session_launches(launch.session(), launch.home()).filter(|other| other.name() != launch.name());
        // An older launch: nothing reads it in place of the newest. The newest, ended: kept
        // until no older one is held.
        !others.clone().any(|other| other.number() > launch.number()) && others.next().is_some()
    }

    /// Whether ended Vessel launch `launch` is still read: a session held names it as its holder.
    fn vessel_needed(&self, launch: &VesselRecord) -> bool {
        self.by_vessel.get(&launch.name).is_some_and(|sessions| !sessions.is_empty())
    }

    /// The Vessel launches held named `name`, at every home.
    fn named_vessels(&self, name: &str) -> impl Iterator<Item = (&Key, &VesselRecord)> + '_ {
        let name = name.to_owned();
        self.vessels.range((name.clone(), String::new())..).take_while(move |((held, _), _)| *held == name)
    }

    /// The launches held of session `session` at `home`.
    fn session_launches<'a>(&'a self, session: &'a str, home: &'a str) -> impl Iterator<Item = &'a CrewLaunch> + Clone + 'a {
        let prefix = format!("{session}#");
        self.sessions
            .range((prefix.clone(), String::new())..)
            .take_while(move |((name, _), _)| name.starts_with(&prefix))
            .map(|(_, launch)| launch)
            .filter(move |launch| launch.home() == home && launch.session() == session)
    }
}

/// The `ended` launches of `held` that `needed` says are no longer read.
fn unneeded<R>(ended: &BTreeSet<Key>, held: &BTreeMap<Key, R>, needed: impl Fn(&R) -> bool) -> Vec<Key> {
    ended.iter().filter(|key| held.get(*key).is_some_and(|launch| !needed(launch))).cloned().collect()
}

fn remove_key(map: &mut BTreeMap<String, Vec<Key>>, at: &str, key: &Key) {
    if let Some(keys) = map.get_mut(at) {
        keys.retain(|held| held != key);
        if keys.is_empty() {
            map.remove(at);
        }
    }
}

/// What [`HeldJoins`] holds, as one read sees it.
pub struct Joins<'a> {
    held: &'a Held,
}

impl Joins<'_> {
    /// Vessel launch `name` held at `home`.
    fn vessel(&self, name: &str, home: &str) -> Option<&VesselRecord> {
        self.held.vessels.get(&(name.to_owned(), home.to_owned()))
    }

    /// Vessel launch `name` as a session held for it at `home` reads it: at that home, where a
    /// vessel usually runs, then at this one, then wherever it is held.
    pub fn holder(&self, name: &str, home: &str) -> Option<&VesselRecord> {
        self.vessel(name, home)
            .or_else(|| self.vessel(name, &self.held.here))
            .or_else(|| self.held.named_vessels(name).map(|(_, launch)| launch).next())
    }

    /// Every session launch held, at every home.
    pub fn launches(&self) -> impl Iterator<Item = &CrewLaunch> {
        self.held.sessions.values()
    }

    /// Every session launch held that is held for a vessel of convoy `convoy`, at every home.
    pub fn launches_of(&self, convoy: &str) -> impl Iterator<Item = &CrewLaunch> {
        // One vessel launch's name may be held at several homes.
        let vessels: BTreeSet<&str> = self.held.by_convoy.get(convoy).into_iter().flatten().map(|(name, _)| name.as_str()).collect();
        let sessions = vessels.into_iter().filter_map(|vessel| self.held.by_vessel.get(vessel)).flatten();
        sessions.filter_map(|key| self.held.sessions.get(key))
    }
}
