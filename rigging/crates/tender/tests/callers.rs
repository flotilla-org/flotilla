//! A published service learns who is calling from the control API, never
//! from its stream. Each test runs real daemons in this process; their
//! services are the test's own Unix sockets. Unix only: a named pipe's
//! server cannot read a client address.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "common/local.rs"]
mod local;

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use control::Control;
use http::StatusCode;
use rigging_process::EnvVars;
use tempfile::TempDir;
use tender::{
    Availability, BindingState, Fingerprint, Publication, PublicationId, Route, Unnamed,
    api::{self, BindingEntry, Caller, PeerRoute, PublishEndpoint, TrustedInstance, caller_path},
    daemon::{Daemon, Paths},
    paths::{binding_path, callers_dir},
    protection::{Carrier, Protection, Source},
};
use tender_client::{Reason, Tender};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::{sleep, timeout},
};

struct Root<'a>(&'a Path);

impl EnvVars for Root<'_> {
    fn get(&self, key: &str) -> Option<String> {
        (key == "TENDER_ROOT").then(|| self.0.to_string_lossy().into_owned())
    }
}

/// A daemon in this process under a root of its own.
struct Node {
    _root: TempDir,
    paths: Paths,
    daemon: Daemon,
    control: Control,
}

impl Node {
    async fn start() -> Self {
        let root = local::private_root("tc-");
        let paths = Paths::from_env(&Root(root.path())).expect("paths");
        Self::start_at(root, paths).await
    }

    /// One whose runtime directory has room for its own sockets and short
    /// Bindings, and is one byte too long for a caller's.
    async fn start_too_deep() -> Self {
        let root = local::private_root("tc-");
        let paths = Paths::from_env(&Root(root.path())).expect("paths");
        let runtime = root.path().join("r".repeat(85 - root.path().as_os_str().len() - 1));
        Self::start_at(root, Paths { runtime, ..paths }).await
    }

    async fn start_at(root: TempDir, paths: Paths) -> Self {
        let daemon = Daemon::start(paths.clone()).await.expect("daemon");
        let control = Control::new(&paths.control_socket());
        Self { _root: root, paths, daemon, control }
    }

    fn fingerprint(&self) -> Fingerprint {
        self.daemon.instance().fingerprint
    }

    /// Trusts `other`, dialing its peer socket when `route`.
    async fn trust(&self, other: &Node, route: bool) {
        let instance = other.daemon.instance();
        let route = route.then_some(PeerRoute::local(instance.peer_socket));
        let member = TrustedInstance { key: instance.key, name: "peer".into(), route };
        self.control.post::<_, serde_json::Value>(api::TRUSTED, &member).await.expect("trust");
    }

    /// Publishes a service of the test's own, at a socket in this node's runtime directory.
    async fn publish(&self, id: &PublicationId) -> UnixListener {
        self.publish_needing(id, true).await.0
    }

    /// The same, saying whether the service needs its callers named.
    async fn publish_needing(&self, id: &PublicationId, needs_caller: bool) -> (UnixListener, Publication) {
        let endpoint = self.paths.runtime.join(&id.name);
        let listener = UnixListener::bind(&endpoint).expect("service");
        let request = PublishEndpoint {
            id: id.clone(),
            label: tender::Label("raw".into()),
            display: String::new(),
            endpoint,
            audience: None,
            needs_caller,
        };
        (listener, self.control.post(api::PUBLISH, &request).await.expect("publish"))
    }

    async fn binding(&self, id: &PublicationId) -> Option<BindingEntry> {
        let bindings: Vec<BindingEntry> = self.control.get(api::BINDINGS).await.expect("bindings");
        bindings.into_iter().find(|binding| &binding.publication == id)
    }

    /// Binds `id`, carried by `route`, and connects through the Binding.
    async fn connect(&self, id: &PublicationId, route: Route) -> UnixStream {
        let available = BindingState::Available { route };
        eventually("the Binding carries the expected route", || async {
            self.binding(id).await.is_some_and(|binding| binding.state == available)
        })
        .await;
        UnixStream::connect(binding_path(&self.paths.runtime, id)).await.expect("connect through the Binding")
    }

    async fn caller(&self, socket: &Path) -> Result<Caller, (StatusCode, String)> {
        self.control.get(&caller_path(socket)).await.map_err(|(status, body)| (status, body.code))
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

/// Every byte value, more than once, in an order no framing would leave alone.
fn every_byte() -> Vec<u8> {
    (0..=255u8).chain((0..=255u8).rev()).cycle().take(70_000).collect()
}

/// The next caller's connection to the service, and the client socket it
/// came from. The daemon's probes of the endpoint come from no socket of
/// their own, and carry no caller.
async fn accept(listener: &UnixListener) -> (UnixStream, PathBuf) {
    timeout(Duration::from_secs(10), async {
        loop {
            let (stream, peer) = listener.accept().await.expect("accept");
            if let Some(socket) = peer.as_pathname() {
                return (stream, socket.to_owned());
            }
        }
    })
    .await
    .expect("a caller connects")
}

/// The bytes each side sends reach the other unchanged, with nothing added,
/// and then each side's close reaches the other.
async fn exchange_then_close(mut client: UnixStream, mut service: UnixStream) {
    let sent = every_byte();
    client.write_all(&sent).await.expect("caller writes");
    client.shutdown().await.expect("caller closes its side");
    let mut received = Vec::new();
    timeout(Duration::from_secs(10), service.read_to_end(&mut received)).await.expect("service read deadline").expect("service reads");
    assert!(received == sent, "the service received {} bytes, not the {} sent", received.len(), sent.len());
    let reply: Vec<u8> = sent.iter().rev().copied().collect();
    service.write_all(&reply).await.expect("service writes");
    drop(service);
    let mut back = Vec::new();
    timeout(Duration::from_secs(10), client.read_to_end(&mut back)).await.expect("caller read deadline").expect("caller reads");
    assert!(back == reply, "the caller received {} bytes, not the {} sent", back.len(), reply.len());
}

async fn unknown(node: &Node, socket: &Path) -> bool {
    node.caller(socket).await == Err((StatusCode::NOT_FOUND, "unknown_caller".into()))
}

// Instance A connects to B's publication; B's service reads its peer's
// address and asks B's control API, which names A. The bytes arrive exactly
// as sent. Once the connection closes, and for a path that was never a
// connection, the answer is 404.
#[tokio::test]
async fn a_service_asks_who_is_calling() {
    let (a, b) = (Node::start().await, Node::start().await);
    a.trust(&b, true).await;
    b.trust(&a, false).await;
    let id = PublicationId::new("vessel/9", "raw");
    let listener = b.publish(&id).await;

    let client = a.connect(&id, Route { instance: b.fingerprint(), via: None }).await;
    let (service, socket) = accept(&listener).await;
    assert!(socket.starts_with(callers_dir(&b.paths.runtime)), "{}", socket.display());
    // A dialed B, so B sees only that the stream arrived at its peer socket.
    let protection = Some(Protection::along(&b.fingerprint(), &[a.fingerprint()], None));
    let expected = Caller { instance: a.fingerprint(), via: None, publication: id.clone(), protection };
    assert_eq!(b.caller(&socket).await, Ok(expected));

    // A second connection has its own client socket and the same caller.
    let other = a.connect(&id, Route { instance: b.fingerprint(), via: None }).await;
    let (other_service, other_socket) = accept(&listener).await;
    assert_ne!(other_socket, socket);
    assert_eq!(b.caller(&other_socket).await.map(|caller| caller.instance), Ok(a.fingerprint()));

    exchange_then_close(client, service).await;
    eventually("a closed connection is unknown", || unknown(&b, &socket)).await;
    assert!(!socket.exists(), "the client socket goes with its connection");
    assert_eq!(b.caller(&other_socket).await.map(|caller| caller.instance), Ok(a.fingerprint()), "the other stays open");
    // The caller goes first: the service reads to the end, still known, and
    // its close ends the record.
    drop(other);
    let mut other_service = other_service;
    let mut rest = Vec::new();
    timeout(Duration::from_secs(10), other_service.read_to_end(&mut rest)).await.expect("end deadline").expect("the caller's close");
    drop(other_service);
    eventually("the other connection, closed, is unknown", || unknown(&b, &other_socket)).await;

    for never in [callers_dir(&b.paths.runtime).join("0000000000000000"), PathBuf::from("/tmp/no such socket"), PathBuf::from("/")] {
        assert!(unknown(&b, &never).await, "{}", never.display());
    }
    // A asked about B's connection knows nothing of it.
    let (_client, socket) = (a.connect(&id, Route { instance: b.fingerprint(), via: None }).await, accept(&listener).await.1);
    assert!(unknown(&a, &socket).await);

    a.daemon.shutdown().await;
    b.daemon.shutdown().await;
}

// A reaches C only through B, which both link to. C's service is told the
// original caller, A, with B as the relay it came through.
#[tokio::test]
async fn a_relayed_caller_is_named_with_its_relay() {
    let (a, b, c) = (Node::start().await, Node::start().await, Node::start().await);
    for (node, other) in [(&a, &c), (&c, &a)] {
        node.trust(other, false).await;
    }
    for spoke in [&a, &c] {
        b.trust(spoke, false).await;
        spoke.trust(&b, true).await;
    }
    let id = PublicationId::new("vessel/9", "relayed");
    let listener = c.publish(&id).await;

    let client = a.connect(&id, Route { instance: c.fingerprint(), via: Some(b.fingerprint()) }).await;
    let (service, socket) = accept(&listener).await;
    let named = c.caller(&socket).await.expect("a caller");
    assert_eq!((&named.instance, &named.via, &named.publication), (&a.fingerprint(), &Some(b.fingerprint()), &id));
    // C dialed B, and opened this stream for it: it sees its own link, and
    // nothing of the one beyond the relay, which can read what it carries.
    let protection = named.protection.expect("protection");
    let links = protection.path.expect("a path");
    assert_eq!((&links[0].to, &links[0].source, &links[0].carrier), (&b.fingerprint(), &Source::Observed, &Some(Carrier::Local)));
    assert_eq!(
        (&links[1].to, &links[1].source, &links[1].carrier, &links[1].protection),
        (&a.fingerprint(), &Source::NotKnown, &None, &None)
    );
    assert_eq!(protection.end_to_end, Some(false));
    assert_eq!(protection.readers.known.iter().map(|reader| &reader.instance).collect::<Vec<_>>(), [&b.fingerprint()]);
    assert_eq!(protection.readers.others, None);
    exchange_then_close(client, service).await;
    eventually("a closed relayed connection is unknown", || unknown(&c, &socket)).await;

    for node in [a, b, c] {
        node.daemon.shutdown().await;
    }
}

// B's runtime directory leaves no room for a caller's name. Its service that
// needs its callers named gets no connection from A, and a client there is told
// why; a process of B's own machine, which Tender carries nowhere, still gets
// in. A service that asks for no caller is reached as ever, with none recorded.
#[tokio::test]
async fn a_caller_that_cannot_be_named_is_refused_and_told_why() {
    let (a, b) = (Node::start().await, Node::start_too_deep().await);
    a.trust(&b, true).await;
    b.trust(&a, false).await;
    let (named, any) = (PublicationId::new("vessel/9", "n"), PublicationId::new("vessel/9", "a"));
    let (needing, published) = b.publish_needing(&named, true).await;
    assert_eq!((published.availability, published.unnamed), (Availability::Unavailable, Some(Unnamed::NoRoom)));
    // The probe of the endpoint as it is published.
    needing.accept().await.expect("probe");

    let tender = Tender::at(&a.paths.runtime).expect("the library");
    let opener = tender.publication(named.clone());
    eventually("the client is told why", || async {
        opener.connect().await.err().is_some_and(|cannot| cannot.reason == Reason::Unnamed { cause: Unnamed::NoRoom })
    })
    .await;
    let said = opener.connect().await.err().expect("refused").to_string();
    let publisher = format!("peer ({})", b.fingerprint().0);
    for part in ["vessel/9:n", publisher.as_str(), "runtime directory is too long", "TENDER_ROOT"] {
        assert!(said.contains(part), "{part}: {said}");
    }
    // One that asks nothing, as an older client, is closed without a byte.
    assert!(local::refused_promptly(&binding_path(&a.paths.runtime, &named)).await);
    assert!(timeout(Duration::from_millis(300), needing.accept()).await.is_err(), "a caller reached the service unnamed");

    let at_home = Tender::at(&b.paths.runtime).expect("the library").publication(named.clone());
    eventually("a process of B's machine gets in", || async { at_home.connect().await.is_ok() }).await;
    let (_, peer) = needing.accept().await.expect("accept");
    assert!(peer.as_pathname().is_none());

    let (caring_not, _) = b.publish_needing(&any, false).await;
    let _client = a.connect(&any, Route { instance: b.fingerprint(), via: None }).await;
    let served = async {
        loop {
            let (mut stream, peer) = caring_not.accept().await.expect("accept");
            assert!(peer.as_pathname().is_none(), "no caller is recorded");
            // A probe closes at once.
            if timeout(Duration::from_millis(300), stream.read_u8()).await.is_err() {
                return;
            }
        }
    };
    timeout(Duration::from_secs(10), served).await.expect("the caller connects, unrecorded");

    a.daemon.shutdown().await;
    b.daemon.shutdown().await;
}
