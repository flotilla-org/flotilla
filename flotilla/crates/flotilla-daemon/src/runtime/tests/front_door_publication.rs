//! The HTTP front door is published through a real Tender daemon.

use flotilla_protocol::result_set::{front_door_publication_name, FRONT_DOOR_PUBLICATION_LABEL, FRONT_DOOR_PUBLICATION_NAME};
use flotilla_resources::{FleetDesignation, FleetDesignationSpec, Project, ProjectSpec, FLEET_DESIGNATION_NAME};
use flotilla_store::kind_ports::ApplyMeta;
use flotilla_test_support::TestSocketDir;
use tender_types::{api::PublishEndpoint, paths::binding_path, Availability, Label, PublicationId};
use tokio::{io::AsyncReadExt, io::AsyncWriteExt, net::UnixListener, net::UnixStream};

use super::{
    cleat_publications::{older_tender, TestTender},
    *,
};
use crate::fleet_members::FleetMembers;
use crate::runtime::{
    front_door_publication::FrontDoorPublisher,
    health::RuntimeHealth,
    tender_link::{TenderControl, TenderLink},
};

/// Has `daemon` hold a designation of the fleet that lists `homes`, as the store takes it:
/// `manifest apply` and a charter refuse one that lists none, which an older build stored.
pub(super) async fn designate(daemon: &InProcessDaemon, homes: Vec<String>) {
    let spec = FleetDesignationSpec {
        fleet: Some("lab".into()),
        project: "fleet".into(),
        image_cache: None,
        homes,
        people: Vec::new(),
        ..Default::default()
    };
    let namespace = daemon.provisioning_namespace().await;
    let project = ProjectSpec::builder().display_name("Fleet".into()).build();
    daemon.resource_reads().keyed::<Project>().apply(&namespace, ApplyMeta::named("fleet"), project).await.expect("the fleet's Project");
    daemon
        .resource_reads()
        .keyed::<FleetDesignation>()
        .apply(&namespace, ApplyMeta::named(FLEET_DESIGNATION_NAME), spec)
        .await
        .expect("designated");
}

/// A daemon configured under `dir`, bound to the charter `https://forge.test/charter`, holding a
/// designation that lists a home.
pub(super) async fn designated(dir: &TestSocketDir) -> Arc<InProcessDaemon> {
    fs::create_dir_all(dir.path().join("config")).expect("config directory");
    fs::write(
        dir.path().join("config/daemon.toml"),
        r#"
machine_id = "front-door-test"
[manifests]
dir = "/nonexistent"
source = "https://forge.test/charter"
reconciler_root = "kiwi"
"#,
    )
    .expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(dir.path().join("config")));
    let daemon =
        InProcessDaemon::new(Vec::new(), config, fake_discovery_with_provider_set(FakeDiscoveryProviders::new()), HostName::new("kiwi"))
            .await;
    designate(&daemon, vec!["0".repeat(64)]).await;
    daemon
}

/// `GET /tables` on `socket` as `curl --unix-socket` sends it: the status line and body; none
/// when nothing is listening there yet.
async fn get_tables(socket: &Path) -> Option<(String, String)> {
    let mut stream = UnixStream::connect(socket).await.ok()?;
    stream
        .write_all(b"GET /tables HTTP/1.1\r\nHost: flotilla.local\r\nAccept: application/json\r\nConnection: close\r\n\r\n")
        .await
        .expect("send");
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut response)).await.expect("response in time").expect("read");
    let response = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = response.split_once("\r\n\r\n").expect("a response head");
    Some((head.lines().next().unwrap_or_default().to_owned(), body.to_owned()))
}

// The main socket is published under the instance's own scope; a caller connecting to its Binding
// is served by the one router, as the user, with the tables the socket itself returns. A Tender
// restart withdraws the publication, and it comes back without the publisher restarting.
#[tokio::test]
async fn the_main_socket_is_published_and_republished_after_a_tender_restart() {
    let dir = TestSocketDir::new();
    let mut tender = TestTender::start(&dir.path().join("t")).await;
    let daemon = designated(&dir).await;
    // This instance is the home whose Binding the test calls through.
    designate(&daemon, vec![tender.scope().await.owner().expect("an instance").0]).await;
    let socket = dir.path().join("flotilla.sock");
    let members = FleetMembers::new(Arc::clone(&daemon));
    let serving = tokio::spawn(crate::stopped_store::serve_resource_socket(UnixListener::bind(&socket).expect("main socket"), daemon));
    let health = RuntimeHealth::default();
    let publisher = FrontDoorPublisher::new(
        TenderLink::new(Ok(tender.paths.runtime.clone()), health.clone()),
        socket.clone(),
        "lab".to_owned(),
        "kiwi-node".to_owned(),
        members,
        health,
    );
    let id = PublicationId { scope: tender.scope().await, name: front_door_publication_name("lab", "kiwi-node") };
    let binding = binding_path(&tender.paths.runtime, &id);
    let following = publisher.follow();
    let script = async {
        let (status, tables) = get_tables(&socket).await.expect("the main socket answers");
        assert!(status.contains("200"), "{status}");
        wait_for_binding(&tender, &binding).await;
        assert_eq!(get_tables(&binding).await, Some((status, tables)));
        let (epoch, entry) = tender.listed(&id).await;
        let entry = entry.expect("published");
        assert_eq!(entry.publication.label.0, FRONT_DOOR_PUBLICATION_LABEL);
        assert_eq!(entry.endpoint.as_deref(), Some(socket.as_path()));

        // The restarted instance has a state directory of its own, so an identity of its own.
        tender.restart().await;
        let id = PublicationId { scope: tender.scope().await, ..id };
        wait_for_binding(&tender, &binding_path(&tender.paths.runtime, &id)).await;
        let (restarted, entry) = tender.listed(&id).await;
        assert_ne!(restarted, epoch, "a restart is a new epoch");
        assert_eq!(entry.expect("published again").publication.availability, Availability::Available);
        tender.stop().await;
    };
    tokio::select! {
        () = following => panic!("the publisher stopped following"),
        () = script => {}
    }
    serving.abort();
}

// A pass withdraws the retired names of this instance's front door, the bare one and the one
// without a fleet, and leaves another home's door, which another daemon on the same Tender
// publishes, as it is, in either shape.
#[tokio::test]
async fn a_pass_withdraws_only_the_retired_names_of_its_own_front_door() {
    let dir = TestSocketDir::new();
    let tender = TestTender::start(&dir.path().join("t")).await;
    let socket = dir.path().join("flotilla.sock");
    let _listener = UnixListener::bind(&socket).expect("main socket");
    let link = || TenderLink::new(Ok(tender.paths.runtime.clone()), RuntimeHealth::default());
    let scope = tender.scope().await;
    let old = PublicationId { scope: scope.clone(), name: FRONT_DOOR_PUBLICATION_NAME.to_owned() };
    let unfleeted = PublicationId { scope: scope.clone(), name: format!("{FRONT_DOOR_PUBLICATION_NAME}/kiwi-node") };
    let other_unfleeted = PublicationId { scope: scope.clone(), name: format!("{FRONT_DOOR_PUBLICATION_NAME}/other-node") };
    let other = PublicationId { scope: scope.clone(), name: front_door_publication_name("lab", "other-node") };
    let control = TenderControl::open(&tender.paths.runtime).expect("control");
    for id in [&old, &unfleeted, &other_unfleeted, &other] {
        let request = PublishEndpoint {
            id: id.clone(),
            label: Label(FRONT_DOOR_PUBLICATION_LABEL.to_owned()),
            display: String::new(),
            endpoint: socket.clone(),
            audience: None,
            needs_caller: false,
        };
        control.publish(&request).await.expect("published");
    }

    FrontDoorPublisher::new(
        link(),
        socket.clone(),
        "lab".to_owned(),
        "kiwi-node".to_owned(),
        FleetMembers::new(designated(&dir).await),
        RuntimeHealth::default(),
    )
    .pass()
    .await;

    let mut live: Vec<String> = control
        .publications()
        .await
        .expect("listing")
        .publications
        .into_iter()
        .filter(|entry| entry.publication.availability != Availability::Withdrawn)
        .map(|entry| entry.publication.id.name)
        .collect();
    live.sort();
    let mut expected =
        vec![front_door_publication_name("lab", "kiwi-node"), front_door_publication_name("lab", "other-node"), other_unfleeted.name];
    expected.sort();
    assert_eq!(live, expected);
}

// The door needs its callers named (#5692). One an earlier build of flotillad left published, which
// does not say so, is published again saying it; one that says it is left as it is. An older Tender
// never lists what a publication needs, so there a flotillad publishes its door again once.
#[tokio::test]
async fn an_earlier_builds_door_is_published_again_needing_its_callers_named() {
    let dir = TestSocketDir::new();
    let tender = TestTender::start(&dir.path().join("t")).await;
    let socket = dir.path().join("flotilla.sock");
    let _listener = UnixListener::bind(&socket).expect("main socket");
    let daemon = designated(&dir).await;
    let id = PublicationId { scope: tender.scope().await, name: front_door_publication_name("lab", "kiwi-node") };
    let earlier = PublishEndpoint {
        id: id.clone(),
        label: Label(FRONT_DOOR_PUBLICATION_LABEL.to_owned()),
        display: String::new(),
        endpoint: socket.clone(),
        audience: None,
        needs_caller: false,
    };
    TenderControl::open(&tender.paths.runtime).expect("control").publish(&earlier).await.expect("published");
    let start_at = |runtime: &Path| {
        let link = TenderLink::new(Ok(runtime.to_owned()), RuntimeHealth::default());
        let members = FleetMembers::new(Arc::clone(&daemon));
        FrontDoorPublisher::new(link, socket.clone(), "lab".to_owned(), "kiwi-node".to_owned(), members, RuntimeHealth::default())
    };
    let start = || start_at(&tender.paths.runtime);

    start().pass().await;
    let entry = tender.listed(&id).await.1.expect("published");
    assert!(entry.needs_caller && entry.publication.availability == Availability::Available, "{entry:?}");
    start().pass().await;
    assert_eq!(tender.listed(&id).await.1, Some(entry.clone()), "a flotillad that starts again leaves it");

    let runtime = dir.path().join("old");
    let _older = older_tender(&tender, &runtime);
    let publisher = start_at(&runtime);
    publisher.pass().await;
    let again = tender.listed(&id).await.1.expect("published");
    assert!(again.publication.generation > entry.publication.generation, "{again:?}");
    publisher.pass().await;
    assert_eq!(tender.listed(&id).await.1, Some(again), "a pass with nothing changed");
}

// Behaviour (#5372): once the designation this host holds lists no homes, a pass withdraws the door
// and the host is degraded, naming the charter that lists none. A designation listing one again
// publishes the door and clears it.
#[tokio::test]
async fn a_designation_without_homes_shuts_the_door_naming_its_charter() {
    let dir = TestSocketDir::new();
    let tender = TestTender::start(&dir.path().join("t")).await;
    let socket = dir.path().join("flotilla.sock");
    let _listener = UnixListener::bind(&socket).expect("main socket");
    let daemon = designated(&dir).await;
    let health = RuntimeHealth::default();
    let link = TenderLink::new(Ok(tender.paths.runtime.clone()), health.clone());
    let members = FleetMembers::new(Arc::clone(&daemon));
    let publisher = FrontDoorPublisher::new(link, socket, "lab".to_owned(), "kiwi-node".to_owned(), members, health.clone());
    let id = PublicationId { scope: tender.scope().await, name: front_door_publication_name("lab", "kiwi-node") };

    let own = tender.scope().await.owner().expect("an instance").0;
    for homes in [vec![own.clone()], Vec::new(), vec![own]] {
        let listed = !homes.is_empty();
        designate(&daemon, homes).await;
        publisher.pass().await;
        let (_, entry) = tender.listed(&id).await;
        let live = entry.is_some_and(|entry| entry.publication.availability != Availability::Withdrawn);
        assert_eq!(live, listed, "the door is published while homes are listed");
        let conditions = health.conditions().await;
        let shut = conditions.iter().find(|condition| condition.condition_type == "FleetHomes");
        assert_eq!(shut.is_none(), listed, "{conditions:?}");
        assert!(shut.is_none_or(|shut| shut.message.contains("`https://forge.test/charter`")), "{shut:?}");
    }
}

/// Waits until the Binding answers an HTTP request.
async fn wait_for_binding(tender: &TestTender, binding: &Path) {
    let (changed, mut changes) = tokio::sync::mpsc::unbounded_channel();
    let mut watcher = rigging_watch::Watcher::new(move |_| {
        let _ = changed.send(());
    })
    .expect("watcher");
    watcher.watch_below(&tender.paths.runtime).expect("watch Tender's runtime directory");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            // A Mac tells of a socket being bound only in a directory watched itself. Where it is not
            // there yet, the runtime directory tells of it being made.
            drop(watcher.watch(&tender_types::paths::bindings_dir(&tender.paths.runtime)));
            let tried = tokio::time::timeout(Duration::from_secs(2), get_tables(binding)).await;
            if tried.is_ok_and(|answer| answer.is_some_and(|(status, _)| status.contains("200"))) {
                return;
            }
            changes.recv().await;
        }
    })
    .await
    .expect("the Binding reaches the front door");
}
