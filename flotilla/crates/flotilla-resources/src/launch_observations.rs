//! What this home observes of its running launches, held in memory and never replicated or stored.

use std::{collections::HashMap, sync::Mutex};

use chrono::{DateTime, Utc};

use crate::DeliveryRefusals;

/// What is observed of one launch.
pub trait Observed: Clone + Default + PartialEq {
    /// Whether this says something `before` did not, which wakes who reads it.
    fn says_more_than(&self, before: &Self) -> bool {
        self != before
    }
}

/// What became of the turns this home offered one of its crew sessions, however it runs and
/// however they were offered. Each change is traced where it is observed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeliveryObservation {
    /// When the turn this home gave it and holds unconfirmed was submitted (#3108).
    pub unconfirmed_since: Option<DateTime<Utc>>,
    /// Why that turn's receipt cannot be confirmed at all, when it cannot.
    pub unconfirmable: Option<String>,
    /// The turns this home offered in a row that it refused, taking nothing (#4795).
    pub refusals: Option<DeliveryRefusals>,
}

impl Observed for DeliveryObservation {}

/// This home's observations of the turns it offers its crew sessions.
pub type DeliveryObservations = Observations<DeliveryObservation>;

/// This home's observations of its launches, by launch name, held in memory. A change wakes the
/// readers that subscribed.
#[derive(Debug)]
pub struct Observations<T> {
    held: Mutex<HashMap<String, T>>,
    changes: tokio::sync::broadcast::Sender<String>,
    _changes_held: rigging_alloc::held::Claim,
    /// How many times an observation changed since this home started: told and counted together.
    changed: Mutex<u64>,
}

/// How many observations a slow follower may fall behind by. One that lags reads every crew again,
/// and as sixty convoys start at once the slowest is this far behind.
const CHANGES: usize = 256;

impl<T> Default for Observations<T> {
    fn default() -> Self {
        let (changes, _changes_held) =
            rigging_alloc::held::made("launch observations being told", || tokio::sync::broadcast::channel(CHANGES).0);
        Self { held: Mutex::new(HashMap::new()), changes, _changes_held, changed: Default::default() }
    }
}

impl<T: Observed> Observations<T> {
    /// How many times an observation has changed since this home started. Counted after each
    /// change is in place, so a reader that reads this before the observations sees those changes.
    pub fn changed(&self) -> u64 {
        *self.changed.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Tells the subscribers and counts the change as one step: a subscriber that reads the count
    /// and then drains its receiver has received every change counted, and one woken by the change
    /// reads a count that holds it.
    fn noted(&self, name: &str) {
        let mut changed = self.changed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = self.changes.send(name.to_owned());
        *changed = changed.saturating_add(1);
    }

    /// What is observed of launch `name`, if anything.
    pub fn get(&self, name: &str) -> Option<T> {
        self.lock().get(name).cloned()
    }

    /// Changes launch `name`'s observation with `change`; a change that says something new wakes
    /// the subscribers. Whether it did.
    pub fn update(&self, name: &str, change: impl FnOnce(&mut T)) -> bool {
        let changed = {
            let mut held = self.lock();
            let observation = held.entry(name.to_owned()).or_default();
            let before = observation.clone();
            change(observation);
            observation.says_more_than(&before)
        };
        if changed {
            self.noted(name);
        }
        changed
    }

    /// Forgets launch `name`, which has ended.
    pub fn forget(&self, name: &str) {
        if self.lock().remove(name).is_some() {
            self.noted(name);
        }
    }

    /// Changes launch `name`'s observation with `change` while it is observed, as an ended launch
    /// forgotten is not, and forgets the launch once nothing is observed of it.
    pub fn withdraw(&self, name: &str, change: impl FnOnce(&mut T)) {
        let changed = {
            let mut held = self.lock();
            let Some(observation) = held.get_mut(name) else { return };
            let before = observation.clone();
            change(observation);
            let changed = observation.says_more_than(&before);
            if *observation == T::default() {
                held.remove(name);
            }
            changed
        };
        if changed {
            self.noted(name);
        }
    }

    /// The launches whose observation changed from now on.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.changes.subscribe()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, T>> {
        self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
