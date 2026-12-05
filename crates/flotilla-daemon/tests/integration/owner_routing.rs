//! Work about a record runs at its owner: the owner is found from the replicated records, and
//! another host's front door is reached through Tender. Each home's records are followed through
//! that same door.

use std::time::Duration;

use flotilla_core::owner_calls::Called;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, result_set::front_door_publication_name, CommandAction};
use flotilla_resources::{Convoy, Host, ResourceObject, WorkflowTemplate};
use tender_types::{api::PublicationEntry, Availability};

/// Two hosts whose daemons follow each other's records, each with its own Tender instance: the
/// second's convoy, and its name. Trusted, each follows the other through the other's front door;
/// untrusted, neither holds a Binding of the other's door, and a peering carries the records.
async fn convoy_homed_at_the_other(trusted: bool) -> (TestDaemon, TestDaemon, Option<flotilla_daemon_testkit::daemon::Peering>, String) {
    let (here, there) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start(),
        TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start()
    );
    let peering = if trusted {
        TestDaemon::trust(&here, &there).await;
        None
    } else {
        Some(TestDaemon::peer(&here, &there).await)
    };
    let convoy = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    here.wait("the other host's convoy replicated", |record: &ResourceObject<Convoy>| record.metadata.name == convoy).await;
    (here, there, peering, convoy)
}

fn reconcile_now(convoy: &str) -> CommandAction {
    CommandAction::ResourceReconcileNow { namespace: NAMESPACE.into(), kind: "Convoy".into(), name: convoy.to_owned() }
}

// A command about a record, typed at another host, runs at the record's home through that home's
// front door, and answers as it does there.
#[tokio::test(start_paused = true)]
async fn a_command_about_a_record_runs_at_its_home_wherever_it_is_typed() {
    let (here, _there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let ran = here.execute(reconcile_now(&convoy)).await;
    assert!(matches!(&ran, CommandValue::ResourceReconciled { name, .. } if *name == convoy), "{ran:?}");
}

// A record's home that this host's Tender cannot reach refuses a command about it at once, naming
// the home and why it is unreachable; nothing is sent.
#[tokio::test(start_paused = true)]
async fn a_command_whose_home_is_unreachable_is_refused_naming_it() {
    let (here, there, _peering, convoy) = convoy_homed_at_the_other(false).await;
    let refused = here.execute(reconcile_now(&convoy)).await;
    assert_eq!(
        refused,
        CommandValue::Unreached {
            record: format!("Convoy {convoy}"),
            host: "there".into(),
            reason: format!("there's front door for home {}: this host holds no Binding of it", there.home()),
        }
    );
}

// A home that stops while this host still holds a Binding of its front door is refused as
// unreachable, by its host's name and its home's: the call never reached it, so nothing was sent.
#[tokio::test(start_paused = true)]
async fn a_command_whose_home_stopped_is_refused_naming_its_host() {
    let (here, there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let home = here.wait("the other host recorded", |host: &ResourceObject<Host>| host.spec.display_name == "there").await.metadata.name;
    let node = there.home();
    let _stopped = there.stop().await;
    let refused = here.execute(reconcile_now(&convoy)).await;
    let CommandValue::Unreached { record, host, reason } = &refused else { panic!("refused as unreachable: {refused:?}") };
    assert_eq!((record.as_str(), host.as_str()), (format!("Convoy {convoy}").as_str(), "there"));
    assert!(reason.starts_with(&format!("there's front door for home {node}: ")) && !reason.contains(&home), "{reason}");
}

// A home is followed through its front door while Tender holds a Binding of it: from the moment it
// is published, no longer once it is withdrawn, and again once it is published anew.
#[tokio::test(start_paused = true)]
async fn a_home_is_followed_through_its_front_door_while_it_is_published() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let (here, there) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start(),
        TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start()
    );
    TestDaemon::trust(&here, &there).await;
    let home = there.home();
    let convoy = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    here.wait("the other host's convoy followed", |record: &ResourceObject<Convoy>| record.metadata.name == convoy).await;

    let stopped = there.stop().await;
    let unfollowed = format!("stopped following a home: its front door is gone home={home}");
    logged(&logs, &unfollowed).await;

    let there = stopped.start().await;
    let after = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    here.wait("the restarted host's convoy followed", |record: &ResourceObject<Convoy>| record.metadata.name == after).await;
    let followed = format!("following a home through its front door home={home}");
    assert!(logs.lines().iter().filter(|line| line.contains(&followed)).count() >= 2, "{}", logs.text());
}

// A home that stops answering while its front door stays published is asked again at a paced
// backoff, never in a burst, and followed again soon after it answers, with what it wrote meanwhile.
#[tokio::test(start_paused = true)]
async fn a_home_that_stops_answering_behind_its_published_door_is_followed_once_it_answers() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let (here, there) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start(),
        TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start()
    );
    TestDaemon::trust(&here, &there).await;
    let home = there.home();
    let convoy = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    here.wait("the other host's convoy followed", |record: &ResourceObject<Convoy>| record.metadata.name == convoy).await;

    there.stop_answering();
    let retried = format!("change stream round failed; asking its front door again home={home}");
    logged(&logs, &retried).await;
    let stopped = tokio::time::Instant::now();
    // A template, unlike a convoy, is still there however long the outage lasts.
    there.apply::<WorkflowTemplate>("written-while-unanswered", CrewMix::Coder.workflow(0)).await;
    tokio::time::sleep_until(stopped + Duration::from_secs(100)).await;
    let rounds = logs.lines().iter().filter(|line| line.contains(&retried)).count();
    // A second's backoff, doubling to half a minute: about eight refused rounds in 100 s.
    assert!((5..=9).contains(&rounds), "{rounds} failed rounds in 100 s: {}", logs.text());

    there.answer_again();
    let resumed = tokio::time::Instant::now();
    here.wait("the template written meanwhile followed", |record: &ResourceObject<WorkflowTemplate>| {
        record.metadata.name == "written-while-unanswered"
    })
    .await;
    assert!(resumed.elapsed() <= Duration::from_secs(60), "followed again {:?} after the home answered", resumed.elapsed());
    logged(&logs, &format!("change stream resumed home={home}")).await;
    let unfollowed = format!("stopped following a home: its front door is gone home={home}");
    assert!(!logs.text().contains(&unfollowed), "the door stayed published: {}", logs.text());
}

/// Waits, in virtual time, until `logs` holds a line containing `line`.
async fn logged(logs: &flotilla_log_testkit::Logs, line: &str) {
    for _ in 0..600 {
        if logs.lines().iter().any(|logged| logged.contains(line)) {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("no line with {line:?}: {}", logs.text());
}

// A call arriving through a Binding of the home's front door is the calling host's, by the name the
// home's Trusted Group gives it, never the user's: a call one host does not make of another is
// refused naming that host.
#[tokio::test(start_paused = true)]
async fn a_caller_through_the_front_door_is_the_calling_host() {
    let (here, there, _peering, _convoy) = convoy_homed_at_the_other(true).await;
    let refused = here.call_home(&there.home(), CommandAction::QueryHostList {}).await;
    let Called::Answered(answer) = &refused else { panic!("answered by the home: {refused:?}") };
    let CommandValue::Error { message } = &**answer else { panic!("refused: {answer:?}") };
    assert!(message.starts_with("host:here may not "), "{message}");
}

/// Whether `listed` has `home`'s front door available.
fn door_available(listed: &[PublicationEntry], home: &str) -> bool {
    listed.iter().any(|entry| {
        entry.publication.id.name == front_door_publication_name(home) && entry.publication.availability == Availability::Available
    })
}

/// Waits, in virtual time, until the Tender `daemon` publishes through has each of `homes`' front
/// doors available.
async fn doors_available(daemon: &TestDaemon, homes: &[String]) {
    for _ in 0..600 {
        let listed = daemon.publications().await;
        if homes.iter().all(|home| door_available(&listed, home)) {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("the front doors of {homes:?} are not all available: {:?}", daemon.publications().await);
}

/// Two daemons of one account, sharing its Tender, each with its front door available.
async fn two_daemons_on_one_tender() -> (TestDaemon, TestDaemon) {
    let first = TestDaemon::builder().settings("host_name = \"first\"\n").tender(true).start().await;
    let second = TestDaemon::builder().settings("host_name = \"second\"\n").tender_of(&first).start().await;
    doors_available(&first, &[first.home(), second.home()]).await;
    (first, second)
}

// Two daemons on one account's Tender each publish their own home's front door. Either one's
// restart leaves the other's door available, and brings its own back.
#[tokio::test(start_paused = true)]
async fn two_daemons_on_one_tender_keep_both_doors_across_either_ones_restart() {
    let (first, second) = two_daemons_on_one_tender().await;
    let homes = [first.home(), second.home()];
    let second = second.restart().await;
    doors_available(&first, &homes).await;
    let _first = first.restart().await;
    doors_available(&second, &homes).await;
}

// A daemon that stops cleanly withdraws its own front door, and only its own.
#[tokio::test(start_paused = true)]
async fn a_cleanly_stopped_daemons_door_is_withdrawn() {
    let (first, second) = two_daemons_on_one_tender().await;
    let stopped = second.home();
    let _stopped = second.stop().await;
    let listed = first.publications().await;
    assert!(!door_available(&listed, &stopped), "{listed:?}");
    assert!(door_available(&listed, &first.home()), "{listed:?}");
}
