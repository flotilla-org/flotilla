//! The shared controller over a decided store, with a scripted actuator: each test drives it by
//! the events the design names, and reads the outcome from the engine's records.
//!
//! The scripted actuator keys each environment by its host-direct root. Its records live as
//! ImageBuild lifecycles at the same home, each the first launch of its name (`<name>#<n>`), read
//! and followed by that name: `input-<key>` is an input, `holder-<key>` ends the holder once Gone,
//! `fact-<key>` reports the provider usable while Realised, and a live `served-<key>` holds its
//! release back. An environment given holdings holds `hold-<key>-<i>` records, each requested only
//! once the one before it is realised, as a vessel's later holdings need its earlier ones' facts.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_engine_store::stream::{CommitListener, Service};
use flotilla_engine_store::StoreLog;
use flotilla_resources::{
    attentions::{Attention, Attentions, OpenAttention, Reclaiming, Sender, Subject},
    Clock,
};
use flotilla_schema::{Frozen, Identity, Kind, KindCode, Timestamp};
use flotilla_state_machines::{
    edge_event,
    machines::lifecycle::{Lifecycle, LifecycleEdgeKind, LifecycleState},
    Cause, CauseCategory, Edge, Resource,
};
use flotilla_store_testkit::{PausedClock, VirtualClock};
use tokio::{
    sync::{mpsc, Notify},
    task::JoinHandle,
};

use super::{Actuator, Backing, BackingEvent, Controller, ControllerError, DoorChanges, Holding, Holdings, ProviderFailure, Usability};
use crate::{
    engine::{
        reads::{latest, ReadError, Reading},
        LifecycleHome, Lifecycles, Step,
    },
    stored::{
        environment::{EnvironmentKind, EnvironmentRequest, HostDirectRecipe, Recipe},
        image_build::{Architecture, Delivery, ImageBuildKind, ImageBuildRequest, Reservation},
        Holder,
    },
};

const HOME: &str = "alpha";

fn record_code() -> KindCode {
    <Resource<Lifecycle<ImageBuildKind>> as Kind>::CODE
}

fn record(name: &str) -> Identity {
    Identity { kind: record_code(), name: name.to_owned(), home: HOME.to_owned() }
}

fn key(request: &EnvironmentRequest) -> String {
    request.recipe.value().read::<HostDirectRecipe>().expect("recipe").repo_default_dir
}

fn environment(key: &str) -> EnvironmentRequest {
    EnvironmentRequest {
        provider: "host:alpha/provider:host-direct".parse().expect("provider"),
        image_build: None,
        recipe: Frozen::new(Recipe::of(&HostDirectRecipe { repo_default_dir: key.into() }).expect("recipe")).expect("freeze"),
        holder: None,
    }
}

fn record_request() -> ImageBuildRequest {
    let layer = flotilla_resources::ImageLayerSpec::builder()
        .name("base".into())
        .version("1.0.0".into())
        .tier(flotilla_resources::ImageLayerTier::Base)
        .source(flotilla_resources::ImageLayerSource::Stdlib)
        .from("docker.io/library/ubuntu@sha256:00".into())
        .fragment("RUN true".into())
        .probe("true".into())
        .build();
    ImageBuildRequest {
        launch_of: "image-feed-arm64".into(),
        launch: 0,
        composition: "sha256:feed".into(),
        architecture: Architecture::Amd64,
        layers: Frozen::new(vec![layer]).expect("freeze"),
        delivery: Delivery::Local,
        reservation: Reservation { cpu: 2, disk_bytes: 1 << 30 },
    }
}

fn state_of(read: &Reading, name: &str) -> Result<Option<LifecycleState>, ReadError> {
    Ok(latest::<ImageBuildKind>(read, name, HOME)?.map(|view| view.state))
}

#[derive(Default)]
struct Script {
    /// Each key's realise results, in turn; an empty queue realises under `id-<key>`.
    realise: BTreeMap<String, VecDeque<Result<String, ProviderFailure>>>,
    /// What observe finds, by key; absent when unset.
    present: BTreeMap<String, String>,
    /// Each key's observations that fail, in turn, before observe finds what `present` says.
    unobservable: BTreeMap<String, VecDeque<Cause>>,
    /// The keys whose provider a fact reports.
    with_fact: BTreeSet<String>,
    realised: Vec<String>,
    released: Vec<(String, Option<String>)>,
    /// How many holdings each key holds, staged one after another; none holds nothing.
    holdings: BTreeMap<String, usize>,
    /// Each key's planning failure: its holdings cannot be planned.
    unplannable: BTreeMap<String, ProviderFailure>,
    /// Where holdings are requested and read.
    records: Option<Arc<LifecycleHome<ImageBuildKind, StoreLog>>>,
    /// While set, a release tells the notify that it runs and waits for a permit.
    release_gate: Option<(Arc<Notify>, Arc<tokio::sync::Semaphore>)>,
    /// While set, a try at realising does the same.
    realise_gate: Option<(Arc<Notify>, Arc<tokio::sync::Semaphore>)>,
    /// Each key's release results, in turn; an empty queue releases.
    release: BTreeMap<String, VecDeque<Result<(), Cause>>>,
    /// Each key's tries at releasing, failed or not.
    release_tries: Vec<String>,
    /// The keys kept for their release once their attempts are spent.
    kept: BTreeSet<String>,
    /// The convoy each key's release is about; `convoy-<key>` when unset.
    convoys: BTreeMap<String, String>,
    /// The keys whose release is about nothing read any longer.
    untold: BTreeSet<String>,
    /// How many times the controller has read a holder, as it does for each resource it looks at.
    reads: usize,
    /// `reads` at the latest try at realising: a later read is the look the try's end leads to.
    reads_at_try: usize,
}

#[derive(Default)]
struct Scripted {
    script: Mutex<Script>,
    /// Told at each try at realising and each holder read, neither of which need write anything.
    progress: Notify,
}

impl Scripted {
    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.script.lock().expect("script")
    }

    /// Whether the latest try has ended and been recorded: the controller has looked at a
    /// resource since.
    fn settled(&self) -> bool {
        let script = self.script();
        script.reads > script.reads_at_try
    }
}

#[async_trait]
impl Actuator<EnvironmentKind> for Scripted {
    async fn observe(&self, _: &str, request: &EnvironmentRequest) -> Result<Backing, Cause> {
        if let Some(cause) = self.script().unobservable.get_mut(&key(request)).and_then(VecDeque::pop_front) {
            return Err(cause);
        }
        Ok(match self.script().present.get(&key(request)) {
            Some(identity) => Backing::Present { identity: identity.clone() },
            None => Backing::Absent { reason: None },
        })
    }

    async fn realise(&self, _: &str, request: &EnvironmentRequest) -> Result<String, ProviderFailure> {
        let gate = self.script().realise_gate.clone();
        if let Some((realising, permits)) = gate {
            realising.notify_one();
            permits.acquire().await.expect("permits").forget();
        }
        let key = key(request);
        let realised = {
            let mut script = self.script();
            script.realised.push(key.clone());
            script.reads_at_try = script.reads;
            script.realise.get_mut(&key).and_then(VecDeque::pop_front).unwrap_or_else(|| Ok(format!("id-{key}")))
        };
        self.progress.notify_waiters();
        realised
    }

    async fn release(&self, _: &str, request: &EnvironmentRequest, identity: Option<&str>) -> Result<(), Cause> {
        let gate = self.script().release_gate.clone();
        if let Some((releasing, permits)) = gate {
            releasing.notify_one();
            permits.acquire().await.expect("permits").forget();
        }
        let key = key(request);
        let released = {
            let mut script = self.script();
            script.release_tries.push(key.clone());
            script.reads_at_try = script.reads;
            let released = script.release.get_mut(&key).and_then(VecDeque::pop_front).unwrap_or(Ok(()));
            if released.is_ok() {
                script.released.push((key, identity.map(str::to_owned)));
            }
            released
        };
        self.progress.notify_waiters();
        released
    }

    fn followed(&self) -> Vec<KindCode> {
        vec![record_code()]
    }

    fn dependencies(&self, request: &EnvironmentRequest) -> Vec<Identity> {
        let key = key(request);
        vec![record(&format!("input-{key}")), record(&format!("holder-{key}"))]
    }

    fn holder(&self, read: &Reading, _: &str, request: &EnvironmentRequest) -> Result<Holding, ReadError> {
        self.script().reads += 1;
        self.progress.notify_waiters();
        Ok(Holding::ended(state_of(read, &format!("holder-{}", key(request)))?.is_some_and(|state| state.gone())))
    }

    fn usability(&self, read: &Reading, request: &EnvironmentRequest) -> Result<Vec<Usability>, ReadError> {
        let key = key(request);
        if !self.script().with_fact.contains(&key) {
            return Ok(Vec::new());
        }
        let name = format!("fact-{key}");
        let usable = state_of(read, &name)?.is_some_and(|state| state.realised());
        Ok(vec![Usability { fact: record(&name), usable }])
    }

    fn told_about(&self, _: &Reading, _: &str, request: &EnvironmentRequest) -> Result<Option<(String, Reclaiming)>, ReadError> {
        let key = key(request);
        if self.script().untold.contains(&key) {
            return Ok(None);
        }
        let convoy = self.script().convoys.get(&key).cloned().unwrap_or_else(|| format!("convoy-{key}"));
        Ok(Some((convoy, Reclaiming::Convoy)))
    }

    fn release_blockers(&self, read: &Reading, _: &str, request: &EnvironmentRequest) -> Result<Vec<Identity>, ReadError> {
        let name = format!("served-{}", key(request));
        let live = state_of(read, &name)?.is_some_and(|state| state.live());
        Ok(if live { vec![record(&name)] } else { Vec::new() })
    }

    fn kept_for_release(&self, request: &EnvironmentRequest) -> bool {
        self.script().kept.contains(&key(request))
    }

    fn holds(&self) -> bool {
        !self.script().holdings.is_empty() || !self.script().unplannable.is_empty()
    }

    async fn holdings(&self, _: &str, request: &EnvironmentRequest) -> Result<Holdings, ProviderFailure> {
        let key = key(request);
        // The script is not held across the store's writes: the controller's reads ask it for
        // usability while they hold the store.
        let (count, records) = {
            let script = self.script();
            if let Some(failure) = script.unplannable.get(&key) {
                return Err(failure.clone());
            }
            (script.holdings.get(&key).copied().unwrap_or_default(), Arc::clone(script.records.as_ref().expect("records")))
        };
        let mut held = Vec::new();
        for index in 0..count {
            let name = format!("hold-{key}-{index}");
            if records.newest_launch(&name).expect("the engine reads").is_none() {
                records
                    .request(&name, ImageBuildRequest { launch_of: name.as_str().into(), ..record_request() }, World::now())
                    .expect("request holding");
            }
            let usable = records.newest_launch(&name).expect("the engine reads").is_some_and(|holding| holding.state().realised());
            held.push(Usability { fact: record(&name), usable });
            // The next holding is planned from this one's facts.
            if !usable {
                return Ok(Holdings { held, complete: index + 1 == count });
            }
        }
        Ok(Holdings { held, complete: true })
    }
}

/// A teardown that failed.
fn torn(detail: &str) -> Cause {
    Cause::new(CauseCategory::Transient, detail)
}

/// What a person was told: each attention raised, by its subject and reason, each cleared, and
/// the reason of each open; `changed` is told at each raise and clear.
#[derive(Default)]
struct Told {
    raised: Mutex<Vec<(Subject, String)>>,
    cleared: Mutex<Vec<Subject>>,
    open: Mutex<BTreeMap<Subject, String>>,
    changed: Notify,
}

#[async_trait]
impl Attentions for Told {
    async fn raise(&self, _: &str, attention: &Attention) -> Result<(), String> {
        self.raised.lock().expect("raised").push((attention.fact.subject(), attention.reason.clone()));
        self.open.lock().expect("open").insert(attention.fact.subject(), attention.reason.clone());
        self.changed.notify_waiters();
        Ok(())
    }

    async fn clear(&self, _: &str, sender: Sender, subject: &Subject) -> Result<(), String> {
        assert_eq!(sender, Sender::Teardown);
        self.cleared.lock().expect("cleared").push(subject.clone());
        self.open.lock().expect("open").remove(subject);
        self.changed.notify_waiters();
        Ok(())
    }

    async fn open(&self, _: &str, from: Option<Sender>, scope: Option<&Subject>) -> Result<Vec<OpenAttention>, String> {
        assert_eq!(from, Some(Sender::Teardown));
        let open = self.open.lock().expect("open");
        Ok(open
            .iter()
            .filter(|(subject, _)| scope.is_none_or(|scope| subject.within(scope)))
            .map(|(subject, reason)| OpenAttention {
                sender: Sender::Teardown,
                subject: subject.clone(),
                reason: reason.clone(),
                raised_at: flotilla_resources::clock::now(),
            })
            .collect())
    }

    async fn acknowledged(&self, _: &str, _: Sender, _: &Subject, _: chrono::DateTime<chrono::Utc>) -> Result<Option<String>, String> {
        unreachable!("a controller reads no acknowledgements")
    }
}

/// A retryable or final failure.
fn failure(detail: &str, retryable: bool) -> ProviderFailure {
    ProviderFailure::new(Cause::new(CauseCategory::Transient, detail), retryable)
}

struct World {
    _directory: tempfile::TempDir,
    service: Arc<Service>,
    environments: Arc<LifecycleHome<EnvironmentKind, StoreLog>>,
    records: Arc<LifecycleHome<ImageBuildKind, StoreLog>>,
    actuator: Arc<Scripted>,
    /// What the controller told a person.
    told: Arc<Told>,
    commits: Arc<Notify>,
    _listener: Arc<CommitListener>,
    backing: Option<mpsc::Sender<BackingEvent>>,
    rechecks: Option<mpsc::Sender<String>>,
    /// The controller's run.
    running: Option<JoinHandle<Result<(), ControllerError>>>,
}

impl World {
    fn open() -> Self {
        let directory = tempfile::tempdir().expect("directory");
        let registry = crate::stored::decided_registry().expect("registry");
        let service = Arc::new(Service::open(&directory.path().join("decided.sqlite"), HOME, registry).expect("store"));
        let log = || StoreLog::new(service.store());
        let environments = Arc::new(LifecycleHome::new(HOME, flotilla_state_machines::Home::with_log(HOME, log()).expect("environments")));
        let records = Arc::new(LifecycleHome::new(HOME, flotilla_state_machines::Home::with_log(HOME, log()).expect("records")));
        let commits = Arc::new(Notify::new());
        let listener: Arc<CommitListener> = {
            let commits = Arc::clone(&commits);
            Arc::new(move |_: &flotilla_engine_store::stream::Committed<'_>| commits.notify_waiters())
        };
        service.on_commit(Arc::downgrade(&listener));
        let actuator = Arc::new(Scripted::default());
        actuator.script().records = Some(Arc::clone(&records));
        Self {
            _directory: directory,
            service,
            environments,
            records,
            actuator,
            told: Arc::default(),
            commits,
            _listener: listener,
            backing: None,
            rechecks: None,
            running: None,
        }
    }

    /// Starts the controller over the records as they are now.
    fn start(&mut self) {
        self.start_with(Arc::new(PausedClock::start()));
    }

    /// Starts the controller over the records as they are now, its time read from `clock`.
    fn start_with(&mut self, clock: Arc<dyn Clock>) {
        let controller = Controller::start(
            Arc::clone(&self.environments) as Arc<dyn Lifecycles<EnvironmentKind>>,
            Arc::clone(&self.actuator),
            clock,
            Arc::clone(&self.service),
            &DoorChanges::default(),
        )
        .expect("controller")
        .telling(Arc::clone(&self.told) as Arc<dyn Attentions>, "flotilla");
        let (sender, receiver) = mpsc::channel(8);
        let (rechecks, recheck_receiver) = mpsc::channel(8);
        self.backing = Some(sender);
        self.rechecks = Some(rechecks);
        self.running = Some(tokio::spawn(controller.run_with(receiver, recheck_receiver)));
    }

    /// Ends the controller by closing its pushed facts, and waits for its end, as a daemon's ends
    /// before the next starts: until then its flights go on, and would act beside the next one's.
    async fn stop(&mut self) {
        self.backing = None;
        self.running.take().expect("started").await.expect("the controller's run").expect("the controller ends well");
    }

    fn now() -> Timestamp {
        Timestamp::from_datetime(&flotilla_resources::clock::now())
    }

    fn request(&self, name: &str) {
        self.environments.request(name, environment(name), Self::now()).expect("request");
    }

    fn record(&self, name: &str) {
        self.records.request(name, ImageBuildRequest { launch_of: name.into(), ..record_request() }, Self::now()).expect("record");
    }

    fn record_step(&self, name: &str, step: Step) {
        let launch = self.records.newest_launch(name).expect("the engine reads").expect("recorded").name().to_owned();
        self.records.step(&launch, &step, Self::now()).expect("record step");
    }

    /// The edges environment `name`'s log entries record, in order.
    fn edges(&self, name: &str) -> Vec<LifecycleEdgeKind> {
        type Environment = Resource<Lifecycle<EnvironmentKind>>;
        let store = self.service.store();
        let mut store = store.lock().expect("store");
        let mut read = store.read().expect("read");
        let id = read.resolve(<Environment as Kind>::CODE, name, HOME).expect("resolve").expect("stored");
        let (mut edges, mut after) = (Vec::new(), 0);
        loop {
            let entries = read.changes(id, after, 64).expect("changes");
            let Some(last) = entries.last() else { return edges };
            after = last.home_seq;
            for entry in &entries {
                let at = read.change(HOME, entry.change).expect("read").expect("its change").at;
                if let Some(event) = edge_event::<Lifecycle<EnvironmentKind>>(entry, at).expect("entry decodes") {
                    edges.push(event.arguments.kind());
                }
            }
        }
    }

    fn state(&self, name: &str) -> LifecycleState {
        self.environments.get(name).expect("the engine reads").expect("held").state().clone()
    }

    /// Waits for `holds` to hold of the environments, rechecked at each commit, each try and
    /// each look the controller takes.
    async fn until(&self, what: &str, holds: impl Fn(&Self) -> bool) {
        self.until_within(Duration::from_secs(10), what, holds).await;
    }

    async fn until_within(&self, within: Duration, what: &str, holds: impl Fn(&Self) -> bool) {
        let wait = async {
            loop {
                let committed = self.commits.notified();
                let progressed = self.actuator.progress.notified();
                let told = self.told.changed.notified();
                tokio::pin!(committed, progressed, told);
                committed.as_mut().enable();
                progressed.as_mut().enable();
                told.as_mut().enable();
                if holds(self) {
                    return;
                }
                tokio::select! {
                    () = committed => {}
                    () = progressed => {}
                    () = told => {}
                }
            }
        };
        tokio::time::timeout(within, wait).await.unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }
}

fn failures(state: &LifecycleState) -> Option<u32> {
    match state {
        LifecycleState::Requested { failures, .. } => Some(*failures),
        _ => None,
    }
}

// A new request is realised under the identity the provider reports.
#[tokio::test(start_paused = true)]
async fn a_request_is_realised() {
    let mut world = World::open();
    world.start();
    world.request("a");
    world.until("a realised", |world| world.state("a") == LifecycleState::Realised { identity: "id-a".into() }).await;
}

// A resource that holds others requests them one by one, each once the one before it is
// realised, and is realised itself once all are. Waiting on them spends none of its tries, and
// it is tried once.
#[tokio::test(start_paused = true)]
async fn waiting_for_holdings_spends_no_tries() {
    let mut world = World::open();
    world.actuator.script().holdings.insert("a".into(), 3);
    world.start();
    world.request("a");
    for index in 0..3 {
        let holding = format!("hold-a-{index}");
        world.until("the next holding requested", |world| world.records.newest_launch(&holding).expect("the engine reads").is_some()).await;
        assert_eq!(failures(&world.state("a")), Some(0), "waiting is not a try");
        assert!(world.actuator.script().realised.is_empty(), "not tried before its holdings are realised");
        world.record_step(&holding, Step::Realised { identity: holding.clone() });
    }
    world.until("a realised", |world| world.state("a").realised()).await;
    assert_eq!(world.actuator.script().realised, ["a"], "tried once, when everything it holds is realised");
}

// A holding kind whose holdings cannot be planned fails as its planning says: a planning error
// gives up at once, without a try at realising it.
#[tokio::test(start_paused = true)]
async fn a_planning_error_gives_up_without_a_try() {
    let mut world = World::open();
    world.actuator.script().unplannable.insert("a".into(), failure("work missing from its convoy", false));
    world.start();
    world.request("a");
    world.until("a gave up", |world| matches!(world.state("a"), LifecycleState::GaveUp { .. })).await;
    assert!(world.actuator.script().realised.is_empty());
}

// A retryable failure is recorded and nothing more: the controller does not try again on its
// own. An input's commit is an event that could change the outcome, and the next try runs then.
#[tokio::test(start_paused = true)]
async fn a_retryable_failure_waits_for_an_input_to_change() {
    let mut world = World::open();
    world.actuator.script().realise.insert("a".into(), VecDeque::from([Err(failure("registry unreachable", true))]));
    world.start();
    world.request("a");
    world.until("a failed once", |world| failures(&world.state("a")) == Some(1)).await;
    // Another resource realised after a's failure: the controller has passed it, and a was
    // not tried again.
    world.request("b");
    world.until("b realised", |world| world.state("b").realised()).await;
    assert_eq!(world.actuator.script().realised.iter().filter(|key| *key == "a").count(), 1, "a is tried once");

    world.record("input-a");
    world.until("a realised after its input changed", |world| world.state("a").realised()).await;
    assert_eq!(world.actuator.script().realised.iter().filter(|key| *key == "a").count(), 2);
}

// A holding kind whose holdings could not be planned, a retryable failure, is tried again when
// its input changes, though what it holds is realised already: the holdings read that the change
// starts judges the try, as the change itself would. A vessel whose convoy had not yet arrived,
// its environment ready, waited forever.
#[tokio::test(start_paused = true)]
async fn a_retryable_planning_failure_is_tried_again_at_an_input_change() {
    let mut world = World::open();
    world.actuator.script().holdings.insert("a".into(), 1);
    world.actuator.script().unplannable.insert("a".into(), failure("convoy not found", true));
    world.start();
    world.request("a");
    world.until("a failed once", |world| failures(&world.state("a")) == Some(1)).await;
    world.record("hold-a-0");
    world.record_step("hold-a-0", Step::Realised { identity: "hold-a-0".into() });
    world.actuator.script().unplannable.clear();
    world.record("input-a");
    world.until("a realised", |world| world.state("a").realised()).await;
    assert_eq!(world.actuator.script().realised, ["a"], "tried once, when everything it holds is realised");
}

// A failure that no change can fix gives up at once.
#[tokio::test(start_paused = true)]
async fn a_final_failure_gives_up_at_once() {
    let mut world = World::open();
    world.actuator.script().realise.insert("a".into(), VecDeque::from([Err(failure("image refused", false))]));
    world.start();
    world.request("a");
    world.until("a gave up", |world| matches!(world.state("a"), LifecycleState::GaveUp { .. })).await;
    assert_eq!(world.actuator.script().realised, ["a"]);
}

// The failure limit counts the kind's retry schedule, not wakes. A burst of input changes before
// the pending retry is due tries again at each, so an arrival is used at once, but counts none
// and writes nothing while the cause stays; a changed cause is written once. A try once the
// retry is due counts, so a flapping input still reaches the limit, a backoff at a time.
#[tokio::test(start_paused = true)]
async fn early_tries_count_none_and_the_limit_counts_due_ones() {
    let clock = Arc::new(VirtualClock::new(flotilla_resources::clock::now()));
    let mut world = World::open();
    let failing = (0..20)
        .map(|_| Err(failure("flapping", true)))
        .chain([Err(failure("flapping harder", true))])
        .chain((0..10).map(|_| Err(failure("flapping", true))))
        .collect();
    world.actuator.script().realise.insert("a".into(), failing);
    world.record("input-a");
    world.start_with(Arc::clone(&clock) as Arc<dyn Clock>);
    world.request("a");
    world.until("a tried", |world| failures(&world.state("a")) == Some(1)).await;
    let tries = |world: &World| world.actuator.script().realised.len();
    let wake = |world: &World| world.record_step("input-a", Step::Attempted(flotilla_state_machines::Outcome::Succeeded));

    // A wake while a try runs is not one for that try, so each waits for the last to settle.
    for _ in 0..20 {
        let tried = tries(&world);
        wake(&world);
        world.until("a tried again and settled", |world| tries(world) > tried && world.actuator.settled()).await;
    }
    let changed = |world: &World| match world.state("a") {
        LifecycleState::Requested { last_failure: Some(last), .. } => last.cause.detail == "flapping harder",
        _ => false,
    };
    world.until("the changed cause recorded", changed).await;
    assert_eq!(tries(&world), 21);
    assert_eq!(failures(&world.state("a")), Some(1), "early tries count none");
    assert_eq!(world.edges("a"), [LifecycleEdgeKind::Attempted, LifecycleEdgeKind::FailedEarly], "only the changed cause is written");

    let limit = <EnvironmentKind as flotilla_state_machines::machines::lifecycle::LifecycleKind>::policy();
    for counted in 2..=limit.max_failures {
        clock.advance(chrono::Duration::microseconds(limit.cap));
        wake(&world);
        world
            .until("a due try counted", |world| {
                failures(&world.state("a")) == Some(counted) || matches!(world.state("a"), LifecycleState::GaveUp { .. })
            })
            .await;
    }
    world.until("a gave up", |world| matches!(world.state("a"), LifecycleState::GaveUp { .. })).await;
    assert_eq!(tries(&world) as u32, 21 + limit.max_failures - 1);
}

// After a restart, a requested resource that failed before is observed at start. One whose
// observation fails, and one found absent, is realised on its kind's backoff, not observed again
// and left: a lookup that failed while the daemon was down is tried again.
#[tokio::test(start_paused = true)]
async fn a_requested_resource_not_found_at_start_is_realised_on_its_backoff() {
    let clock = Arc::new(VirtualClock::new(flotilla_resources::clock::now()));
    let mut world = World::open();
    let failed = Step::Attempted(flotilla_state_machines::Outcome::Failed {
        cause: Cause::new(CauseCategory::Transient, "branch lookup dropped"),
        retryable: true,
    });
    for name in ["unobservable", "absent"] {
        world.request(name);
        world.environments.step(name, &failed, World::now()).expect("failed before the restart");
    }
    world
        .actuator
        .script()
        .unobservable
        .insert("unobservable".into(), VecDeque::from([Cause::new(CauseCategory::Transient, "unreachable")]));
    world.start_with(Arc::clone(&clock) as Arc<dyn Clock>);
    let backoff = <EnvironmentKind as flotilla_state_machines::machines::lifecycle::LifecycleKind>::policy().cap;
    clock.advance(chrono::Duration::microseconds(backoff));
    world.until("both realised", |world| world.state("unobservable").realised() && world.state("absent").realised()).await;
    assert!(world.actuator.script().unobservable["unobservable"].is_empty(), "its failed observation was made");
}

/// A retryable failure whose provider names when time alone could fix it.
fn failure_until(detail: &str, retry_at: Timestamp) -> ProviderFailure {
    ProviderFailure { retry_at: Some(retry_at), ..failure(detail, true) }
}

// A failure whose provider named a time is tried again then, with no event, but no sooner than
// the kind's backoff (a second after the first failure).
#[tokio::test(start_paused = true)]
async fn a_failure_with_a_retry_time_is_tried_again_then() {
    let mut world = World::open();
    let failed_at = tokio::time::Instant::now();
    world.actuator.script().realise.insert("a".into(), VecDeque::from([Err(failure_until("rate limited", World::now()))]));
    world.start();
    world.request("a");
    world.until("a realised at its retry time", |world| world.state("a").realised()).await;
    assert_eq!(world.actuator.script().realised.iter().filter(|key| *key == "a").count(), 2);
    assert!(failed_at.elapsed() >= Duration::from_millis(900), "tried again after {:?}, before the backoff", failed_at.elapsed());
}

// Retry times do not lift the failure limit: a provider that keeps naming one gives up there.
#[tokio::test(start_paused = true)]
async fn retry_times_stop_at_the_failure_limit() {
    let mut world = World::open();
    let failing = (0..10).map(|_| Err(failure_until("rate limited", World::now()))).collect();
    world.actuator.script().realise.insert("a".into(), failing);
    world.start();
    world.request("a");
    world.until("a gave up", |world| matches!(world.state("a"), LifecycleState::GaveUp { .. })).await;
    let limit = <EnvironmentKind as flotilla_state_machines::machines::lifecycle::LifecycleKind>::policy().max_failures;
    assert_eq!(world.actuator.script().realised.len() as u32, limit);
}

// While the host's facts report the provider unusable, nothing is tried; the fact turning
// usable is the event that runs the request.
#[tokio::test(start_paused = true)]
async fn an_unusable_provider_waits_for_its_fact() {
    let mut world = World::open();
    world.actuator.script().with_fact.insert("a".into());
    world.record("fact-a");
    world.start();
    world.request("a");
    world.request("b");
    world.until("b realised", |world| world.state("b").realised()).await;
    assert!(world.actuator.script().realised.iter().all(|key| key != "a"), "a waits while its provider is unusable");
    world.record_step("fact-a", Step::Realised { identity: "up".into() });
    world.until("a realised once its provider is usable", |world| world.state("a").realised()).await;
}

// A holder's ending releases what it held, with the identity it was realised under.
#[tokio::test(start_paused = true)]
async fn a_holder_ending_releases_the_resource() {
    let mut world = World::open();
    world.record("holder-a");
    world.start();
    world.request("a");
    world.until("a realised", |world| world.state("a").realised()).await;
    world.record_step("holder-a", Step::Released);
    world.until("a released", |world| world.state("a").gone()).await;
    assert_eq!(world.actuator.script().released, [("a".to_owned(), Some("id-a".to_owned()))]);
}

// A holder's ending waits for the records the resource still serves: the release runs when the
// last of them ends, and not before.
#[tokio::test(start_paused = true)]
async fn a_release_waits_for_what_the_resource_serves() {
    let mut world = World::open();
    world.record("holder-a");
    world.record("served-a");
    world.start();
    world.request("a");
    world.until("a realised", |world| world.state("a").realised()).await;
    world.record_step("holder-a", Step::Released);
    // Another resource realised after the holder ended: the controller has passed a.
    world.request("b");
    world.until("b realised", |world| world.state("b").realised()).await;
    assert!(world.state("a").realised(), "a is held while it serves a live record");
    assert!(world.actuator.script().released.is_empty());
    world.record_step("served-a", Step::Realised { identity: "served".into() });
    world.record_step("served-a", Step::Released);
    world.until("a released once what it serves ended", |world| world.state("a").gone()).await;
    assert_eq!(world.actuator.script().released, [("a".to_owned(), Some("id-a".to_owned()))]);
}

// At start each live resource is observed: a backing already there is adopted, and a realised
// resource whose backing is gone is lost.
#[tokio::test(start_paused = true)]
async fn start_adopts_and_loses_backings() {
    let mut world = World::open();
    world.request("adopted");
    world.request("lost");
    world.environments.step("lost", &Step::Realised { identity: "old".into() }, World::now()).expect("realised before");
    world.actuator.script().present.insert("adopted".into(), "found".into());
    world.start();
    world.until("adopted", |world| world.state("adopted") == LifecycleState::Realised { identity: "found".into() }).await;
    world.until("lost", |world| world.state("lost").gone()).await;
    assert!(world.actuator.script().realised.is_empty(), "nothing is made at start");
}

// An observation of a realised resource that fails is made again on the backoff, with no event:
// a backing gone meanwhile is lost then.
#[tokio::test(start_paused = true)]
async fn a_failed_observation_is_made_again_on_the_backoff() {
    let mut world = World::open();
    world.request("lost");
    world.environments.step("lost", &Step::Realised { identity: "old".into() }, World::now()).expect("realised before");
    world.actuator.script().unobservable.insert("lost".into(), VecDeque::from([Cause::new(CauseCategory::Transient, "unreachable")]));
    world.start();
    world.until("lost", |world| world.state("lost").gone()).await;
    assert!(world.actuator.script().unobservable["lost"].is_empty(), "the failed observation was made");
}

// A release whose teardown keeps failing keeps its record releasing and is tried again on its
// backoff, with no event, until the thing is gone. After a few failures a person is told, once,
// what could not be removed and why, and told no longer once it is gone.
#[tokio::test(start_paused = true)]
async fn a_failing_release_is_tried_until_the_thing_is_gone_and_told_once() {
    let mut world = World::open();
    let failing = (0..3).map(|_| Err(torn("rm: device busy"))).collect();
    world.actuator.script().release.insert("a".into(), failing);
    world.record("holder-a");
    world.start();
    world.request("a");
    world.until("a realised", |world| world.state("a").realised()).await;
    world.record_step("holder-a", Step::Released);
    world.until("a's third try", |world| world.actuator.script().release_tries.len() == 3).await;
    assert!(world.state("a").releasing(), "a failing release keeps its record");
    world.until("a released at its fourth try", |world| world.state("a").gone()).await;
    let LifecycleState::Gone { ending } = world.state("a") else { unreachable!() };
    assert_eq!(ending, flotilla_state_machines::machines::lifecycle::Ending::Released);
    assert_eq!(world.actuator.script().release_tries.len(), 4);
    let about = Subject::convoy("convoy-a");
    let raised = world.told.raised.lock().expect("raised").clone();
    assert_eq!(raised.len(), 1, "told once: {raised:?}");
    assert_eq!(raised[0].0, about);
    assert!(raised[0].1.contains("could not be removed") && raised[0].1.contains("rm: device busy"), "{raised:?}");
    assert_eq!(*world.told.cleared.lock().expect("cleared"), [about]);
}

// A request kept for its release whose try failed (#4703: its provider made a backing, then the
// launch was refused) is not given up: its holder's end releases it with no identity, which tears
// down what the try left. While that teardown fails the record is kept and the teardown is tried
// again on its backoff; a person is told once, and the record ends only once the thing is gone.
#[tokio::test(start_paused = true)]
async fn a_failed_try_kept_for_its_release_ends_only_once_its_teardown_succeeds() {
    let mut world = World::open();
    world.actuator.script().kept.insert("a".into());
    world.actuator.script().realise.insert("a".into(), VecDeque::from([Err(failure("guest platform unknown", false))]));
    let failing = (0..3).map(|_| Err(torn("drydock unreachable"))).collect();
    world.actuator.script().release.insert("a".into(), failing);
    world.record("holder-a");
    world.start();
    world.request("a");
    world.until("a's try failed and was looked at again", |world| failures(&world.state("a")) == Some(1) && world.actuator.settled()).await;
    assert!(world.state("a").live(), "kept, not given up, while its holder lives");
    assert!(world.actuator.script().release_tries.is_empty());

    world.record_step("holder-a", Step::Released);
    world.until("a's third teardown", |world| world.actuator.script().release_tries.len() == 3).await;
    assert!(world.state("a").releasing(), "a failing teardown keeps its record");
    world.until("a released", |world| world.state("a").gone()).await;
    let LifecycleState::Gone { ending } = world.state("a") else { unreachable!() };
    assert_eq!(ending, flotilla_state_machines::machines::lifecycle::Ending::Released);
    assert_eq!(world.actuator.script().released, [("a".to_owned(), None)], "torn down with no identity, after the failures");
    let raised = world.told.raised.lock().expect("raised").clone();
    assert_eq!(raised.len(), 1, "told once: {raised:?}");
    assert!(raised[0].1.contains("could not be removed") && raised[0].1.contains("drydock unreachable"), "{raised:?}");
}

// A person told of a failing release before the controller stopped is told no longer once a
// controller started after it has torn the thing down.
#[tokio::test(start_paused = true)]
async fn a_release_told_before_a_restart_is_withdrawn_once_it_succeeds_after() {
    let mut world = World::open();
    let failing = (0..4).map(|_| Err(torn("rm: device busy"))).collect();
    world.actuator.script().release.insert("a".into(), failing);
    world.record("holder-a");
    world.start();
    world.request("a");
    world.until("a realised", |world| world.state("a").realised()).await;
    world.record_step("holder-a", Step::Released);
    world.until("a's third try", |world| world.actuator.script().release_tries.len() == 3).await;
    world.until("a's fourth try", |world| world.actuator.script().release_tries.len() == 4).await;
    assert_eq!(world.told.raised.lock().expect("raised").len(), 1, "told at its third failure");
    // The controller's end ends the try it was waiting to make.
    world.stop().await;
    assert!(world.state("a").releasing());
    world.start();
    world.until("a released", |world| world.state("a").gone()).await;
    assert_eq!(world.actuator.script().release_tries.len(), 5);
    assert_eq!(*world.told.cleared.lock().expect("cleared"), [Subject::convoy("convoy-a")]);
}

// Releases about one subject tell a person one attention. One that succeeds withdraws it, and
// another still failing tells it again at its next failure, until it too is gone.
#[tokio::test(start_paused = true)]
async fn a_release_still_failing_after_another_about_its_subject_succeeds_is_told_again() {
    let mut world = World::open();
    world.actuator.script().release.insert("a".into(), (0..5).map(|_| Err(torn("rm: device busy"))).collect());
    world.actuator.script().release.insert("b".into(), (0..3).map(|_| Err(torn("rm: no such host"))).collect());
    for key in ["a", "b"] {
        world.actuator.script().convoys.insert(key.into(), "convoy-shared".into());
        world.record(&format!("holder-{key}"));
    }
    world.start();
    world.request("a");
    world.request("b");
    world.until("a and b realised", |world| world.state("a").realised() && world.state("b").realised()).await;
    world.record_step("holder-a", Step::Released);
    let backoff = Duration::from_secs(60);
    world.until_within(backoff, "a told at its third failure", |world| world.actuator.script().release_tries.len() == 4).await;
    assert_eq!(world.told.raised.lock().expect("raised").len(), 1);
    world.record_step("holder-b", Step::Released);
    world.until_within(backoff, "b released at its fourth try", |world| world.state("b").gone()).await;
    let about = Subject::convoy("convoy-shared");
    assert_eq!(*world.told.cleared.lock().expect("cleared"), std::slice::from_ref(&about), "b's release withdrew what a told");
    world.until_within(backoff, "a told again", |world| world.told.raised.lock().expect("raised").len() == 2).await;
    let raised = world.told.raised.lock().expect("raised").clone();
    assert_eq!(raised.len(), 2, "told by a, and by a again, never by b: {raised:?}");
    assert!(raised.iter().all(|(subject, reason)| *subject == about && reason.contains("rm: device busy")), "{raised:?}");
    world.until_within(backoff, "a released", |world| world.state("a").gone()).await;
    assert!(world.told.open.lock().expect("open").is_empty());
}

// Two things of one vessel, whose record is read no longer, are released together: what a person
// was told of them is withdrawn, though neither release saw the other's recorded.
#[tokio::test(start_paused = true)]
async fn releases_that_end_together_withdraw_what_was_told_of_their_vessel() {
    let mut world = World::open();
    let permits = Arc::new(tokio::sync::Semaphore::new(0));
    world.actuator.script().release_gate = Some((Arc::default(), Arc::clone(&permits)));
    world.start();
    for key in ["a", "b"] {
        world.actuator.script().untold.insert(key.into());
        world.record(&format!("holder-{key}"));
        let held = EnvironmentRequest { holder: Some(Holder("vessel:convoy-work".into())), ..environment(key) };
        world.environments.request(key, held, World::now()).expect("request");
    }
    world.until("both realised", |world| world.state("a").realised() && world.state("b").realised()).await;
    for key in ["a", "b"] {
        world.record_step(&format!("holder-{key}"), Step::Released);
    }
    world.until("both releasing", |world| world.state("a").releasing() && world.state("b").releasing()).await;
    // A controller started again takes both to have been told of.
    world.stop().await;
    let about = Subject::Vessel { convoy: "convoy".into(), vessel: "work".into() };
    world.told.open.lock().expect("open").insert(about.clone(), "could not be removed".into());
    world.start();
    permits.add_permits(2);
    world.until("both gone", |world| world.state("a").gone() && world.state("b").gone()).await;
    world.until("the message withdrawn", |world| world.told.open.lock().expect("open").is_empty()).await;
    assert_eq!(*world.told.cleared.lock().expect("cleared"), [about]);
}

// A release that fails fewer times than a person is told after tells no one.
#[tokio::test(start_paused = true)]
async fn a_release_that_soon_succeeds_tells_no_one() {
    let mut world = World::open();
    world.actuator.script().release.insert("a".into(), VecDeque::from([Err(torn("rm: device busy"))]));
    world.record("holder-a");
    world.start();
    world.request("a");
    world.until("a realised", |world| world.state("a").realised()).await;
    world.record_step("holder-a", Step::Released);
    world.until("a released at its second try", |world| world.state("a").gone()).await;
    assert!(world.told.raised.lock().expect("raised").is_empty());
    assert!(world.told.cleared.lock().expect("cleared").is_empty());
}

// A recheck that comes while a try is under way, which that try may not have seen, is made once
// the try has ended: a failed try is tried again then, with no other event.
#[tokio::test(start_paused = true)]
async fn a_recheck_during_a_try_is_made_once_it_ends() {
    let mut world = World::open();
    let (realising, permits) = (Arc::new(Notify::new()), Arc::new(tokio::sync::Semaphore::new(0)));
    world.actuator.script().realise_gate = Some((Arc::clone(&realising), Arc::clone(&permits)));
    world.actuator.script().realise.insert("a".into(), VecDeque::from([Err(failure("its environment is not taken up yet", true))]));
    world.start();
    let reached = realising.notified();
    world.request("a");
    reached.await;
    let looked = world.actuator.script().reads;
    world.rechecks.as_ref().expect("started").send("a".into()).await.expect("send");
    world.until("the recheck taken", |world| world.actuator.script().reads > looked).await;
    permits.add_permits(2);
    world.until("a realised at its second try", |world| world.state("a").realised()).await;
    assert_eq!(world.actuator.script().realised, ["a", "a"]);
}

// A pushed backing fact is recorded: a realised resource whose backing died is lost.
#[tokio::test(start_paused = true)]
async fn a_pushed_absence_loses_the_resource() {
    let mut world = World::open();
    world.start();
    world.request("a");
    world.until("a realised", |world| world.state("a").realised()).await;
    world
        .backing
        .as_ref()
        .expect("started")
        .send(BackingEvent { name: "a".into(), observed: Backing::Absent { reason: None } })
        .await
        .expect("send");
    world.until("a lost", |world| world.state("a").gone()).await;
}

// A backing found absent while the controller releases it is the release's own doing: the
// resource ends released, so what releasing cleans up is cleaned up, not lost (load_driver_smoke's
// sessions left listed under an ended convoy: the probe saw the release's kill first).
#[tokio::test(start_paused = true)]
async fn an_absence_pushed_while_releasing_ends_the_resource_released() {
    let mut world = World::open();
    let (releasing, permits) = (Arc::new(Notify::new()), Arc::new(tokio::sync::Semaphore::new(0)));
    world.actuator.script().release_gate = Some((Arc::clone(&releasing), Arc::clone(&permits)));
    world.record("holder-a");
    world.start();
    world.request("a");
    world.request("b");
    world.until("a and b realised", |world| world.state("a").realised() && world.state("b").realised()).await;

    let reached = releasing.notified();
    world.record_step("holder-a", Step::Released);
    reached.await;
    let backing = world.backing.as_ref().expect("started");
    backing
        .send(BackingEvent { name: "a".into(), observed: Backing::Absent { reason: Some("process exited".into()) } })
        .await
        .expect("send");
    // The controller takes pushed facts in order: once b is lost, a's absence has been read.
    backing.send(BackingEvent { name: "b".into(), observed: Backing::Absent { reason: None } }).await.expect("send");
    world.until("b lost", |world| world.state("b").gone()).await;
    permits.add_permits(1);

    world.until("a ended", |world| world.state("a").gone()).await;
    let LifecycleState::Gone { ending } = world.state("a") else { unreachable!() };
    assert_eq!(ending, flotilla_state_machines::machines::lifecycle::Ending::Released);
    assert_eq!(world.actuator.script().released, [("a".to_owned(), Some("id-a".to_owned()))]);
}

// A release that has started owns the ending, also after a failed try: its backing found absent
// later is what the release expects, not a loss (d13: a release failing after its container was
// gone, then the host's probe reporting the container absent, would end the launch Lost).
#[tokio::test(start_paused = true)]
async fn an_absence_pushed_after_a_failed_release_try_ends_the_resource_released() {
    let mut world = World::open();
    world.actuator.script().release.insert("a".into(), VecDeque::from([Err(torn("container removed; cleanup failed"))]));
    world.record("holder-a");
    world.start();
    world.request("a");
    world.request("b");
    world.until("a and b realised", |world| world.state("a").realised() && world.state("b").realised()).await;

    world.record_step("holder-a", Step::Released);
    world.until("a's release tried and failed", |world| world.actuator.script().release_tries == ["a"]).await;
    assert!(world.state("a").releasing(), "a failed try leaves a releasing");
    let backing = world.backing.as_ref().expect("started");
    backing
        .send(BackingEvent { name: "a".into(), observed: Backing::Absent { reason: Some("container gone".into()) } })
        .await
        .expect("send");

    world.until("a ended", |world| world.state("a").gone()).await;
    let LifecycleState::Gone { ending } = world.state("a") else { unreachable!() };
    assert_eq!(ending, flotilla_state_machines::machines::lifecycle::Ending::Released);
    assert_eq!(world.actuator.script().released, [("a".to_owned(), Some("id-a".to_owned()))]);
}

// A pushed broken backing ends the resource as failed, with the reason the provider gave.
#[tokio::test(start_paused = true)]
async fn a_pushed_failure_ends_the_resource_as_failed() {
    let mut world = World::open();
    world.start();
    world.request("a");
    world.until("a realised", |world| world.state("a").realised()).await;
    let observed = Backing::Failed { reason: "adoption failed".into() };
    world.backing.as_ref().expect("started").send(BackingEvent { name: "a".into(), observed }).await.expect("send");
    world.until("a failed", |world| world.state("a").gone()).await;
    let LifecycleState::Gone { ending } = world.state("a") else { unreachable!() };
    assert_eq!(ending, flotilla_state_machines::machines::lifecycle::Ending::Failed { reason: "adoption failed".into() });
}

impl super::super::LiveLog<EnvironmentKind> for RefusingGiveUp {
    fn live(&self) -> Result<Vec<Arc<Resource<Lifecycle<EnvironmentKind>>>>, flotilla_state_machines::LogError> {
        super::super::LiveLog::<EnvironmentKind>::live(&self.0)
    }
}

/// The store's log, refusing every GiveUp: a failure whose giving up was never written, as when
/// the write failed or the daemon stopped between the two.
struct RefusingGiveUp(StoreLog);

impl flotilla_state_machines::Log<Lifecycle<EnvironmentKind>> for RefusingGiveUp {
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<Lifecycle<EnvironmentKind>>>>, flotilla_state_machines::LogError> {
        self.0.get(name)
    }

    fn newest_launch(
        &self,
        of: &str,
        before: Option<u64>,
    ) -> Result<Option<Arc<Resource<Lifecycle<EnvironmentKind>>>>, flotilla_state_machines::LogError> {
        self.0.newest_launch(of, before)
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<Lifecycle<EnvironmentKind>>>>, flotilla_state_machines::LogError> {
        self.0.resources()
    }

    fn create(
        &self,
        writer: &str,
        at: Timestamp,
        resource: &Resource<Lifecycle<EnvironmentKind>>,
        reads: &[flotilla_state_machines::InputRead],
    ) -> Result<flotilla_state_machines::Version, flotilla_state_machines::LogError> {
        self.0.create(writer, at, resource, reads)
    }

    fn create_resource(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<Lifecycle<EnvironmentKind>>,
        reads: &[flotilla_state_machines::InputRead],
    ) -> Result<Resource<Lifecycle<EnvironmentKind>>, flotilla_state_machines::LogError> {
        self.0.create_resource(writer, at, resource, reads)
    }

    fn edge(
        &self,
        writer: &str,
        previous: &flotilla_state_machines::StoredState<Lifecycle<EnvironmentKind>>,
        next: &Resource<Lifecycle<EnvironmentKind>>,
        event: &flotilla_state_machines::EdgeEventOf<Lifecycle<EnvironmentKind>>,
    ) -> Result<flotilla_state_machines::Version, flotilla_state_machines::LogError> {
        if matches!(next.state(), LifecycleState::GaveUp { .. }) {
            return Err(flotilla_state_machines::LogError::new("the giving up was not written"));
        }
        self.0.edge(writer, previous, next, event)
    }
}

// A final failure whose giving up was not written is given up when the controller next starts,
// without the provider being tried again (#3108; the engine half of the old split-write test).
#[tokio::test(start_paused = true)]
async fn a_failure_whose_giving_up_was_not_written_gives_up_at_start_without_trying_again() {
    let mut world = World::open();
    {
        let store = StoreLog::new(world.service.store());
        let refusing =
            LifecycleHome::new(HOME, flotilla_state_machines::Home::with_log(HOME, RefusingGiveUp(store.clone())).expect("refusing home"));
        refusing.request("a", environment("a"), World::now()).expect("request");
        let failed = Step::Attempted(flotilla_state_machines::Outcome::Failed {
            cause: Cause::new(CauseCategory::Refused, "image refused"),
            retryable: false,
        });
        assert!(refusing.step("a", &failed, World::now()).is_err(), "the giving up is refused");
    }
    // The daemon restarts: its home is read back from the store, the failure recorded and not
    // given up.
    world.environments = Arc::new(LifecycleHome::new(
        HOME,
        flotilla_state_machines::Home::with_log(HOME, StoreLog::new(world.service.store())).expect("environments"),
    ));
    assert_eq!(failures(&world.state("a")), Some(1));
    world.start();
    world
        .until("a gave up", |world| matches!(world.state("a"), LifecycleState::GaveUp { ref cause } if cause.detail == "image refused"))
        .await;
    assert!(world.actuator.script().realised.is_empty(), "the provider is not tried again");
}

/// The environments' records, whose live set cannot be read.
struct Unreadable(super::LifecycleRecords<EnvironmentKind>);

impl super::ControlledRecords<EnvironmentKind> for Unreadable {
    fn code(&self) -> KindCode {
        self.0.code()
    }

    fn home(&self) -> &str {
        self.0.home()
    }

    fn get(&self, name: &str) -> Result<Option<super::Controlled<EnvironmentRequest>>, String> {
        self.0.get(name)
    }

    fn live(&self) -> Result<Vec<String>, String> {
        Err("the store is busy".into())
    }

    fn step(&self, name: &str, step: &Step, at: Timestamp) -> Result<(), crate::engine::EngineError> {
        self.0.step(name, step, at)
    }

    fn finish_launch_request(&self, name: &str, at: Timestamp) -> Result<(), crate::engine::EngineError> {
        self.0.finish_launch_request(name, at)
    }
}

// A start set that cannot be read ends the controller with the error, at once and on no timer:
// going on with none would never retire a resource whose holder ended while it was away.
#[tokio::test(start_paused = true)]
async fn an_unreadable_start_set_ends_the_controller_with_the_error() {
    let world = World::open();
    world.record("holder-a");
    world.request("a");
    world.environments.step("a", &Step::Realised { identity: "id-a".into() }, World::now()).expect("realised before");
    world.record_step("holder-a", Step::Released);
    let records = Unreadable(super::LifecycleRecords(Arc::clone(&world.environments) as Arc<dyn Lifecycles<EnvironmentKind>>));
    let controller = Controller::over(
        Arc::new(records),
        Arc::clone(&world.actuator),
        Arc::new(VirtualClock::new(flotilla_resources::clock::now())),
        Arc::clone(&world.service),
        &DoorChanges::default(),
    )
    .expect("controller");
    let (_backing, receiver) = mpsc::channel(8);
    let ran = tokio::time::timeout(Duration::from_secs(3600), controller.run(receiver)).await.expect("the run ends");
    assert_eq!(
        ran,
        Err(ControllerError::Unreadable {
            kind: <EnvironmentKind as flotilla_state_machines::machines::lifecycle::LifecycleKind>::NAME,
            error: "the store is busy".into()
        })
    );
    assert!(world.actuator.script().released.is_empty(), "nothing is released without its start set");
}

/// The environments' records, whose store takes no step while `full`, and how many it did not take;
/// and which reads none while `unread`.
struct Unwritable {
    records: super::LifecycleRecords<EnvironmentKind>,
    full: std::sync::atomic::AtomicBool,
    untaken: std::sync::atomic::AtomicUsize,
    unread: std::sync::atomic::AtomicBool,
}

impl super::ControlledRecords<EnvironmentKind> for Unwritable {
    fn code(&self) -> KindCode {
        self.records.code()
    }

    fn home(&self) -> &str {
        self.records.home()
    }

    fn get(&self, name: &str) -> Result<Option<super::Controlled<EnvironmentRequest>>, String> {
        if self.unread.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("the store does not read".into());
        }
        self.records.get(name)
    }

    fn live(&self) -> Result<Vec<String>, String> {
        self.records.live()
    }

    fn step(&self, name: &str, step: &Step, at: Timestamp) -> Result<(), crate::engine::EngineError> {
        use std::sync::atomic::Ordering::SeqCst;
        if self.full.load(SeqCst) {
            self.untaken.fetch_add(1, SeqCst);
            return Err(crate::engine::EngineError::Failed("the disk is full".into()));
        }
        self.records.step(name, step, at)
    }

    fn finish_launch_request(&self, name: &str, at: Timestamp) -> Result<(), crate::engine::EngineError> {
        self.records.finish_launch_request(name, at)
    }
}

/// A controller over a store that stops taking writes.
struct Filling {
    world: World,
    records: Arc<Unwritable>,
    backing: mpsc::Sender<BackingEvent>,
    _running: tokio_util::task::AbortOnDropHandle<Result<(), ControllerError>>,
}

impl Filling {
    /// Over `world`, whose store is `full` from the start or takes writes yet.
    fn start(world: World, full: bool) -> Self {
        let records = super::LifecycleRecords(Arc::clone(&world.environments) as Arc<dyn Lifecycles<EnvironmentKind>>);
        let records = Arc::new(Unwritable { records, full: full.into(), untaken: 0.into(), unread: false.into() });
        let controller = Controller::over(
            Arc::clone(&records) as Arc<dyn super::ControlledRecords<EnvironmentKind>>,
            Arc::clone(&world.actuator),
            Arc::new(PausedClock::start()),
            Arc::clone(&world.service),
            &DoorChanges::default(),
        )
        .expect("controller");
        let (backing, receiver) = mpsc::channel(8);
        let _running = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(controller.run(receiver)));
        Self { world, records, backing, _running }
    }

    fn fill(&self) {
        self.records.full.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Leaves the store full for `full`, which costs a write a minute at most once the backoff is
    /// reached, then has it take writes.
    async fn empty_after(&self, full: Duration) {
        use std::sync::atomic::Ordering::SeqCst;
        tokio::time::sleep(full).await;
        let (untaken, minutes) = (self.records.untaken.load(SeqCst), full.as_secs() as usize / 60);
        assert!((1..=minutes + 6).contains(&untaken), "{untaken} writes refused in {minutes} minutes");
        self.records.full.store(false, SeqCst);
    }

    /// Waits for `done`, no longer than the backoff's longest wait.
    async fn until(&self, what: &str, done: impl Fn(&World) -> bool) {
        self.world.until_within(Duration::from_secs(61), what, done).await;
    }
}

/// Longer than [`LOCAL_RETRY_LIMIT`](flotilla_resources::LOCAL_RETRY_LIMIT) tries on their backoff.
const FULL_FOR: Duration = Duration::from_secs(60 * 60);

// Behaviour (#6191): a pushed loss the store did not take is recorded as it was told once the store
// takes writes, however long that is, though observing finds the backing present: an environment's
// observation reads its own record.
#[tokio::test(start_paused = true)]
async fn a_pushed_loss_that_was_not_written_is_kept_until_it_is() {
    let world = World::open();
    world.actuator.script().present.insert("a".into(), "id-a".into());
    world.request("a");
    let filling = Filling::start(world, false);
    filling.until("a realised", |world| world.state("a").realised()).await;
    filling.fill();
    let observed = Backing::Absent { reason: Some("container gone".into()) };
    filling.backing.send(BackingEvent { name: "a".into(), observed }).await.expect("send");
    filling.empty_after(FULL_FOR).await;
    filling.until("a lost", |world| world.state("a").gone()).await;
    let LifecycleState::Gone { ending } = filling.world.state("a") else { unreachable!() };
    assert_eq!(ending, flotilla_state_machines::machines::lifecycle::Ending::Lost);
}

// Behaviour (#6191): a pushed loss is kept as long where the store does not read either.
#[tokio::test(start_paused = true)]
async fn a_pushed_loss_is_kept_while_the_store_does_not_read() {
    let world = World::open();
    world.actuator.script().present.insert("a".into(), "id-a".into());
    world.request("a");
    let filling = Filling::start(world, false);
    filling.until("a realised", |world| world.state("a").realised()).await;
    filling.records.unread.store(true, std::sync::atomic::Ordering::SeqCst);
    let observed = Backing::Absent { reason: Some("container gone".into()) };
    filling.backing.send(BackingEvent { name: "a".into(), observed }).await.expect("send");
    tokio::time::sleep(FULL_FOR).await;
    filling.records.unread.store(false, std::sync::atomic::Ordering::SeqCst);
    filling.until("a lost", |world| world.state("a").gone()).await;
}

// A failure the store did not take keeps the time its provider said to try again at.
#[tokio::test(start_paused = true)]
async fn a_failure_that_was_not_written_waits_for_its_providers_time() {
    let world = World::open();
    let clock = PausedClock::start();
    let mut limited = failure("rate limited", true);
    limited.retry_at = Some(Timestamp::from_datetime(&(clock.now() + FULL_FOR)));
    world.actuator.script().realise.insert("a".into(), VecDeque::from([Err(limited)]));
    world.request("a");
    let filling = Filling::start(world, true);
    tokio::time::sleep(FULL_FOR - Duration::from_secs(1)).await;
    assert_eq!(filling.world.actuator.script().realised.len(), 1, "not asked before its time");
    filling.records.full.store(false, std::sync::atomic::Ordering::SeqCst);
    filling.until("a realised", |world| world.state("a").realised()).await;
}

// Behaviour (#6191): a try's success the store did not take is not tried again at once, over and
// over, and is recorded once the store takes writes; so is one after a failure that was recorded.
#[tokio::test(start_paused = true)]
async fn a_realisation_that_was_not_written_is_made_again_on_the_backoff() {
    let world = World::open();
    world.request("a");
    let filling = Filling::start(world, true);
    filling.empty_after(FULL_FOR).await;
    filling.until("a realised", |world| world.state("a").realised()).await;
}

// Behaviour (#6191): a failure the store did not take is tried again on the backoff, not at once.
#[tokio::test(start_paused = true)]
async fn a_failure_that_was_not_written_is_tried_again_on_the_backoff() {
    let world = World::open();
    world.actuator.script().realise.insert("a".into(), (0..1000).map(|_| Err(failure("refused", false))).collect());
    world.request("a");
    let filling = Filling::start(world, true);
    filling.empty_after(FULL_FOR).await;
    filling.until("a gave up", |world| matches!(world.state("a"), LifecycleState::GaveUp { .. })).await;
}

// Behaviour (#6191): a holder's end, told once, whose release the store did not take is released once
// it does.
#[tokio::test(start_paused = true)]
async fn a_release_whose_decision_was_not_written_is_decided_again() {
    let world = World::open();
    world.record("holder-a");
    world.request("a");
    let filling = Filling::start(world, false);
    filling.until("a realised", |world| world.state("a").realised()).await;
    filling.fill();
    filling.world.record_step("holder-a", Step::Released);
    filling.empty_after(FULL_FOR).await;
    filling.until("a released", |world| world.state("a").gone()).await;
    assert_eq!(filling.world.actuator.script().released.len(), 1);
}

// Behaviour (#6191): a teardown done whose end the store did not take is done again on the backoff, and
// its end recorded once the store takes writes.
#[tokio::test(start_paused = true)]
async fn a_release_whose_end_was_not_written_ends_once_it_is() {
    let world = World::open();
    let (releasing, permits) = (Arc::new(Notify::new()), Arc::new(tokio::sync::Semaphore::new(0)));
    world.actuator.script().release_gate = Some((Arc::clone(&releasing), Arc::clone(&permits)));
    world.record("holder-a");
    world.request("a");
    let filling = Filling::start(world, false);
    filling.until("a realised", |world| world.state("a").realised()).await;
    filling.world.record_step("holder-a", Step::Released);
    releasing.notified().await;
    filling.fill();
    permits.add_permits(1000);
    filling.empty_after(FULL_FOR).await;
    filling.until("a released", |world| world.state("a").gone()).await;
}

/// A try that waits on record `awaited`, such as a request another role has not answered.
fn awaiting(awaited: &str) -> ProviderFailure {
    ProviderFailure::awaiting(Cause::new(CauseCategory::Transient, format!("waiting on {awaited}")), record(awaited))
}

// #4800: a try that waits on a record counts none and records what it waits on, so the resource
// says so; its own commit does not try it again, and neither does time: the record's commit does.
#[tokio::test(start_paused = true)]
async fn a_try_waiting_on_a_record_says_so_and_is_tried_again_at_its_commit() {
    let mut world = World::open();
    world.actuator.script().realise.insert("a".into(), VecDeque::from([Err(awaiting("answer-a"))]));
    world.start();
    world.request("a");
    world
        .until("a says what it waits on", |world| {
            matches!(world.state("a"), LifecycleState::Requested { failures: 0, last_failure: Some(last) } if last.cause.detail.contains("answer-a"))
        })
        .await;
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    world.request("b");
    world.until("b realised", |world| world.state("b").realised()).await;
    assert_eq!(world.actuator.script().realised.iter().filter(|key| *key == "a").count(), 1, "a waits, untried, an hour on");

    world.record("answer-a");
    world.until("a realised once its record changed", |world| world.state("a").realised()).await;
    assert_eq!(world.actuator.script().realised.iter().filter(|key| *key == "a").count(), 2);
}

// #4800: a record that changes while the try waiting on it is still out is not missed: the try
// that lands after it is made again at once.
#[tokio::test(start_paused = true)]
async fn a_record_changed_while_its_waiting_try_was_out_tries_it_again_at_once() {
    let mut world = World::open();
    let (realising, permits) = (Arc::new(Notify::new()), Arc::new(tokio::sync::Semaphore::new(0)));
    world.actuator.script().realise_gate = Some((Arc::clone(&realising), Arc::clone(&permits)));
    world.actuator.script().realise.insert("a".into(), VecDeque::from([Err(awaiting("answer-a"))]));
    let tried = realising.notified();
    world.start();
    world.request("a");
    tried.await;
    // Answered while the try that will wait on it is out.
    world.record("answer-a");
    permits.add_permits(2);
    world.until("a realised", |world| world.state("a").realised()).await;
    assert_eq!(world.actuator.script().realised.iter().filter(|key| *key == "a").count(), 2);
}
