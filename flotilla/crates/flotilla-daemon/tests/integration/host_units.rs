//! A capability hosts have few of, from the need for it to the lease that holds it (#5563). The
//! capabilities here are made up, and only the declarations given to the daemon name them.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND},
    DUMMY_CREW_BINARY,
};
use flotilla_protocol::{CommandAction, CommandValue, ConvoyExplanation};
use flotilla_resources::{FulfilmentGrant, FulfilmentKind, VesselRequirement, WorkflowTemplate, WorkflowTemplateSpec};

use crate::text;

const WEAVE: &str = "test:weave";
const LOOM: &str = "test:loom";

/// A loom each host has few of, which weaving takes too; `probe` is what looks for one.
fn looms(probe: &str) -> String {
    format!("{LOOM}: {{met_by: [host], takes: {LOOM}}}\n{WEAVE}: {{met_by: [host], takes: {LOOM}, probe: [{probe}, --version]}}\n")
}

/// A daemon whose crews' environments have a loom, and whose crews keep working.
async fn weaving(settings: &str) -> TestDaemon {
    TestDaemon::builder().capabilities(&looms(DUMMY_CREW_BINARY)).settings(settings).agent("turn_delay_ms = 600000").start().await
}

async fn start(daemon: &TestDaemon, name: &str, workflow: &str, needs: &[&str]) -> CommandValue {
    let mut start = catalog::dispatch(name, workflow, DUMMY_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut start else { panic!("a dispatch starts a convoy") };
    intent.needs = needs.iter().map(ToString::to_string).collect();
    daemon.execute(start).await
}

/// Starts convoy `role`, returning the name its records go by.
async fn started(daemon: &TestDaemon, role: &str, needs: &[&str]) -> String {
    let started = start(daemon, role, CrewMix::Coder.workflow_name(), needs).await;
    let CommandValue::ConvoyStarted { .. } = started else { panic!("start {role}: {started:?}") };
    daemon.convoy_of(role).launch.name.clone()
}

async fn explain(daemon: &TestDaemon, name: &str) -> ConvoyExplanation {
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: name.into() };
    let CommandValue::ConvoyExplanation(explained) = daemon.execute(explain).await else { panic!("an explanation of {name}") };
    *explained
}

/// The convoy of each realised vessel.
async fn running(daemon: &TestDaemon) -> Vec<String> {
    let mut convoys: Vec<_> = daemon
        .rows("vessel", "")
        .await
        .iter()
        .filter(|row| text(row, "state") == "Realised")
        .map(|row| text(row, "convoy").to_owned())
        .collect();
    convoys.sort();
    convoys
}

async fn wait_running(daemon: &TestDaemon, name: &str) {
    daemon.wait_row(name, "vessel", "", |row| text(row, "convoy") == name && text(row, "state") == "Realised").await;
}

// A host that found a loom and says nothing of how many lends one at a time. A second crew needing
// it, by either name for it, waits, and explain says for what; it starts once the first ends. A
// crew that needs none starts beside them.
#[tokio::test(start_paused = true)]
async fn a_second_crew_waits_for_the_one_unit_and_starts_when_the_first_ends() {
    let daemon = weaving("").await;
    let first = started(&daemon, "first", &[WEAVE]).await;
    wait_running(&daemon, &first).await;
    let second = started(&daemon, "second", &[LOOM]).await;
    let plain = started(&daemon, "plain", &[]).await;
    wait_running(&daemon, &plain).await;
    tokio::time::sleep(Duration::from_secs(300)).await;
    let mut beside = vec![first.clone(), plain];
    beside.sort();
    assert_eq!(running(&daemon).await, beside, "the second waits");

    let waiting = explain(&daemon, &second).await.waiting_vessels;
    let [reason] = waiting.values().collect::<Vec<_>>()[..] else { panic!("one vessel waits: {waiting:?}") };
    assert!(reason.contains(LOOM), "it says what for: {reason}");
    assert!(explain(&daemon, &first).await.waiting_vessels.is_empty(), "a running crew waits for nothing");

    let abandoned = daemon.execute(CommandAction::ConvoyAbandon { namespace: None, name: first, reason: "done".into() }).await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "{abandoned:?}");
    wait_running(&daemon, &second).await;
    assert!(explain(&daemon, &second).await.waiting_vessels.is_empty());
}

// A host lends as many at a time as its settings say.
#[tokio::test(start_paused = true)]
async fn a_host_lends_as_many_units_as_its_settings_say() {
    let daemon = weaving(&format!("[units]\n\"{LOOM}\" = 2\n")).await;
    for name in ["first", "second"] {
        let name = started(&daemon, name, &[WEAVE]).await;
        wait_running(&daemon, &name).await;
    }
    started(&daemon, "third", &[WEAVE]).await;
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(running(&daemon).await.len(), 2, "the third waits");
}

// A kind whose environment has none is refused with what its probe said, though its manifest claims
// one: what a host gives is found, never declared.
#[tokio::test(start_paused = true)]
async fn a_kind_without_the_finding_is_refused_with_its_reason() {
    let daemon = TestDaemon::builder().capabilities(&looms("absent-loom")).start().await;
    let mut kind = daemon.get::<FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("the dummy kind").spec;
    kind.grants.insert(FulfilmentGrant(WEAVE.into()));
    daemon.apply::<FulfilmentKind>(DUMMY_FULFILMENT_KIND, kind).await;
    let refused = start(&daemon, "weave", CrewMix::Coder.workflow_name(), &[WEAVE]).await;
    let CommandValue::Error { message } = &refused else { panic!("the start is refused: {refused:?}") };
    assert!(message.contains(WEAVE) && message.contains("absent-loom: not present"), "{message}");
}

// A convoy whose own vessels need more of a unit than its host allows could only wait for itself,
// so its start is refused, saying so.
#[tokio::test(start_paused = true)]
async fn a_convoy_that_could_only_wait_for_itself_is_refused() {
    let daemon = weaving("").await;
    let template = CrewMix::Coder.workflow(1);
    let crew = template.roles[0].clone();
    let vessels = ["warp", "weft"].map(|name| {
        VesselRequirement::builder().name(name.into()).crew(vec![crew.clone()]).needs([WEAVE.parse().expect("need")].into()).build()
    });
    let workflow = WorkflowTemplateSpec { roles: Vec::new(), vessels: vessels.into(), ..template };
    daemon.apply::<WorkflowTemplate>("two-weavers", workflow).await;
    let refused = start(&daemon, "weave", "two-weavers", &[]).await;
    let CommandValue::Error { message } = &refused else { panic!("the start is refused: {refused:?}") };
    assert!(message.contains(&format!("needs 2 of {LOOM}")), "{message}");
}
