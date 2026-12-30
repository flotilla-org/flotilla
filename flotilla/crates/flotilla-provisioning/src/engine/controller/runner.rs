//! The run loop the engine's controllers share (#4412): one per kind at a home, never polling.
//!
//! A [`Runner`] follows its kind and the kinds its [`Policy`] names in the store's log, and holds
//! what every controller needs around its kind's own decisions:
//!
//! - the start set: each live resource here is looked at once when it starts, and again at a
//!   rescan of this home's log, which the log asks for when it cannot say what changed;
//! - the dependents index: a commit of a record a resource depends on touches it, and a launch
//!   `<of>#<n>` touches what depends on `<of>`, its newest launch;
//! - its flights, at most one per resource, whose finishing hands the policy what they found;
//! - each resource's next try on the injected clock: one deadline for the kind, never an
//!   interval;
//! - the resources waiting on a home they could not reach, touched when that home's front door
//!   changes or its daemon starts again behind it ([`DoorChanges`]), or once another home is the
//!   one to ask (#5497);
//! - the resources waiting on a record, such as a request to another role, touched at its next
//!   commit (#4800);
//! - the wakes its policy is given from outside the log, such as a provider's pushed facts.
//!
//! The policy decides what to do for the resources a wake touches, and records what its flights
//! found. The lifecycle kinds' policy is [`super::Controller`]'s; a kind with its own decisions,
//! such as the Convoy controller, plugs in its own. A policy names what it decides for: a
//! resource of its kind homed here, or something else a commit names, such as the convoy, at any
//! home, whose vessels this home requests.

use crate::engine::reached::ViewsReached;
use flotilla_engine_store::views::Views;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Debug,
    future::Future,
    ops::ControlFlow,
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_engine_store::follow::Followed;
use flotilla_engine_store::{store::StoreError, stream::Service};
use flotilla_resources::Clock;
use flotilla_schema::{reads::inherit, Identity, KindCode, Timestamp};
use futures::{Stream, StreamExt};
use tokio::{sync::mpsc, task::JoinSet};
use tokio_util::task::AbortOnDropHandle;
use tracing::{info, warn};

use super::{super::watch::EngineWatch, ControllerError};

/// Why a resource is looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trigger {
    /// Its holdings were just requested and read: it is judged on them.
    Held,
    /// The resource itself changed, or a flight of it finished.
    Own,
    /// A record it depends on changed: a failed attempt may run again.
    Dependency,
    /// The front door of a home it could not reach changed: a try that never reached it may run again.
    DoorChanged,
    /// Another home than the one it could not reach is the one to ask: a try that never reached
    /// that one may run again.
    AskedElsewhere,
    /// The time set for another try came.
    Retry,
    /// The controller started, or its home's log was rescanned.
    Start,
    /// A host probe saw the backing change: a realised one is observed again, and a failed
    /// attempt runs again.
    Recheck,
}

/// A kind's decisions, run by a [`Runner`].
#[async_trait]
pub trait Policy: Send + 'static {
    /// What one flight found.
    type Done: Send + 'static;
    /// A wake from outside the log.
    type Wake: Send + 'static;
    /// What it decides for: a resource's name, for a policy of a kind homed here.
    type Name: Clone + Ord + Debug + Send + Sync + 'static;

    /// The kind's name, for spans and logs.
    fn kind(&self) -> &'static str;

    /// What it decides for live now: the start set, read again at a rescan of this home.
    fn live(&self) -> Result<Vec<Self::Name>, String>;

    /// What a commit of `identity`, of the runner's kind, names; `home` is the runner's.
    fn own(&self, identity: &Identity, home: &str) -> Option<Self::Name>;

    /// What else a change the runner follows names, beyond its own kind's and its dependents.
    fn touches(&self, _followed: &Followed) -> Vec<Self::Name> {
        Vec::new()
    }

    /// Decides and acts for each touched name.
    async fn evaluate(&mut self, runner: &mut Runner<Self::Done, Self::Name>, touched: BTreeMap<Self::Name, Trigger>);

    /// Records what a flight of `name` found; the runner no longer counts it in flight.
    async fn landed(&mut self, runner: &mut Runner<Self::Done, Self::Name>, name: Self::Name, done: Self::Done);

    /// Acts on a wake from outside the log; `Break` ends the run.
    async fn woken(&mut self, runner: &mut Runner<Self::Done, Self::Name>, wake: Self::Wake) -> ControlFlow<()>;
}

/// What a commit of `identity` names for a policy of resources homed at `home`: their name.
pub fn homed_here(identity: &Identity, home: &str) -> Option<String> {
    (identity.home == home).then(|| identity.name.clone())
}

/// The shared state of one kind's controller at this home, deciding for `N`s.
pub struct Runner<D, N = String> {
    watch: EngineWatch,
    clock: Arc<dyn Clock>,
    code: KindCode,
    home: String,
    /// Each live resource's dependencies, and the reverse.
    depends: BTreeMap<N, Vec<Identity>>,
    dependents: BTreeMap<Identity, BTreeSet<N>>,
    flights: JoinSet<(N, D)>,
    in_flight: BTreeSet<N>,
    /// When each resource is tried again.
    retries: BTreeMap<N, Timestamp>,
    doors: Awaiting<N>,
    records: AwaitingRecords<N>,
    /// What its decisions and flights wrote: each decision reads at least that far, and as far as
    /// what woke it.
    written: flotilla_schema::reads::Written,
    reached: Arc<dyn flotilla_resources::reached::Reached>,
}

/// Called with a home whose front door changed; listeners must not block.
pub type DoorListener = dyn Fn(&str) + Send + Sync;

/// The homes whose front door changed: as this host's Tender tells them, a Binding of the door
/// appearing, changing state or going, and as this host's follower of the home's log tells them,
/// another run of the home's daemon answering at a door whose Binding never changed. A try that
/// never reached a home waits for this, not for time.
#[derive(Clone, Default)]
pub struct DoorChanges(Arc<std::sync::Mutex<Vec<std::sync::Weak<DoorListener>>>>);

impl DoorChanges {
    /// Tells each listener that `home`'s front door changed.
    pub fn changed(&self, home: &str) {
        let mut listeners = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        listeners.retain(|listener| match listener.upgrade() {
            Some(listener) => {
                listener(home);
                true
            }
            None => false,
        });
    }

    /// Calls `listener` with each home whose front door changed, while the caller keeps it alive.
    pub fn listen(&self, listener: std::sync::Weak<DoorListener>) {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(listener);
    }
}

/// What ends a wait on a home.
enum Woken<N> {
    /// This home's front door changed.
    DoorChanged(String),
    /// The resource, which waits on this home, would now ask another.
    AskedElsewhere(N, String),
}

/// The homes resources wait on, and the homes whose front doors changed. A change the runner takes
/// while a flight is out counts for the wait that flight's failure starts: the flight may have read
/// the door before it changed, and the change is told only once.
struct Awaiting<N> {
    waiting: BTreeMap<String, BTreeSet<N>>,
    /// How many door changes the runner has taken, and the count at each home's latest change.
    taken: u64,
    last_change: BTreeMap<String, u64>,
    /// The count when each resource's flight still out, or now landing, started.
    flown_at: BTreeMap<N, u64>,
    /// For each resource that waits, the task that tells when another home is the one to ask.
    elsewhere: BTreeMap<N, AbortOnDropHandle<()>>,
    tell: mpsc::UnboundedSender<Woken<N>>,
    woken: mpsc::UnboundedReceiver<Woken<N>>,
    // [`DoorChanges`] holds its listeners weakly: they lapse with the runner.
    listeners: Vec<Arc<DoorListener>>,
}

impl<N: Clone + Ord + Send + 'static> Awaiting<N> {
    fn new() -> Self {
        let (tell, woken) = mpsc::unbounded_channel();
        Self {
            waiting: BTreeMap::new(),
            taken: 0,
            last_change: BTreeMap::new(),
            flown_at: BTreeMap::new(),
            elsewhere: BTreeMap::new(),
            tell,
            woken,
            listeners: Vec::new(),
        }
    }

    fn follow(&mut self, doors: &DoorChanges) {
        let tell = self.tell.clone();
        let listener: Arc<DoorListener> = Arc::new(move |home: &str| {
            let _ = tell.send(Woken::DoorChanged(home.to_owned()));
        });
        doors.listen(Arc::downgrade(&listener));
        self.listeners.push(listener);
    }

    fn flying(&mut self, name: N) {
        self.flown_at.insert(name, self.taken);
    }

    /// `name`'s flight has landed and its wait, if any, is recorded.
    fn landed(&mut self, name: &N) {
        self.flown_at.remove(name);
    }

    /// `name` waits on `home`, or until `elsewhere` returns; at once, when `home`'s door changed since
    /// `name`'s flight started.
    fn wait<Q: ToOwned<Owned = N> + Ord + ?Sized>(&mut self, name: &Q, home: &str, elsewhere: impl Future<Output = ()> + Send + 'static)
    where
        N: std::borrow::Borrow<Q>,
    {
        self.waiting.entry(home.to_owned()).or_default().insert(name.to_owned());
        let (tell, asked) = (self.tell.clone(), Woken::AskedElsewhere(name.to_owned(), home.to_owned()));
        let elsewhere = tokio::spawn(inherit(async move {
            elsewhere.await;
            let _ = tell.send(asked);
        }));
        self.elsewhere.insert(name.to_owned(), AbortOnDropHandle::new(elsewhere));
        let changed_since = match (self.last_change.get(home), self.flown_at.get(name)) {
            (Some(changed), Some(flown)) => changed > flown,
            _ => false,
        };
        if changed_since {
            let _ = self.tell.send(Woken::DoorChanged(home.to_owned()));
        }
    }

    /// Takes a change of `home`'s door: the resources waiting on it, which no longer wait.
    fn changed(&mut self, home: &str) -> BTreeSet<N> {
        self.taken += 1;
        self.last_change.insert(home.to_owned(), self.taken);
        let waited = self.waiting.remove(home).unwrap_or_default();
        self.elsewhere.retain(|name, _| !waited.contains(name));
        waited
    }

    /// Whether `name` waited on `home`, which it no longer does: it would ask another home now.
    fn asked_elsewhere(&mut self, name: &N, home: &str) -> bool {
        let Some(names) = self.waiting.get_mut(home) else { return false };
        let waited = names.remove(name);
        if names.is_empty() {
            self.waiting.remove(home);
        }
        if waited {
            self.elsewhere.remove(name);
        }
        waited
    }

    fn forget<Q: Ord + ?Sized>(&mut self, name: &Q)
    where
        N: std::borrow::Borrow<Q>,
    {
        self.flown_at.remove(name);
        self.elsewhere.remove(name);
        self.waiting.retain(|_, names| {
            names.remove(name);
            !names.is_empty()
        });
    }
}

/// The records resources wait on (#4800), and the commits of followed records the runner took
/// while flights were out. A commit taken while a flight is out counts for the wait that flight's
/// failure starts: the flight may have read the record before it changed, and the commit is told
/// only once.
struct AwaitingRecords<N> {
    waiting: BTreeMap<Identity, BTreeSet<N>>,
    /// How many commits the runner has taken while a flight was out, and the count at each
    /// record's latest; kept only while a flight that may wait on them is out.
    taken: u64,
    recent: BTreeMap<Identity, u64>,
    /// The count when each resource's flight still out started.
    flown_at: BTreeMap<N, u64>,
    /// The count when each resource's flight now landing started: set aside as it lands, since
    /// its landing may start the resource's next flight.
    landing: BTreeMap<N, u64>,
}

impl<N> Default for AwaitingRecords<N> {
    fn default() -> Self {
        Self { waiting: BTreeMap::new(), taken: 0, recent: BTreeMap::new(), flown_at: BTreeMap::new(), landing: BTreeMap::new() }
    }
}

impl<N: Ord + Clone> AwaitingRecords<N> {
    fn flying(&mut self, name: N) {
        self.flown_at.insert(name, self.taken);
    }

    /// Takes a commit of `record`: the resources waiting on it, which no longer wait.
    fn changed(&mut self, record: &Identity) -> BTreeSet<N> {
        if !self.flown_at.is_empty() || !self.landing.is_empty() {
            self.taken += 1;
            self.recent.insert(record.clone(), self.taken);
        }
        self.waiting.remove(record).unwrap_or_default()
    }

    /// Takes a rescan of `home`'s log, which cannot say what changed: every resource waiting on a
    /// record there.
    fn rescanned(&mut self, home: &str) -> BTreeSet<N> {
        let records: Vec<Identity> = self.waiting.keys().filter(|record| record.home == home).cloned().collect();
        records.iter().flat_map(|record| self.changed(record)).collect()
    }

    /// `name` waits on `record`; false, and it does not wait, when `record` changed since `name`'s
    /// latest flight started.
    fn wait<Q: ToOwned<Owned = N> + Ord + ?Sized>(&mut self, name: &Q, record: Identity) -> bool
    where
        N: std::borrow::Borrow<Q>,
    {
        let changed_since = match (self.recent.get(&record), self.landing.get(name).or_else(|| self.flown_at.get(name))) {
            (Some(changed), Some(flown)) => changed > flown,
            _ => false,
        };
        if !changed_since {
            self.waiting.entry(record).or_default().insert(name.to_owned());
        }
        !changed_since
    }

    /// `name`'s flight lands: what it started at is set aside for the wait its landing may start.
    fn landing(&mut self, name: &N) {
        if let Some(flown) = self.flown_at.remove(name) {
            self.landing.insert(name.clone(), flown);
        }
    }

    /// `name`'s flight has landed and its wait, if any, is recorded: the commits no flight still
    /// out could have missed are forgotten.
    fn landed(&mut self, name: &N) {
        self.landing.remove(name);
        match self.flown_at.values().chain(self.landing.values()).min() {
            Some(&oldest) => self.recent.retain(|_, taken| *taken > oldest),
            None => self.recent.clear(),
        }
    }

    fn waits<Q: Ord + ?Sized>(&self, name: &Q) -> bool
    where
        N: std::borrow::Borrow<Q>,
    {
        self.waiting.values().any(|names| names.contains(name))
    }

    fn forget<Q: Ord + ?Sized>(&mut self, name: &Q)
    where
        N: std::borrow::Borrow<Q>,
    {
        self.waiting.retain(|_, names| {
            names.remove(name);
            !names.is_empty()
        });
    }
}

impl<D: Send + 'static, N: Clone + Ord + Debug + Send + Sync + 'static> Runner<D, N> {
    /// Follows kind `code` homed at `home`, and the `followed` kinds at every home, from now.
    pub fn start(
        code: KindCode,
        home: String,
        followed: impl IntoIterator<Item = KindCode>,
        clock: Arc<dyn Clock>,
        service: Arc<Service>,
    ) -> Result<Self, StoreError> {
        let reached = Arc::new(ViewsReached(Views::of(&service.store())?));
        let watch = EngineWatch::start(service, std::iter::once(code).chain(followed))?;
        Ok(Self {
            watch,
            clock,
            code,
            home,
            depends: BTreeMap::new(),
            dependents: BTreeMap::new(),
            flights: JoinSet::new(),
            in_flight: BTreeSet::new(),
            retries: BTreeMap::new(),
            doors: Awaiting::new(),
            records: AwaitingRecords::default(),
            written: flotilla_schema::reads::Written::new(),
            reached,
        })
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// Now, on the injected clock.
    pub fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// Runs `flight` for `name`; what it finds is handed to [`Policy::landed`].
    pub fn spawn<Q: ToOwned<Owned = N> + ?Sized>(&mut self, name: &Q, flight: impl Future<Output = D> + Send + 'static) {
        let owned = name.to_owned();
        self.in_flight.insert(owned.clone());
        self.doors.flying(owned.clone());
        self.records.flying(owned.clone());
        self.flights.spawn(inherit(async move { (owned, flight.await) }));
    }

    /// Whether a flight of `name` is running.
    pub fn flying<Q: Ord + ?Sized>(&self, name: &Q) -> bool
    where
        N: std::borrow::Borrow<Q>,
    {
        self.in_flight.contains(name)
    }

    /// Tries `name` again at `at`, replacing any earlier time.
    pub fn retry_at<Q: ToOwned<Owned = N> + ?Sized>(&mut self, name: &Q, at: Timestamp) {
        self.retries.insert(name.to_owned(), at);
    }

    /// Takes back `name`'s next try, returning when it was due.
    pub fn unschedule<Q: Ord + ?Sized>(&mut self, name: &Q) -> Option<Timestamp>
    where
        N: std::borrow::Borrow<Q>,
    {
        self.retries.remove(name)
    }

    /// Touches what waits on a home whenever `doors` says that home's front door changed.
    pub fn follow_doors(&mut self, doors: &DoorChanges) {
        self.doors.follow(doors);
    }

    /// Tries `name` again once `home`'s front door changes, and not on time: at once, when it changed
    /// while `name`'s latest flight was out. Or once `elsewhere` returns, when another home is the
    /// one to ask.
    pub fn when_door_changes<Q: ToOwned<Owned = N> + Ord + ?Sized>(
        &mut self,
        name: &Q,
        home: &str,
        elsewhere: impl Future<Output = ()> + Send + 'static,
    ) where
        N: std::borrow::Borrow<Q>,
    {
        self.doors.wait(name, home, elsewhere);
    }

    /// Whether `name` waits on a home's front door.
    pub fn waits_on_a_door<Q: Ord + ?Sized>(&self, name: &Q) -> bool
    where
        N: std::borrow::Borrow<Q>,
    {
        self.doors.waiting.values().any(|names| names.contains(name))
    }

    /// Tries `name` again once `record` changes, and not on time (#4800): at once, when it changed
    /// while `name`'s latest flight was out. Its kind's runner must follow `record`'s kind.
    pub fn when_record_changes<Q: ToOwned<Owned = N> + Ord + ?Sized>(&mut self, name: &Q, record: Identity)
    where
        N: std::borrow::Borrow<Q>,
    {
        if !self.records.wait(name, record) {
            let now = self.now();
            self.retries.insert(name.to_owned(), now);
        }
    }

    /// Whether `name` waits on a home's front door or on a record.
    pub fn waits<Q: Ord + ?Sized>(&self, name: &Q) -> bool
    where
        N: std::borrow::Borrow<Q>,
    {
        self.waits_on_a_door(name) || self.records.waits(name)
    }

    /// Records the records `name` depends on now, whose commits touch it.
    pub fn link<Q: Ord + ToOwned<Owned = N> + ?Sized>(&mut self, name: &Q, depends: Vec<Identity>)
    where
        N: std::borrow::Borrow<Q>,
    {
        if self.depends.get(name) == Some(&depends) {
            return;
        }
        self.unlink(name);
        for identity in &depends {
            self.dependents.entry(identity.clone()).or_default().insert(name.to_owned());
        }
        self.depends.insert(name.to_owned(), depends);
    }

    /// Forgets `name`: what it depends on, its next try and the home whose door it waits on.
    pub fn forget<Q: Ord + ?Sized>(&mut self, name: &Q)
    where
        N: std::borrow::Borrow<Q>,
    {
        self.retries.remove(name);
        self.doors.forget(name);
        self.records.forget(name);
        self.unlink(name);
    }

    fn unlink<Q: Ord + ?Sized>(&mut self, name: &Q)
    where
        N: std::borrow::Borrow<Q>,
    {
        for identity in self.depends.remove(name).unwrap_or_default() {
            if let Some(names) = self.dependents.get_mut(&identity) {
                names.remove(name);
                if names.is_empty() {
                    self.dependents.remove(&identity);
                }
            }
        }
    }

    /// Runs `policy` until a wake breaks or `wakes` ends, or ends at once if the start set cannot
    /// be read: going on with none would never look at a resource that does not change again,
    /// and would hide the missing read.
    pub async fn run<P: Policy<Done = D, Name = N>>(
        mut self,
        mut policy: P,
        wakes: impl Stream<Item = P::Wake> + Send,
    ) -> Result<(), ControllerError> {
        let kind = policy.kind();
        let start = policy.live().map_err(|error| ControllerError::Unreadable { kind, error })?;
        self.decide(&mut policy, start.into_iter().map(|name| (name, Trigger::Start)).collect()).await;
        let mut wakes = std::pin::pin!(wakes);
        loop {
            let retry =
                self.retries.values().min().and_then(|at| at.to_datetime()).map(|at| (at - self.clock.now()).to_std().unwrap_or_default());
            tokio::select! {
                () = sleep(retry) => {
                    let now = self.now();
                    let due: Vec<N> = self.retries.iter().filter(|(_, at)| **at <= now).map(|(name, _)| name.clone()).collect();
                    for name in &due {
                        self.retries.remove(name);
                    }
                    self.decide(&mut policy, due.into_iter().map(|name| (name, Trigger::Retry)).collect()).await;
                }
                // Cancel-safe: an unconsumed wake stays for the next turn.
                () = self.watch.woken() => {
                    let followed = self.watch.take();
                    // Before `touched`: a policy's `touches` reads what woke it too.
                    self.reach().await;
                    let touched = self.touched(followed, &policy);
                    self.evaluate(&mut policy, touched).await;
                }
                Some(woken) = self.doors.woken.recv() => {
                    let home = match woken {
                        Woken::DoorChanged(home) => home,
                        Woken::AskedElsewhere(name, home) => {
                            if self.doors.asked_elsewhere(&name, &home) {
                                info!(kind, %home, request = ?name, "another home than its unreached owner is the one to ask; asking it");
                                self.decide(&mut policy, BTreeMap::from([(name, Trigger::AskedElsewhere)])).await;
                            }
                            continue;
                        }
                    };
                    let waited = self.doors.changed(&home);
                    if waited.is_empty() {
                        continue;
                    }
                    for name in &waited {
                        info!(kind, %home, request = ?name, "its owner's front door changed; asking it again");
                    }
                    self.decide(&mut policy, waited.into_iter().map(|name| (name, Trigger::DoorChanged)).collect()).await;
                }
                Some(joined) = self.flights.join_next(), if !self.flights.is_empty() => match joined {
                    Ok((name, done)) => {
                        self.in_flight.remove(&name);
                        self.records.landing(&name);
                        let written = self.written.clone();
                        written.collecting(policy.landed(&mut self, name.clone(), done)).await;
                        self.records.landed(&name);
                        // Its landing may have started its next flight.
                        if !self.in_flight.contains(&name) {
                            self.doors.landed(&name);
                        }
                    }
                    Err(error) => warn!(kind, %error, "controller flight did not finish"),
                },
                wake = wakes.next() => match wake {
                    Some(wake) => {
                        let written = self.written.clone();
                        if written.collecting(policy.woken(&mut self, wake)).await.is_break() {
                            return Ok(());
                        }
                    }
                    None => return Ok(()),
                },
            }
        }
    }

    /// Waits until reads see what it wrote and what woke it.
    async fn reach(&self) {
        let mut tokens = self.written.tokens();
        tokens.merge(self.watch.passed().clone());
        self.reached.at_least(&tokens).await;
    }

    /// `policy`'s decision on `touched`, reading at least what it wrote and what woke it, its
    /// writes and its flights' collected.
    async fn decide<P: Policy<Done = D, Name = N>>(&mut self, policy: &mut P, touched: BTreeMap<N, Trigger>) {
        self.reach().await;
        self.evaluate(policy, touched).await;
    }

    /// `policy`'s decision on `touched`, its writes and its flights' collected.
    async fn evaluate<P: Policy<Done = D, Name = N>>(&mut self, policy: &mut P, touched: BTreeMap<N, Trigger>) {
        let written = self.written.clone();
        written.collecting(policy.evaluate(self, touched)).await;
    }

    /// The resources a pass's changes touch, and why.
    fn touched<P: Policy<Name = N>>(&mut self, followed: Vec<Followed>, policy: &P) -> BTreeMap<N, Trigger> {
        let mut touched = BTreeMap::new();
        let mut touch = |name: &N, trigger: Trigger| {
            let held = touched.entry(name.clone()).or_insert(trigger);
            *held = (*held).max(trigger);
        };
        for followed in followed {
            for name in policy.touches(&followed) {
                touch(&name, Trigger::Dependency);
            }
            match followed {
                Followed::Changed(identity) => {
                    // A launch (`<of>#<n>`) also touches what depends on, or waits on, `<of>`: its
                    // newest launch.
                    let of = Identity { name: super::super::launched(&identity.name).to_owned(), ..identity.clone() };
                    let launch_of = (of != identity).then_some(&of);
                    for record in [Some(&identity), launch_of].into_iter().flatten() {
                        for name in self.records.changed(record) {
                            touch(&name, Trigger::Dependency);
                        }
                    }
                    if let Some(name) = (identity.kind == self.code).then(|| policy.own(&identity, &self.home)).flatten() {
                        touch(&name, Trigger::Own);
                        continue;
                    }
                    for name in [Some(&identity), launch_of].into_iter().flatten().filter_map(|key| self.dependents.get(key)).flatten() {
                        touch(name, Trigger::Dependency);
                    }
                }
                Followed::Rescan(rescanned) if rescanned == self.home => match policy.live() {
                    Ok(live) => {
                        for name in self.records.rescanned(&rescanned) {
                            touch(&name, Trigger::Dependency);
                        }
                        for name in live {
                            touch(&name, Trigger::Own);
                        }
                    }
                    Err(error) => warn!(kind = policy.kind(), %error, "the live resources could not be read at a rescan"),
                },
                Followed::Rescan(rescanned) => {
                    for name in self.records.rescanned(&rescanned) {
                        touch(&name, Trigger::Dependency);
                    }
                    for (_, names) in self.dependents.iter().filter(|(identity, _)| identity.home == rescanned) {
                        for name in names {
                            touch(name, Trigger::Dependency);
                        }
                    }
                }
            }
        }
        touched
    }
}

/// Sleeps `wait`, or forever without one.
async fn sleep(wait: Option<std::time::Duration>) {
    match wait {
        Some(wait) => tokio::time::sleep(wait).await,
        None => std::future::pending().await,
    }
}
