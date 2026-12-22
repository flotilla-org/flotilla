//! A crew's harness home comes back wherever it is launched (#4960): a roll relaunches a standing
//! role's crew on another vessel, whose home starts empty and shares no storage with the last. Its
//! harness resumes a thread only from a transcript in its home, and starts each session with the
//! memory it finds there.

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{self, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FEEDER_FULFILMENT_KIND};
use flotilla_protocol::agent_choice::FEARNOUGHT_NEED;
use flotilla_resources::{FulfilmentGrant, FulfilmentKind, RepositorySpec};
use flotilla_session_log_shipper::Generation;

use crate::{
    logged,
    standing_rolls::{Standing, FEEDER},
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
        let fleet = TestDaemon::builder().session_log_store(true).start().await;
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

    /// The log of `launch`'s thread as the store holds it, once `launch` has shipped to it.
    async fn log(&self, launch: &Launched) -> Vec<Generation> {
        for _ in 0..600 {
            if let Ok(log) = self.0.fleet.session_log("dummy", &launch.thread).await {
                if log.iter().any(|generation| generation.launch == launch.name && !generation.bytes.is_empty()) {
                    return log;
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        panic!("nothing of {} shipped", launch.name);
    }
}

/// The memory the session of `generation` started with.
fn remembered(generation: &Generation) -> Option<String> {
    let line = generation.bytes.split(|byte| *byte == b'\n').next().expect("a line");
    let start: serde_json::Value = serde_json::from_slice(line).expect("a JSON line");
    assert_eq!(start["type"], "session-start", "{start}");
    start["memory"].as_str().map(str::to_owned)
}

// Behaviour (#4960): a crew relaunched on another vendor's vessel, from a container to a cloud
// sandbox, resumes its thread there, from the transcript its first launch shipped.
#[tokio::test(start_paused = true)]
async fn a_crew_relaunched_on_another_vendors_vessel_resumes_its_thread() {
    let (mut role, first) = Role::start().await;
    let second = role.moved_to(DUMMY_CLOUD_FULFILMENT_KIND, &[&first]).await;
    assert_eq!(second.thread, first.thread, "{} continues the thread of {}", second.name, first.name);
}

// Behaviour (#4960): a memory file the crew's harness writes in its first launch is in the home
// of its second, whose session starts with it, and the second's part of the thread's log goes on
// from the end of the first's.
#[tokio::test(start_paused = true)]
async fn a_memory_file_written_in_the_first_launch_is_in_the_second() {
    let (role, first) = Role::start().await;
    let added = RepositorySpec::remote(format!("{}/dummy/second.git", role.0.forge.https_url.trim_end_matches('/')))
        .and_then(|spec| spec.on_forge(&role.0.forge));
    let added = added.expect("the added repository");
    role.0.fleet.apply::<flotilla_resources::Repository>(&added.key().to_string(), added.clone()).await;
    let second = role.rolled(&[&role.0.repository, &added], &[&first]).await;
    assert_eq!(second.thread, first.thread);

    let log = role.log(&second).await;
    let [before, after] = log.as_slice() else { panic!("a generation a launch: {log:?}") };
    assert_eq!(after.start, before.bytes.len() as u64, "all of the first launch's transcript was there");
    assert_eq!(remembered(before), None, "the first launch began with no memory");
    assert_eq!(remembered(after), Some(format!("- a run of {}\n", first.thread)));
}

// Behaviour (#4960): a crew whose thread the store does not hold whole starts a new one, and the
// launch says why. Here the cloud launch's part of the thread is missing: a cloud placement
// observes no harness version, so its log is not shipped.
#[tokio::test(start_paused = true)]
async fn a_crew_whose_threads_stream_is_not_whole_starts_a_new_thread_and_says_why() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let (mut role, first) = Role::start().await;
    let second = role.moved_to(DUMMY_CLOUD_FULFILMENT_KIND, &[&first]).await;
    let third = role.moved_to(DUMMY_FEEDER_FULFILMENT_KIND, &[&first, &second]).await;
    assert_ne!(third.thread, second.thread, "{} starts a thread of its own", third.name);
    logged(&logs, &["the launch starts a new thread", &third.name, &second.thread, "its last launch's log was not shipped"]).await;
}
