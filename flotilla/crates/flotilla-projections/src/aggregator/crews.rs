//! The vessels and crew sessions held at every home, as last read, with the convoy each is of:
//! projecting one convoy reads only its own.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use flotilla_resources::{crew_sessions::CrewSession, vessel_reads::VesselRead};

/// A record by its home and name.
type Key = (String, String);

/// The keys of one convoy's records.
#[derive(Default)]
struct Members {
    vessels: BTreeSet<Key>,
    sessions: BTreeSet<Key>,
}

#[derive(Default)]
pub(super) struct Crews {
    vessels: BTreeMap<Key, VesselRead>,
    sessions: BTreeMap<Key, CrewSession>,
    convoys: HashMap<String, Members>,
}

impl Crews {
    pub(super) fn sessions(&self) -> impl Iterator<Item = &CrewSession> {
        self.sessions.values()
    }

    pub(super) fn convoy_vessels(&self, convoy: &str) -> impl Iterator<Item = &VesselRead> {
        self.convoys.get(convoy).into_iter().flat_map(|held| &held.vessels).filter_map(|key| self.vessels.get(key))
    }

    pub(super) fn convoy_sessions(&self, convoy: &str) -> impl Iterator<Item = &CrewSession> {
        self.convoys.get(convoy).into_iter().flat_map(|held| &held.sessions).filter_map(|key| self.sessions.get(key))
    }

    /// The convoy vessel launch `vessel` is held of.
    pub(super) fn convoy_of(&self, vessel: &str) -> Option<&str> {
        self.vessels.values().find(|held| held.name() == vessel).map(|held| held.launch.convoy.as_str())
    }

    /// The other homes holding any, each as often as it does.
    pub(super) fn other_homes(&self) -> impl Iterator<Item = &str> {
        self.vessels.values().filter_map(VesselRead::origin).chain(self.sessions.values().filter_map(CrewSession::origin))
    }

    /// Holds `vessels` and `sessions`, and no others.
    pub(super) fn replace(&mut self, vessels: Vec<VesselRead>, sessions: Vec<CrewSession>) {
        *self = Self::default();
        self.hold(vessels, sessions);
    }

    /// Holds `vessels` and `sessions` as all there is of `convoys`.
    pub(super) fn replace_convoys(&mut self, convoys: &BTreeSet<String>, vessels: Vec<VesselRead>, sessions: Vec<CrewSession>) {
        for held in convoys.iter().filter_map(|convoy| self.convoys.remove(convoy)) {
            for key in held.vessels {
                self.vessels.remove(&key);
            }
            for key in held.sessions {
                self.sessions.remove(&key);
            }
        }
        self.hold(vessels, sessions);
    }

    /// Holds `sessions` as all there is of session `name`, and returns the convoys it was or is of.
    pub(super) fn replace_session(&mut self, name: &str, sessions: Vec<CrewSession>) -> BTreeSet<String> {
        let held: Vec<Key> = self.sessions.keys().filter(|(_, held)| held == name).cloned().collect();
        let mut convoys = BTreeSet::new();
        for key in held {
            let session = self.sessions.remove(&key);
            if let Some(convoy) = session.as_ref().and_then(CrewSession::convoy) {
                if let Some(members) = self.convoys.get_mut(convoy) {
                    members.sessions.remove(&key);
                }
                convoys.insert(convoy.to_owned());
            }
        }
        convoys.extend(sessions.iter().filter_map(|session| session.convoy().map(str::to_owned)));
        self.hold(Vec::new(), sessions);
        convoys
    }

    fn hold(&mut self, vessels: Vec<VesselRead>, sessions: Vec<CrewSession>) {
        for vessel in vessels {
            let key = (vessel.launch.home.clone(), vessel.name().to_owned());
            self.convoys.entry(vessel.launch.convoy.clone()).or_default().vessels.insert(key.clone());
            self.vessels.insert(key, vessel);
        }
        for session in sessions {
            let key = (session.launch().home().to_owned(), session.name().to_owned());
            if let Some(convoy) = session.convoy() {
                self.convoys.entry(convoy.to_owned()).or_default().sessions.insert(key.clone());
            }
            self.sessions.insert(key, session);
        }
    }
}
