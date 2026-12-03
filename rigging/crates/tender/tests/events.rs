//! `GET /v1/events`: the current state first, then each change, until the
//! daemon stops. Each test runs real daemons in this process.

#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "common/local.rs"]
mod local;

use std::{path::Path, time::Duration};

use control::Control;
use reqwest::{
    Method, Request, Url,
    header::{self, HeaderValue},
};
use rigging_http_client::{HttpClient, ReqwestHttpClient, StreamingBody, http_channel_label};
use rigging_http_wire::{Encoding, Items};
use rigging_process::EnvVars;
use tempfile::TempDir;
use tender::{
    Availability, BindingState, Label, PublicationId, PublishRequest, Session, Tender, UnavailableReason,
    api::{self, BindingEntry, Diagnostics, Event, PeerRoute, PeerState, PublicationList, PublishEndpoint, TrustedInstance, Untrust},
    daemon::{Daemon, Paths},
    ssh::{Identity, SshTender},
};
use tokio::{
    task::JoinHandle,
    time::{sleep, timeout},
};

struct Root<'a>(&'a Path);

impl EnvVars for Root<'_> {
    fn get(&self, key: &str) -> Option<String> {
        (key == "TENDER_ROOT").then(|| self.0.to_string_lossy().into_owned())
    }
}

/// A daemon in this process under a root of its own, which outlives it so it
/// can start again.
struct Node {
    root: TempDir,
    paths: Paths,
    daemon: Option<Daemon>,
    control: Control,
}

impl Node {
    async fn start(config: &str) -> Self {
        let root = local::private_root("te-");
        std::fs::create_dir(root.path().join("config")).expect("config directory");
        std::fs::write(root.path().join("config/config.toml"), config).expect("config");
        let paths = Paths::from_env(&Root(root.path())).expect("paths");
        let daemon = Daemon::start(paths.clone()).await.expect("daemon");
        let control = Control::new(&paths.control_socket());
        Self { root, paths, daemon: Some(daemon), control }
    }

    fn daemon(&self) -> &Daemon {
        self.daemon.as_ref().expect("running")
    }

    async fn stop(&mut self) {
        self.daemon.take().expect("running").shutdown().await;
    }

    /// Start again once the stopped daemon has let go of its state.
    async fn restart(&mut self) {
        let daemon = timeout(Duration::from_secs(5), async {
            loop {
                match Daemon::start(self.paths.clone()).await {
                    Ok(daemon) => return daemon,
                    Err(error) if ["would block", "WouldBlock", "in use"].iter().any(|text| error.to_string().contains(text)) => {
                        sleep(Duration::from_millis(20)).await
                    }
                    Err(error) => panic!("restart: {error}"),
                }
            }
        })
        .await
        .expect("the stopped daemon lets go");
        self.daemon = Some(daemon);
    }

    /// Trusts `other`, dialing its peer socket when `route`.
    async fn trust(&self, other: &Node, route: bool) {
        let instance = other.daemon().instance();
        let route = route.then_some(PeerRoute { ssh: None, socket: instance.peer_socket });
        let member = TrustedInstance { key: instance.key, name: "peer".into(), route };
        self.control.post::<_, serde_json::Value>(api::TRUSTED, &member).await.expect("trust");
    }

    /// Publishes an echo service of the test's own.
    async fn publish(&self, id: &PublicationId) -> JoinHandle<()> {
        let endpoint = local::endpoint(self.root.path(), &id.name);
        let echo = local::echo(&endpoint);
        let request = PublishEndpoint { id: id.clone(), label: Label("echo".into()), display: String::new(), endpoint, audience: None };
        self.control.post::<_, serde_json::Value>(api::PUBLISH, &request).await.expect("publish");
        echo
    }

    async fn feed(&self, encoding: Encoding) -> Feed {
        Feed::open(&self.paths.control_socket(), encoding).await
    }
}

/// A client of the feed, as any consumer would write one.
struct Feed {
    _client: ReqwestHttpClient,
    body: StreamingBody,
    items: Items,
}

impl Feed {
    async fn open(socket: &Path, encoding: Encoding) -> Self {
        let client = ReqwestHttpClient::local(socket).expect("local client");
        let mut request = Request::new(Method::GET, Url::parse(&format!("http://tender{}", api::EVENTS)).expect("url"));
        request.headers_mut().insert(header::ACCEPT, HeaderValue::from_static(encoding.sequence_type()));
        let response = client.execute_streaming(request, &http_channel_label("GET", api::EVENTS)).await.expect("feed");
        assert!(response.status().is_success(), "{}", response.status());
        let content_type = response.headers()[header::CONTENT_TYPE].to_str().expect("content type");
        assert_eq!(Encoding::of_sequence(content_type), Some(encoding));
        Self { _client: client, body: response.into_body(), items: Items::new(encoding) }
    }

    /// The next event, or `None` once the feed has ended.
    async fn next(&mut self) -> Option<Event> {
        loop {
            if let Some(event) = self.items.take().expect("well-formed sequence") {
                return Some(event);
            }
            let chunk = timeout(Duration::from_secs(20), self.body.chunk()).await.expect("an event in time").expect("feed body");
            match chunk {
                Some(bytes) => self.items.push(&bytes),
                None => {
                    assert!(self.items.is_empty(), "the feed ended mid-event");
                    return None;
                }
            }
        }
    }

    /// The events up to and including `Current`.
    async fn current(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        while events.last() != Some(&Event::Current) {
            events.push(self.next().await.expect("the current state"));
        }
        events
    }

    /// The next event `matches` accepts, passing over others.
    async fn until(&mut self, what: &str, matches: impl Fn(&Event) -> bool) -> Event {
        loop {
            let event = self.next().await.unwrap_or_else(|| panic!("the feed ended before {what}"));
            if matches(&event) {
                return event;
            }
        }
    }
}

async fn eventually<F: Future<Output = bool>>(what: &str, mut check: impl FnMut() -> F) {
    timeout(Duration::from_secs(15), async {
        while !check().await {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

fn binding_of(event: &Event, id: &PublicationId) -> Option<BindingState> {
    match event {
        Event::Binding { binding } if &binding.publication == id => Some(binding.state.clone()),
        _ => None,
    }
}

fn following(state: &PeerState) -> bool {
    matches!(state, PeerState::Following { .. })
}

// The feed opens with the epoch, every member, every hosted publication and
// every Binding, then `Current`, in JSON and CBOR alike. Then each change
// arrives in order: a withdrawal, its Binding going after its grace, a
// takeover by a granted helper, and a member no longer trusted.
#[tokio::test]
async fn the_feed_gives_the_current_state_then_each_change() {
    let helper = Identity::generate();
    let config = format!("binding_grace_seconds = 1\n[[grant]]\ngrantee = \"{}\"\nscope = \"vessel/5\"\n", helper.fingerprint().0);
    let (a, b) = (Node::start(&config).await, Node::start("").await);
    a.trust(&b, true).await;
    b.trust(&a, false).await;
    let (own, followed) = (PublicationId::new("vessel/5", "own"), PublicationId::new("vessel/6", "followed"));
    let _own = a.publish(&own).await;
    let _followed = b.publish(&followed).await;
    let b_fingerprint = b.daemon().instance().fingerprint;
    eventually("A binds both publications", || async {
        let bindings: Vec<BindingEntry> = a.control.get(api::BINDINGS).await.expect("bindings");
        bindings.len() == 2 && bindings.iter().all(|binding| matches!(binding.state, BindingState::Available { .. }))
    })
    .await;

    let mut feed = a.feed(Encoding::Json).await;
    let current = feed.current().await;
    assert_eq!(a.feed(Encoding::Cbor).await.current().await, current, "CBOR gives the same events");
    let epoch = a.control.get::<PublicationList>(api::PUBLICATIONS).await.expect("publications").epoch;
    let diagnostics: Diagnostics = a.control.get(api::DIAGNOSTICS).await.expect("diagnostics");
    let publications: PublicationList = a.control.get(api::PUBLICATIONS).await.expect("publications");
    let bindings: Vec<BindingEntry> = a.control.get(api::BINDINGS).await.expect("bindings");
    assert!(following(&diagnostics.peers[0].state), "{:?}", diagnostics.peers);
    let mut expected = vec![Event::Epoch { epoch }];
    expected.extend(diagnostics.peers.into_iter().map(|peer| Event::Peer { peer }));
    expected.extend(publications.publications.into_iter().map(|entry| Event::Publication { entry }));
    expected.extend(bindings.into_iter().map(|binding| Event::Binding { binding }));
    expected.push(Event::Current);
    assert_eq!(current, expected);
    assert_eq!(current.len(), 6, "epoch, B, A's publication, both Bindings, current");

    // Withdrawn: the publication, then its Binding, then after its grace the Binding goes.
    a.control.post::<_, serde_json::Value>(api::WITHDRAW, &own).await.expect("withdraw");
    let withdrawn = feed
        .until("the withdrawal", |event| matches!(event, Event::Publication { entry } if entry.publication.id == own && entry.publication.availability == Availability::Withdrawn))
        .await;
    let Event::Publication { entry } = withdrawn else { unreachable!() };
    feed.until("the withdrawn Binding", |event| {
        matches!(binding_of(event, &own), Some(BindingState::Unavailable { reason: UnavailableReason::Withdrawn, .. }))
    })
    .await;
    feed.until("the Binding's end", |event| matches!(event, Event::BindingRemoved { publication } if publication == &own)).await;

    // Taken over by a helper granted the scope, at a new generation.
    let instance = a.daemon().instance();
    let client = SshTender::new(instance.peer_socket.clone(), instance.fingerprint.clone(), vec![helper.clone()]).expect("helper");
    let session = Session { caller: helper.fingerprint(), pinned_host: instance.fingerprint.clone(), via: None };
    let request = PublishRequest { id: own.clone(), label: Label("echo".into()), display: "taken over".into(), audience: None };
    let _published = client.publish(&session, request).await.expect("takeover");
    feed.until("the takeover", |event| {
        matches!(event, Event::Publication { entry: taken } if taken.publication.id == own
            && taken.publication.publisher == helper.fingerprint()
            && taken.publication.generation > entry.publication.generation
            && taken.publication.availability == Availability::Available)
    })
    .await;
    feed.until("the Binding again", |event| matches!(binding_of(event, &own), Some(BindingState::Available { .. }))).await;

    // A member no longer trusted.
    a.control.post::<_, serde_json::Value>(api::UNTRUST, &Untrust { fingerprint: b_fingerprint.clone() }).await.expect("untrust");
    feed.until("B removed", |event| matches!(event, Event::PeerRemoved { fingerprint } if fingerprint == &b_fingerprint)).await;
}

// Two instances: when B stops, A's feed says B is unreachable; when B starts
// again, it says B is reachable, with its publications. B's own feed ends as
// B stops.
#[tokio::test]
async fn the_feed_follows_a_member_that_stops_and_comes_back() {
    let services = local::private_root("ts-");
    let service = local::endpoint(services.path(), "service");
    let _echo = local::echo(&service);
    let endpoint = toml::Value::String(service.to_string_lossy().into_owned());
    let a = Node::start("").await;
    let mut b =
        Node::start(&format!("[[publication]]\nscope = \"vessel/7\"\nname = \"kept\"\nlabel = \"echo\"\nendpoint = {endpoint}\n")).await;
    a.trust(&b, true).await;
    b.trust(&a, false).await;
    let fingerprint = b.daemon().instance().fingerprint;
    let id = PublicationId::new("vessel/7", "kept");
    let is_b = |event: &Event, reachable: bool| matches!(event, Event::Peer { peer } if peer.fingerprint == fingerprint && following(&peer.state) == reachable);

    let mut feed = a.feed(Encoding::Json).await;
    feed.until("B reachable", |event| is_b(event, true)).await;
    feed.until("B's publication bound", |event| matches!(binding_of(event, &id), Some(BindingState::Available { .. }))).await;

    let mut own = b.feed(Encoding::Json).await;
    own.current().await;
    // The control server waits for open responses, so a feed that did not
    // end would hold up the stop.
    timeout(Duration::from_secs(10), b.stop()).await.expect("B stops with its feed open");
    assert_eq!(timeout(Duration::from_secs(5), own.next()).await.expect("B's feed ends"), None);
    feed.until("B unreachable", |event| is_b(event, false)).await;
    feed.until("B's Binding unavailable", |event| matches!(binding_of(event, &id), Some(BindingState::Unavailable { .. }))).await;

    b.restart().await;
    feed.until("B reachable again", |event| is_b(event, true)).await;
    feed.until("B's publication bound again", |event| matches!(binding_of(event, &id), Some(BindingState::Available { .. }))).await;
}

// Each event names its kind, as clients match on it.
#[test]
fn events_are_tagged_by_kind() {
    let event = Event::PeerRemoved { fingerprint: tender::Fingerprint("ab".into()) };
    assert_eq!(serde_json::to_string(&event).expect("json"), r#"{"event":"peer_removed","fingerprint":"ab"}"#);
    assert_eq!(serde_json::to_string(&Event::Current).expect("json"), r#"{"event":"current"}"#);
}
