//! A checkout's new branch is looked up by the forge observer of the home that observes its
//! repository (#3108). While that lookup is unanswered the checkout says what it waits on, and it
//! goes on once the observer answers (#4800).

use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_resources::{Checkout, CheckoutPhase, ResourceObject};

/// How long the dummy forge takes to look a branch up: longer than the checkout's backoffs reach
/// in that time, within the harness's wait.
const LOOKUP: Duration = Duration::from_secs(5 * 60);

// #4800: a checkout whose new branch the forge observer has not looked up yet says so in its
// status, naming the observer and its request, rather than nothing; once the observer answers,
// the checkout is made. The answer, not a timer, moves it on: the wait outlasts every backoff.
#[tokio::test(start_paused = true)]
async fn a_checkout_waiting_on_its_branch_lookup_says_so_until_it_is_answered() {
    let daemon = TestDaemon::builder().change_request(&format!("branch_lookup_ms = {}", LOOKUP.as_millis())).start().await;
    daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let waiting = daemon
        .wait("the checkout says what it waits on", |checkout: &ResourceObject<Checkout>| {
            checkout.status.as_ref().and_then(|status| status.message.as_deref()).is_some_and(|message| message.contains("forge observer"))
        })
        .await;
    let asked_at = tokio::time::Instant::now();
    let status = waiting.status.expect("status");
    let message = status.message.expect("message");
    assert_eq!(status.phase, CheckoutPhase::Pending);
    assert!(message.contains("validate checkout branch") && message.contains("role:forge-observer/message:"), "{message}");
    assert!(message.contains("serving and has not answered it"), "{message}");

    daemon
        .wait("the checkout made once its branch is looked up", |checkout: &ResourceObject<Checkout>| {
            checkout.metadata.name == waiting.metadata.name
                && checkout.status.as_ref().is_some_and(|status| status.phase == CheckoutPhase::Ready)
        })
        .await;
    // Made as the answer lands, not at a retry after it.
    assert!(asked_at.elapsed() < LOOKUP + Duration::from_secs(10), "made once the lookup was answered: {:?}", asked_at.elapsed());
}
