//! A crew's harness home comes back wherever it is launched (#4960): a roll relaunches a standing
//! role's crew on another vessel, whose home starts empty and shares no storage with the last. Its
//! harness resumes a thread only from a transcript in its home, and starts each session with the
//! memory it finds there.

use std::sync::Arc;

use flotilla_agent_connector::{StreamKey, ThreadId};
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FEEDER_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{agent_choice::FEARNOUGHT_NEED, table::Row};
use flotilla_resources::{FulfilmentGrant, FulfilmentKind, RepositorySpec};
use flotilla_session_log_shipper::Generation;
use object_store::{memory::InMemory, ObjectStore};

use crate::{
    logged,
    session_logs::shipped_log,
    standing_rolls::{Standing, FEEDER},
    text,
};

/// One launch of the crew.
struct Launched {
    name: String,
    thread: String,
}

/// A standing role whose crew's first launch runs on a container vessel.
struct Role(Standing);

impl Role {
    async fn start() -> (Self, Launched) {
        Self::shipping_to(Arc::new(InMemory::new())).await
    }

    /// The role, its crew's session logs shipped to `store`.
    async fn shipping_to(store: Arc<InMemory>) -> (Self, Launched) {
        let fleet = TestDaemon::builder().session_logs_in(store).start().await;
        let mut cloud = catalog::cloud_fulfilment_kind();
        cloud.grants.insert(FulfilmentGrant(FEARNOUGHT_NEED.to_owned()));
        fleet.apply::<FulfilmentKind>(DUMMY_CLOUD_FULFILMENT_KIND, cloud).await;
        let standing = Standing::over(fleet, DUMMY_FEEDER_FULFILMENT_KIND.to_owned()).await;
        standing.declare(vec![standing.repository.key()], FEEDER).await;
        standing.active_convoy().await;
        let (name, thread) = standing.identified_launch(&[]).await;
        (Self(standing), Launched { name, thread })
    }

    /// Rolls the role, declared anew as `self.0` now has it and on `repositories`: its crew's next
    /// launch, on a vessel of its own.
    async fn rolled(&self, repositories: &[&RepositorySpec], earlier: &[&Launched]) -> Launched {
        let vessels = self.0.fleet.counts().environments_provisioned;
        self.0.declare(repositories.iter().map(|repository| repository.key()).collect(), FEEDER).await;
        self.0.roll().await;
        let earlier: Vec<String> = earlier.iter().map(|launch| launch.name.clone()).collect();
        let (name, thread) = self.0.identified_launch(&earlier).await;
        assert_eq!(self.0.fleet.counts().environments_provisioned, vessels + 1, "{name} runs on another vessel");
        Launched { name, thread }
    }

    /// Moves the role to `kind`'s vendor.
    async fn moved_to(&mut self, kind: &str, earlier: &[&Launched]) -> Launched {
        self.0.kind = kind.to_owned();
        self.rolled(&[&self.0.repository], earlier).await
    }
}

/// The memory the session of `generation` started with.
fn remembered(generation: &Generation) -> Option<String> {
    let line = generation.bytes.split(|byte| *byte == b'\n').next().expect("a line");
    let start: serde_json::Value = serde_json::from_slice(line).expect("a JSON line");
    assert_eq!(start["type"], "session-start", "{start}");
    start["memory"].as_str().map(str::to_owned)
}

// Behaviour (#4960, #5141): a crew relaunched on another vendor's vessel, from a container to a
// cloud sandbox and back, resumes its thread each time, from the transcript its last launch shipped.
#[tokio::test(start_paused = true)]
async fn a_crew_relaunched_on_another_vendors_vessel_resumes_its_thread() {
    let (mut role, first) = Role::start().await;
    let second = role.moved_to(DUMMY_CLOUD_FULFILMENT_KIND, &[&first]).await;
    assert_eq!(second.thread, first.thread, "{} continues the thread of {}", second.name, first.name);
    let third = role.moved_to(DUMMY_FEEDER_FULFILMENT_KIND, &[&first, &second]).await;
    assert_eq!(third.thread, first.thread, "{} continues the thread of {}", third.name, second.name);
}

// Behaviour (#5141): a crew whose launch recorded no harness version ships its log from the start once
// its vessel says it, whether to a daemon started since or to one its vessel did not answer before. Its
// next launch, on another vendor's vessel, resumes its thread from there.
#[tokio::test(start_paused = true)]
async fn a_running_crew_whose_launch_recorded_no_version_ships_and_is_resumed() {
    for restarted in [true, false] {
        ships_once_its_vessel_answers(restarted).await;
    }
}

async fn ships_once_its_vessel_answers(restarted: bool) {
    let (mut role, first) = Role::start().await;
    role.0.kind = DUMMY_CLOUD_FULFILMENT_KIND.to_owned();
    let before: Vec<String> = environments(&role).await;
    role.0.declare(vec![role.0.repository.key()], FEEDER).await;
    role.0.roll().await;
    let made = |row: &Row| text(row, "state") == "Realised" && !before.contains(&text(row, "resource.name").to_owned());
    let vessel = role.0.fleet.wait_row("the crew's next vessel", "environment", "", made).await;
    let vessel = text(&vessel, "resource.name").to_owned();
    assert!(role.0.fleet.vendor().fail_commands(&vessel, ASKED, u64::MAX));
    let (name, thread) = role.0.identified_launch(std::slice::from_ref(&first.name)).await;
    let second = Launched { name, thread };
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    let log = role.0.fleet.session_log("dummy", &second.thread).await.expect("the first launch's log");
    assert!(log.iter().all(|generation| generation.launch != second.name), "its version is not known");

    assert!(role.0.fleet.vendor().fail_commands(&vessel, "", 0));
    if restarted {
        role.0.fleet = role.0.fleet.restart().await;
    } else {
        // Another crew's launch is another look at the running crews.
        role.0.fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    }
    let log = shipped_log(&role.0.fleet, "dummy", &second.thread, |generation| generation.launch == second.name).await;
    let [before, after] = log.as_slice() else { panic!("a generation a launch: {log:?}") };
    assert_eq!(after.start, before.bytes.len() as u64, "all it wrote is there");
    let third = role.moved_to(DUMMY_FEEDER_FULFILMENT_KIND, &[&first, &second]).await;
    assert_eq!(third.thread, second.thread, "{} continues the thread of {}", third.name, second.name);
}

/// The command that asks the dummy harness its version.
const ASKED: &str = "flotilla-dummy-crew --version";

async fn environments(role: &Role) -> Vec<String> {
    role.0.fleet.rows("environment", "").await.iter().map(|row| text(row, "resource.name").to_owned()).collect()
}

// Behaviour (#4960): a memory file the crew's harness writes in its first launch is in the home
// of its second, whose session starts with it, and the second's part of the thread's log goes on
// from the end of the first's.
#[tokio::test(start_paused = true)]
async fn a_memory_file_written_in_the_first_launch_is_in_the_second() {
    let (role, first) = Role::start().await;
    let added = role.0.second_repository().await;
    let second = role.rolled(&[&role.0.repository, &added], &[&first]).await;
    assert_eq!(second.thread, first.thread);

    let log = shipped_log(&role.0.fleet, "dummy", &second.thread, |generation| generation.launch == second.name).await;
    let [before, after] = log.as_slice() else { panic!("a generation a launch: {log:?}") };
    assert_eq!(after.start, before.bytes.len() as u64, "all of the first launch's transcript was there");
    assert_eq!(remembered(before), None, "the first launch began with no memory");
    assert_eq!(remembered(after), Some(format!("- a run of {}\n", first.thread)));
}

// Behaviour (#4960): a crew whose thread the store does not hold whole starts a new one, and the
// launch logs why, naming itself and the conversation. Here the store lost the start of the second
// launch's part.
#[tokio::test(start_paused = true)]
async fn a_crew_whose_threads_stream_is_not_whole_starts_a_new_thread_and_says_why() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let store = Arc::new(InMemory::new());
    let (mut role, first) = Role::shipping_to(Arc::clone(&store)).await;
    let second = role.moved_to(DUMMY_CLOUD_FULFILMENT_KIND, &[&first]).await;
    let log = shipped_log(&role.0.fleet, "dummy", &second.thread, |generation| generation.launch == second.name).await;
    let key = StreamKey::new("dummy", ThreadId::new(second.thread.as_str()).expect("a thread")).expect("a stream");
    let start = key.chunk(log.last().expect("the second launch's part").number, 0);
    store.delete(&start.into()).await.expect("the store loses it");
    let third = role.moved_to(DUMMY_FEEDER_FULFILMENT_KIND, &[&first, &second]).await;
    assert_ne!(third.thread, second.thread, "{} starts a thread of its own", third.name);
    let convoy = role.0.active_convoy().await;
    let launch = format!("launch={} ", third.name);
    let conversation = format!("conversation={convoy}@{}/", role.0.fleet.home());
    let reason = format!("reason=dummy:{} could not be restored: ", second.thread);
    logged(&logs, &["the launch starts a new thread", &launch, &conversation, &reason]).await;
}
