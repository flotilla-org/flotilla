//! What waits on another home wakes from this account's Tender's change feed. Tender is real, and
//! its links and Bindings move in real time, so the bounds are real seconds.

use flotilla_protocol::result_set::{front_door_publication_name, FRONT_DOOR_PUBLICATION_LABEL};
use flotilla_provider_runtime::{ChannelLabel, HttpClient, ReqwestHttpClient};
use flotilla_provisioning::engine::controller::{DoorChanges, DoorListener};
use flotilla_test_support::TestSocketDir;
use tender_types::{
    api::{Instance, PeerRoute, PublishEndpoint, TrustedInstance, IDENTITY, TRUSTED},
    paths::control_socket,
    Label, PublicationId,
};
use tokio::{net::UnixListener, sync::mpsc};

use super::{cleat_publications::TestTender, *};
use crate::{
    runtime::{tender_events::spawn_door_changes, tender_link::TenderControl},
    server::change_stream::Replication,
};

/// `body` sent to `path` of `tender`'s control API, and its JSON answer.
async fn control(tender: &TestTender, method: reqwest::Method, path: &str, body: Option<Vec<u8>>) -> serde_json::Value {
    let http = ReqwestHttpClient::local(&control_socket(&tender.paths.runtime)).expect("control client");
    let mut request = reqwest::Request::new(method, format!("http://tender{path}").parse().expect("url"));
    request.headers_mut().insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
    *request.body_mut() = body.map(Into::into);
    let response = HttpClient::execute(&http, request, &ChannelLabel::Default).await.expect("Tender answers");
    serde_json::from_slice(response.body()).expect("a control API answer")
}

// A Binding of another home's front door appearing tells that home's waiters and follows that
// home: here's and there's Tenders come to trust each other, here's binds the doors there
// publishes, and the feed names there's home. A door of another fleet, published there too, is
// bound and never followed (#4980).
#[tokio::test]
async fn a_binding_of_another_homes_front_door_tells_that_home() {
    let dir = TestSocketDir::new();
    let here = TestTender::start(&dir.path().join("here")).await;
    let there = TestTender::start(&dir.path().join("there")).await;
    let socket = dir.path().join("there.sock");
    let _listener = UnixListener::bind(&socket).expect("there's main socket");
    let scope = there.scope().await;
    for (fleet, home) in [("other", "elsewhere-node"), ("lab", "there-node")] {
        let door = PublishEndpoint {
            id: PublicationId { scope: scope.clone(), name: front_door_publication_name(fleet, home) },
            label: Label(FRONT_DOOR_PUBLICATION_LABEL.to_owned()),
            display: String::new(),
            endpoint: socket.clone(),
            audience: None,
        };
        TenderControl::open(&there.paths.runtime).expect("control").publish(&door).await.expect("published");
    }

    let doors = DoorChanges::default();
    let (told, mut changed) = mpsc::unbounded_channel();
    let listener: Arc<DoorListener> = Arc::new(move |home: &str| {
        let _ = told.send(home.to_owned());
    });
    doors.listen(Arc::downgrade(&listener));
    fs::create_dir_all(dir.path().join("config")).expect("config directory");
    fs::write(dir.path().join("config/daemon.toml"), "machine_id = \"here\"\n").expect("daemon config");
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::new(ConfigStore::with_base(dir.path().join("config"))),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        HostName::new("here"),
    )
    .await;
    let replication = Arc::new(Replication::new(daemon, Default::default(), Arc::default()));
    let following = spawn_door_changes(here.paths.runtime.clone(), "lab".to_owned(), doors, Arc::clone(&replication));

    // Each trusts the other, as an operator joins two hosts: there's door admits its Trusted Group.
    for (truster, trusted, name) in [(&here, &there, "there"), (&there, &here, "here")] {
        let instance: Instance = serde_json::from_value(control(trusted, reqwest::Method::GET, IDENTITY, None).await).expect("identity");
        let member = TrustedInstance {
            key: instance.key,
            name: name.to_owned(),
            route: Some(PeerRoute { ssh: None, socket: instance.peer_socket }),
        };
        control(truster, reqwest::Method::POST, TRUSTED, Some(serde_json::to_vec(&member).expect("member"))).await;
    }

    let mut heard = Vec::new();
    let told = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let home = changed.recv().await.expect("the feed is followed");
            heard.push(home.clone());
            if home == "there-node" {
                return;
            }
        }
    })
    .await;
    assert!(told.is_ok(), "there's home was not told");
    assert!(replication.followed().contains("there-node"), "there's home is followed through its door");
    // Here holds a Binding of the other fleet's door, and the feed has told of it, yet never names
    // its home nor follows it.
    let control = TenderControl::open(&here.paths.runtime).expect("control");
    let elsewhere = front_door_publication_name("other", "elsewhere-node");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !control.bindings().await.expect("bindings").iter().any(|binding| binding.publication.name == elsewhere) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("here binds the other fleet's door");
    tokio::time::sleep(Duration::from_millis(500)).await;
    following.abort();
    while let Ok(home) = changed.try_recv() {
        heard.push(home);
    }
    assert!(!heard.iter().any(|home| home == "elsewhere-node"), "another fleet's home was told: {heard:?}");
    assert!(!replication.followed().contains("elsewhere-node"), "another fleet's home is followed");
}
