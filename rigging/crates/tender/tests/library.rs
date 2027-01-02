//! `tender-client` as a program uses it, over real daemons: open a
//! publication of another instance, directly and through a relay, with nothing
//! but the library, and get a reason of its own for each way that fails.

#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "common/local.rs"]
mod local;
#[allow(dead_code)]
#[path = "common/node.rs"]
mod node;
#[cfg(unix)]
#[allow(dead_code)]
#[path = "common/ssh.rs"]
mod ssh_fixture;

use std::{path::Path, slice::from_ref, sync::Arc, time::Duration};

use axum::{Router, routing::get, serve};
use node::{Node, eventually};
use reqwest::{Method, Request};
use rigging_http_client::{ReqwestHttpClient, SendError};
use rigging_stream::{ByteStream, local::LocalListener};
use tender::{
    Fingerprint, Label, Publication, PublicationId, UnavailableReason, Unnamed,
    api::{PUBLISH, PublishEndpoint},
    paths,
};
use tender_client::{Opener, Protection, Published, Reason, Tender, Unanswered, Watch, cannot_open};
use tender_types::{
    protection::{Carried, Carrier, HostKey, Link, LinkProtection, Source},
    reason::{NoRoute, Passing, Refusal},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    spawn,
    sync::Barrier,
    task::JoinHandle,
    time::timeout,
};

const TOGETHER: usize = 4;

struct Service(LocalListener);

impl serve::Listener for Service {
    type Io = ByteStream;
    type Addr = ();

    async fn accept(&mut self) -> (ByteStream, ()) {
        (self.0.accept().await.expect("accept"), ())
    }

    fn local_addr(&self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An HTTP service that answers `/together` only once `TOGETHER` requests wait
/// at once, each on a connection of its own.
fn http(endpoint: &Path) -> JoinHandle<()> {
    let service = Service(LocalListener::bind(endpoint).expect("service"));
    let barrier = Arc::new(Barrier::new(TOGETHER));
    let together = move || {
        let barrier = barrier.clone();
        async move {
            barrier.wait().await;
            "together"
        }
    };
    spawn(async move { serve(service, Router::new().route("/together", get(together))).await.expect("serve") })
}

fn library(node: &Node) -> Tender {
    Tender::at(&node.runtime()).expect("the library")
}

async fn publish(node: &Node, id: &PublicationId) -> JoinHandle<()> {
    let endpoint = node.endpoint("http.sock");
    let serving = http(&endpoint);
    node.cli(&["publish", &id.scope.0, &id.name, "--label", "http", "--endpoint", endpoint.to_str().expect("path")]).await;
    serving
}

async fn trust(node: &Node, other: &Node) {
    node.cli(&["trust", "add", &other.instance.key.0, "--name", "far"]).await;
}

/// Waits until `opener` fails for a reason `expected` takes.
async fn fails(what: &str, opener: &Opener, expected: impl Fn(&Reason) -> bool) {
    eventually(what, || async { opener.connect().await.is_err_and(|cannot| expected(&cannot.reason)) }).await;
}

/// Several requests at once over one opener, each on its own connection.
async fn several_at_once(opener: &Opener) {
    let client = Arc::new(ReqwestHttpClient::over(Arc::new(opener.clone())));
    let requests: Vec<_> = (0..TOGETHER)
        .map(|_| {
            let client = client.clone();
            let request = Request::new(Method::GET, "http://service/together".parse().expect("url"));
            spawn(async move { client.send(request).await.expect("an answer").into_body().whole().await.expect("a body") })
        })
        .collect();
    for request in requests {
        assert_eq!(&timeout(Duration::from_secs(15), request).await.expect("all at once").expect("request")[..], b"together");
    }
}

fn links(protection: &Protection) -> &[Link] {
    protection.path.as_deref().expect("a known path")
}

// A publication on another instance, over the link between the two: several
// HTTP connections at once from one opener, and protection that matches it.
// Then each way it can fail, as it comes about, has a reason of its own, and an
// HTTP client says that nothing was sent.
#[tokio::test]
async fn a_direct_publication_opens_or_says_why_not() {
    let (mut a, b) = (Node::start("").await, Node::start("").await);
    let id = PublicationId::new(format!("tender/{}", b.instance.fingerprint.0), "http");
    let opener = library(&a).publication(id.clone());

    fails("not paired", &opener, |reason| *reason == Reason::NoRoute { cause: NoRoute::NotPaired }).await;
    a.trust(&b).await;
    fails("B does not trust A", &opener, |reason| *reason == Reason::Refused { by: Refusal::Publisher }).await;
    b.trust(&a).await;
    fails("nothing published", &opener, |reason| *reason == Reason::NotPublished).await;

    let watched = library(&a);
    let (mut watch, mut second) = (watched.watch(), watched.watch());
    let serving = publish(&b, &id).await;
    let listed = |published: &[Published]| published.iter().any(|entry| entry.publication == id && entry.standing.is_ok());
    timeout(Duration::from_secs(15), async { while !listed(&watch.next().await.expect("open").expect("Tender runs")) {} })
        .await
        .expect("watched");
    assert!(listed(&library(&a).list().await.expect("listed")));

    several_at_once(&opener).await;
    // Once A's own link is up, beside any that B dialed, A sees all there is to see.
    let whole = Protection::along(&a.instance.fingerprint, from_ref(&b.instance.fingerprint), Some(Carried::local()));
    eventually("A's own link carries it", || async { opener.connect().await.is_ok_and(|opened| opened.protection == whole) }).await;
    let shown = a.cli(&["bindings"]).await;
    assert!(String::from_utf8_lossy(&shown.stdout).contains(&whole.to_string()), "`tender bindings` says the same");
    // At home it crosses no link.
    let at_home = library(&b).publication(id.clone()).connect().await.expect("opens at home");
    assert_eq!(at_home.protection, Protection::along(&b.instance.fingerprint, &[], None));

    // Its service goes without a word: B's Tender still lists it, and what
    // finds nobody there may try again.
    serving.abort();
    let _ = serving.await;
    let at_home = library(&b).publication(id.clone());
    let failed = at_home.connect().await.err().map(|cannot| cannot.reason);
    #[cfg(unix)]
    assert!(matches!(failed, Some(Reason::TryAgain { cause: Passing::NothingAnswered { .. } })), "{failed:?}");
    #[cfg(windows)]
    let _ = failed;

    b.cli(&["withdraw", &id.scope.0, &id.name]).await;
    fails("withdrawn", &opener, |reason| *reason == Reason::Unavailable { cause: UnavailableReason::Withdrawn }).await;

    let client = ReqwestHttpClient::over(Arc::new(opener.clone()));
    let request = Request::new(Method::GET, "http://service/".parse().expect("url"));
    let Err(SendError::NotOpened(error)) = client.send(request).await else { panic!("nothing is sent") };
    let reason = cannot_open(&error).map(|cannot| cannot.reason.clone());
    assert_eq!(reason, Some(Reason::Unavailable { cause: UnavailableReason::Withdrawn }));

    // With B gone no route is left; with A gone, no Tender. The watch says so,
    // and gives the list again once A is back.
    drop(b);
    fails("B is gone", &opener, |reason| matches!(reason, Reason::NoRoute { cause: NoRoute::NoLink | NoRoute::Failing { .. } })).await;
    a.stop().await;
    fails("A is gone", &opener, |reason| matches!(reason, Reason::NoTender { .. })).await;
    for watch in [&mut watch, &mut second] {
        timeout(Duration::from_secs(15), async { while !matches!(watch.next().await, Some(Err(Unanswered::NoTender(_)))) {} })
            .await
            .expect("told");
    }
    if cfg!(windows) {
        return; // Nothing tells of a start there yet (flotilla-org/rigging#114).
    }
    // Both wait before it starts, and one's news is not the other's.
    let back = |mut watch: Watch| spawn(async move { timeout(Duration::from_secs(15), watch.next()).await });
    let waiting = [back(watch), back(second)];
    a.start_again().await;
    for told in waiting {
        told.await.expect("watched").expect("told again").expect("open").expect("A runs");
    }
}

// A service that needs its callers named opens where the platform can name
// them. On one that names none, nobody Tender carries gets in, from another
// instance or, on Windows, from the publisher's own, and each is told why.
#[tokio::test]
async fn a_service_that_needs_its_callers_named_opens_or_says_why_not() {
    let (a, b) = (Node::start("").await, Node::start("").await);
    a.trust(&b).await;
    b.trust(&a).await;
    let endpoint = b.endpoint("named.sock");
    let _echo = local::echo(&endpoint);
    let id = PublicationId::new("vessel/8", "named");
    let request = PublishEndpoint {
        id: id.clone(),
        label: Label("raw".into()),
        display: String::new(),
        endpoint,
        audience: None,
        needs_caller: true,
    };
    let published: Publication = b.control.post(PUBLISH, &request).await.expect("published");
    let unnamed = cfg!(windows).then_some(Unnamed::Platform);
    assert_eq!(published.unnamed, unnamed);
    for node in [&a, &b] {
        let opener = library(node).publication(id.clone());
        match unnamed {
            None => eventually("it opens", || async { opener.connect().await.is_ok() }).await,
            Some(cause) => {
                fails("no caller is named", &opener, |reason| *reason == Reason::Unnamed { cause }).await;
                let said = opener.connect().await.err().expect("refused").to_string();
                assert!(said.contains("Tender names no callers on its platform"), "{said}");
                assert!(local::refused_promptly(&paths::binding_path(&node.runtime(), &id)).await);
            }
        }
    }
}

// The same through a relay both link to: one opener, several connections, and
// protection that says what A saw of its own link, that the far one is not
// known, and that the relay can read the stream.
#[tokio::test]
async fn a_relayed_publication_says_what_is_not_known() {
    let (a, b, c) = (Node::start("").await, Node::start("").await, Node::start("").await);
    for (node, other) in [(&a, &c), (&c, &a)] {
        trust(node, other).await;
    }
    for spoke in [&a, &c] {
        trust(&b, spoke).await;
        spoke.trust(&b).await;
    }
    let id = PublicationId::new("vessel/8", "http");
    let _serving = publish(&c, &id).await;
    let opener = library(&a).publication(id.clone());
    eventually("A reaches C through B", || async { opener.connect().await.is_ok() }).await;
    several_at_once(&opener).await;

    let protection = opener.connect().await.expect("opens").protection;
    let [near, far] = links(&protection) else { panic!("two links: {protection}") };
    let instance = |node: &Node| node.instance.fingerprint.clone();
    assert_eq!((&near.from, &near.to, &near.source), (&instance(&a), &instance(&b), &Source::Observed));
    assert_eq!((&near.carrier, &near.protection), (&Some(Carrier::Local), &Some(LinkProtection { encrypted: false, host_key: None })));
    assert_eq!((&far.from, &far.to, &far.source), (&instance(&b), &instance(&c), &Source::Told { by: instance(&b) }));
    assert_eq!((&far.carrier, &far.protection), (&None, &None), "A cannot see it");
    assert_eq!(protection.end_to_end, Some(false));
    let readers: Vec<&Fingerprint> = protection.readers.known.iter().map(|reader| &reader.instance).collect();
    assert_eq!((readers, protection.readers.others), (vec![&instance(&b)], None));
    let shown = a.cli(&["bindings"]).await;
    assert!(String::from_utf8_lossy(&shown.stdout).contains("carrier not known, protection not known"));

    // The relay stops trusting C: the route goes, and the reason with it.
    b.cli(&["trust", "remove", &c.instance.fingerprint.0]).await;
    fails("the relay lets go of C", &opener, |reason| matches!(reason, Reason::NoRoute { .. })).await;
}

// Raw bytes pass as they are, and a link over SSH says so: how it is
// encrypted, and what the far machine was accepted by. The end that did not
// dial it says only that a link is there.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_link_over_ssh_says_so() {
    let sshd = ssh_fixture::Sshd::start().await;
    let alias = node::SshAlias::new(&sshd);
    let far = Node::start_with("", alias.env.clone()).await;
    let near = Node::start_with("", alias.env.clone()).await;
    let remote = format!("env TENDER_ROOT={} {}", far.root.path().display(), env!("CARGO_BIN_EXE_tender"));
    let pair = ["trust", "pair", "tender-peer", "--name", "far", "--as-name", "near", "--remote-tender", &remote];
    near.cli(&[&pair[..], &["--expect-fingerprint", &far.instance.fingerprint.0]].concat()).await;
    for (publisher, caller, name, carried) in [(&far, &near, "there", Some(Carried::ssh(HostKey::SshConfig))), (&near, &far, "back", None)]
    {
        let endpoint = publisher.endpoint("echo.sock");
        let _echo = local::echo(&endpoint);
        let id = PublicationId::new("vessel/3", name);
        publisher.cli(&["publish", "vessel/3", name, "--label", "raw", "--endpoint", endpoint.to_str().expect("path")]).await;
        let opener = library(caller).publication(id);
        eventually("opens over SSH", || async { opener.connect().await.is_ok() }).await;
        let mut connection = opener.connect().await.expect("opens");
        let expected = Protection::along(&caller.instance.fingerprint, from_ref(&publisher.instance.fingerprint), carried);
        assert_eq!(connection.protection, expected);
        connection.stream.write_all(b"raw").await.expect("write");
        let mut answer = [0; 3];
        timeout(Duration::from_secs(5), connection.stream.read_exact(&mut answer)).await.expect("in time").expect("read");
        assert_eq!(&answer, b"raw");
    }
}
