//! The live Vessel and terminal session launches the reads join, held once per read port (#3108).
//!
//! A listing of terminal sessions and the Message path's role holders read Vessel launches and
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
    lifecycle_reads::RecordChange,
    lifecycle_reads::{ChangeCursor, LifecycleReads, Told},
    terminal_records::{launched, TerminalRecord},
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
    pub terminals: usize,
}

struct Held {
    /// Where the next pass reads the changes from; none where the port holds no log, and each
    /// pass then reads every launch afresh.
    cursors: Option<Cursors>,
    /// Every Vessel launch held, by name and home.
    vessels: BTreeMap<Key, VesselRecord>,
    /// Every session launch held, by name and home.
    terminals: BTreeMap<Key, TerminalRecord>,
    /// The sessions held for each Vessel launch name, by name and home.
    by_vessel: BTreeMap<String, Vec<Key>>,
    /// The ended launches held: those an eviction looks at.
    ended_vessels: BTreeSet<Key>,
    ended_terminals: BTreeSet<Key>,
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
    terminals: Option<Box<dyn ChangeCursor<RecordChange>>>,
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
                    terminals: BTreeMap::new(),
                    by_vessel: BTreeMap::new(),
                    ended_vessels: BTreeSet::new(),
                    ended_terminals: BTreeSet::new(),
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
        state.as_ref().map_or_else(HeldCount::default, |held| HeldCount { vessels: held.vessels.len(), terminals: held.terminals.len() })
    }
}

impl Cursors {
    fn start(reads: &dyn LifecycleReads) -> Option<Self> {
        let vessels = match reads.vessels() {
            Ok(vessels) => Some(vessels.cursor()?),
            Err(_) => None,
        };
        let terminals = match reads.terminals() {
            Ok(terminals) => Some(terminals.cursor()?),
            Err(_) => None,
        };
        Some(Self { vessels, terminals })
    }

    /// The commits the cursors were told of, summed; none where any cannot tell.
    fn told(&self) -> Option<u64> {
        let vessels = self.vessels.as_ref().map(|cursor| cursor.told());
        let terminals = self.terminals.as_ref().map(|cursor| cursor.told());
        let told: Option<Vec<Told>> = [vessels, terminals].into_iter().flatten().collect();
        told.map(|told| told.iter().map(Told::get).fold(0, u64::saturating_add))
    }
}

impl Held {
    /// Takes in the changes since the last pass, each changed launch read once.
    fn pass(&mut self, reads: &dyn LifecycleReads) -> Result<(), String> {
        let Some(cursors) = self.cursors.as_mut() else { return self.refill(reads) };
        let mut vessels = Vec::new();
        let mut terminals = Vec::new();
        let mut rescanned = false;
        if let Some(cursor) = cursors.vessels.as_mut() {
            for change in cursor.pass()? {
                match change {
                    RecordChange::Changed { name, home } => vessels.push((name, home)),
                    RecordChange::Rescanned => rescanned = true,
                }
            }
        }
        if let Some(cursor) = cursors.terminals.as_mut() {
            for change in cursor.pass()? {
                match change {
                    RecordChange::Changed { name, home } => terminals.push((name, home)),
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
        if !terminals.is_empty() {
            let port = reads.terminals()?;
            for (name, home) in terminals {
                let record = port.get(&name, Some(&home))?;
                // One that did not read until now (#5339) kept no hold on its ended vessel launch.
                let vessel = record.as_ref().and_then(|record| record.vessel.as_deref());
                if let Some(vessel) = vessel.filter(|vessel| self.named_vessels(vessel).next().is_none()) {
                    if let Some(vessel) = reads.vessels().ok().map(|vessels| vessels.find(vessel)).transpose()?.flatten() {
                        self.hold_vessel(vessel);
                    }
                }
                self.set_terminal((name, home), record);
            }
        }
        Ok(())
    }

    /// Reads every launch again: each kind once.
    fn refill(&mut self, reads: &dyn LifecycleReads) -> Result<(), String> {
        let vessels = match reads.vessels() {
            Ok(port) => port.every()?,
            Err(_) => Vec::new(),
        };
        let terminals = match reads.terminals() {
            Ok(port) => port.every()?,
            Err(_) => Vec::new(),
        };
        self.vessels.clear();
        self.terminals.clear();
        self.by_vessel.clear();
        self.ended_vessels.clear();
        self.ended_terminals.clear();
        self.unchecked = true;
        for record in vessels {
            self.hold_vessel(record);
        }
        for record in terminals {
            self.hold_terminal(record);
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

    fn set_terminal(&mut self, key: Key, record: Option<TerminalRecord>) {
        self.drop_terminal(&key);
        if let Some(record) = record {
            self.hold_terminal(record);
        }
        self.unchecked = true;
    }

    fn hold_vessel(&mut self, record: VesselRecord) {
        let key = (record.name.clone(), record.home.clone());
        if record.reading.ended() {
            self.ended_vessels.insert(key.clone());
        }
        self.vessels.insert(key, record);
    }

    fn hold_terminal(&mut self, record: TerminalRecord) {
        let key = (record.name.clone(), record.home.clone());
        if let Some(vessel) = record.vessel.clone() {
            self.by_vessel.entry(vessel).or_default().push(key.clone());
        }
        if record.reading.ended() {
            self.ended_terminals.insert(key.clone());
        }
        self.terminals.insert(key, record);
    }

    /// Stops holding Vessel launch `key`.
    fn drop_vessel(&mut self, key: &Key) {
        self.vessels.remove(key);
        self.ended_vessels.remove(key);
    }

    fn drop_terminal(&mut self, key: &Key) {
        let Some(held) = self.terminals.remove(key) else { return };
        if let Some(vessel) = held.vessel.as_ref() {
            remove_key(&mut self.by_vessel, vessel, key);
        }
        self.ended_terminals.remove(key);
    }

    /// Evicts each ended launch nothing held is joined to.
    fn evict(&mut self) {
        if !std::mem::take(&mut self.unchecked) {
            return;
        }
        // A launch evicted can let another go: a newest launch once no older one is held, a
        // Vessel launch once no session names it.
        loop {
            let terminals = unneeded(&self.ended_terminals, &self.terminals, |launch| self.terminal_needed(launch));
            terminals.iter().for_each(|key| self.drop_terminal(key));
            let vessels = unneeded(&self.ended_vessels, &self.vessels, |launch| self.vessel_needed(launch));
            vessels.iter().for_each(|key| self.drop_vessel(key));
            if terminals.is_empty() && vessels.is_empty() {
                break;
            }
        }
    }

    /// Whether ended session launch `record` is still read.
    fn terminal_needed(&self, record: &TerminalRecord) -> bool {
        // A live Vessel launch's sessions are all listed.
        if record.vessel.as_deref().is_some_and(|vessel| self.named_vessels(vessel).any(|(_, held)| !held.reading.ended())) {
            return true;
        }
        let session = launched(&record.name);
        let mut others = self.session_launches(session, &record.home).filter(|other| other.name != record.name);
        // An older launch: nothing reads it in place of the newest. The newest, ended: kept
        // until no older one is held.
        !others.clone().any(|other| other.launch_number() > record.launch_number()) && others.next().is_some()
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
    fn session_launches<'a>(&'a self, session: &'a str, home: &'a str) -> impl Iterator<Item = &'a TerminalRecord> + Clone + 'a {
        let prefix = format!("{session}#");
        self.terminals
            .range((prefix.clone(), String::new())..)
            .take_while(move |((name, _), _)| name.starts_with(&prefix))
            .map(|(_, launch)| launch)
            .filter(move |record| record.home == home && launched(&record.name) == session)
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
    pub fn terminals(&self) -> impl Iterator<Item = &TerminalRecord> {
        self.held.terminals.values()
    }
}
