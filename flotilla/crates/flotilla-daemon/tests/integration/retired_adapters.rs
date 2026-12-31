//! An agent adapter removed from a host on purpose: until an operator accepts that, the host takes
//! no crews run directly on it, while a vendor's vessels, whose images bring their own agents,
//! are still placed.

use flotilla_daemon_testkit::{daemon::TestDaemon, fearnought::ProbeAnswer};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{CommandAction, CommandValue};
use flotilla_resources::Host;
use serde_json::json;

use crate::{
    closed_hosts::{ask, preview},
    fearnought::probe,
    host_direct_kind, text,
};

const RETIRED: &str = "claude-code";

/// The command the refusal and the condition name for `daemon`'s host.
fn command(daemon: &TestDaemon) -> String {
    format!("flotilla host {} accept-adapters", daemon.host_name())
}

/// A preview and a start on `kind` are each refused, naming the missing adapter and the command
/// that accepts its absence.
async fn refused(daemon: &TestDaemon, kind: &str) {
    let told = |reason: &str| reason.contains(RETIRED) && reason.contains(&command(daemon));
    let preview = preview(daemon, Some(kind)).await;
    assert!(!preview.ready && preview.refusals.iter().any(|refusal| told(&refusal.reason)), "{preview:?}");
    let started = ask(daemon, "convoy.start", Some(kind)).await;
    assert_eq!(started["status"], json!("refused"), "{started}");
    assert!(told(started["reason"].as_str().unwrap_or_default()), "{started}");
}

async fn condition(daemon: &TestDaemon) -> Option<String> {
    let status = daemon.list::<Host>().await.into_iter().next().expect("the host").status.expect("a status");
    status.conditions.into_iter().find(|condition| condition.condition_type == "CapabilityRegression").map(|condition| condition.message)
}

/// Dispatches a crew onto `kind`, and waits until it has its vessel.
async fn takes_a_crew(daemon: &TestDaemon, kind: &str) {
    let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
    daemon.wait_row("a crew", "vessel", "", |row| text(row, "convoy") == convoy && text(row, "state") == "Realised").await;
}

#[tokio::test(start_paused = true)]
async fn a_host_takes_crews_again_once_a_removed_adapter_is_accepted() {
    let (host, answer) = probe(ProbeAnswer::Found);
    let daemon = TestDaemon::builder().host_direct(true).claude_code(answer).agent("turn_delay_ms = 600000").start().await;
    let kind = host_direct_kind(&daemon).await;
    assert!(preview(&daemon, Some(&kind)).await.ready);

    host.send_replace(ProbeAnswer::Absent);
    let daemon = daemon.restart().await;
    refused(&daemon, &kind).await;
    assert!(condition(&daemon).await.is_some_and(|message| message.contains(&command(&daemon))));
    let daemon = daemon.restart().await;
    refused(&daemon, &kind).await;

    let accepted = daemon.execute(CommandAction::HostAcceptAdapters {}).await;
    let CommandValue::HostAdaptersAccepted { dropped, expected, .. } = &accepted else { panic!("not accepted: {accepted:?}") };
    assert_eq!(dropped.iter().collect::<Vec<_>>(), [RETIRED]);
    assert!(!expected.is_empty() && !expected.contains(RETIRED), "{expected:?}");
    assert_eq!(condition(&daemon).await, None);
    takes_a_crew(&daemon, &kind).await;

    let daemon = daemon.restart().await;
    assert_eq!(condition(&daemon).await, None);
    takes_a_crew(&daemon, &kind).await;
    let again = daemon.execute(CommandAction::HostAcceptAdapters {}).await;
    assert!(matches!(&again, CommandValue::HostAdaptersAccepted { dropped, .. } if dropped.is_empty()), "{again:?}");
}

// The same host condition closes neither the host's containers nor a drydock it drives.
#[tokio::test(start_paused = true)]
async fn a_missing_adapter_leaves_the_kinds_whose_images_bring_their_own_open() {
    let (host, answer) = probe(ProbeAnswer::Found);
    let daemon = TestDaemon::builder().claude_code(answer).agent("turn_delay_ms = 600000").start().await;
    host.send_replace(ProbeAnswer::Absent);
    let daemon = daemon.restart().await;
    for kind in [DUMMY_FULFILMENT_KIND, DUMMY_CLOUD_FULFILMENT_KIND] {
        takes_a_crew(&daemon, kind).await;
    }
    assert!(condition(&daemon).await.is_some_and(|message| message.contains(RETIRED)));
}
