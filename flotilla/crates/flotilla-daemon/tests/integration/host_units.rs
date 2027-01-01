//! A capability hosts have few of, from the need for it to the lease that holds it (#5563). The
//! capabilities here are made up, and only the declarations given to the daemon name them.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND},
    DUMMY_CREW_BINARY,
};
use flotilla_environment::environment::dummy::DUMMY_DEVICE_PROBE;
use flotilla_protocol::{CommandAction, CommandValue, ConvoyExplanation, ConvoyPreview};
use flotilla_resources::{
    resolve_image, FulfilmentGrant, FulfilmentKind, FulfilmentRealisation, ImageCatalogue, ImageLayer, ImageRequest, VesselRequirement,
    WorkflowTemplate, WorkflowTemplateSpec,
};

use crate::{composed_vessels::declare_layers, text};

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
    let convoy = daemon.convoy(&second).expect("the second");
    assert!(convoy.stalls().any(|stall| stall.evidence.contains(LOOM)), "its home notes it: {:?}", convoy.notes.stalls);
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

/// Weaving, given by an image layer and a host with a loom, which `look` says is worth probing for.
fn woven_in_an_image(look: &str) -> String {
    format!(
        "{LOOM}: {{met_by: [host], takes: {LOOM}}}\n\
         {WEAVE}: {{met_by: [image, host], takes: {LOOM}, look: {look}, probe: [{DUMMY_CREW_BINARY}, --version]}}\n"
    )
}

/// The kind whose vessels run an image composed for their work.
const COMPOSED: &str = "composed-weavers";

async fn weaving_in_composed_images(look: &str) -> TestDaemon {
    let daemon = TestDaemon::builder().capabilities(&woven_in_an_image(look)).agent("turn_delay_ms = 600000").start().await;
    declare_layers(&daemon, &[WEAVE]).await;
    let mut kind = daemon.get::<FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("the dummy kind").spec;
    kind.realisation = FulfilmentRealisation::DockerPerVessel { image: None };
    daemon.apply::<FulfilmentKind>(COMPOSED, kind).await;
    daemon
}

async fn start_composed(daemon: &TestDaemon, name: &str) -> CommandValue {
    let mut start = catalog::dispatch(name, CrewMix::Coder.workflow_name(), COMPOSED);
    let CommandAction::ConvoyStart { intent } = &mut start else { panic!("a dispatch starts a convoy") };
    intent.needs = vec![WEAVE.into()];
    daemon.execute(start).await
}

// A kind that composes its image has none to look in, so a host whose look finds something builds
// one with the layer that gives the capability, before any work asks and once. A crew that then
// needs it is placed there. (That the image has the layer is what `composition` compares.)
#[tokio::test(start_paused = true)]
async fn a_host_worth_probing_builds_the_probes_image_once_before_work_asks() {
    let daemon = weaving_in_composed_images("[pwd, -P]").await;
    let built = daemon.wait_row("the probe's image", "image_build", "", |row| text(row, "state") == "Realised").await;
    let layers = daemon.list::<ImageLayer>().await.into_iter().map(|layer| layer.spec);
    let request =
        ImageRequest::builder().project(String::new()).needs([WEAVE.to_owned()].into()).harness_adapters(Default::default()).build();
    let with_the_layer = resolve_image(&ImageCatalogue::new(layers), &request).expect("a composition").identity;
    assert_eq!(text(&built, "composition"), with_the_layer);

    tokio::time::sleep(Duration::from_secs(900)).await;
    assert_eq!(daemon.rows("image_build", "").await.len(), 1, "looking again builds nothing more");
    let started = start_composed(&daemon, "weaver").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    wait_running(&daemon, &daemon.convoy_of("weaver").launch.name).await;
}

// Where the look finds nothing, no image is built, and work that needs the capability is refused.
#[tokio::test(start_paused = true)]
async fn a_host_with_nothing_to_probe_builds_no_image_and_refuses() {
    let daemon = weaving_in_composed_images("[absent-look]").await;
    tokio::time::sleep(Duration::from_secs(900)).await;
    let refused = start_composed(&daemon, "weaver").await;
    let CommandValue::Error { message } = &refused else { panic!("the start is refused: {refused:?}") };
    assert!(message.contains(WEAVE) && message.contains("absent-look"), "it says what the look said: {message}");
    assert!(daemon.rows("image_build_demand", "").await.is_empty(), "nothing is built");
}

// A unit's device reaches the probe that looks for it and the vessel whose lease holds it, and no
// other vessel on the host.
#[tokio::test(start_paused = true)]
async fn only_a_crew_that_holds_the_unit_is_given_its_device() {
    let looms = format!(
        "{LOOM}: {{met_by: [host], takes: {LOOM}, devices: [example/loom=0]}}\n\
         {WEAVE}: {{met_by: [host], takes: {LOOM}, probe: [{DUMMY_DEVICE_PROBE}]}}\n"
    );
    let daemon = TestDaemon::builder().capabilities(&looms).agent("turn_delay_ms = 600000").start().await;
    let plain = started(&daemon, "plain", &[]).await;
    wait_running(&daemon, &plain).await;
    assert_eq!(daemon.counts().devices_given, 0);
    let weaver = started(&daemon, "weaver", &[WEAVE]).await;
    wait_running(&daemon, &weaver).await;
    assert_eq!(daemon.counts().devices_given, 1);
}

/// A drydock that lends `devices`, for crews that weave on a loom it lends, which `probe` finds.
async fn weaving_in_a_drydock(devices: &str, probe: &str, environment: &str) -> TestDaemon {
    let looms = format!(
        "{LOOM}: {{met_by: [host], takes: {LOOM}, devices: [example/loom=0]}}\n\
         {WEAVE}: {{met_by: [host], takes: {LOOM}, probe: [{probe}]}}\n"
    );
    let environment = format!("devices = [{devices}]\n{environment}");
    TestDaemon::builder().capabilities(&looms).environment(&environment).agent("turn_delay_ms = 86400000").start().await
}

fn in_a_drydock(name: &str, needs: &[&str]) -> CommandAction {
    let mut start = catalog::dispatch(name, CrewMix::Coder.workflow_name(), DUMMY_CLOUD_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut start else { panic!("a dispatch starts a convoy") };
    intent.needs = needs.iter().map(ToString::to_string).collect();
    start
}

/// The preview of a start weaving in the drydock.
async fn previewed(daemon: &TestDaemon) -> ConvoyPreview {
    let CommandAction::ConvoyStart { intent } = in_a_drydock("weaver", &[WEAVE]) else { panic!("a start") };
    let previewed = daemon.execute(CommandAction::ConvoyPreview { intent }).await;
    let CommandValue::ConvoyPreviewed { preview } = previewed else { panic!("a preview: {previewed:?}") };
    serde_json::from_value(preview).expect("a preview")
}

/// Why a preview rules the drydock's kind out for weaving; empty where it does not.
async fn ruled_out(daemon: &TestDaemon) -> String {
    let preview = previewed(daemon).await;
    assert_eq!(preview.ready, preview.refusals.is_empty(), "{preview:?}");
    preview.refusals.into_iter().map(|refusal| refusal.reason).collect()
}

// A drydock's kind has a unit's device where its drydock offers it, and takes work that needs what
// the device can do only once a look in a vessel of that drydock found it. Until then a preview says
// why not, as it does of a Docker kind. So does a start where a look found nothing; while the look is
// under way the start waits for it (#6152).
#[tokio::test(start_paused = true)]
async fn a_drydocks_kind_takes_work_for_a_device_once_a_look_found_what_it_can_do() {
    const DEVICE: &str = "\"example/loom=0\"";
    for (devices, probe, environment, why) in [
        ("", DUMMY_DEVICE_PROBE, "", "no device example/loom=0"),
        (DEVICE, "absent-loom", "", "absent-loom: not present"),
        (DEVICE, DUMMY_DEVICE_PROBE, "realise_delay_ms = 86400000", "being looked at"),
    ] {
        let daemon = weaving_in_a_drydock(devices, probe, environment).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        let reason = ruled_out(&daemon).await;
        assert!(reason.contains(WEAVE) && reason.contains(why), "{why}: {reason}");
        let started = tokio::time::timeout(Duration::from_secs(20), daemon.execute(in_a_drydock("weaver", &[WEAVE]))).await;
        match started {
            Ok(CommandValue::Error { message }) => assert!(environment.is_empty() && message.contains(why), "{message}"),
            Ok(other) => panic!("{other:?}"),
            Err(_) => assert!(!environment.is_empty(), "nothing is left to wait for: {why}"),
        }
    }
}

// The vessel whose lease holds the unit is given its device, and no other. While it holds it a
// later look is refused, and what was found stands: the next crew is placed, waits for the unit and
// starts once it is free.
#[tokio::test(start_paused = true)]
async fn a_drydocks_device_goes_to_the_crew_that_holds_its_unit() {
    let daemon = weaving_in_a_drydock("\"example/loom=0\"", DUMMY_DEVICE_PROBE, "").await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(ruled_out(&daemon).await, "");
    let mut names = Vec::new();
    for (role, needs) in [("plain", &[][..]), ("first", &[WEAVE])] {
        let started = daemon.execute(in_a_drydock(role, needs)).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
        let name = daemon.convoy_of(role).launch.name.clone();
        wait_running(&daemon, &name).await;
        names.push(name);
    }
    let mut given = Vec::new();
    for row in daemon.rows("environment", "").await {
        given.extend(daemon.vendor().devices(text(&row, "resource.name")).into_iter().map(|_| text(&row, "resource.name").to_owned()));
    }
    let [holder] = &given[..] else { panic!("one vessel has the device: {given:?}") };
    let (first, _) = names[1].split_once('#').expect("a numbered convoy");
    assert!(holder.contains(first), "{holder} is not {}'s", names[1]);

    tokio::time::sleep(Duration::from_secs(900)).await;
    let started = daemon.execute(in_a_drydock("second", &[WEAVE])).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let second = daemon.convoy_of("second").launch.name.clone();
    tokio::time::sleep(Duration::from_secs(300)).await;
    let waiting = explain(&daemon, &second).await.waiting_vessels;
    assert!(waiting.values().any(|reason| reason.contains(LOOM)), "{waiting:?}");
    // #6076: a preview says what the drydock said of its room.
    let preview = previewed(&daemon).await;
    let placement = preview.fields.iter().find(|field| field.name == "placement").expect("a placement");
    let full = format!("no room: {holder} holds example/loom=0");
    assert!(preview.ready && placement.notes.iter().any(|note| note.ends_with(&full)), "{full}: {preview:?}");
    daemon.execute(CommandAction::ConvoyAbandon { namespace: None, name: names[1].clone(), reason: "done".into() }).await;
    wait_running(&daemon, &second).await;
}

// A look whose vessel ends as it is made says so and leaves none behind, which would hold the
// device from every later look: the next finds what is there.
#[tokio::test(start_paused = true)]
async fn a_look_whose_vessel_ends_as_it_is_made_leaves_none_behind() {
    let daemon = weaving_in_a_drydock("\"example/loom=0\"", DUMMY_DEVICE_PROBE, "").await;
    daemon.vendor().exit_agents(Some("no such library"));
    tokio::time::sleep(Duration::from_secs(400)).await;
    let reason = ruled_out(&daemon).await;
    assert!(reason.contains("no such library"), "{reason}");
    assert_eq!(daemon.counts().live_environments, 0);
    daemon.vendor().exit_agents(None);
    tokio::time::sleep(Duration::from_secs(400)).await;
    assert_eq!(ruled_out(&daemon).await, "");
}
