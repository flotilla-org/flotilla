//! Three hosts of one fleet, one of which dies, and a link between two of them that breaks (#5382).
//! Each host's Tender trusts both others', so each follows the other two homes through their front
//! doors; their crews open change requests on one forge.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;

use flotilla_dummy_fleet::{
    catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND},
    DUMMY_AGENT_ADAPTER,
};
use flotilla_protocol::{CommandAction, CommandValue};
use flotilla_resources::{FulfilmentKind, Host, Project, ResourceObject};
use flotilla_schema::{Token, Tokens};

use crate::{daemon_crashes::worked_once, text};

/// A host named `name`, its crews opening change requests on `forge`'s forge, when one is given.
/// It declares a project of its own on the fleet's repository, whose convoys it admits, and a
/// fulfilment kind that places them on it.
async fn host(name: &str, forge: Option<&TestDaemon>) -> TestDaemon {
    let host = TestDaemon::builder()
        .settings(&format!("host_name = \"{name}\"\n"))
        .agent("turn_delay_ms = 1000")
        .change_request("merge_after_ms = 60000")
        .tender(true)
        .maybe_forge_of(forge)
        .start()
        .await;
    let project = host.get::<Project>(catalog::FLEET_PROJECT).await.expect("the seeded project").spec;
    host.apply::<Project>(&own(&host), project).await;
    let kind = host.get::<FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("the seeded kind").spec;
    let itself = kind.host_ref.clone();
    host.apply::<FulfilmentKind>(&own(&host), kind).await;
    // Admission places a crew only on a host seen to run its harness.
    host.wait("its own kind probed", |found: &ResourceObject<Host>| {
        let facts = found.status.as_ref().and_then(|status| status.fulfilment_facts.get(&own(&host)));
        found.metadata.name == itself && facts.is_some_and(|facts| facts.harnesses.contains_key(DUMMY_AGENT_ADAPTER))
    })
    .await;
    host
}

/// The name of `host`'s own project, and of its own fulfilment kind.
fn own(host: &TestDaemon) -> String {
    format!("of-{}", host.host_name())
}

/// Starts a coder's convoy for `role` in `host`'s own project, on `host`.
pub fn start(host: &TestDaemon, role: &str) -> CommandAction {
    let CommandAction::ConvoyStart { mut intent } = catalog::dispatch(role, CrewMix::Coder.workflow_name(), &own(host)) else {
        unreachable!("a dispatch starts a convoy")
    };
    intent.project_ref = own(host);
    CommandAction::ConvoyStart { intent }
}

/// [`start`]s a convoy, and answers with its launch's name.
async fn dispatch(host: &TestDaemon, role: &str) -> String {
    let started = host.execute(start(host, role)).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "dispatch {role}: {started:?}");
    host.convoy_of(role).launch.name
}

/// Three hosts that follow one another, each holding what the others wrote. The first declared the
/// fleet's Project first, so it observes the repository's change requests while it is up.
pub async fn three_hosts() -> [TestDaemon; 3] {
    let first = host("first", None).await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let second = host("second", Some(&first)).await;
    let third = host("third", Some(&first)).await;
    for (one, other) in [(&first, &second), (&first, &third), (&second, &third)] {
        TestDaemon::trust(one, other).await;
    }
    let hosts = [first, second, third];
    agree(&hosts.iter().collect::<Vec<_>>()).await;
    hosts
}

/// Waits until `hosts` have read every home's log equally far, as far as any of them has, and
/// checks that they then hold the same records.
pub async fn agree(hosts: &[&TestDaemon]) {
    let level = async {
        loop {
            let held: Vec<_> = hosts.iter().map(|host| host.records()).collect();
            if held.windows(2).all(|pair| pair[0].through == pair[1].through) {
                return held;
            }
            // What a home writes while the others catch up is waited for in turn.
            let furthest: Tokens = held.iter().flat_map(|held| &held.through).map(|(home, at)| Token::new(home.as_str(), *at)).collect();
            for host in hosts {
                host.at_least(&furthest).await;
            }
        }
    };
    let held = tokio::time::timeout(Duration::from_secs(120), level).await.expect("the hosts read every home's log equally far");
    let differ: Vec<_> = held.windows(2).flat_map(|pair| pair[0].against(&pair[1])).collect();
    assert!(differ.is_empty(), "{} records differ between hosts:\n{}", differ.len(), differ.join("\n"));
}

// The host observing the repository's change requests dies for good with one open, which a convoy
// on another host waits on. The host left with the lower home observes it instead, so the convoy
// lands. That is not the convoy's own host, whose records of the convoy could wake it to look: the
// one that takes over learns of the death by silence alone.
#[tokio::test(start_paused = true)]
async fn a_convoy_lands_though_the_host_observing_its_change_request_died() {
    let [observer, second, third] = three_hosts().await;
    let (heir, waiting) = if second.home() < third.home() { (second, third) } else { (third, second) };
    let name = dispatch(&waiting, "waits").await;
    let dead = observer.home();
    waiting.wait_row("the change request observed", "change_request", "", |row| text(row, "resource.home") == dead).await;
    let _dead = observer.crash().await;
    worked_once(&waiting, &name).await;
    let merged = waiting.rows("change_request.log", "").await;
    assert!(merged.iter().any(|entry| text(entry, "home") == heir.home()), "the next host observed it: {merged:?}");
    agree(&[&heir, &waiting]).await;
}

// A host dies with convoys running and comes back a minute later. They finish, one that the others
// started meanwhile does too, and all three hosts hold the same records of every home.
#[tokio::test(start_paused = true)]
async fn a_host_that_comes_back_finishes_its_convoys_and_every_host_agrees() {
    let [first, second, third] = three_hosts().await;
    let running = dispatch(&second, "running").await;
    second.wait_row("its crew running", "terminal_session", "", |row| text(row, "resource.name").contains(convoy(&running))).await;
    let admitted = dispatch(&second, "admitted").await;
    let died = second.crash().await;
    let elsewhere = dispatch(&third, "elsewhere").await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let second = died.start().await;
    for (host, name) in [(&second, &running), (&second, &admitted), (&third, &elsewhere)] {
        worked_once(host, name).await;
    }
    agree(&[&first, &second, &third]).await;
}

// The host that observes the repository's change requests leaves another host's lookup unanswered,
// dies, and is back before its Tender finds its front door gone, so no Binding of the door changes.
// The other host's convoy, which waits on that home, still finishes.
#[tokio::test(start_paused = true)]
async fn a_convoy_left_unanswered_by_a_host_that_restarts_unseen_by_its_tender_finishes() {
    let [observer, second, third] = three_hosts().await;
    observer.stop_answering();
    let name = dispatch(&third, "asks").await;
    third.wait_row("its lookup unanswered", "checkout", "", |row| text(row, "last_failure_cause_detail").contains("is unreachable")).await;
    // Tender marks a door gone once its connections to the socket fail for long enough. From before
    // the daemon dies until it is back, this takes them, and leaves them unanswered as it did.
    let socket = observer.main_socket();
    std::fs::remove_file(&socket).expect("the daemon's socket");
    let listener = tokio::net::UnixListener::bind(&socket).expect("hold the socket");
    let unseen = tokio::spawn(async move { while listener.accept().await.is_ok() {} });
    let observer = observer.crash().await.start().await;
    unseen.abort();
    worked_once(&third, &name).await;
    agree(&[&observer, &second, &third]).await;
}

/// The part of launch `name` its records' names hold.
fn convoy(name: &str) -> &str {
    name.split('#').next().expect("a launch's name")
}

// #5497: a host is cut off from the one that observes the repository's change requests, and starts a
// convoy at once, while it still counts that one as the observer. It learns by silence alone that it
// is the observer now, and its convoy finishes though neither link heals.
#[tokio::test(start_paused = true)]
async fn a_convoy_started_just_after_its_observer_is_cut_off_finishes_without_it() {
    let [first, second, third] = three_hosts().await;
    TestDaemon::cut(&first, &second).await;
    TestDaemon::cut(&second, &third).await;
    let alone = dispatch(&second, "alone").await;
    second.wait_row("its lookup unanswered", "checkout", "", |row| text(row, "last_failure_cause_detail").contains("is unreachable")).await;
    worked_once(&second, &alone).await;
    assert!(first.convoy(&alone).is_none() && third.convoy(&alone).is_none(), "it finished alone");

    TestDaemon::heal(&first, &second).await;
    TestDaemon::heal(&second, &third).await;
    agree(&[&first, &second, &third]).await;
}

// Two of the links break in turn. With one gone the two hosts it joined still hold each other's
// records, relayed by the third. With both of its links gone a host is alone: the others hold
// nothing of what it starts, nor it of theirs. Once both have healed, its convoy finishes, as the
// others' did meanwhile, and all three hold the same records.
#[tokio::test(start_paused = true)]
async fn hosts_cut_off_from_each_other_agree_once_the_links_heal() {
    let [first, second, third] = three_hosts().await;
    TestDaemon::cut(&first, &second).await;
    let relayed = dispatch(&second, "relayed").await;
    worked_once(&second, &relayed).await;
    first.wait_logged("convoy", &relayed, "Retired").await;

    TestDaemon::cut(&second, &third).await;
    let alone = dispatch(&second, "alone").await;
    let together = dispatch(&first, "together").await;
    worked_once(&first, &together).await;
    third.wait_logged("convoy", &together, "Retired").await;
    assert!(first.convoy(&alone).is_none() && third.convoy(&alone).is_none(), "a cut link carries nothing");
    assert!(second.convoy(&together).is_none(), "a cut link carries nothing");

    TestDaemon::heal(&first, &second).await;
    TestDaemon::heal(&second, &third).await;
    worked_once(&second, &alone).await;
    agree(&[&first, &second, &third]).await;
    assert!(first.convoy(&alone).is_some() && third.convoy(&alone).is_some() && second.convoy(&together).is_some());
}
