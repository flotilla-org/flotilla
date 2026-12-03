//! Work about a record runs at its owner: the owner is found from the replicated records, and
//! another host's front door is reached through Tender.

use std::time::Duration;

use flotilla_core::owner_calls::Called;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, result_set::front_door_publication_name, CommandAction};
use flotilla_resources::{Convoy, Host, ResourceObject};
use tender_types::{api::PublicationEntry, Availability};

/// Two hosts whose daemons follow each other's records, each with its own Tender instance: the
/// second's convoy, and its name.
async fn convoy_homed_at_the_other(trusted: bool) -> (TestDaemon, TestDaemon, flotilla_daemon_testkit::daemon::Peering, String) {
    let (here, there) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start(),
        TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start()
    );
    if trusted {
        TestDaemon::trust(&here, &there).await;
    }
    let peering = TestDaemon::peer(&here, &there).await;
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
    let (here, _there, _peering, convoy) = convoy_homed_at_the_other(false).await;
    let refused = here.execute(reconcile_now(&convoy)).await;
    assert_eq!(
        refused,
        CommandValue::Unreached {
            record: format!("Convoy {convoy}"),
            host: "there".into(),
            reason: "there's front door: this host holds no Binding of it".into(),
        }
    );
}

// A home that stops while this host still holds a Binding of its front door is refused as
// unreachable, by its host's name: the call never reached it, so nothing was sent.
#[tokio::test(start_paused = true)]
async fn a_command_whose_home_stopped_is_refused_naming_its_host() {
    let (here, there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let home = here.wait("the other host recorded", |host: &ResourceObject<Host>| host.spec.display_name == "there").await.metadata.name;
    let _stopped = there.stop().await;
    let refused = here.execute(reconcile_now(&convoy)).await;
    let CommandValue::Unreached { record, host, reason } = &refused else { panic!("refused as unreachable: {refused:?}") };
    assert_eq!((record.as_str(), host.as_str()), (format!("Convoy {convoy}").as_str(), "there"));
    assert!(reason.starts_with("there's front door") && !reason.contains(&home), "{reason}");
}

// The owner's front door is found from Tender alone: no Host record of the owner has been
// replicated, because nothing replicates between the two.
#[tokio::test(start_paused = true)]
async fn a_call_reaches_its_owner_before_any_record_of_it_is_replicated() {
    let (here, there) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start(),
        TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start()
    );
    TestDaemon::trust(&here, &there).await;
    let convoy = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    assert!(here.list::<Host>().await.iter().all(|host| host.spec.display_name != "there"), "no Host of there is held here");
    assert!(here.get::<Convoy>(&convoy).await.is_none(), "the convoy is not replicated here");

    let called = here.call_home(&there.home(), reconcile_now(&convoy)).await;
    assert!(
        matches!(&called, Called::Answered(answer) if matches!(**answer, CommandValue::ResourceReconciled { ref name, .. } if *name == convoy)),
        "{called:?}"
    );
}

// With no Host record of the owner, a refusal names it by the name Tender trusts it under, not by
// its node id.
#[tokio::test(start_paused = true)]
async fn an_unreachable_owner_with_no_host_record_is_named_by_its_host() {
    let (here, there) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start(),
        TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start()
    );
    TestDaemon::trust(&here, &there).await;
    let convoy = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    assert!(here.list::<Host>().await.iter().all(|host| host.spec.display_name != "there"), "no Host of there is held here");
    let home = there.home();
    let _stopped = there.stop().await;

    let called = here.call_home(&home, reconcile_now(&convoy)).await;
    assert!(matches!(called, Called::Unreachable(_)), "{called:?}");
    assert_eq!(here.home_named(&home).await, "there");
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
