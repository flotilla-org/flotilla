//! A crew whose vessel cannot be made for a reason that may pass is given another, as one whose
//! vessel is lost is, and at the limit whoever supervises it is told, once, and can have it tried
//! again. Each behaviour is written once and run over both providers.

use crate::{
    host_room::coder,
    later_build::{later_build, Cell},
    text,
    unreadable_records::tried_on_time,
    vessel_providers::{over_both_providers, MINUTE},
};
use std::{collections::BTreeSet, time::Duration};

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{table::Row, CommandAction, CommandValue, CrewSupervisionAction};
use flotilla_resources::{convoy_reads::ConvoyRead, ConvoyPhase};

over_both_providers!(
    a_vessel_that_goes_at_any_step_of_being_made_is_replaced,
    a_replacement_that_goes_as_it_is_made_is_replaced,
    a_vessel_that_goes_as_it_is_set_up_is_replaced,
    a_provider_out_of_reach_for_a_while_only_delays_a_crew,
    a_provider_that_never_comes_back_is_told_once_and_tried_again_on_request,
    a_crew_that_loses_every_vessel_is_told_of_once_and_tried_again_on_request,
    resuming_any_member_of_a_crew_at_the_limit_settles_it_for_all,
    a_vessel_its_provider_refuses_fails_its_crew_at_once
);

/// How long each vessel here takes to make.
const MAKING: Duration = Duration::from_secs(7);
/// When in that time each goes, as #6194 measured it.
const STEPS: [Duration; 5] =
    [Duration::ZERO, Duration::from_millis(500), Duration::from_millis(1500), Duration::from_secs(3), Duration::from_secs(6)];
/// Past the last of the growing waits between vessels.
const EVERY_TRY: Duration = Duration::from_secs(30 * 60);

/// A daemon whose crews work until they are told otherwise, over vendors that take `making` to
/// make each vessel.
async fn daemon_making_in(making: Duration) -> TestDaemon {
    let provisioning = format!("realise_delay_ms = {}", making.as_millis());
    TestDaemon::builder().agent("turn_delay_ms = 864000000").environment(&provisioning).start().await
}

/// The environments requested for vessels so far.
async fn requested(daemon: &TestDaemon) -> BTreeSet<String> {
    let rows = daemon.rows("environment", "").await;
    rows.iter().map(|row| text(row, "resource.name").to_owned()).filter(|name| !name.starts_with("host-direct-")).collect()
}

/// The vessel's environment requested since `before` were, once its provider is making it.
async fn being_made(daemon: &TestDaemon, before: &BTreeSet<String>) -> String {
    let new = |row: &Row| {
        let name = text(row, "resource.name");
        !name.starts_with("host-direct-") && !before.contains(name)
    };
    let row = daemon.wait_row("a requested environment", "environment", "", new).await;
    let live = daemon.counts().live_environments;
    for _ in 0..1000 {
        if daemon.counts().live_environments > live || live > 0 && before.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    text(&row, "resource.name").to_owned()
}

fn go(daemon: &TestDaemon, environment: &str, removed: bool) -> bool {
    if removed {
        daemon.vendor().vanish(environment)
    } else {
        daemon.vendor().stop(environment)
    }
}

/// `convoy`'s crew is at work, in the one vessel left of all that were made for it.
async fn assert_at_work(daemon: &TestDaemon, convoy: &str, case: &str) {
    let read = daemon.convoy(convoy).expect("the convoy");
    assert_eq!(read.phase, ConvoyPhase::Active, "{case}: {:?}", read.message());
    let counts = daemon.counts();
    assert_eq!((counts.live_sessions, counts.live_environments), (1, 1), "{case}: {counts:?}");
}

async fn a_vessel_that_goes_at_any_step_of_being_made_is_replaced(kind: &str) {
    for removed in [true, false] {
        for after in STEPS {
            let case = format!("removed {removed}, after {after:?}");
            let daemon = daemon_making_in(MAKING).await;
            let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
            let name = being_made(&daemon, &BTreeSet::new()).await;
            tokio::time::sleep(after).await;
            assert!(go(&daemon, &name, removed), "{case}: it is being made");
            tokio::time::sleep(EVERY_TRY).await;
            assert_at_work(&daemon, &convoy, &case).await;
        }
    }
}

async fn a_replacement_that_goes_as_it_is_made_is_replaced(kind: &str) {
    for after in STEPS {
        let case = format!("after {after:?}");
        let daemon = daemon_making_in(MAKING).await;
        let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
        daemon.wait_convoy("its crew at work", |_| daemon.counts().sessions_launched == 1).await;
        let before = requested(&daemon).await;
        assert!(daemon.vendor().vanish(before.first().expect("its environment")));
        let name = being_made(&daemon, &before).await;
        tokio::time::sleep(after).await;
        assert!(daemon.vendor().vanish(&name), "{case}: it is being made");
        tokio::time::sleep(EVERY_TRY).await;
        assert_at_work(&daemon, &convoy, &case).await;
    }
}

// The vessel is up, and goes while it is given what its crew needs.
async fn a_vessel_that_goes_as_it_is_set_up_is_replaced(kind: &str) {
    for removed in [true, false] {
        let case = format!("removed {removed}");
        let daemon = daemon_making_in(Duration::from_secs(1)).await;
        daemon.vendor().hold_directories(true);
        let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
        let name = being_made(&daemon, &BTreeSet::new()).await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(go(&daemon, &name, removed), "{case}: it is being set up");
        daemon.vendor().hold_directories(false);
        tokio::time::sleep(EVERY_TRY).await;
        assert_at_work(&daemon, &convoy, &case).await;
    }
}

async fn a_provider_out_of_reach_for_a_while_only_delays_a_crew(kind: &str) {
    for begins in [Duration::ZERO, Duration::from_millis(500), Duration::from_secs(3), Duration::from_secs(8)] {
        for lasts in [3, 20, 30, 90].map(Duration::from_secs) {
            let case = format!("out of reach {begins:?} after it was asked, for {lasts:?}");
            let daemon = daemon_making_in(MAKING).await;
            if begins.is_zero() {
                daemon.vendor().cut_off(true);
            }
            let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
            tokio::time::sleep(begins).await;
            daemon.vendor().cut_off(true);
            tokio::time::sleep(lasts).await;
            if begins < MAKING && lasts > Duration::from_secs(15) {
                let listed = coder(&daemon, &convoy).await;
                let reason = listed.reason.clone().unwrap_or_default();
                assert!(reason.contains("trying again") && reason.contains("cannot connect"), "{case}: {listed:?}");
            }
            daemon.vendor().cut_off(false);
            tokio::time::sleep(EVERY_TRY).await;
            assert_at_work(&daemon, &convoy, &case).await;
        }
    }
}

/// What a person is asked about `convoy`.
async fn told(daemon: &TestDaemon, convoy: &str) -> Vec<String> {
    let waiting = crate::person_push::person_inbox(daemon).await.into_iter().map(|item| item.body);
    waiting.filter(|body| body.contains(convoy)).collect()
}

/// The limit was reached: a person is told once, with `why`, and no other vessel is asked for,
/// across a restart too.
async fn assert_told_at_the_limit(daemon: TestDaemon, convoy: &str, why: &str) -> TestDaemon {
    let asked = requested(&daemon).await.len();
    assert_eq!(asked, 5, "the limit: {:?}", requested(&daemon).await);
    let first = told(&daemon, convoy).await;
    assert!(matches!(first.as_slice(), [one] if one.contains(why)), "told once, with why: {first:?}");
    let read = daemon.convoy(convoy).expect("the convoy");
    assert!(read.stalls().next().is_some(), "it is stalled: {:?} {:?}", read.phase, read.notes);
    let daemon = daemon.restart().await;
    tokio::time::sleep(4 * EVERY_TRY).await;
    assert_eq!(told(&daemon, convoy).await, first, "told once over a restart");
    assert_eq!(requested(&daemon).await.len(), asked, "the limit holds over a restart");
    daemon
}

fn resumed(convoy: &str) -> CommandAction {
    CommandAction::ConvoyResume {
        namespace: None,
        name: convoy.to_owned(),
        prompt: "The machine is back.".into(),
        vessel: None,
        role: None,
        reopen: false,
        invocation: None,
    }
}

fn ruled(convoy: &str) -> CommandAction {
    CommandAction::ConvoyResolveStall {
        namespace: None,
        convoy: convoy.to_owned(),
        vessel: "coder".into(),
        role: "coder".into(),
        operation: CrewSupervisionAction::Resume,
        message: "The machine is back.".into(),
        actor_crew_id: None,
    }
}

async fn a_provider_that_never_comes_back_is_told_once_and_tried_again_on_request(kind: &str) {
    for again in [resumed, ruled] {
        let daemon = daemon_making_in(Duration::ZERO).await;
        daemon.vendor().cut_off(true);
        let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
        tokio::time::sleep(EVERY_TRY).await;
        let daemon = assert_told_at_the_limit(daemon, &convoy, "cannot connect").await;

        // Asked for while the provider is still away, it is tried as often again, and told again.
        assert!(!matches!(daemon.execute(again(&convoy)).await, CommandValue::Error { .. }));
        tokio::time::sleep(EVERY_TRY).await;
        assert_eq!(requested(&daemon).await.len(), 10, "the count starts afresh");
        assert_eq!(told(&daemon, &convoy).await.len(), 1, "told of the second limit alone: {:?}", told(&daemon, &convoy).await);

        daemon.vendor().cut_off(false);
        let asked = daemon.execute(again(&convoy)).await;
        assert!(!matches!(asked, CommandValue::Error { .. }), "{asked:?}");
        tokio::time::sleep(MINUTE).await;
        assert_at_work(&daemon, &convoy, "resumed").await;
        assert_eq!(told(&daemon, &convoy).await, [""; 0], "nothing waits for a person");
        // Both prompts wait for the turn the crew's brief began to end.
        let sent = |row: &&Row| format!("{row:?}").contains("The machine is back.") && text(row, "state") == "Pending";
        assert_eq!(daemon.rows("message", "").await.iter().filter(sent).count(), 2);
    }
}

async fn a_crew_that_loses_every_vessel_is_told_of_once_and_tried_again_on_request(kind: &str) {
    let daemon = daemon_making_in(Duration::ZERO).await;
    let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
    let mut before = BTreeSet::new();
    for crews in 1..=5 {
        daemon.wait_convoy("its crew at work", |_| daemon.counts().sessions_launched == crews).await;
        let now = requested(&daemon).await;
        let lost = now.difference(&before).next().expect("a new vessel").clone();
        assert!(daemon.vendor().vanish(&lost));
        before = now;
    }
    tokio::time::sleep(EVERY_TRY).await;
    let daemon = assert_told_at_the_limit(daemon, &convoy, "lost").await;
    assert!(!matches!(daemon.execute(resumed(&convoy)).await, CommandValue::Error { .. }));
    tokio::time::sleep(MINUTE).await;
    assert_at_work(&daemon, &convoy, "resumed").await;
    assert_eq!(told(&daemon, &convoy).await, [""; 0], "nothing waits for a person");
}

// A coder and its reviewer share a vessel: the limit is told of the coder, and the reviewer resumed.
async fn resuming_any_member_of_a_crew_at_the_limit_settles_it_for_all(kind: &str) {
    let daemon = daemon_making_in(Duration::ZERO).await;
    daemon.vendor().cut_off(true);
    let convoy = daemon.dispatch(CrewMix::CoderReviewer, kind).await;
    tokio::time::sleep(EVERY_TRY).await;
    assert_eq!(told(&daemon, &convoy).await.len(), 1);
    daemon.vendor().cut_off(false);
    let mut action = resumed(&convoy);
    let CommandAction::ConvoyResume { role, .. } = &mut action else { unreachable!() };
    *role = Some("reviewer".into());
    let asked = daemon.execute(action).await;
    assert!(!matches!(asked, CommandValue::Error { .. }), "{asked:?}");
    tokio::time::sleep(MINUTE).await;
    assert_eq!(daemon.counts().live_environments, 1);
    assert_eq!(told(&daemon, &convoy).await, [""; 0], "nothing waits for a person");
}

async fn a_vessel_its_provider_refuses_fails_its_crew_at_once(kind: &str) {
    let daemon = daemon_making_in(Duration::ZERO).await;
    daemon.vendor().refuse_provisioning(true);
    let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
    let failed = |read: &ConvoyRead| read.phase == ConvoyPhase::Failed;
    let asked = tokio::time::Instant::now();
    let read = daemon.wait_convoy_named(&convoy, "Failed", failed).await;
    assert!(asked.elapsed() < Duration::from_secs(10), "{:?}", asked.elapsed());
    let why = read.work["coder"].message.clone().unwrap_or_default();
    assert!(why.contains("refuses to provision"), "{why}");
    tokio::time::sleep(EVERY_TRY).await;
    assert_eq!(requested(&daemon).await.len(), 1);
    assert_eq!(daemon.counts().live_environments, 0);
}

// Behaviour: a crew at the limit whose last environment does not read stops no judging:
// another crew is told of, and nothing is tried again on time.
#[tokio::test(start_paused = true)]
async fn a_crew_at_the_limit_that_does_not_read_keeps_no_other_from_its_supervisor() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _captured = tracing::dispatcher::set_default(&dispatch);
    let daemon = daemon_making_in(Duration::ZERO).await;
    daemon.vendor().cut_off(true);
    let elder = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    tokio::time::sleep(EVERY_TRY).await;
    let environments = requested(&daemon).await;
    assert_eq!(environments.len(), 5);
    let dir = daemon.config_dir();
    let stopped = daemon.stop().await;
    let mut build = later_build(&dir);
    for environment in &environments {
        let record = build.record("environment", environment);
        build.write("environment", &record, &[("state", Cell::Text("zz"))]);
    }
    drop(build);
    let daemon = stopped.start().await;
    daemon.vendor().cut_off(true);
    let younger = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    tokio::time::sleep(EVERY_TRY).await;
    assert_eq!(told(&daemon, &younger).await.len(), 1);
    assert_eq!(tried_on_time(&logs, &elder).await, [""; 0]);
}
