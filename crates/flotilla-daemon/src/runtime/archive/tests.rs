//! The archive shipper against an in-process S3 stand-in (#3939), on paused time.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use flotilla_engine_store::{archive::BUNDLE_MEDIA_TYPE, MessageLog};
use flotilla_resources::{Clock, HostCondition};
use flotilla_schema::{Address, Kind, KindCode, Timestamp};
use flotilla_schema_sqlite::{Store, StoreHandle};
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
        let store = Arc::new(StoreHandle::new(
            Store::open(rusqlite::Connection::open_in_memory().expect("SQLite"), HOME, registry).expect("store"),
        ));
        let clock: Arc<dyn Clock> = Arc::new(flotilla_store_testkit::PausedClock::start());
        let now = Timestamp::from_datetime(&clock.now());
        let name = Address::message(&inbox(), "notice").expect("address").as_str().to_owned();
        let mut messages = Home::<Message, MessageLog>::with_log(HOME, MessageLog::new(Arc::clone(&store))).expect("home");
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
    assert!(view["tables"]["message"][0]["state"].is_string(), "the end state's row: {view}");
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
