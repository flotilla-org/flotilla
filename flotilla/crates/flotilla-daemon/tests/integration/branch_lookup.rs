//! A checkout's new branch is looked up by the forge observer of the home that observes its
//! repository (#3108). While that lookup is unanswered the checkout says what it waits on, and it
//! goes on once the observer answers (#4800).

use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_resources::{ResourceObject, Vessel, VesselPhase};

/// How long the dummy forge takes to look a branch up: longer than the checkout's backoffs reach
/// in that time, within the harness's wait.
const LOOKUP: Duration = Duration::from_secs(5 * 60);

// #4800: a checkout whose new branch the forge observer has not looked up yet says so in its
// status, naming the observer and its request, rather than nothing, and so does the vessel that
// waits on it; once the observer answers, the checkout is made. The answer, not a timer, moves it
// on: the wait outlasts every backoff.
#[tokio::test(start_paused = true)]
async fn a_checkout_waiting_on_its_branch_lookup_says_so_until_it_is_answered() {
    let daemon = TestDaemon::builder().change_request(&format!("branch_lookup_ms = {}", LOOKUP.as_millis())).start().await;
    daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    // An uncounted try's cause stands on its launch, Requested with no counted failure.
    let waiting = daemon
        .wait_row("the checkout says what it waits on", "checkout", "", |row| {
            row["last_failure_cause_detail"].as_str().is_some_and(|detail| detail.contains("forge observer"))
        })
        .await;
    let asked_at = tokio::time::Instant::now();
    let message = waiting["last_failure_cause_detail"].as_str().expect("message").to_owned();
    assert_eq!(waiting["state"], "Requested");
    assert_eq!(waiting["failures"], 0, "a try that waits is not counted");
    assert!(message.contains("validate checkout branch") && message.contains("role:forge-observer/message:"), "{message}");
    assert!(message.contains("serving and has not answered it"), "{message}");
    // The vessel, which waits on its checkouts before any environment is made, names the checkout
    // and what that waits on.
    let checkout = waiting["launch_of"].as_str().expect("its checkout").to_owned();
    daemon
        .wait("the vessel says which checkout it waits on", |vessel: &ResourceObject<Vessel>| {
            vessel.status.as_ref().is_some_and(|status| {
                status.phase == VesselPhase::Provisioning
                    && status.message.as_deref().is_some_and(|message| message.contains(&checkout) && message.contains("forge observer"))
            })
        })
        .await;

    let launch = waiting["resource.name"].clone();
    daemon
        .wait_row("the checkout made once its branch is looked up", "checkout", "", |row| {
            row["resource.name"] == launch && row["state"] == "Realised"
        })
        .await;
    // Made as the answer lands, not at a retry after it.
    assert!(asked_at.elapsed() < LOOKUP + Duration::from_secs(10), "made once the lookup was answered: {:?}", asked_at.elapsed());
}
