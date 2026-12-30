//! The archive shipper against an in-process S3 stand-in (#3939), on paused time.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use flotilla_engine_store::store::{Store, StoreHandle};
use flotilla_engine_store::{archive::BUNDLE_MEDIA_TYPE, MessageLog};
use flotilla_resources::{Clock, HostCondition};
use flotilla_schema::{Address, Kind, KindCode, Timestamp};
use flotilla_state_machines::{
    machines::message::{
        DropMessage, DropReason, Expectation, InboxBinding, MemoryMessageWorld, Message, MessageBody, MessageSpec, Relation,
    },
    Home, Ref, Resource,
};

use super::{read_by_name, ArchiveShipper, ArchiveTarget, ALERT_AFTER, ARCHIVE_CONDITION, EXPUNGE_GRACE, RETRY_LIMIT};
use crate::blobs::s3_stand_in::{Behaviour, S3StandIn, SECRET_KEY};

const HOME: &str = "alpha";
/// A step between the passes these tests drive by hand.
const STEP: Duration = Duration::from_secs(10 * 60);

fn inbox() -> Address {
    "project:fleet/role:infra".parse().expect("inbox")
}

struct Harness {
    store: Arc<StoreHandle>,
    s3: Arc<S3StandIn>,
    targets: Vec<Arc<dyn ArchiveTarget>>,
    clock: Arc<dyn Clock>,
    shipper: ArchiveShipper,
    conditions: Arc<Mutex<Vec<Option<HostCondition>>>>,
    name: String,
}

impl Harness {
    /// A decided store at `alpha` holding one standing-inbox message, dropped now.
    fn new() -> Self {
        Self::with_neighbours(&[])
    }

    /// As [`Harness::new`], with more messages dropped at the same time beside it.
    fn with_neighbours(neighbours: &[&str]) -> Self {
        let registry = crate::runtime::decided_registry().expect("registry");
        let store = Arc::new(StoreHandle::new(Store::in_memory(HOME, registry).expect("store")));
        let clock: Arc<dyn Clock> = Arc::new(flotilla_store_testkit::PausedClock::start());
        let now = Timestamp::from_datetime(&clock.now());
        let name = Address::message(&inbox(), "notice").expect("address").as_str().to_owned();
        let messages = Home::<Message, MessageLog>::with_log(HOME, MessageLog::new(Arc::clone(&store))).expect("home");
        let mut world = MemoryMessageWorld::default();
        world.binding.put(&Ref::new(inbox().as_str()), InboxBinding::Unbound { since: Timestamp(0) });
        let spec = MessageSpec {
            expectation: Expectation::Nothing,
            unbound_after: 0,
            ..MessageSpec::new(
                "project:fleet/role:turn-rules".parse().expect("sender"),
                inbox(),
                Relation::System,
                MessageBody::text("a standing-inbox notice").expect("body"),
            )
        };
        for id in std::iter::once("notice").chain(neighbours.iter().copied()) {
            let message = Address::message(&inbox(), id).expect("address").as_str().to_owned();
            messages.create(&message, spec.clone(), &world, now).expect("create");
            messages.apply(&message, DropMessage { reason: DropReason::Undeliverable }, &world, now).expect("drop");
        }
        let s3 = S3StandIn::new();
        let client = s3.store(SECRET_KEY);
        let targets: Vec<Arc<dyn ArchiveTarget>> = vec![Arc::new(client)];
        let conditions = Arc::new(Mutex::new(Vec::new()));
        let reported = Arc::clone(&conditions);
        let shipper = ArchiveShipper::new(
            Arc::clone(&store),
            super::archive_kinds(),
            targets.clone(),
            Arc::clone(&clock),
            Arc::new(move |condition| reported.lock().unwrap().push(condition)),
        );
        Self { store, s3, targets, clock, shipper, conditions, name }
    }

    fn stored(&self) -> (bool, bool) {
        let mut store = self.store.lock().unwrap();
        let mut read = store.read().unwrap();
        match read.resolve(Resource::<Message>::CODE, &self.name, HOME).unwrap() {
            None => (false, false),
            Some(id) => (true, read.load_snapshot(id).unwrap().is_some()),
        }
    }

    fn condition(&self) -> Option<HostCondition> {
        self.conditions.lock().unwrap().last().cloned().expect("every pass reports")
    }

    /// Runs a shipper over this store, woken only by the returned notifier and its deadlines.
    fn run(&self) -> (Arc<tokio::sync::Notify>, tokio::task::JoinHandle<()>) {
        let reported = Arc::clone(&self.conditions);
        let shipper = ArchiveShipper::new(
            Arc::clone(&self.store),
            super::archive_kinds(),
            self.targets.clone(),
            Arc::clone(&self.clock),
            Arc::new(move |condition| reported.lock().unwrap().push(condition)),
        );
        let wake = Arc::new(tokio::sync::Notify::new());
        (Arc::clone(&wake), tokio::spawn(shipper.run_woken(wake)))
    }

    /// Lets the running shipper settle: its passes take blocking reads, which hold paused time.
    async fn settle(&self) {
        for _ in 0..50 {
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    async fn after(&mut self, wait: Duration) -> super::PassReport {
        tokio::time::advance(wait).await;
        self.shipper.pass().await.expect("pass")
    }
}

// Behaviour: the archive's blocking work counts for the operation its pass runs in.
#[tokio::test]
async fn the_archives_blocking_work_keeps_its_name() {
    use flotilla_schema::reads::{attributed, caller, current_name};
    let harness = Harness::new();
    let name = attributed(caller("archive shipper"), harness.shipper.blocking(|_, _| Ok(current_name()))).await;
    assert_eq!(name.as_deref(), Ok("archive shipper"));
}

fn message_code() -> KindCode {
    Resource::<Message>::CODE
}

// Behaviour (#3939, done-when): a message seven days past its drop is bundled, uploaded under its
// identity's key, confirmed, deleted, then expunged a pass later, and then read by name from its
// bundle. Nothing ships before the week is up.
#[tokio::test(start_paused = true)]
async fn an_ended_message_is_shipped_expunged_and_read_back_by_name() {
    let mut harness = Harness::new();
    let early = harness.after(Duration::from_secs(7 * 24 * 60 * 60) - STEP).await;
    assert!(early.shipped.is_empty() && harness.s3.keys().is_empty(), "nothing ships before a week");
    assert_eq!(harness.stored(), (true, true));

    let shipped = harness.after(STEP).await;
    assert_eq!(shipped.shipped.iter().map(|identity| identity.name.as_str()).collect::<Vec<_>>(), [harness.name.as_str()]);
    let key = format!("archive/{HOME}/{}/{}", message_code(), harness.name.replace(':', "%3A").replace('/', "%2F"));
    // S3 names the object by the key's decoded form.
    let object = format!("archive/{HOME}/{}/{}", message_code(), harness.name);
    assert_eq!(harness.s3.keys(), std::slice::from_ref(&object));
    assert_eq!(harness.s3.media_type(&object).as_deref(), Some(BUNDLE_MEDIA_TYPE));
    assert_eq!(harness.stored(), (true, false), "deleted, its identity kept until the expunge");
    assert_eq!(harness.condition(), None);

    let expunged = harness.after(EXPUNGE_GRACE).await;
    assert_eq!(expunged.expunged.len(), 1);
    assert_eq!(harness.stored(), (false, false), "expunged");

    let registry = crate::runtime::decided_registry().expect("registry");
    let view = read_by_name(&harness.targets, &registry, "message", &harness.name, HOME).await.expect("read").expect("archived");
    assert_eq!(
        (view["kind"].as_str(), view["name"].as_str(), view["key"].as_str()),
        (Some("Message"), Some(harness.name.as_str()), Some(key.as_str()))
    );
    let entries: Vec<_> = view["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| (entry["cause"].as_str().unwrap_or_default().to_owned(), entry["to"].as_str().map(str::to_owned)))
        .collect();
    assert_eq!(entries, [("create".to_owned(), None), ("edge".to_owned(), Some("Dropped".to_owned()))]);
    assert_eq!(view["tables"]["message"][0]["state"], "Dropped", "the end state, named: {view}");
    assert!(
        read_by_name(&harness.targets, &registry, "Message", "never-archived", HOME).await.expect("read").is_none(),
        "an unknown name has no bundle"
    );
}

// Behaviour (#3939, done-when): a refused upload, and one the store answers but does not keep,
// both leave the message in place and retry each pass. A bundle still unshipped a day past due
// raises the `Archive` condition with the failure, and the next confirmed upload clears it.
#[tokio::test(start_paused = true)]
async fn failed_uploads_keep_the_resource_and_a_stuck_bundle_alerts_infra() {
    let mut harness = Harness::with_neighbours(&["neighbour"]);
    harness.s3.set(Behaviour::RefusePuts);
    let refused = harness.after(Duration::from_secs(7 * 24 * 60 * 60)).await;
    assert_eq!((refused.failed.len(), refused.deferred.len()), (1, 1), "a refusing store is asked once per pass");
    assert_eq!(harness.s3.puts(), 1);
    assert!(refused.failed[0].1.contains("503"), "{:?}", refused.failed);
    assert_eq!(harness.stored(), (true, true), "a failed upload leaves the resource in place");
    assert_eq!(harness.condition(), None, "not yet a day past due");

    harness.s3.set(Behaviour::LosePuts);
    let lost = harness.after(STEP).await;
    assert!(lost.failed[0].1.contains("does not hold the uploaded bundle"), "{:?}", lost.failed);
    assert_eq!(harness.stored(), (true, true), "an unconfirmed upload leaves the resource in place");

    let stuck = harness.after(ALERT_AFTER).await;
    assert_eq!(stuck.overdue, 2);
    let condition = harness.condition().expect("the stuck bundle raises the condition");
    assert_eq!(condition.condition_type, ARCHIVE_CONDITION);
    assert!(!condition.blocks_readiness, "the alert does not take the host out of service");
    assert!(
        condition.message.starts_with("2 ended") && condition.message.contains("message:") && condition.message.contains("does not hold"),
        "{}",
        condition.message
    );

    harness.s3.set(Behaviour::Healthy);
    let recovered = harness.after(STEP).await;
    assert_eq!(recovered.shipped.len(), 2);
    assert_eq!(harness.condition(), None, "shipped bundles clear the alert");
    assert_eq!(harness.after(EXPUNGE_GRACE).await.expunged.len(), 2);
    assert_eq!(harness.stored(), (false, false));
}

// Behaviour (#3108): the running shipper wakes at each time work falls due, with no timer and no
// commit: it ships a week after the end, not a second before, and expunges the grace after.
#[tokio::test(start_paused = true)]
async fn the_running_shipper_wakes_when_work_falls_due() {
    let harness = Harness::new();
    let (_wake, task) = harness.run();
    harness.settle().await;
    tokio::time::advance(Duration::from_secs(7 * 24 * 60 * 60) - Duration::from_secs(1)).await;
    harness.settle().await;
    assert!(harness.s3.keys().is_empty(), "nothing ships before a week");
    tokio::time::advance(Duration::from_secs(1)).await;
    harness.settle().await;
    assert_eq!(harness.s3.keys().len(), 1);
    assert_eq!(harness.stored(), (true, false), "shipped and deleted at the week's end");
    tokio::time::advance(EXPUNGE_GRACE).await;
    harness.settle().await;
    assert_eq!(harness.stored(), (false, false), "expunged at the grace's end");
    task.abort();
}

// Behaviour (#3108): a pass that leaves due work undone is retried at a backoff a finite number of
// times, then only at the next commit.
#[tokio::test(start_paused = true)]
async fn failed_passes_retry_a_finite_number_of_times_then_wait_for_a_commit() {
    let harness = Harness::new();
    harness.s3.set(Behaviour::RefusePuts);
    tokio::time::advance(Duration::from_secs(7 * 24 * 60 * 60)).await;
    let (wake, task) = harness.run();
    // Far longer than every backoff together, short of the day-overdue alert's wake.
    for _ in 0..(20 * 6) {
        tokio::time::advance(STEP).await;
        harness.settle().await;
    }
    let puts = harness.s3.puts();
    assert_eq!(puts, 1 + RETRY_LIMIT as usize, "the first pass and each retry ask the store once");
    wake.notify_one();
    harness.settle().await;
    assert_eq!(harness.s3.puts(), puts + 1, "a commit tries again");
    task.abort();
}

// Every machine the decided store holds archives once it ends. A plain kind (#3824 layer 0)
// declares no edges and never ends: it is deleted, not archived.
#[test]
fn every_decided_kind_archives() {
    let decided: Vec<_> =
        crate::runtime::decided_registry().expect("registry").iter().filter(|set| !set.edges.is_empty()).map(|set| set.code).collect();
    let mut archived: Vec<_> = super::archive_kinds().codes().collect();
    archived.sort();
    let mut decided = decided;
    decided.sort();
    assert_eq!(archived, decided);
}

// The stand-in refuses what S3 refuses, so the shipper's requests are checked, not just answered.
#[tokio::test]
async fn the_stand_in_refuses_a_request_signed_with_another_secret() {
    let s3 = S3StandIn::new();
    let client = s3.store("another-secret");
    let error = client.put_named("archive/alpha/ms/x", b"bundle", BUNDLE_MEDIA_TYPE).await.expect_err("refused");
    assert!(error.contains("403"), "{error}");
    assert!(s3.keys().is_empty());
}

/// A crew's launches on a decided store at [`HOME`]: its terminal sessions and its feeders, each
/// realised with its facts as their controllers realise them.
struct Crew {
    store: Arc<StoreHandle>,
    terminals: flotilla_provisioning_testkit::terminals::TerminalsFixture,
    processes: Arc<dyn flotilla_provisioning::engine::Lifecycles<flotilla_provisioning::stored::process::ProcessKind>>,
    process_facts: flotilla_provisioning::engine::launch_log::StagedFacts<flotilla_provisioning::stored::process_facts::ProcessLaunchFacts>,
    targets: Vec<Arc<dyn ArchiveTarget>>,
}

impl Crew {
    fn new() -> Self {
        use flotilla_engine_store::StoreLog;
        use flotilla_provisioning::engine::{launch_log::LaunchLog, LifecycleHome};
        let registry = crate::runtime::decided_registry().expect("registry");
        let store = Arc::new(StoreHandle::new(Store::in_memory(HOME, registry).expect("store")));
        let terminals = flotilla_provisioning_testkit::terminals::TerminalsFixture::over(HOME, Arc::clone(&store));
        let process_facts = flotilla_provisioning::engine::launch_log::StagedFacts::default();
        let log = StoreLog::new(Arc::clone(&store));
        let processes = Arc::new(LifecycleHome::new(
            HOME,
            Home::with_log(log.home(), LaunchLog::new(log.clone(), process_facts.clone())).expect("processes"),
        ));
        let s3 = S3StandIn::new();
        let targets: Vec<Arc<dyn ArchiveTarget>> = vec![Arc::new(s3.store(SECRET_KEY))];
        Self { store, terminals, processes, process_facts, targets }
    }

    /// A shipper over the crew's store archiving `kinds`.
    fn shipper(&self, kinds: flotilla_engine_store::archive::ArchiveKinds) -> ArchiveShipper {
        let clock: Arc<dyn Clock> = Arc::new(flotilla_store_testkit::PausedClock::start());
        ArchiveShipper::new(Arc::clone(&self.store), kinds, self.targets.clone(), clock, Arc::new(|_| {}))
    }

    /// The agent terminal session of `role`, realised with its facts; released when `end`.
    fn terminal(&self, role: &str, end: bool) -> String {
        let launch = self.terminals.request(&flotilla_provisioning_testkit::terminals::TerminalsFixture::agent("work", role, "env"));
        self.terminals.ready(&launch, &format!("cleat-{role}"), &flotilla_resources::terminal_records::TerminalLaunchFacts::default());
        if end {
            self.terminals.release(&launch);
        }
        launch
    }

    /// The feeder of `role`, realised with its facts; released when `end`.
    fn feeder(&self, role: &str, end: bool) -> String {
        use flotilla_provisioning::{
            engine::Step,
            stored::{
                process::{ProcessKindTag, ProcessRequest},
                process_facts::ProcessLaunchFacts,
                terminal_facts::AgentLaunch,
                Holder,
            },
        };
        let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
        let request = ProcessRequest {
            launch_of: format!("feeder-work-{role}").into(),
            launch: 0,
            kind: ProcessKindTag::Feeder,
            environment: flotilla_schema::Ref::new("env", HOME),
            holder: Holder::vessel("work"),
            cwd: "/workspace".into(),
            agent_session: None,
            harness: "claude-code".into(),
            model: None,
            shape: "sdk".into(),
            effort: None,
            brief: flotilla_schema::Frozen::new(flotilla_resources::TerminalBrief {
                path: "CLAUDE.md".into(),
                content: "the brief".into(),
                artifact_digest: None,
                copies: Vec::new(),
            })
            .expect("freeze"),
        };
        let launch = self.processes.request(&format!("feeder-work-{role}"), request, now).expect("request").name().to_owned();
        let agent = AgentLaunch { adapter: "claude-code".into(), model: None, stance: "trusted".into(), home: None, version: None };
        self.process_facts.stage(&launch, ProcessLaunchFacts { agent });
        self.processes.step(&launch, &Step::Realised { identity: format!("feeder-{role}") }, now).expect("realised");
        if end {
            self.processes.step(&launch, &Step::Released, now).expect("released");
        }
        launch
    }

    /// Whether the store holds a live row of `kind` named `name` here.
    fn holds(&self, kind: KindCode, name: &str) -> bool {
        let mut store = self.store.lock().unwrap();
        let mut read = store.read().unwrap();
        read.resolve(kind, name, HOME).unwrap().is_some_and(|id| read.load_snapshot(id).unwrap().is_some())
    }

    /// Whether the store still knows `kind`'s `name` here at all, deleted or not.
    fn knows(&self, kind: KindCode, name: &str) -> bool {
        let mut store = self.store.lock().unwrap();
        let known = store.read().unwrap().resolve(kind, name, HOME).unwrap().is_some();
        known
    }

    /// The bundle of `kind`'s `name` in the object store.
    async fn bundle(&self, kind: KindCode, name: &str) -> Option<flotilla_engine_store::archive::Bundle> {
        let identity = flotilla_schema::Identity { kind, name: name.to_owned(), home: HOME.to_owned() };
        super::read_archived(&self.targets, &identity).await.expect("read")
    }
}

const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);

fn terminal_codes() -> (KindCode, KindCode) {
    use flotilla_provisioning::stored::{terminal_facts::TerminalLaunchFacts, terminal_session::TerminalSession};
    (Resource::<TerminalSession>::CODE, TerminalLaunchFacts::CODE)
}

fn process_codes() -> (KindCode, KindCode) {
    use flotilla_provisioning::stored::{process::Process, process_facts::ProcessLaunchFacts};
    (Resource::<Process>::CODE, ProcessLaunchFacts::CODE)
}

// Behaviour (#5055): a crew's ended terminal session and feeder ship a week after they end, each
// with its launch's facts bundled beside it; once shipped, launch and facts are deleted together
// and expunged together, and the facts read back from their own bundle.
#[tokio::test(start_paused = true)]
async fn a_crews_ended_launches_ship_with_their_facts() {
    let crew = Crew::new();
    let terminal = crew.terminal("coder", true);
    let feeder = crew.feeder("coder", true);
    let mut shipper = crew.shipper(super::archive_kinds());
    let ((session, terminal_facts), (process, process_facts)) = (terminal_codes(), process_codes());
    assert!(crew.holds(terminal_facts, &terminal) && crew.holds(process_facts, &feeder));

    tokio::time::advance(WEEK + STEP).await;
    let shipped = shipper.pass().await.expect("pass");
    let mut names: Vec<_> = shipped.shipped.iter().map(|identity| identity.name.clone()).collect();
    names.sort();
    assert_eq!(names, [feeder.clone(), terminal.clone()]);
    assert!(!crew.holds(terminal_facts, &terminal) && !crew.holds(process_facts, &feeder), "deleted with their launches");
    for (kind, name) in [(session, &terminal), (terminal_facts, &terminal), (process, &feeder), (process_facts, &feeder)] {
        let bundle = crew.bundle(kind, name).await.unwrap_or_else(|| panic!("{kind}/{name} has a bundle"));
        assert_eq!(bundle.identity().kind, kind);
    }

    tokio::time::advance(EXPUNGE_GRACE).await;
    let expunged = shipper.pass().await.expect("pass");
    assert_eq!(expunged.expunged.len(), 2, "the two launches, each with its facts: {expunged:?}");
    for (kind, name) in [(session, &terminal), (terminal_facts, &terminal), (process, &feeder), (process_facts, &feeder)] {
        assert!(!crew.knows(kind, name), "{kind}/{name} expunged");
    }
}

// Behaviour (#5055): a store whose launches an older archive shipped without their facts loses
// those orphaned facts, each bundled under its own name. Facts of a live launch stay, and so do
// facts whose launch has not reached this store.
#[tokio::test(start_paused = true)]
async fn orphaned_facts_are_shipped_and_live_or_unarrived_launches_keep_theirs() {
    use flotilla_engine_store::archive::ArchiveKinds;
    use flotilla_provisioning::stored::{process::Process, terminal_session::TerminalSession};
    let crew = Crew::new();
    let ended = crew.terminal("coder", true);
    let ended_feeder = crew.feeder("coder", true);
    let live = crew.terminal("reviewer", false);
    let live_feeder = crew.feeder("reviewer", false);
    let ((_, terminal_facts), (_, process_facts)) = (terminal_codes(), process_codes());
    // Facts whose launch is still on its way: written here before the launch is.
    {
        let mut store = crew.store.lock().unwrap();
        let mut write = store.write().unwrap();
        let change = write
            .open_change(&flotilla_schema::NewChange::new("test", Timestamp::from_datetime(&flotilla_resources::clock::now())))
            .unwrap();
        write
            .insert(
                "terminal-work-pending#99",
                &flotilla_provisioning::stored::terminal_facts::TerminalLaunchFacts { endpoint: None, agent: None, build_jobs: None },
                change,
            )
            .unwrap();
        write.commit().unwrap();
    }

    // The archive as it was before #5055: the launches alone.
    let mut older = crew.shipper(ArchiveKinds::new().with::<TerminalSession>().with::<Process>());
    tokio::time::advance(WEEK + STEP).await;
    assert_eq!(older.pass().await.expect("pass").shipped.len(), 2);
    tokio::time::advance(EXPUNGE_GRACE).await;
    assert_eq!(older.pass().await.expect("pass").expunged.len(), 2);
    assert!(crew.holds(terminal_facts, &ended) && crew.holds(process_facts, &ended_feeder), "left behind");

    let mut shipper = crew.shipper(super::archive_kinds());
    let shipped = shipper.pass().await.expect("pass");
    let mut orphans: Vec<_> = shipped.shipped.iter().map(|identity| (identity.kind, identity.name.clone())).collect();
    orphans.sort();
    let mut expected = vec![(terminal_facts, ended.clone()), (process_facts, ended_feeder.clone())];
    expected.sort();
    assert_eq!(orphans, expected, "only the orphans ship");
    assert!(crew.bundle(terminal_facts, &ended).await.is_some() && crew.bundle(process_facts, &ended_feeder).await.is_some());
    tokio::time::advance(EXPUNGE_GRACE).await;
    assert_eq!(shipper.pass().await.expect("pass").expunged.len(), 2);
    assert!(!crew.knows(terminal_facts, &ended) && !crew.knows(process_facts, &ended_feeder), "expunged");
    assert!(crew.holds(terminal_facts, &live) && crew.holds(process_facts, &live_feeder), "a live launch keeps its facts");
    assert!(crew.holds(terminal_facts, "terminal-work-pending#99"), "facts whose launch has not arrived stay");
}
