//! A crew left idle waiting for a delivery has its metered vessel suspended once its kind's grace
//! has passed with nothing running beyond the harness, and the vessel is resumed before the next
//! delivery goes: driven through the leaf engine's own loop under paused time, with the vessel's
//! provider faked at the seam the leaf engine suspends and resumes it through.

use super::judge_schedule::{elapse, nudges, paused_wake, run};
use super::*;
use crate::leaf_engine::stalls::{DEFAULT_IDLE_GRACE_SECONDS, TURN_INACTIVITY_BOUND};
use crate::ports::{Suspendable, VesselSuspension};
use flotilla_environment::environment::power::{Activity, ProcessTree, VesselPower};
use flotilla_resources::{
    vessel_reads::{self, VesselRead},
    Clock as _, VesselPowerState,
};
use flotilla_store_testkit::PausedClock;

const GRACE_SECONDS: u64 = 60;

/// The process trees a vessel runs: each reads as active at every sample, or quiet since
/// launch.
#[derive(Clone, Copy)]
enum Processes {
    /// Only the harness runs, and it is busy.
    Harness,
    /// A build runs beside the harness.
    Building,
}

/// A memory-keeping vessel provider: it reports the vessel's processes, suspends as the test says, at
/// once unless it holds the answer back, and
/// resumes only once the vendor has switched, when the test settles it.
struct Provider {
    clock: Arc<PausedClock>,
    processes: Processes,
    suspends: AtomicUsize,
    suspended: tokio::sync::watch::Sender<Option<Result<(), String>>>,
    resumes: AtomicUsize,
    switched: tokio::sync::watch::Sender<bool>,
}

impl Provider {
    fn new(clock: Arc<PausedClock>, processes: Processes) -> Arc<Self> {
        Arc::new(Self {
            clock,
            processes,
            suspends: AtomicUsize::new(0),
            suspended: tokio::sync::watch::channel(Some(Ok(()))).0,
            resumes: AtomicUsize::new(0),
            switched: tokio::sync::watch::channel(false).0,
        })
    }

    fn suspends(&self) -> usize {
        self.suspends.load(Ordering::SeqCst)
    }

    fn resumes(&self) -> usize {
        self.resumes.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl VesselPower for Provider {
    async fn activity(&self) -> Result<Activity, String> {
        let now = u64::try_from(self.clock.now().timestamp_millis()).expect("a sample after the epoch");
        let tree = |pid, program: &str| ProcessTree {
            pid,
            started_at_ms: 1,
            argv: vec![program.into()],
            cpu_ms: now,
            last_active_at_ms: Some(now),
        };
        let trees = match self.processes {
            Processes::Harness => vec![tree(1, "/usr/local/bin/cleat")],
            Processes::Building => vec![tree(1, "/usr/local/bin/cleat"), tree(2, "cargo")],
        };
        Ok(Activity { observed: true, sampled_at_ms: Some(now), trees })
    }

    async fn suspend(&self) -> Result<(), String> {
        self.suspends.fetch_add(1, Ordering::SeqCst);
        let mut suspended = self.suspended.subscribe();
        let answer = suspended.wait_for(Option::is_some).await.map_err(|error| error.to_string())?;
        answer.clone().expect("an answer")
    }

    async fn resume(&self) -> Result<(), String> {
        self.resumes.fetch_add(1, Ordering::SeqCst);
        let mut switched = self.switched.subscribe();
        switched.wait_for(|switched| *switched).await.map_err(|error| error.to_string())?;
        Ok(())
    }
}

/// Every vessel is of a metered kind with [`GRACE_SECONDS`], on `provider`, in environment `env`.
struct Metered(Arc<Provider>);

#[async_trait]
impl VesselSuspension for Metered {
    async fn suspendable(&self, _: &str, _: &VesselRead) -> Result<Option<Suspendable>, String> {
        let grace = chrono::Duration::seconds(i64::try_from(GRACE_SECONDS).expect("grace"));
        Ok(Some(Suspendable { environment: "env".into(), grace, power: Arc::clone(&self.0) as Arc<dyn VesselPower> }))
    }
}

/// The idle-nudge scenario on the judge's loop, its vessel's environment `env` realised for it and its
/// provider running `processes`; its coder's agent reads `state`, by its hook, from now.
async fn metered_coder(
    processes: Processes,
    state: TerminalAttentionState,
) -> (Case, Arc<Provider>, tokio::task::JoinHandle<Result<(), String>>) {
    let case = idle_nudge_scenario().await;
    let spec = flotilla_resources::EnvironmentSpec {
        host_direct: Some(flotilla_resources::HostDirectEnvironmentSpec { host_ref: "test-host".into(), repo_default_dir: "/tmp".into() }),
        ..Default::default()
    };
    case.home.fixture().environments.put_ready("env", &spec, Some(&case.vessel), "backing", Default::default());
    let (wake, clock) = paused_wake(&case.home, case.home.message_path(), case.delivery.clone()).await;
    let provider = Provider::new(Arc::clone(&clock), processes);
    wake.subscriptions.set_vessel_suspension(Arc::new(Metered(Arc::clone(&provider)))).await;
    let loop_task = run(&wake);
    elapse(1, &loop_task).await;
    observe_agent(&case.home, "resumed-coder", state, TerminalAttentionSource::Hook, clock.now());
    elapse(1, &loop_task).await;
    (case, provider, loop_task)
}

/// The power the work's vessel shows.
fn power(case: &Case) -> Option<VesselPowerState> {
    let vessel = vessel_reads::get(case.home.reads().as_ref(), &case.vessel).expect("read").expect("the vessel");
    vessel.power().map(|power| power.state)
}

// A coder idle waiting for a delivery, whose vessel runs nothing but the harness, has its vessel
// suspended once the kind's grace has passed, and the vessel shows it.
#[tokio::test(start_paused = true)]
async fn an_idle_crew_is_suspended_after_its_grace() {
    let (case, provider, loop_task) = metered_coder(Processes::Harness, TerminalAttentionState::Idle).await;
    elapse(GRACE_SECONDS - 5, &loop_task).await;
    assert_eq!(provider.suspends(), 0, "suspended before its grace ran out");
    elapse(10, &loop_task).await;
    assert_eq!(provider.suspends(), 1, "not suspended once its grace ran out");
    assert_eq!(power(&case), Some(VesselPowerState::Suspended), "the vessel does not show it is suspended");
}

// A vessel shows it is suspended from before its provider is asked, so that its stop is never read as
// a loss, and shows it is running again if the provider refuses.
#[tokio::test(start_paused = true)]
async fn a_suspend_is_recorded_before_it_is_made() {
    let (case, provider, loop_task) = metered_coder(Processes::Harness, TerminalAttentionState::Idle).await;
    provider.suspended.send_replace(None);
    elapse(GRACE_SECONDS + 5, &loop_task).await;
    assert_eq!(provider.suspends(), 1, "precondition: a suspend is under way");
    assert_eq!(power(&case), Some(VesselPowerState::Suspended), "the suspend under way is not recorded");
    provider.suspended.send_replace(Some(Err("refused".into())));
    elapse(1, &loop_task).await;
    assert_eq!(power(&case), Some(VesselPowerState::Running), "a vessel that was not suspended shows it is");
}

// A vessel whose processes beyond the harness are at work is not suspended, however long its
// crew idles.
#[tokio::test(start_paused = true)]
async fn a_vessel_at_work_is_not_suspended() {
    let (case, provider, loop_task) = metered_coder(Processes::Building, TerminalAttentionState::Idle).await;
    elapse(u64::from(DEFAULT_IDLE_GRACE_SECONDS) - 10, &loop_task).await;
    assert_eq!(provider.suspends(), 0, "a vessel at work was suspended");
    assert_eq!(power(&case), None);
}

// A crew mid-turn is never suspended: one silent past the turn bound is judged so, as before,
// and its vessel keeps running.
#[tokio::test(start_paused = true)]
async fn a_crew_mid_turn_is_not_suspended() {
    let (case, provider, loop_task) = metered_coder(Processes::Harness, TerminalAttentionState::Working).await;
    elapse(u64::try_from(TURN_INACTIVITY_BOUND.num_seconds()).expect("bound") + 10, &loop_task).await;
    let stalls = case.convoy().notes.stalls;
    assert!(
        stalls.iter().any(|stall| stall.evidence.starts_with("turn inactivity bound exceeded")),
        "the hung turn was not judged: {stalls:?}"
    );
    assert_eq!(provider.suspends(), 0, "a crew mid-turn was suspended");
}

// A delivery to a suspended crew resumes its vessel and goes once the provider has settled it
// running, however long that takes; then the vessel shows it running.
#[tokio::test(start_paused = true)]
async fn a_delivery_resumes_the_vessel_first() {
    let (case, provider, loop_task) = metered_coder(Processes::Harness, TerminalAttentionState::Idle).await;
    elapse(GRACE_SECONDS + 5, &loop_task).await;
    assert_eq!(power(&case), Some(VesselPowerState::Suspended), "precondition: the vessel is suspended");
    // The idle nudge is a delivery; the vendor takes ten minutes to switch.
    elapse(u64::from(DEFAULT_IDLE_GRACE_SECONDS) - GRACE_SECONDS + 600, &loop_task).await;
    assert_eq!(provider.resumes(), 1, "the delivery did not resume the vessel");
    assert_eq!(nudges(&case), 0, "the delivery went before the vessel resumed");
    provider.switched.send_replace(true);
    elapse(2, &loop_task).await;
    assert!(nudges(&case) > 0, "the delivery did not go once the vessel resumed");
    assert_eq!(provider.resumes(), 1, "the vessel was resumed again");
    assert_eq!(power(&case), Some(VesselPowerState::Running), "the vessel does not show it is running");
}
