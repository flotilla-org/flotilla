//! The engine's checkout launches as the aggregator holds them (#3108): read whole at start and on
//! a rescan, then one launch at each change, so projecting a convoy reads none of them.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_resources::{
    checkout_records::{latest_launches, CheckoutHolder, CheckoutLaunch, CheckoutRecords, Launches},
    launch_name::LaunchName,
    CheckoutSpec,
};
use rigging_alloc::held::{Figure, HeapBytes, Table, Tree, TreeSet};

/// A launch's home and name.
type LaunchKey = (String, String);

pub(super) struct HeldLaunches {
    launches: Tree<LaunchKey, CheckoutLaunch>,
    by_holder: Table<CheckoutHolder, TreeSet<LaunchKey>>,
    /// The adopted checkouts held: each checkout's latest launch at its home, where that is of an
    /// observed checkout and has not ended.
    adopted: TreeSet<LaunchKey>,
    /// Launches looked at to find each checkout's latest, for read-cost tests.
    looked: u64,
    figure: Arc<Figure>,
    /// Why no whole read has succeeded since the last that failed, or since none was made: each
    /// holder's checkouts read as this error until one does.
    unread: Option<String>,
}

impl Default for HeldLaunches {
    fn default() -> Self {
        let figure = Figure::new("aggregator checkout launches");
        Self {
            launches: Tree::default(),
            by_holder: Table::default(),
            adopted: TreeSet::default(),
            looked: 0,
            figure,
            unread: Some("the engine's checkouts are not read yet".into()),
        }
    }
}

impl HeldLaunches {
    /// Whether the launches held are a whole read's, kept current since.
    pub(super) fn current(&self) -> bool {
        self.unread.is_none()
    }

    /// Reads every launch at every home `checkouts` follows, in place of those held. Whether it read.
    pub(super) fn read_all(&mut self, checkouts: Result<&dyn CheckoutRecords, String>) -> bool {
        let checkouts = match checkouts {
            Ok(checkouts) => checkouts,
            // No engine here: nothing is held, and a convoy's checkouts read as why.
            Err(error) => {
                self.unread = Some(error);
                return false;
            }
        };
        match checkouts.launches(Launches::Every) {
            Ok(launches) => {
                (self.launches, self.by_holder, self.adopted) = Default::default();
                launches.into_iter().for_each(|launch| self.insert(launch));
                self.reckon();
                self.unread = None;
                true
            }
            Err(error) => {
                tracing::warn!(%error, "aggregator could not read the engine's checkouts");
                self.unread = Some(error);
                false
            }
        }
    }

    /// Reads launch `name` at `home` again, after a change to it, its facts or its integration:
    /// the holders it was and is held for.
    pub(super) fn read_one(&mut self, checkouts: &dyn CheckoutRecords, name: &str, home: &str) -> Result<BTreeSet<CheckoutHolder>, String> {
        let read = checkouts.launches(Launches::Named { name, home: Some(home) })?;
        let mut holders = BTreeSet::new();
        if let Some(held) = self.remove(&(home.to_owned(), name.to_owned())) {
            holders.extend(held.holder);
        }
        for launch in read {
            holders.extend(launch.holder.clone());
            self.insert(launch);
        }
        self.reckon();
        Ok(holders)
    }

    /// The checkouts held for `holder`, at every home, each by its latest launch.
    pub(super) fn held(&self, holder: &CheckoutHolder) -> Result<BTreeMap<String, CheckoutLaunch>, String> {
        if let Some(error) = &self.unread {
            return Err(error.clone());
        }
        let keys = self.by_holder.get(holder).into_iter().flat_map(|keys| keys.iter());
        Ok(latest_launches(keys.filter_map(|key| self.launches.get(key)).cloned()))
    }

    /// The adopted checkouts, by home: each checkout's latest launch there, where it has not ended.
    pub(super) fn adopted(&self) -> impl Iterator<Item = &CheckoutLaunch> {
        self.adopted.iter().filter_map(|key| self.launches.get(key))
    }

    /// Chooses again which launch of the checkout launch `key` is of is adopted, if any, from that
    /// checkout's launches at its home alone.
    fn choose(&mut self, key: &LaunchKey) {
        let (home, checkout) = (&key.0, LaunchName::launch_of(&key.1));
        let numbered = (home.clone(), format!("{checkout}#"));
        let launches = self
            .launches
            .get_key_value(&(home.clone(), checkout.to_owned()))
            .into_iter()
            .chain(self.launches.range(&numbered..).take_while(|((at, name), _)| at == home && name.starts_with(&numbered.1)));
        let mut latest: Option<&CheckoutLaunch> = None;
        self.adopted.remove(key);
        for (key, launch) in launches {
            self.looked += 1;
            if launch.checkout_name() != checkout {
                continue;
            }
            self.adopted.remove(key);
            let number = LaunchName::number_of(&launch.name);
            if latest.is_none_or(|held| LaunchName::number_of(&held.name) < number) {
                latest = Some(launch);
            }
        }
        if let Some(adopted) = latest.filter(|launch| matches!(launch.spec, CheckoutSpec::Observed(_)) && !launch.reading.ended()) {
            self.adopted.insert((adopted.home.clone(), adopted.name.clone()));
        }
    }

    /// Holds `launches` alone.
    #[cfg(test)]
    pub(super) fn hold(&mut self, launches: Vec<CheckoutLaunch>) {
        (self.launches, self.by_holder, self.adopted) = Default::default();
        launches.into_iter().for_each(|launch| self.insert(launch));
    }

    /// Says what is held now.
    fn reckon(&self) {
        self.figure.set(self.launches.heap_bytes() + self.by_holder.heap_bytes() + self.adopted.heap_bytes(), self.launches.len());
    }

    fn insert(&mut self, launch: CheckoutLaunch) {
        let key = (launch.home.clone(), launch.name.clone());
        self.remove(&key);
        if let Some(holder) = &launch.holder {
            if self.by_holder.change(holder, |keys| keys.insert(key.clone())).is_none() {
                let mut keys = TreeSet::default();
                keys.insert(key.clone());
                self.by_holder.insert(holder.clone(), keys);
            }
        }
        self.launches.insert(key.clone(), launch);
        self.choose(&key);
    }

    fn remove(&mut self, key: &LaunchKey) -> Option<CheckoutLaunch> {
        let launch = self.launches.remove(key)?;
        if let Some(holder) = &launch.holder {
            let left = self.by_holder.change(holder, |keys| {
                keys.remove(key);
                keys.len()
            });
            if left == Some(0) {
                self.by_holder.remove(holder);
            }
        }
        self.choose(key);
        Some(launch)
    }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{LifecycleReading, RepositoryKey};
    use flotilla_resources::ObservedCheckoutSpec;

    use super::*;

    fn observed(name: &str, reading: LifecycleReading) -> CheckoutLaunch {
        CheckoutLaunch {
            name: name.to_owned(),
            home: "home".into(),
            spec: CheckoutSpec::Observed(ObservedCheckoutSpec {
                r#ref: "main".into(),
                path: format!("/work/{name}"),
                repo_ref: RepositoryKey("repo".into()),
                host_ref: "local".into(),
                is_main: false,
            }),
            holder: None,
            requested_at: chrono::DateTime::UNIX_EPOCH,
            reading,
            degraded: None,
            waiting: None,
            integration: (),
        }
    }

    /// The adopted launches after `mine#9` ends and `mine#10` takes its place, and how many
    /// launches were looked at for that, among `ended` other checkouts whose launches have ended.
    fn replaced_among(ended: usize) -> (Vec<String>, u64) {
        let ready = || LifecycleReading::Ready { identity: "/work".into() };
        let mut held = HeldLaunches::default();
        (0..ended).for_each(|n| held.insert(observed(&format!("other-{n}#1"), LifecycleReading::Lost { reason: None })));
        for name in ["mine#9", "mine-too#1", "mine#a#1"] {
            held.insert(observed(name, ready()));
        }
        let before = held.looked;
        held.insert(observed("mine#9", LifecycleReading::Lost { reason: None }));
        assert!(held.adopted().all(|launch| launch.checkout_name() != "mine"), "its latest launch has ended");
        held.insert(observed("mine#10", ready()));
        (held.adopted().map(|launch| launch.name.clone()).collect(), held.looked - before)
    }

    // Behaviour: a changed launch is judged against its own checkout's launches alone, so what that
    // looks at does not grow with the checkouts that have ended.
    #[test]
    fn a_changed_launch_looks_at_its_own_checkouts_launches_alone() {
        let (few, some) = replaced_among(3);
        let (many, as_many) = replaced_among(300);
        assert_eq!(few, ["mine#10", "mine#a#1", "mine-too#1"]);
        assert_eq!((many, as_many), (few, some));
    }

    // Behaviour: what the launches say they hold is what dropping them frees, after some went.
    #[test]
    fn the_launches_claim_what_dropping_them_frees() {
        let live = || rigging_alloc::thread().expect("counters").sum().live_bytes();
        let mut held = HeldLaunches::default();
        let launch = |n: usize| CheckoutLaunch {
            name: format!("checkout-{n:032x}#1"),
            home: format!("home-{}", n % 2),
            spec: CheckoutSpec::Observed(ObservedCheckoutSpec {
                r#ref: format!("a-branch-of-convoy-{n}"),
                path: format!("/home/crew/checkouts/convoy-{n:032x}/flotilla"),
                repo_ref: RepositoryKey(format!("repository-{:016x}", n % 7)),
                host_ref: "a-host".into(),
                is_main: false,
            }),
            holder: Some(CheckoutHolder::Convoy(format!("convoy-{:032x}", n / 3))),
            requested_at: chrono::DateTime::from_timestamp(1_780_000_000, 0).expect("timestamp"),
            reading: LifecycleReading::Ready { identity: format!("/home/crew/checkouts/convoy-{n:032x}") },
            degraded: None,
            waiting: None,
            integration: (),
        };
        (0..900).for_each(|n| held.insert(launch(n * 577 % 900)));
        (0..900).step_by(5).for_each(|n| drop(held.remove(&(format!("home-{}", n % 2), launch(n).name))));
        held.reckon();
        let (claimed, before) = (held.figure.bytes(), live());
        drop(held);
        let freed = before - live();
        assert!((claimed - freed).abs() * 10 <= freed, "claimed {claimed}, freed {freed}");
    }
}
