//! What waits on another home wakes from this account's Tender's change feed. Tender is real, and
//! its links and Bindings move in real time, so the bounds are real seconds.

use flotilla_protocol::result_set::{front_door_publication_name, FRONT_DOOR_PUBLICATION_LABEL};
use flotilla_provider_runtime::{ChannelLabel, HttpClient, ReqwestHttpClient};
use flotilla_provisioning::engine::controller::{DoorChanges, DoorListener};
use flotilla_provisioning_testkit::unreadable::unreadable;
use flotilla_resources::{
    engine_records::{Change, Happened, KindCode, KindRecords, LogPosition, Record, Since, Ticks, WriteError},
    unreadable::UnreadableRecord,
    FleetDesignation, FleetDesignationSpec, FLEET_DESIGNATION_NAME,
};
use flotilla_test_support::TestSocketDir;
use futures::{stream::BoxStream, StreamExt};
use tender_types::{
    api::{BindingEntry, Instance, PeerRoute, PublishEndpoint, TrustedInstance, IDENTITY, TRUSTED},
    paths::control_socket,
    BindingState, Label, PublicationId,
};
use tokio::{
    net::UnixListener,
    sync::{mpsc, watch},
};

use super::{cleat_publications::TestTender, *};
use crate::{
    fleet_members::FleetMembers,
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

/// Publishes the front door of home `there-node` of fleet `lab` through `there`, its main socket a
/// listener that answers nothing, held by the caller.
async fn publish_door(dir: &TestSocketDir, there: &TestTender) -> UnixListener {
    let socket = dir.path().join("there.sock");
    let listener = UnixListener::bind(&socket).expect("there's main socket");
    let door = PublishEndpoint {
        id: PublicationId { scope: there.scope().await, name: front_door_publication_name("lab", "there-node") },
        label: Label(FRONT_DOOR_PUBLICATION_LABEL.to_owned()),
        display: String::new(),
        endpoint: socket,
        audience: None,
        needs_caller: false,
    };
    TenderControl::open(&there.paths.runtime).expect("control").publish(&door).await.expect("published");
    listener
}

/// Has each trust the other, as an operator joins two hosts: there's door admits its Trusted Group.
async fn join(here: &TestTender, there: &TestTender) {
    for (truster, trusted, name) in [(here, there, "there"), (there, here, "here")] {
        let instance: Instance = serde_json::from_value(control(trusted, reqwest::Method::GET, IDENTITY, None).await).expect("identity");
        let member = TrustedInstance { key: instance.key, name: name.to_owned(), route: Some(PeerRoute::local(instance.peer_socket)) };
        control(truster, reqwest::Method::POST, TRUSTED, Some(serde_json::to_vec(&member).expect("member"))).await;
    }
}

pub(super) async fn daemon_here(dir: &TestSocketDir) -> Arc<InProcessDaemon> {
    fs::create_dir_all(dir.path().join("config")).expect("config directory");
    fs::write(dir.path().join("config/daemon.toml"), "machine_id = \"here\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(dir.path().join("config")));
    let discovery = fake_discovery_with_provider_set(FakeDiscoveryProviders::new());
    InProcessDaemon::new(Vec::new(), config, discovery, HostName::new("here")).await
}

/// `doors`' listener, held by the caller, and each home it is told of with whether `replication`
/// followed that home then: a home is told of once its door is weighed.
fn told_of(doors: &DoorChanges, replication: &Arc<Replication>) -> (Arc<DoorListener>, mpsc::UnboundedReceiver<(String, bool)>) {
    let (told, changed) = mpsc::unbounded_channel();
    let replication = Arc::clone(replication);
    let listener: Arc<DoorListener> = Arc::new(move |home: &str| {
        let _ = told.send((home.to_owned(), replication.followed().contains(home)));
    });
    doors.listen(Arc::downgrade(&listener));
    (listener, changed)
}

/// The fleet's designation as this host's store reads it: unreadable while it holds none. It stands
/// in for the engine's port, the store's boundary, whose stored row a build may not decode: a read
/// by name is refused then, and a listing leaves it out.
#[derive(Debug)]
pub(super) struct Designation(pub watch::Sender<Option<FleetDesignationSpec>>);

impl Designation {
    fn read(&self) -> Result<Record<FleetDesignation>, String> {
        let spec = self.0.borrow().clone().ok_or("this build cannot read it")?;
        Ok(Record {
            name: FLEET_DESIGNATION_NAME.into(),
            home: self.home(),
            version: 1,
            created_at: Utc::now(),
            labels: BTreeMap::new(),
            annotations: BTreeMap::new(),
            spec,
            status: None,
        })
    }
}

#[async_trait]
impl KindRecords<FleetDesignation> for Designation {
    fn codes(&self) -> Vec<KindCode> {
        Vec::new()
    }
    fn ticks(&self) -> Ticks {
        Ticks::AtCommit
    }
    fn home(&self) -> String {
        "here-node".into()
    }
    async fn get(&self, _name: &str) -> Result<Option<Record<FleetDesignation>>, String> {
        self.read().map(Some)
    }
    async fn list(&self) -> Result<Vec<Record<FleetDesignation>>, String> {
        Ok(self.read().into_iter().collect())
    }
    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, String> {
        let held = unreadable(KindCode::new("zz"), FLEET_DESIGNATION_NAME, &self.home(), &[]);
        Ok(self.read().is_err().then_some(held).into_iter().collect())
    }
    async fn sources(&self) -> Result<Vec<Record<FleetDesignation>>, String> {
        self.list().await
    }
    async fn positioned(&self) -> Result<(Vec<Record<FleetDesignation>>, LogPosition), String> {
        Ok((self.list().await?, self.position().await?))
    }
    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(BTreeMap::new()))
    }
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        let change = Change { name: FLEET_DESIGNATION_NAME.to_owned(), home: self.home(), what: Happened::Changed, stored: None };
        Ok(Since::Changed { changes: vec![change], through: position.clone() })
    }
    async fn copies(&self, _name: &str) -> Result<Vec<Record<FleetDesignation>>, String> {
        self.read().map(|record| vec![record])
    }
    async fn apply(
        &self,
        _name: &str,
        _version: Option<u64>,
        _labels: &BTreeMap<String, String>,
        _annotations: &BTreeMap<String, String>,
        _spec: &FleetDesignationSpec,
    ) -> Result<Record<FleetDesignation>, WriteError> {
        Err("written by the test alone".to_owned().into())
    }
    async fn set_status(&self, _name: &str, _version: u64, _status: &()) -> Result<Record<FleetDesignation>, WriteError> {
        Err("it has no status".to_owned().into())
    }
    async fn delete(&self, _name: &str) -> Result<(), String> {
        Err("written by the test alone".into())
    }
    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        let changed = self.0.subscribe();
        Ok(futures::stream::unfold(changed, |mut changed| async move { changed.changed().await.ok().map(|()| ((), changed)) }).boxed())
    }
}

// A Binding of another home's front door appearing tells that home's waiters and follows that
// home: here's and there's Tenders come to trust each other, here's binds the door there
// publishes, and the feed names there's home.
#[tokio::test]
async fn a_binding_of_another_homes_front_door_tells_that_home() {
    let dir = TestSocketDir::new();
    let here = TestTender::start(&dir.path().join("here")).await;
    let there = TestTender::start(&dir.path().join("there")).await;
    let _door = publish_door(&dir, &there).await;

    let daemon = daemon_here(&dir).await;
    let members = FleetMembers::new(Arc::clone(&daemon));
    let replication = Arc::new(Replication::new(daemon, Default::default(), Arc::default()));
    let doors = DoorChanges::default();
    let (_listener, mut changed) = told_of(&doors, &replication);
    let following = spawn_door_changes(here.paths.runtime.clone(), "lab".to_owned(), members, doors, Arc::clone(&replication));

    join(&here, &there).await;

    let told = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if changed.recv().await.expect("the feed is followed").0 == "there-node" {
                return;
            }
        }
    })
    .await;
    following.abort();
    assert!(told.is_ok(), "there's home was not told");
    assert!(replication.followed().contains("there-node"), "there's home is followed through its door");
}

// While the stored designation cannot be read at start, this host follows nobody: not even a door of
// its fleet that an instance it trusts publishes to it, since the designation may list homes that
// instance is not among. Once it is read, listing that instance, the home is followed, and stays followed when
// the designation cannot be read again, while which homes the fleet lists is then not known.
#[tokio::test]
async fn a_host_that_cannot_read_its_designation_at_start_follows_nobody_until_it_can() {
    let dir = TestSocketDir::new();
    let here = TestTender::start(&dir.path().join("here")).await;
    let there = TestTender::start(&dir.path().join("there")).await;
    let _door = publish_door(&dir, &there).await;
    join(&here, &there).await;
    // The door is bound before the feed is followed, so the feed's first word of it is an open door.
    tokio::time::timeout(Duration::from_secs(10), async {
        let control = TenderControl::open(&here.paths.runtime).expect("control");
        let open = |binding: &BindingEntry| matches!(binding.state, BindingState::Available { .. });
        while !control.bindings().await.expect("bindings").iter().any(open) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("there's door is bound");

    let daemon = daemon_here(&dir).await;
    let designation = Arc::new(Designation(watch::Sender::new(None)));
    daemon.resource_reads().install::<FleetDesignation>(Arc::clone(&designation) as _);
    let members = FleetMembers::new(Arc::clone(&daemon));
    let replication = Arc::new(Replication::new(Arc::clone(&daemon), Default::default(), Arc::default()));
    let doors = DoorChanges::default();
    let (_listener, mut changed) = told_of(&doors, &replication);
    let following = spawn_door_changes(here.paths.runtime.clone(), "lab".to_owned(), members, doors, Arc::clone(&replication));
    let known = async |homes: Option<BTreeSet<String>>| {
        let mut told = daemon.fleet_homes();
        let same = tokio::time::timeout(Duration::from_secs(10), told.wait_for(|known| *known == homes)).await;
        assert!(same.is_ok_and(|told| told.is_ok()), "the fleet's homes are {:?}", *daemon.fleet_homes().borrow());
    };
    let mut next =
        async || tokio::time::timeout(Duration::from_secs(10), changed.recv()).await.expect("told in time").expect("the feed is followed");

    assert_eq!(next().await, ("there-node".to_owned(), false), "a trusted instance's door is not followed on an unread designation");
    let homes = vec![there.scope().await.owner().expect("an instance").0];
    let listed = FleetDesignationSpec {
        fleet: Some("lab".into()),
        project: "fleet".into(),
        image_cache: None,
        homes,
        people: Vec::new(),
        ..Default::default()
    };
    designation.0.send_replace(Some(listed));
    while next().await != ("there-node".to_owned(), true) {}
    known(Some(BTreeSet::from(["there-node".to_owned()]))).await;
    // Unreadable again, it keeps the homes it last read.
    designation.0.send_replace(None);
    assert_eq!(next().await, ("there-node".to_owned(), true), "a home last read is still followed");
    known(None).await;
    following.abort();
}
