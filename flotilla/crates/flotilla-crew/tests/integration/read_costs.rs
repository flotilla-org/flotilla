//! What the reconciles' reads cost (#3108 read-cost audit): a read of one convoy's records reads
//! a number that does not grow with the unrelated records held.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use flotilla_capability_contract::{CredentialCapability, SessionCapabilitySource};
use flotilla_crew::{
    convoy::ConvoyReconciler,
    crew_capabilities::{refresh_cards, CapabilityCardTracker, CardRecords, CardScope},
    reconcilers::vessel::ConvoyVesselWake,
};
use flotilla_engine_convoys_testkit::{agent, convoy, single_agent, EngineConvoysHome, EngineHome, KeyedGets};
use flotilla_provisioning_testkit::{EngineFixture, OtherHome, TerminalsFixture};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    account_access::AccountRecords,
    address::{artifact_address, record_name},
    convoy_reads,
    convoy_records::OpenLaunches,
    crew_sessions::{self, CrewSession, CrewState},
    held_convoys::HeldConvoys,
    terminal_records::TerminalLaunchFacts,
    vessel_reads,
    vessel_records::{environment_vessels, EnvironmentVessel},
    Artifact, ArtifactSpec, ConvoySpec, EnvironmentSpec, HostDirectEnvironmentSpec, VesselRequirement,
};
use flotilla_store::load_metrics::{attributed, CallerReads};

use crate::common::meta;
use flotilla_provisioning::engine::artifacts::EngineArtifactChanges;

const NAMESPACE: &str = "flotilla";

/// The launches read, and the keyed gets made, by one convoy's `of_convoy`, with `others` other
/// convoys each holding a launch of its work.
async fn launches_read_by_of_convoy(others: usize) -> (u64, KeyedGets) {
    let home = EngineHome::open_in("home", NAMESPACE);
    let (engine, convoys) = (&home.engine.engine, &home.convoys);
    let mut launches = Vec::new();
    for n in 0..=others {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
        let launch = convoys.launch(convoy(&format!("convoy-{n}"), spec, single_agent("coder"))).await;
        engine.vessels.request(&launch, "work", "host");
        launches.push(launch);
    }

    let vessels = &engine.vessels.vessels;
    let before = (vessels.launches_read(), convoys.keyed_gets());
    let read = convoys.reads().vessels().expect("vessels").of_convoy(&launches[0]).expect("of convoy");
    assert_eq!(read.iter().map(|launch| launch.convoy.as_str()).collect::<Vec<_>>(), [launches[0].as_str()]);
    (vessels.launches_read() - before.0, convoys.keyed_gets() - before.1)
}

// Behaviour: a convoy's vessel launches are read by its works' launch index, not by reading every
// launch at every home and keeping its own.
#[tokio::test(start_paused = true)]
async fn a_convoys_vessels_are_read_without_the_others() {
    let (small, small_gets) = launches_read_by_of_convoy(5).await;
    let (large, large_gets) = launches_read_by_of_convoy(60).await;
    assert_eq!(small, 1, "only the convoy's one launch is read");
    assert_eq!(large, small, "the cost does not grow with the other convoys' launches");
    assert_eq!(small_gets, KeyedGets::default(), "its vessels are found by the convoy they name: no record is got");
    assert_eq!(large_gets, small_gets, "the keyed gets do not grow with the other convoys");
}

/// The launches read, and the keyed gets made, by one convoy's pass finding its placed vessel,
/// with `others` other convoys each holding a launch of its work.
async fn launches_read_by_a_pass(others: usize) -> (u64, KeyedGets) {
    let home = EngineHome::open_in("home", NAMESPACE);
    let (engine, convoys) = (&home.engine.engine, &home.convoys);
    let mut launches = Vec::new();
    for n in 0..=others {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
        let launch = convoys.launch(convoy(&format!("convoy-{n}"), spec, single_agent("coder"))).await;
        engine.vessels.request(&launch, "work", "host");
        launches.push(launch);
    }
    let passed = home.convoy(&launches[0]);
    let reconciler = ConvoyReconciler::new(
        Arc::clone(convoys.reads()),
        Arc::new(flotilla_provisioning_testkit::hosts::HeldHosts::default()),
        convoys.path(),
        crate::common::detached_messages(),
        NAMESPACE,
    );

    let vessels = &engine.vessels.vessels;
    let before = (vessels.launches_read(), convoys.keyed_gets());
    reconciler.pass(&passed).await.expect("prepare");
    (vessels.launches_read() - before.0, convoys.keyed_gets() - before.1)
}

// Behaviour: a pass finds whether its convoy has a vessel by its works' launch index, not by
// listing every vessel at every home and keeping its own.
#[tokio::test(start_paused = true)]
async fn a_pass_reads_its_convoys_vessels_without_the_others() {
    let (small, small_gets) = launches_read_by_a_pass(5).await;
    let (large, large_gets) = launches_read_by_a_pass(60).await;
    assert_eq!(small, 1, "only the convoy's one launch is read");
    assert_eq!(large, small, "the cost does not grow with the other convoys' launches");
    assert_eq!(small_gets, KeyedGets::default(), "its vessels are found by the convoy they name: no record is got");
    assert_eq!(large_gets, small_gets, "the keyed gets do not grow with the other convoys");
}

/// Publishes convoy `convoy`'s brief artifact for `role`, replacing any earlier one.
async fn publish_brief(home: &EngineHome, convoy: &str, role: &str) {
    let name = record_name(&artifact_address(convoy, role, "brief", convoy).expect("artifact address")).expect("record name");
    let artifacts = home.keyed::<Artifact>();
    let spec = ArtifactSpec::builder()
        .convoy(convoy.to_owned())
        .producer(role.to_owned())
        .kind("brief".to_owned())
        .subject(convoy.to_owned())
        .digest(format!("{:064}", flotilla_resources::clock::now().timestamp_nanos_opt().unwrap_or_default()))
        .size(12)
        .media_type("text/markdown".to_owned())
        .expires_at(flotilla_resources::clock::now() + chrono::Duration::days(3650))
        .build();
    match artifacts.get(NAMESPACE, &name).await {
        Ok(prior) => {
            artifacts.update(NAMESPACE, &meta(&name), &prior.metadata.resource_version, spec).await.expect("replace brief");
        }
        Err(_) => {
            artifacts.create(NAMESPACE, &meta(&name), spec).await.expect("publish brief");
        }
    }
}

/// The vessel launches rechecked, and the launches read and keyed gets made, when one convoy's brief
/// artifact changes with `others` other convoys each holding a launch.
async fn queued_by_one_brief(others: usize) -> (Vec<String>, u64, KeyedGets) {
    let home = EngineHome::open_in("home", NAMESPACE);
    let (engine, convoys) = (&home.engine.engine, &home.convoys);
    let mut launches = Vec::new();
    for n in 0..=others + 1 {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
        let launch = convoys.launch(convoy(&format!("convoy-{n}"), spec, single_agent("coder"))).await;
        let vessel = engine.vessels.request(&launch, "work", "host");
        launches.push((launch, vessel));
    }

    let accounts: Arc<dyn AccountRecords> = Arc::clone(&home.engine.ports.accounts);
    // Briefs are the engine's: written through the surface's Artifact port, heard in the store's log.
    let artifact_changes = Arc::new(EngineArtifactChanges::new(Arc::clone(home.service())));
    let wake = ConvoyVesselWake::new(Arc::clone(convoys.reads()), artifact_changes, accounts);
    let (sender, mut queued) = tokio::sync::mpsc::channel(256);
    let waking = tokio::spawn(wake.recheck(NAMESPACE.to_owned(), sender));

    // The wake's watches open after it is spawned: the first convoy's brief is published until it
    // is heard.
    let (warm, warm_vessel) = &launches[0];
    let heard = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            publish_brief(&home, warm, "coder").await;
            // The launches' first sight, made before the wake followed them, may come first.
            while let Ok(Some(name)) = tokio::time::timeout(Duration::from_millis(50), queued.recv()).await {
                if name == *warm_vessel {
                    return name;
                }
            }
        }
    })
    .await
    .expect("the wake hears a brief");
    assert_eq!(&heard, warm_vessel);
    // The settle lets any earlier publish's wake finish its read before the count starts.
    tokio::time::sleep(Duration::from_millis(100)).await;
    while queued.try_recv().is_ok() {}

    let vessels = &engine.vessels.vessels;
    let before = (vessels.launches_read(), convoys.keyed_gets());
    let (changed, _) = &launches[1];
    publish_brief(&home, changed, "coder").await;
    let mut names = vec![tokio::time::timeout(Duration::from_secs(5), queued.recv()).await.expect("queued").expect("open queue")];
    tokio::time::sleep(Duration::from_millis(100)).await;
    while let Ok(name) = queued.try_recv() {
        names.push(name);
    }
    waking.abort();
    (names, vessels.launches_read() - before.0, convoys.keyed_gets() - before.1)
}

// Behaviour: a convoy change that leaves what its vessels' plans read where it was, such as a
// subject linked, rechecks none of them; one that moves it, such as the convoy failing, rechecks
// its vessel. Each vessel was planned again at every change of its convoy.
#[tokio::test(start_paused = true)]
async fn a_convoy_change_rechecks_its_vessels_only_when_what_they_plan_on_moves() {
    let home = EngineHome::open_in("home", NAMESPACE);
    let (engine, convoys) = (&home.engine.engine, &home.convoys);
    let mut launched = Vec::new();
    for name in ["warm", "linked", "failed"] {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
        let launch = convoys.launch(convoy(name, spec.clone(), single_agent("coder"))).await;
        let vessel = engine.vessels.request(&launch, "work", "host");
        launched.push((convoy(&launch, spec, single_agent("coder")), vessel));
    }
    let accounts: Arc<dyn AccountRecords> = Arc::clone(&home.engine.ports.accounts);
    // Briefs are the engine's: written through the surface's Artifact port, heard in the store's log.
    let artifact_changes = Arc::new(EngineArtifactChanges::new(Arc::clone(home.service())));
    let wake = ConvoyVesselWake::new(Arc::clone(convoys.reads()), artifact_changes, accounts);
    let (sender, mut queued) = tokio::sync::mpsc::channel(256);
    let waking = tokio::spawn(wake.recheck(NAMESPACE.to_owned(), sender));

    // The wake's watches open after it is spawned: the first convoy's brief is published until it
    // is heard.
    let (warm, warm_vessel) = &launched[0];
    // The launches' writes are told to the wake by the store's follower whenever it next runs,
    // which may be after the wake subscribed: then the wake's first sight of a convoy is that
    // write's, and comes here.
    let mut sighted = Vec::new();
    let heard = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            publish_brief(&home, &warm.name, "coder").await;
            while let Ok(Some(name)) = tokio::time::timeout(Duration::from_millis(50), queued.recv()).await {
                if name == *warm_vessel {
                    return name;
                }
                sighted.push(name);
            }
        }
    })
    .await
    .expect("the wake hears a brief");
    assert_eq!(&heard, warm_vessel);

    let (linked, linked_vessel) = &launched[1];
    let subject = |id: &str| flotilla_protocol::Subject {
        kind: flotilla_protocol::SubjectKind::ChangeRequest,
        source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "org/repo".into() },
        id: id.into(),
    };
    let link = |id: &'static str| {
        let path = convoys.path();
        let subject = subject(id);
        async move { path.link(linked, &subject, flotilla_resources::SubjectDiscoverySource::Operator, "alice").await.expect("link") }
    };
    // The wake's first sight of the convoy rechecks its vessel: it knows nothing the plan read.
    // That sight is the launch's write, heard above or still to come, or else this link's.
    link("5").await;
    if !sighted.contains(linked_vessel) {
        tokio::time::timeout(Duration::from_secs(5), async { while queued.recv().await.expect("open queue") != *linked_vessel {} })
            .await
            .expect("the first sight rechecks");
    }
    link("6").await;
    let (failed, failed_vessel) = &launched[2];
    convoys.path().fail(failed, "operator", "failed").await.expect("fail the convoy");
    // Each wake before the failure's is queued before it.
    let mut before = Vec::new();
    loop {
        let name = tokio::time::timeout(Duration::from_secs(5), queued.recv()).await.expect("the failure rechecks").expect("open queue");
        if &name == failed_vessel {
            break;
        }
        before.push(name);
    }
    waking.abort();
    assert!(!before.contains(linked_vessel), "a linked subject moves nothing its vessel plans on: {before:?}");
}

/// The vessels credential delivery finds in the shared environment, and the launches read and
/// keyed gets made finding them, with `others` other convoys each holding a ready vessel
/// and a starting crew in an environment of its own. Two convoys' vessels are realised in the
/// shared environment, which no vessel holds, as a host's own environment is held.
async fn vessels_in_one_environment(others: usize) -> (Vec<EnvironmentVessel>, u64, KeyedGets) {
    let home = EngineHome::open_in("home", NAMESPACE);
    let (engine, convoys) = (&home.engine.engine, &home.convoys);
    for n in 0..others + 2 {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
        let launch = convoys.launch(convoy(&format!("convoy-{n}"), spec, single_agent("coder"))).await;
        let vessel = engine.vessels.request(&launch, "work", "host");
        let environment = if n < 2 { "shared".to_owned() } else { format!("env-{n}") };
        engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", &environment));
        engine.vessels.ready(&vessel, &environment);
    }
    if others == 5 {
        let every = environment_vessels(convoys.reads().as_ref(), None).expect("every environment's vessels").vessels;
        assert_eq!(every.len(), others + 2, "a full pass finds every vessel: {every:?}");
    }

    let launches = engine.vessels.vessels.launches_read();
    let gets = convoys.keyed_gets();
    let found = environment_vessels(convoys.reads().as_ref(), Some(&BTreeSet::from(["shared".to_owned()])));
    (found.expect("vessels").vessels, engine.vessels.vessels.launches_read() - launches, convoys.keyed_gets() - gets)
}

// Behaviour: credential delivery to one environment reads that environment's vessels and their
// convoys' records by key, not every vessel at this home and every convoy they serve.
#[tokio::test(start_paused = true)]
async fn an_environments_credential_vessels_are_read_without_the_others() {
    let (small, small_launches, small_gets) = vessels_in_one_environment(5).await;
    let (large, large_launches, large_gets) = vessels_in_one_environment(60).await;
    for found in [&small, &large] {
        let convoys: Vec<_> = found.iter().map(|vessel| vessel.convoy.as_str()).collect();
        assert_eq!(convoys.len(), 2, "the shared environment's two vessels: {found:?}");
        assert!(found.iter().all(|vessel| vessel.environment == "shared" && vessel.live && vessel.requirement.name == "work"));
    }
    assert_eq!(small_launches, 0, "each vessel is read by key: no launch is listed, scanned or read through an index");
    assert_eq!(large_launches, small_launches, "the cost does not grow with the other convoys");
    assert_eq!(
        small_gets,
        KeyedGets { environments: 1, vessels: 4, convoys: 2, terminals: 0 },
        "the environment, each of its two vessels and that vessel's newest launch, and their two convoys are got"
    );
    assert_eq!(large_gets, small_gets, "the keyed gets do not grow with the other convoys");
}

/// Credentials and endpoints as delivered: none.
struct NothingDelivered;

#[async_trait::async_trait]
impl SessionCapabilitySource for NothingDelivered {
    async fn credentials(&self, _: &str, _: &BTreeSet<String>) -> Result<Vec<CredentialCapability>, String> {
        Ok(Vec::new())
    }
}

/// The terminal and vessel launches read, and the keyed gets made, refreshing the capability
/// cards `scope` names of the convoys launched, with `others` other convoys each holding a running
/// crew in an environment of its own. The first two convoys' crews run in the shared environment.
async fn read_by_cards(others: usize, scope: impl FnOnce(&[String]) -> CardScope) -> (u64, u64, KeyedGets) {
    let home = EngineHome::open_in("home", NAMESPACE);
    let (engine, convoys) = (&home.engine.engine, &home.convoys);
    let host_direct = EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host".into(), repo_default_dir: "/repo".into() }),
        ..Default::default()
    };
    engine.environments.request("shared", &host_direct, None);
    let mut launches = Vec::new();
    for n in 0..others + 2 {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
        let launch = convoys.launch(convoy(&format!("convoy-{n}"), spec, single_agent("coder"))).await;
        let vessel = engine.vessels.request(&launch, "work", "host");
        launches.push(launch);
        let environment = if n < 2 { "shared".to_owned() } else { format!("env-{n}") };
        if n >= 2 {
            engine.environments.request(&environment, &host_direct, None);
        }
        let session = engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", &environment));
        engine.terminals.ready(&session, &format!("{session}-runtime"), &TerminalLaunchFacts::default());
    }
    // The joins are filled once, at their first read, as a running daemon's already are.
    convoy_reads::listed(convoys.reads().as_ref()).expect("the convoys");
    let tracker = CapabilityCardTracker::with_message_path(crate::common::detached_messages());
    let cards = CardRecords { fulfilment_kinds: home.keyed() };
    let scope = scope(&launches);

    let before = (engine.terminals.terminals.launches_read(), engine.vessels.vessels.launches_read(), convoys.keyed_gets());
    refresh_cards(&cards, NAMESPACE, &NothingDelivered, &tracker, Arc::clone(convoys.reads()), &*home.engine.ports.accounts, &scope)
        .await
        .expect("the cards are refreshed");
    (
        engine.terminals.terminals.launches_read() - before.0,
        engine.vessels.vessels.launches_read() - before.1,
        convoys.keyed_gets() - before.2,
    )
}

// Behaviour: refreshing one environment's capability cards reads that environment's sessions
// through its index, and each one's newest launch, vessel, convoy and environment by key, not
// every session at this home.
#[tokio::test(start_paused = true)]
async fn an_environments_cards_are_refreshed_without_the_others() {
    let shared = |_: &[String]| CardScope { environments: BTreeSet::from(["shared".to_owned()]), ..CardScope::default() };
    let (small_terminals, small_vessels, small_gets) = read_by_cards(5, shared).await;
    let (large_terminals, large_vessels, large_gets) = read_by_cards(60, shared).await;
    assert_eq!(
        small_terminals, 4,
        "only the shared environment's two launches are read through its index, and again as their convoys are composed"
    );
    assert_eq!(large_terminals, small_terminals, "the cost does not grow with the other environments' sessions");
    assert_eq!(small_vessels, 0, "each card's vessel, and each composed convoy's work's newest launch, is read by key");
    assert_eq!(large_vessels, small_vessels, "the vessel launches read do not grow with the other convoys");
    assert_eq!(
        small_gets,
        KeyedGets { vessels: 4, convoys: 2, environments: 2, terminals: 2 },
        "each card gets its session's newest launch, its vessel and its environment once; its convoy's view is composed from its \
         record and its work's newest launch, each read by key"
    );
    assert_eq!(large_gets, small_gets, "the keyed gets do not grow with the other convoys");
}

// Behaviour: refreshing one convoy's capability cards, as its account binding wakes it, reads its vessels through its works' launch index and its sessions
// through each vessel's, not every session at this home.
#[tokio::test(start_paused = true)]
async fn a_convoys_cards_are_refreshed_without_the_others() {
    let first = |launches: &[String]| CardScope { convoys: BTreeSet::from([launches[0].clone()]), ..CardScope::default() };
    let (small_terminals, small_vessels, small_gets) = read_by_cards(5, first).await;
    let (large_terminals, large_vessels, large_gets) = read_by_cards(60, first).await;
    assert_eq!(
        small_terminals, 2,
        "only the convoy's one session launch is read through its vessel's index, by the card and by its convoy's composition"
    );
    assert_eq!(large_terminals, small_terminals, "the cost does not grow with the other convoys' sessions");
    assert_eq!(small_vessels, 1, "only the convoy's one vessel launch is read through its work's launch index, by the card");
    assert_eq!(large_vessels, small_vessels, "the vessel launches read do not grow with the other convoys");
    assert_eq!(
        small_gets,
        KeyedGets { vessels: 1, convoys: 1, environments: 1, terminals: 1 },
        "the convoy is got once as its view is composed, with its work's newest launch by key; the card \
         gets its session's newest launch and its environment once, and reuses the vessel its index read"
    );
    assert_eq!(large_gets, small_gets, "the keyed gets do not grow with the other convoys");
}

// Behaviour: a brief artifact queues only the vessels of the convoy it belongs to, read by that
// convoy's launch index, not every vessel at this home.
#[tokio::test(start_paused = true)]
async fn a_brief_queues_only_its_convoys_vessels() {
    let (small, small_read, small_gets) = queued_by_one_brief(5).await;
    let (large, large_read, large_gets) = queued_by_one_brief(60).await;
    assert_eq!(small.len(), 1, "only the brief's convoy's vessel is queued: {small:?}");
    assert_eq!(large.len(), 1, "only the brief's convoy's vessel is queued: {large:?}");
    assert_eq!(small_read, 1, "only that convoy's launch is read");
    assert_eq!(large_read, small_read, "the cost does not grow with the other convoys");
    assert_eq!(small_gets, KeyedGets { convoys: 1, ..KeyedGets::default() }, "the brief's convoy is looked up, and its vessels by it");
    assert_eq!(large_gets, small_gets, "the keyed gets do not grow with the other convoys");
}

/// The launches queued, and the vessels looked at, when a brief is written for a convoy not yet
/// admitted, as admission writes it, with `others` convoys each holding a launch.
async fn looked_at_by_a_brief_before_its_convoy(others: usize) -> (Vec<String>, u64) {
    let home = EngineHome::open_in("home", NAMESPACE);
    let (engine, convoys) = (&home.engine.engine, &home.convoys);
    for n in 0..others {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
        let launch = convoys.launch(convoy(&format!("convoy-{n}"), spec, single_agent("coder"))).await;
        engine.vessels.request(&launch, "work", "host");
    }
    home.views_caught_up().await;
    let accounts: Arc<dyn AccountRecords> = Arc::clone(&home.engine.ports.accounts);
    let artifact_changes = Arc::new(EngineArtifactChanges::new(Arc::clone(home.service())));
    let wake = ConvoyVesselWake::new(Arc::clone(convoys.reads()), artifact_changes, accounts);
    let (sender, mut queued) = tokio::sync::mpsc::channel(256);
    let caller = Arc::new(CallerReads::named("wake under test"));
    let waking = tokio::spawn(attributed(Arc::clone(&caller), wake.recheck(NAMESPACE.to_owned(), sender)));
    // The wake follows from here on: what it was told of the launches made before is read first.
    tokio::time::sleep(Duration::from_millis(100)).await;
    while queued.try_recv().is_ok() {}

    let vessels = |caller: &CallerReads| caller.snapshot().get("Vessel").map_or(0, |counts| counts.rows);
    let (gets, before) = (convoys.keyed_gets(), vessels(&caller));
    publish_brief(&home, "not-yet-admitted#1", "coder").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let looked = vessels(&caller) - before;
    assert_ne!(convoys.keyed_gets(), gets, "the wake heard the brief");
    waking.abort();
    let mut names = Vec::new();
    while let Ok(name) = queued.try_recv() {
        names.push(name);
    }
    (names, looked)
}

// Behaviour: a brief written before its convoy is admitted has no vessel waiting for it: none is
// looked for among the vessels every other convoy holds or has left.
#[tokio::test(start_paused = true)]
async fn a_brief_written_before_its_convoy_looks_at_no_vessel() {
    assert_eq!(looked_at_by_a_brief_before_its_convoy(5).await, (Vec::new(), 0));
    assert_eq!(looked_at_by_a_brief_before_its_convoy(60).await, (Vec::new(), 0));
}

/// The open launches read, and the convoy listings and keyed gets the reads made, when one of
/// `others + 1` open launches has ended and another was admitted since the first read.
async fn read_by_open_launches(others: usize) -> (usize, u64, KeyedGets) {
    let home = EngineHome::open_in("home", NAMESPACE);
    let convoys = &home.convoys;
    let reads = convoys.reads().convoys().expect("convoys");
    // The log's changes reach followers from a task: each read below waits until they are quiet,
    // so a change still on its way is not counted in the wrong read.
    let mut sent = reads.changes();
    let home = &convoys;
    let admit = |n: usize| async move {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
        let mut admitted = convoy(&format!("convoy-{n}"), spec, single_agent("coder"));
        admitted.name = home.launch(admitted.clone()).await;
        admitted
    };
    let mut launches = Vec::new();
    for n in 0..=others {
        launches.push(admit(n).await);
    }
    quiet(&mut sent).await;
    let mut open = OpenLaunches::default();
    assert_eq!(open.read(reads).expect("first read").len(), others + 1, "the first read lists every open launch");

    let before = (convoys.convoy_listings(), convoys.keyed_gets());
    convoys.path().abandon(&launches[0], "operator", "ended").await.expect("end the first launch");
    let ended = &launches[0].name;
    let admitted = admit(others + 1).await.name;
    quiet(&mut sent).await;
    let read = open.read(reads).expect("read");
    assert!(read.contains(&admitted) && !read.contains(ended), "the end and the admission are read: {read:?}");
    (read.len(), convoys.convoy_listings() - before.0, convoys.keyed_gets() - before.1)
}

/// Waits until no change has been sent for 300 ms.
async fn quiet(sent: &mut tokio::sync::broadcast::Receiver<flotilla_resources::lifecycle_reads::RecordChange>) {
    use tokio::sync::broadcast::error::RecvError;
    while let Ok(received) = tokio::time::timeout(Duration::from_millis(300), sent.recv()).await {
        assert!(!matches!(received, Err(RecvError::Closed)), "the convoys' changes are followed");
    }
}

// Behaviour: the open launches a grant event reaches are read again by the launches changed since
// the last read, not by listing every launch at this home.
#[tokio::test(start_paused = true)]
async fn open_launches_are_read_by_those_changed_since() {
    let (small, small_listings, small_gets) = read_by_open_launches(5).await;
    let (large, large_listings, large_gets) = read_by_open_launches(60).await;
    assert_eq!((small, large), (6, 61), "the ended launch is gone and the admitted one is there");
    assert_eq!(small_listings, 0, "no launch is listed again");
    assert_eq!(large_listings, small_listings, "the cost does not grow with the other convoys");
    assert_eq!(small_gets, KeyedGets { convoys: 2, ..KeyedGets::default() }, "only the ended and the admitted launches are got");
    assert_eq!(large_gets, small_gets, "the keyed gets do not grow with the other convoys");
}

/// One home's convoys, each running a coder in a ready vessel.
struct CrewedConvoys {
    store: OtherHome,
    engine: EngineFixture,
    convoys: EngineConvoysHome,
    /// The first convoy's launch and its coder's session.
    target: (String, String),
    /// The launch of the first convoy's coder's session.
    target_session: String,
    /// Each convoy's launch, its Vessel launch and its coder's session launch, the target first.
    launches: Vec<(String, String, String)>,
}

/// A target convoy of project "app" and `others` of project "other", each with a coder: all in
/// one environment, or each in an environment of its own when `own_environments`.
async fn crewed_convoys(others: usize, own_environments: bool) -> CrewedConvoys {
    use flotilla_resources::terminal_records::AgentLaunch;

    let store = OtherHome::open("home");
    let engine = EngineFixture::over_service(store.service());
    let surface = ResourceReads::new();
    surface.serve_in(NAMESPACE);
    let convoys = EngineConvoysHome::over(
        store.service(),
        NAMESPACE,
        &surface,
        Arc::new(flotilla_store_testkit::PausedClock::start()),
        engine.reads(),
    );
    let host_direct = EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host".into(), repo_default_dir: "/repo".into() }),
        ..Default::default()
    };
    let mut target = None;
    let mut target_session = None;
    let mut launches = Vec::new();
    for n in 0..=others {
        let project = if n == 0 { "app" } else { "other" };
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(project.into()).build();
        let launch = convoys.launch(convoy(&format!("convoy-{n}"), spec, single_agent("coder"))).await;
        let vessel = engine.vessels.request(&launch, "work", store.home());
        let environment = if own_environments { format!("env-{n}") } else { "env".to_owned() };
        if own_environments || n == 0 {
            engine.environments.request(&environment, &host_direct, Some(&vessel));
            engine.environments.ready(&environment, "host", Default::default());
        }
        engine.vessels.ready(&vessel, &environment);
        let session = engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", &environment));
        let facts = TerminalLaunchFacts {
            agent: Some(AgentLaunch { adapter: "codex".into(), model: None, stance: "test".into(), home: None, version: None }),
            ..TerminalLaunchFacts::default()
        };
        engine.terminals.ready(&session, &format!("pool-{n}"), &facts);
        if n == 0 {
            target = Some((launch.clone(), engine.terminals.record(&session).session_name().to_owned()));
            target_session = Some(session.clone());
        }
        launches.push((launch, vessel, session));
    }
    let (target, target_session) = (target.expect("the target convoy"), target_session.expect("the target's session"));
    CrewedConvoys { store, engine, convoys, target, target_session, launches }
}

/// What reading one convoy's sessions reads, by kind, with `others` convoys of another project each
/// running a coder.
async fn scoped_session_reads(others: usize) -> flotilla_store::load_metrics::ReadCounts {
    use flotilla_store::load_metrics::measure;

    let CrewedConvoys { store: _store, engine: _engine, convoys, target: (launch, session), .. } = crewed_convoys(others, false).await;
    let (read, reads) = measure(async { crew_sessions::of_convoy(convoys.reads().as_ref(), &launch) }).await;
    assert_eq!(read.expect("sessions").iter().map(CrewSession::name).collect::<Vec<_>>(), [session.as_str()]);
    reads
}

// Behaviour: a scoped fleet listing reads a convoy's sessions through its vessels' indexes: the
// rows read are the scope's, whatever other convoys and sessions are held.
#[tokio::test(start_paused = true)]
async fn a_convoys_sessions_are_read_without_the_others() {
    let (small, large) = (scoped_session_reads(0).await, scoped_session_reads(200).await);
    for reads in [&small, &large] {
        assert!(reads.values().all(|counts| counts.whole_kind == 0), "no kind is read whole: {reads:#?}");
    }
    assert_eq!(large, small, "the reads do not grow with other convoys and sessions");
}

/// What a daemon's first listing of its terminal sessions reads with `convoys` crewed convoys
/// held: a read port opened afresh over the same store, as at a start.
async fn first_listing_reads(convoys: usize, own_environments: bool) -> flotilla_store::load_metrics::ReadCounts {
    let crewed = crewed_convoys(convoys - 1, own_environments).await;
    let restarted = EngineFixture::over_service(crewed.store.service());
    let reads = crewed.convoys.serving(restarted.reads());
    let (listed, counts) = flotilla_store::load_metrics::measure(async { crew_sessions::listed(reads.as_ref()) }).await;
    assert_eq!(listed.expect("the sessions").len(), convoys);
    counts
}

// Behaviour: a start's first listing of terminal sessions reads each Vessel and session launch, and
// each launch's facts, once, from the engine's views: one read of each kind, joined in memory, the
// sessions and their facts field by field, with no record decoded. The
// environments the sessions run in are read once each, shared or each its own.
#[tokio::test(start_paused = true)]
async fn a_first_listing_reads_each_joined_row_once() {
    for own_environments in [false, true] {
        let (small, large) = (first_listing_reads(5, own_environments).await, first_listing_reads(40, own_environments).await);
        for (n, reads) in [(5, &small), (40, &large)] {
            for (kind, decoded) in [("Vessel", n), ("TerminalSession", 0), ("TerminalLaunchFacts", 0)] {
                let counts = reads.get(kind).copied().unwrap_or_default();
                assert_eq!((counts.keyed, counts.index, counts.whole_kind), (0, 0, 1), "{kind} is read in one call: {reads:#?}");
                assert_eq!((counts.rows, counts.decoded), (n, decoded), "each {kind} row is read once: {reads:#?}");
            }
            let environments = if own_environments { n } else { 1 };
            let counts = reads.get("Environment").copied().unwrap_or_default();
            assert_eq!((counts.keyed, counts.index, counts.whole_kind), (environments, 0, 0), "each Environment by key, once: {reads:#?}");
        }
    }
}

// Behaviour: once the sessions are listed, a session launch's change is read once by the next
// listing: one keyed get of the launch, and none of the Vessel launches it is joined to.
#[tokio::test(start_paused = true)]
async fn a_sessions_change_is_read_once() {
    let crewed = crewed_convoys(4, false).await;
    let convoys = || convoy_reads::listed(crewed.convoys.reads().as_ref()).expect("the convoys");
    let sessions = || crew_sessions::listed(crewed.convoys.reads().as_ref()).expect("the sessions");
    convoys();
    sessions();
    let before = crewed.convoys.keyed_gets();

    crewed.engine.terminals.exited(&crewed.target_session, "done");
    let listed = sessions();
    convoys();

    let exited = listed.iter().find(|session| session.name() == crewed.target.1).expect("the target's session");
    assert!(exited.state() == CrewState::Stopped, "the listing shows the change: {exited:?}");
    let gets = crewed.convoys.keyed_gets() - before;
    // The convoy listing composes each of the five convoys afresh, each with its work's newest
    // launch read by key; the listing reads the changed launch once.
    assert_eq!((gets.terminals, gets.vessels), (1, 5), "the change is read once, each convoy's vessel by key: {gets:?}");
}

// Behaviour: the sessions of named convoys are those of the whole listing that belong to them, as
// sessions change, end and are released, and a convoy's vessels are launched again.
#[tokio::test(start_paused = true)]
async fn the_sessions_of_named_convoys_are_those_listed_of_them() {
    use flotilla_resources::vessel_records::VesselStep;

    let crewed = crewed_convoys(4, false).await;
    let reads = crewed.convoys.reads().as_ref();
    let names: Vec<String> = crewed.launches.iter().map(|(launch, ..)| launch.clone()).collect();
    let agree = |after: &str| {
        let described = |sessions: Vec<CrewSession>| {
            sessions.iter().map(|session| (session.name().to_owned(), format!("{session:?}"))).collect::<BTreeMap<_, _>>()
        };
        let listed = crew_sessions::listed(reads).expect("the sessions");
        for named in [&names[..0], &names[..1], &names[1..3], &names[..]] {
            let of_them = listed.iter().filter(|session| session.convoy().is_some_and(|convoy| named.iter().any(|name| name == convoy)));
            let read = crew_sessions::listed_of(reads, named).expect("their sessions");
            assert_eq!(described(read), described(of_them.cloned().collect()), "after {after}");
        }
        listed.len()
    };
    assert_eq!(agree("their launch"), 5);
    let [(_, _, exited), (again, vessel, session), ..] = crewed.launches.as_slice() else { panic!("two convoys") };
    crewed.engine.terminals.exited(exited, "done");
    assert_eq!(agree("an exit"), 5);
    crewed.engine.terminals.release(session);
    crewed.engine.vessels.step(vessel, VesselStep::Released);
    agree("a release");
    crewed.engine.vessels.request(again, "work", "host");
    agree("another launch");
}

// Behaviour: the held joins hold live work, not history. Once half the convoys end and their
// Vessel and session launches are released, and both have been read since, those launches are
// no longer held or listed. An ended convoy composed again later keeps what its works showed.
#[tokio::test(start_paused = true)]
async fn ended_launches_leave_the_held_joins() {
    use flotilla_resources::vessel_records::VesselStep;

    let crewed = crewed_convoys(9, false).await;
    let convoys = || convoy_reads::listed(crewed.convoys.reads().as_ref()).expect("the convoys");
    let sessions = || crew_sessions::listed(crewed.convoys.reads().as_ref()).expect("the sessions");
    convoys();
    sessions();
    let joins = crewed.convoys.reads().joins().expect("the held joins");
    let held = joins.held();
    assert_eq!((held.vessels, held.sessions), (10, 10), "every launch is held: {held:?}");

    let (ended, live) = crewed.launches.split_at(5);
    let engine = crewed.convoys.path();
    for (launch, vessel, session) in ended {
        engine.abandon(&crewed.convoys.convoy(launch).launch, "operator", "ended").await.expect("end the convoy");
        crewed.engine.terminals.release(session);
        crewed.engine.vessels.step(vessel, VesselStep::Released);
    }
    convoys();
    convoys();
    let composed = crewed.convoys.convoy(&ended[0].0).work;
    assert!(composed.get("work").is_some_and(|work| work.started_at.is_some()), "its work shows its Vessel launch: {composed:?}");
    let listed = sessions();
    let names: BTreeSet<String> = listed.iter().map(|session| session.name().to_owned()).collect();
    for (_, _, session) in live {
        assert!(names.contains(crewed.engine.terminals.record(session).session_name()), "a live session is listed: {names:?}");
    }
    assert_eq!(names.len(), live.len(), "the released sessions are listed no more: {names:?}");

    convoys();
    let held = joins.held();
    assert_eq!((held.vessels, held.sessions), (5, 5), "only the live launches are held: {held:?}");

    // Composed again as its notes change, an ended convoy's works show what they did.
    crewed.convoys.note(&ended[0].0, |notes| notes.branch_subject_scan_error = Some("noted after the end".into()));
    let again = crewed.convoys.convoy(&ended[0].0);
    assert_eq!(again.notes.branch_subject_scan_error.as_deref(), Some("noted after the end"), "the convoy is read again");
    assert_eq!(again.work, composed, "its works show what they did");
}

/// The vessels and sessions held by the joins, then those listed.
#[derive(Debug, PartialEq, Eq)]
struct HeldWork {
    joins: (usize, usize),
    listed: (usize, usize),
}

/// What is held with `convoys` convoys running, and again once each has ended with its Vessel and
/// session launches: every other one released, the rest ended Broke and Lost and never released.
async fn held_before_and_after_ending(convoys: usize) -> (HeldWork, HeldWork) {
    use flotilla_resources::vessel_records::VesselStep;

    let crewed = crewed_convoys(convoys - 1, false).await;
    let reads = crewed.convoys.reads().as_ref();
    let held = || async {
        // Each reader reads what changed: the ends, the joins' evictions after them, and those.
        for _ in 0..3 {
            convoy_reads::listed(reads).expect("the convoys");
            crew_sessions::listed(reads).expect("the sessions");
        }
        let joins = reads.joins().expect("the held joins").held();
        HeldWork {
            joins: (joins.vessels, joins.sessions),
            listed: (
                vessel_reads::listed(reads, []).expect("the vessels").len(),
                crew_sessions::listed(reads).expect("the sessions").len(),
            ),
        }
    };
    let running = held().await;

    let engine = crewed.convoys.path();
    for (n, (launch, vessel, session)) in crewed.launches.iter().enumerate() {
        engine.abandon(&crewed.convoys.convoy(launch).launch, "operator", "ended").await.expect("end the convoy");
        if n % 2 == 0 {
            crewed.engine.terminals.release(session);
            crewed.engine.vessels.step(vessel, VesselStep::Released);
        } else {
            crewed.engine.terminals.lost(session, "gone");
            crewed.engine.vessels.step(vessel, VesselStep::Broke { reason: "gone".into() });
        }
    }
    let ended = held().await;
    // The second convoy's launches ended and were never released.
    let (_, vessel, session) = &crewed.launches[1];
    let lost = crewed.engine.terminals.record(session);
    // Nothing holds it once its vessel and convoy ended: it retired, and reads as absent by name
    // as from the listing (#4421).
    assert_eq!(crew_sessions::get(reads, lost.session_name()), Ok(None), "a retired session reads as absent by name");
    assert!(vessel_reads::get(reads, vessel).expect("read").is_some(), "a Vessel launch that ended is read by name");
    (running, ended)
}

// Behaviour: the joins and the listings hold live work, not history. Once every convoy has ended,
// and its launches have ended released or ended and were never released, they hold nothing, whether
// 3 convoys ran or 12. A read by name still finds an ended launch.
#[tokio::test(start_paused = true)]
async fn ended_work_leaves_the_joins_and_listings_at_any_size() {
    for convoys in [3, 12] {
        let (running, ended) = held_before_and_after_ending(convoys).await;
        assert_eq!(running, HeldWork { joins: (convoys, convoys), listed: (convoys, convoys) }, "each live launch is held");
        assert_eq!(ended, HeldWork { joins: (0, 0), listed: (0, 0) }, "nothing ended is held of {convoys} convoys");
    }
}

// Behaviour: a convoy is composed with one read of its works' newest launches and one of their
// sessions, however many works it has.
#[tokio::test(start_paused = true)]
async fn a_convoy_is_composed_with_one_read_of_its_works_and_one_of_their_sessions() {
    let home = EngineHome::open_in("home", NAMESPACE);
    let (engine, convoys) = (&home.engine.engine, &home.convoys);
    let host_direct = EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host".into(), repo_default_dir: "/repo".into() }),
        ..Default::default()
    };
    engine.environments.request("env", &host_direct, None);
    let works = ["work", "review", "docs"];
    let mut workflow = single_agent("coder");
    workflow.vessels =
        works.iter().map(|work| VesselRequirement::builder().name((*work).to_owned()).crew(vec![agent("coder")]).build()).collect();
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
    let launch = convoys.launch(convoy("three-works", spec, workflow)).await;
    for work in works {
        let vessel = engine.vessels.request(&launch, work, "host");
        let session = engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", "env"));
        engine.terminals.ready(&session, &format!("{session}-runtime"), &TerminalLaunchFacts::default());
    }

    let before = (convoys.keyed_gets(), convoys.held_session_reads());
    home.convoy(&launch);
    let gets = convoys.keyed_gets() - before.0;
    assert_eq!(gets.vessels, 1, "the three works' newest launches are read together: {gets:?}");
    assert_eq!(convoys.held_session_reads() - before.1, 1, "the three launches' sessions are read together");
}

// Behaviour: convoys held between reads always read as a fresh listing does, whatever was written
// since here or at another home: a launch admitted, noted, ended or retired, its vessel or session
// moving.
// One written here is read again by its name.
#[hegel::test(test_cases = 25)]
fn held_convoys_read_as_a_fresh_listing_does(tc: hegel::TestCase) {
    use hegel::generators as gs;
    // Which convoy a step is about, and what it does: mostly, move that convoy's crew on.
    let step = gs::tuples!(gs::integers::<usize>().max_value(2), gs::integers::<u8>().max_value(9));
    let steps = tc.draw(gs::vecs(step).min_size(1).max_size(25));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let (home, other) = (EngineHome::open_in("home", NAMESPACE), EngineHome::open_in("other", NAMESPACE));
        let reads = home.lifecycle().as_ref();
        let held = HeldConvoys::default();
        held.listed(reads).expect("nothing held");
        // Each convoy admitted, and how its crew is moved on next.
        let mut crews: Vec<(String, Crew)> = Vec::new();
        for (at, step) in steps {
            // The third convoy is another home's.
            let own = if at == 2 { &other } else { &home };
            while crews.len() <= at {
                let admitting = if crews.len() == 2 { &other } else { &home };
                let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(NAMESPACE.into()).build();
                let launch = admitting.admit(&format!("convoy-{}", crews.len()), spec, single_agent("coder")).await;
                crews.push((launch, Crew::None));
            }
            let (launch, crew) = &mut crews[at];
            let engine = &own.engine.engine;
            match step {
                8 => own.note(launch, |notes| notes.branch_subject_scan_at = Some(flotilla_resources::clock::now())),
                9 => {
                    let read = own.convoy(launch);
                    if !read.is_over() {
                        own.convoys.path().abandon(&read.launch, "operator", "stopped").await.expect("abandon");
                    }
                    *crew = Crew::Over;
                }
                _ => {
                    *crew = match std::mem::replace(crew, Crew::None) {
                        // An ended launch that nothing holds retires, and leaves the listing.
                        Crew::Over => {
                            own.convoys.path().delete(&own.convoy(launch).launch, "operator").await.expect("reap");
                            Crew::Over
                        }
                        Crew::None => Crew::Requested(engine.vessels.request(launch, "work", "host")),
                        Crew::Requested(vessel) => {
                            engine.vessels.ready(&vessel, "env");
                            Crew::Ready(vessel)
                        }
                        Crew::Ready(vessel) => {
                            let session = engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", "env"));
                            Crew::Starting { vessel, session }
                        }
                        Crew::Starting { vessel, session } => {
                            engine.terminals.ready(&session, "s1", &TerminalLaunchFacts::default());
                            Crew::Working { vessel, session }
                        }
                        Crew::Working { vessel, session } => {
                            engine.terminals.lost(&session, "gone");
                            Crew::Ready(vessel)
                        }
                    }
                }
            }
            // A home's log replicated whole is read afresh; this home's own writes are followed.
            if at == 2 {
                other.replicate_to(&home);
            }
            let listings = home.convoys.convoy_listings();
            let read = held.listed(reads).expect("held");
            assert!(Arc::ptr_eq(&read, &held.listed(reads).expect("held again")), "nothing written reads nothing again");
            let listed_again = home.convoys.convoy_listings() - listings;
            assert!(listed_again == 0 || at == 2, "a convoy written here is read by its name, not by listing them all");
            let fresh = convoy_reads::listed(reads).expect("fresh").convoys;
            assert_eq!(read.iter().map(|convoy| convoy.as_ref().clone()).collect::<Vec<_>>(), fresh);
        }
    });
}

/// How far a convoy's crew has come, by the vessel or session launch it is moved on with.
enum Crew {
    None,
    Requested(String),
    Ready(String),
    Starting {
        vessel: String,
        session: String,
    },
    Working {
        vessel: String,
        session: String,
    },
    /// The convoy ended, and its crew with it.
    Over,
}
