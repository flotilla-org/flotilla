//! What the aggregator decides by of the engine's checkout launches: read whole at start and
//! on a rescan, then one launch at each change, so projecting a convoy reads none of them. The
//! rest of a launch stays in its record. An adopted checkout shows as a row of its own, so its
//! launch is held whole; there is one for each checkout adopted now, however many have ended.

use std::{
    collections::{hash_map::DefaultHasher, BTreeMap, BTreeSet},
    hash::{Hash, Hasher},
    sync::Arc,
};

use crate::convoy_standing::HeldCheckout;
use flotilla_protocol::LifecycleReading;
use flotilla_resources::{
    checkout_records::{launched, CheckoutHolder, CheckoutLaunch, CheckoutRecords, Launches},
    launch_name::LaunchName,
    CheckoutSpec,
};
use rigging_alloc::held::{Figure, HeapBytes, Tree, TreeSet};

/// A launch: its checkout at its home, hashed, and its number, so that a checkout's launches are
/// beside each other, the latest last.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, HeapBytes)]
struct LaunchId {
    checkout: u64,
    number: u64,
}

impl LaunchId {
    fn of(home: &str, name: &str) -> Self {
        Self { checkout: hashed(&(home, launched(name))), number: LaunchName::number_of(name) }
    }
}

/// Who a launch is held for, hashed: a convoy and its home, or a convoy whose home is not known.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, HeapBytes)]
pub(super) struct HolderId(u64);

impl HolderId {
    pub(super) fn of(holder: &CheckoutHolder) -> Self {
        Self(hashed(holder))
    }

    /// What a launch that may be held for `holder` is held under: its own id, and, as its convoy's home
    /// may not be known of the launch, its name's alone.
    pub(super) fn any_of(holder: &CheckoutHolder) -> BTreeSet<Self> {
        let CheckoutHolder::Convoy { name, .. } = holder;
        BTreeSet::from([Self::of(holder), Self::of(&CheckoutHolder::named(name.as_str()))])
    }
}

/// `value` as a number of its own. Two that differ share one too rarely to allow for.
fn hashed(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// One launch, as projecting the convoy it is held for reads it.
#[derive(HeapBytes)]
pub(super) struct HeldLaunch {
    checkout: Box<str>,
    /// One of [`HeldLaunches::names`], as its clone's is.
    #[heap(skip)]
    home: Arc<str>,
    holder: Option<HolderId>,
    unready: Unready,
}

/// Whether a launch is ready, and what is said of one that is not.
#[derive(HeapBytes)]
enum Unready {
    Ready,
    /// As nearly every launch ends.
    Released(#[heap(skip)] Option<Arc<str>>),
    Other(Box<Reading>),
}

#[derive(HeapBytes)]
struct Reading {
    reading: LifecycleReading,
    #[heap(skip)]
    clone: Option<Arc<str>>,
}

impl HeldLaunch {
    /// The checkout it is a launch of.
    pub(super) fn checkout_name(&self) -> &str {
        &self.checkout
    }
}

impl HeldCheckout for HeldLaunch {
    fn home(&self) -> &str {
        &self.home
    }

    fn unready(&self) -> Option<(&LifecycleReading, Option<&str>)> {
        match &self.unready {
            Unready::Ready => None,
            Unready::Released(clone) => Some((&LifecycleReading::Released, clone.as_deref())),
            Unready::Other(held) => Some((&held.reading, held.clone.as_deref())),
        }
    }
}

pub(super) struct HeldLaunches {
    launches: Tree<LaunchId, HeldLaunch>,
    by_holder: TreeSet<(HolderId, LaunchId)>,
    /// The adopted checkouts, by home and checkout name: each checkout's latest launch at its home,
    /// where that is of an observed checkout and has not ended.
    adopted: Tree<(String, String), CheckoutLaunch>,
    /// The homes the launches are at and the clones they are made from, each shared by many.
    names: TreeSet<Arc<str>>,
    figure: Arc<Figure>,
    /// Why no whole read has succeeded since the last that failed, or since none was made: each
    /// holder's checkouts read as this error until one does.
    unread: Option<String>,
}

impl Default for HeldLaunches {
    fn default() -> Self {
        Self {
            launches: Tree::default(),
            by_holder: TreeSet::default(),
            adopted: Tree::default(),
            names: TreeSet::default(),
            figure: Figure::new("aggregator checkout launches"),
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
                self.load(launches);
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
    pub(super) fn read_one(&mut self, checkouts: &dyn CheckoutRecords, name: &str, home: &str) -> Result<BTreeSet<HolderId>, String> {
        let read = checkouts.launches(Launches::Named { name, home: Some(home) })?;
        let mut holders = BTreeSet::from_iter(self.remove(home, name));
        for launch in read {
            holders.extend(launch.holder.as_ref().map(HolderId::of));
            self.insert(launch);
        }
        self.reckon();
        Ok(holders)
    }

    /// The checkouts held for `holder`, at every home, each by its latest launch.
    pub(super) fn held(&self, holder: &CheckoutHolder) -> Result<BTreeMap<&str, &HeldLaunch>, String> {
        if let Some(error) = &self.unread {
            return Err(error.clone());
        }
        let every = |holder, checkout, number| (holder, LaunchId { checkout, number });
        let holders = HolderId::any_of(holder);
        let held = holders.iter().flat_map(|holder| self.by_holder.range(every(*holder, 0, 0)..=every(*holder, u64::MAX, u64::MAX)));
        let mut latest = BTreeMap::<&str, (u64, &HeldLaunch)>::new();
        for (_, id) in held {
            let Some(launch) = self.launches.get(id) else { continue };
            // One checkout name at two homes with as many launches reads at the first of them.
            let newer = |(number, held): &(u64, &HeldLaunch)| id.number > *number || (id.number == *number && launch.home < held.home);
            if latest.get(launch.checkout_name()).is_none_or(newer) {
                latest.insert(launch.checkout_name(), (id.number, launch));
            }
        }
        Ok(latest.into_iter().map(|(checkout, (_, launch))| (checkout, launch)).collect())
    }

    /// The adopted checkouts, by home: each checkout's latest launch there, where it has not ended.
    pub(super) fn adopted(&self) -> impl Iterator<Item = &CheckoutLaunch> {
        self.adopted.values()
    }

    /// Holds `launches` alone.
    pub(super) fn load(&mut self, launches: Vec<CheckoutLaunch>) {
        (self.launches, self.by_holder, self.adopted, self.names) = Default::default();
        let mut launches: Vec<_> = launches.into_iter().map(|launch| (LaunchId::of(&launch.home, &launch.name), launch)).collect();
        launches.sort_by_key(|(id, _)| *id);
        let held: Vec<_> = launches.iter().map(|(id, launch)| (*id, self.hold(launch))).collect();
        self.by_holder.load(held.iter().filter_map(|(id, launch)| Some((launch.holder?, *id))).collect());
        self.launches.load(held);
        for (id, launch) in launches {
            self.adopt(id, launch);
        }
        self.reckon();
    }

    /// Says what is held now.
    fn reckon(&self) {
        let launches = self.launches.heap_bytes() + self.by_holder.heap_bytes() + self.names.heap_bytes();
        self.figure.set(launches + self.adopted.heap_bytes(), self.launches.len());
    }

    /// What is held of `launch`.
    fn hold(&mut self, launch: &CheckoutLaunch) -> HeldLaunch {
        let mut clone = || match &launch.spec {
            CheckoutSpec::Worktree(spec) => Some(self.shared(&spec.clone_ref)),
            _ => None,
        };
        let unready = match &launch.reading {
            LifecycleReading::Ready { .. } => Unready::Ready,
            LifecycleReading::Released => Unready::Released(clone()),
            reading => Unready::Other(Box::new(Reading { reading: reading.clone(), clone: clone() })),
        };
        let holder = launch.holder.as_ref().map(HolderId::of);
        HeldLaunch { checkout: launch.checkout_name().into(), home: self.shared(&launch.home), holder, unready }
    }

    /// `name`, as every launch that names it shares it.
    fn shared(&mut self, name: &str) -> Arc<str> {
        if let Some(held) = self.names.get(name) {
            return Arc::clone(held);
        }
        let name: Arc<str> = name.into();
        self.names.insert(Arc::clone(&name));
        name
    }

    fn insert(&mut self, launch: CheckoutLaunch) {
        self.remove(&launch.home, &launch.name);
        let (id, held) = (LaunchId::of(&launch.home, &launch.name), self.hold(&launch));
        if let Some(holder) = held.holder {
            self.by_holder.insert((holder, id));
        }
        self.launches.insert(id, held);
        self.adopt(id, launch);
    }

    /// Holds `launch`, as `id`, as its checkout's adopted one, or none, where it is the latest.
    fn adopt(&mut self, id: LaunchId, launch: CheckoutLaunch) {
        let after = LaunchId { number: u64::MAX, ..id };
        if self.launches.range(id..=after).next_back().is_some_and(|(latest, _)| *latest != id) {
            return;
        }
        let checkout = (launch.home.clone(), launch.checkout_name().to_owned());
        if matches!(launch.spec, CheckoutSpec::Observed(_)) && !launch.reading.ended() {
            self.adopted.insert(checkout, launch);
        } else {
            self.adopted.remove(&checkout);
        }
    }

    /// Forgets launch `name` at `home`: whom it was held for. The launches before it had ended when
    /// it was requested, so none of them is adopted in its place.
    fn remove(&mut self, home: &str, name: &str) -> Option<HolderId> {
        let id = LaunchId::of(home, name);
        let held = self.launches.remove(&id)?;
        if let Some(holder) = held.holder {
            self.by_holder.remove(&(holder, id));
        }
        let checkout = (home.to_owned(), launched(name).to_owned());
        if self.adopted.get(&checkout).is_some_and(|adopted| adopted.name == name) {
            self.adopted.remove(&checkout);
        }
        let clone = match held.unready {
            Unready::Ready => None,
            Unready::Released(clone) => clone,
            Unready::Other(reading) => reading.clone,
        };
        [Some(held.home), clone].into_iter().flatten().for_each(|name| self.unshare(name));
        held.holder
    }

    /// Forgets `name`, which a launch now gone shared, where no other shares it.
    fn unshare(&mut self, name: Arc<str>) {
        // One of them is held by `names` and one is `name`.
        if Arc::strong_count(&name) == 2 {
            self.names.remove(&*name);
        }
    }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::RepositoryKey;
    use flotilla_resources::{checkout_records::latest_launches, ObservedCheckoutSpec};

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

    /// The launches `held` answers of `holder` with, as its checkout, home, reading label and clone.
    fn answered(held: &HeldLaunches, holder: &CheckoutHolder) -> Vec<(String, String, String, Option<String>)> {
        let said = |launch: &HeldLaunch| match launch.unready() {
            Some((reading, clone)) => (format!("{reading:?}"), clone.map(str::to_owned)),
            None => ("ready".to_owned(), None),
        };
        held.held(holder)
            .expect("read")
            .into_iter()
            .map(|(checkout, launch)| {
                assert_eq!(checkout, launch.checkout_name());
                let (reading, clone) = said(launch);
                (checkout.to_owned(), launch.home().to_owned(), reading, clone)
            })
            .collect()
    }

    // Behaviour: after any changes, each holder's checkouts and the adopted ones are those of the
    // latest launches of the records themselves, whether they were taken in one at a time or whole.
    #[test]
    fn what_is_held_answers_as_the_records_do() {
        let holders = ["convoy-a", "convoy-b"].map(|name| CheckoutHolder::convoy(name, "home-0"));
        let readings = [
            LifecycleReading::InProgress,
            LifecycleReading::Ready { identity: "/work".into() },
            LifecycleReading::Failed { reason: "no such branch".into() },
            LifecycleReading::Lost { reason: None },
            LifecycleReading::Released,
        ];
        let mut records = BTreeMap::<(String, String), CheckoutLaunch>::new();
        let mut held = HeldLaunches { unread: None, ..HeldLaunches::default() };
        for step in 0..600_usize {
            // A few checkouts at two homes, each launch replacing one that ended.
            let (checkout, home) = (step * 7 % 5, format!("home-{}", step * 11 % 3 % 2));
            let of = format!("checkout-{checkout}");
            let latest = records.values().filter(|launch| launch.home == home && launch.checkout_name() == of);
            let latest = latest.max_by_key(|launch| LaunchName::number_of(&launch.name)).cloned();
            let mut launch = observed(&format!("{of}#1"), readings[0].clone());
            launch.home.clone_from(&home);
            launch.holder = holders.get(checkout % 3).cloned();
            if checkout % 2 == 0 {
                let spec = flotilla_resources::CheckoutWorktreeSpec::builder()
                    .repo_ref(RepositoryKey("repo".into()))
                    .env_ref("local".into())
                    .r#ref("main".into())
                    .target_path("/work".into())
                    .clone_ref(format!("clone-{}", step % 2));
                launch.spec = CheckoutSpec::Worktree(spec.build());
            }
            match latest {
                Some(latest) if step % 17 == 0 => {
                    records.remove(&(home.clone(), latest.name.clone()));
                    held.remove(&home, &latest.name);
                }
                Some(latest) if latest.reading.ended() => {
                    launch.name = format!("{of}#{}", LaunchName::number_of(&latest.name) + 1);
                }
                Some(latest) => {
                    launch = CheckoutLaunch { reading: readings[step % readings.len()].clone(), ..latest };
                }
                None => {}
            }
            if step % 17 != 0 {
                records.insert((home.clone(), launch.name.clone()), launch.clone());
                held.insert(launch);
            }

            let mut whole = HeldLaunches { unread: None, ..HeldLaunches::default() };
            whole.load(records.values().rev().cloned().collect());
            for holder in &holders {
                let expected: Vec<_> = latest_launches(records.values().filter(|launch| launch.holder.as_ref() == Some(holder)))
                    .into_iter()
                    .map(|(checkout, launch)| match (&launch.reading, &launch.spec) {
                        (LifecycleReading::Ready { .. }, _) => (checkout, launch.home.clone(), "ready".to_owned(), None),
                        (reading, CheckoutSpec::Worktree(spec)) => {
                            (checkout, launch.home.clone(), format!("{reading:?}"), Some(spec.clone_ref.clone()))
                        }
                        (reading, _) => (checkout, launch.home.clone(), format!("{reading:?}"), None),
                    })
                    .collect();
                assert_eq!(answered(&held, holder), expected, "step {step}");
                assert_eq!(answered(&whole, holder), expected, "step {step}, read whole");
            }
            assert_eq!(held.names.iter().collect::<Vec<_>>(), whole.names.iter().collect::<Vec<_>>(), "step {step}: names in use");
            let mut expected = Vec::new();
            for home in ["home-0", "home-1"] {
                let latest = latest_launches(records.values().filter(|launch| launch.home == home));
                let adopted = |launch: &&CheckoutLaunch| matches!(launch.spec, CheckoutSpec::Observed(_)) && !launch.reading.ended();
                expected.extend(latest.into_values().filter(adopted));
            }
            assert_eq!(held.adopted().collect::<Vec<_>>(), expected, "step {step}");
            assert_eq!(whole.adopted().collect::<Vec<_>>(), expected, "step {step}, read whole");
        }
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
            holder: Some(CheckoutHolder::convoy(format!("convoy-{:032x}", n / 3), "home")),
            requested_at: chrono::DateTime::from_timestamp(1_780_000_000, 0).expect("timestamp"),
            reading: LifecycleReading::Ready { identity: format!("/home/crew/checkouts/convoy-{n:032x}") },
            degraded: None,
            waiting: None,
            integration: (),
        };
        (0..900).for_each(|n| held.insert(launch(n * 577 % 900)));
        (0..900).step_by(5).for_each(|n| {
            held.remove(&format!("home-{}", n % 2), &launch(n).name);
        });
        held.reckon();
        let (claimed, before) = (held.figure.bytes(), live());
        drop(held);
        let freed = before - live();
        assert!((claimed - freed).abs() * 10 <= freed, "claimed {claimed}, freed {freed}");
    }
}
