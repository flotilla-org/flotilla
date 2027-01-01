//! What each vessel and client of this host said it speaks, since this daemon started: which old
//! names are still sent depends on it. It is never stored: a daemon that restarts, as each does when
//! its host is updated, asks again by being called.

use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

use chrono::{DateTime, Utc};
use flotilla_protocol::versions::VersionRange;

/// Who called this daemon.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    /// The programs in a vessel, by its environment's name.
    Vessel(String),
    /// A client installed with this host's build, which a fleet update replaces.
    Client(String),
    /// A client no fleet update reaches: a person's machine, a browser, a script.
    Outside(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heard {
    /// The oldest it said it speaks; none where a call of its stated no version.
    pub speaks: Option<VersionRange>,
    pub at: DateTime<Utc>,
}

/// Each side heard from, with the oldest build it ran: two programs of different builds may run in
/// one vessel, and the older needs the old names whichever called last.
#[derive(Debug)]
pub struct SidesHeard {
    /// When this daemon started listening.
    pub since: DateTime<Utc>,
    sides: Mutex<BTreeMap<Side, Heard>>,
}

impl SidesHeard {
    pub fn new(since: DateTime<Utc>) -> Self {
        Self { since, sides: Mutex::default() }
    }

    fn sides(&self) -> MutexGuard<'_, BTreeMap<Side, Heard>> {
        self.sides.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn heard(&self, side: Side, speaks: Option<VersionRange>, at: DateTime<Utc>) {
        let newest = |heard: Option<VersionRange>| heard.map(|range| range.current);
        let mut sides = self.sides();
        let heard = sides.entry(side).or_insert(Heard { speaks, at });
        if newest(speaks) <= newest(heard.speaks) {
            *heard = Heard { speaks, at };
        }
    }

    pub fn all(&self) -> BTreeMap<Side, Heard> {
        self.sides().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#6004): a vessel in which an older program still runs is known by that one, however
    // often a newer one calls after it, and by one that says nothing before either.
    #[test]
    fn a_side_is_known_by_the_oldest_build_it_ran() {
        let sides = SidesHeard::new(DateTime::UNIX_EPOCH);
        let vessel = || Side::Vessel("work".into());
        let at = |second| DateTime::from_timestamp(second, 0).expect("a time");
        let range = |current| Some(VersionRange::new(1, current));
        for (second, speaks) in [(1, range(5)), (2, range(4)), (3, range(5))] {
            sides.heard(vessel(), speaks, at(second));
        }
        assert_eq!(sides.all()[&vessel()], Heard { speaks: range(4), at: at(2) });
        sides.heard(vessel(), None, at(4));
        sides.heard(vessel(), range(4), at(5));
        assert_eq!(sides.all()[&vessel()], Heard { speaks: None, at: at(4) });
    }
}
