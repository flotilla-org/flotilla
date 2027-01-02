//! `tender-client`'s `Machine`, as a program with no Tender beside it uses it:
//! a real Tender at the other end of an in-memory stream.

use std::{
    collections::BTreeSet,
    future::Future,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};

use async_trait::async_trait;
use tender::{
    Dial, Grant, PublicationId, PublishRequest, Published as Publishing, Scope, Session, Tender as _, UnavailableReason,
    memory::MemoryTender,
    ssh::{Identity, Server},
};
use tender_client::{
    Dialed, Dialer, Key, Machine, NoAnswer, NoStream, Opener, Platform, Protection, Published, Reason, Refusal, Tender, Unanswered,
};
use tender_protocol::{Challenge, Frames, Response, encode};
use tender_types::{
    Fingerprint, Label,
    protection::{Carried, Carrier, Link, LinkProtection, Readers, Source},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
    time::{Instant, sleep, timeout},
};

const HOST: [u8; 32] = [1; 32];
const DEVICE: [u8; 32] = [2; 32];

fn fingerprint(secret: [u8; 32]) -> Fingerprint {
    Key::from_secret(secret).fingerprint()
}

#[derive(Default)]
struct Lent(AtomicU8);

#[async_trait]
impl Platform for Lent {
    async fn sleep(&self, time: Duration) {
        sleep(time).await;
    }

    fn random(&self) -> io::Result<[u8; 32]> {
        Ok([self.0.fetch_add(1, SeqCst); 32])
    }
}

fn machine(secret: [u8; 32], machine: Fingerprint, dialer: impl Dialer + 'static) -> Tender {
    Tender::over(Machine::new(Key::from_secret(secret), machine, dialer, Lent::default()))
}

/// Through what a hub would be: it sees the stream, and says what it knows.
struct ToServer(Arc<dyn Dial>);

fn carried() -> Carried {
    Carried { carrier: Carrier::Other("test".into()), protection: LinkProtection { encrypted: true, host_key: None }, end_to_end: false }
}

#[async_trait]
impl Dialer for ToServer {
    async fn dial(&self) -> Result<Dialed, Unanswered> {
        let stream = self.0.dial(&fingerprint(HOST)).await.map_err(|error| NoStream::Unreachable { detail: error.to_string() })?;
        Ok(Dialed { carried: Some(carried()), end_to_end: Some(false), ..Dialed::new(stream) })
    }
}

struct Host {
    policy: MemoryTender,
    server: Server,
}

impl Host {
    fn start() -> Self {
        let identity = Identity::from_secret(HOST);
        let policy = MemoryTender::new(identity.fingerprint());
        let server = Server::in_process(identity, policy.clone()).expect("server");
        let host = Self { policy, server };
        host.trust(&[DEVICE]);
        host
    }

    fn trust(&self, others: &[[u8; 32]]) {
        let callers: BTreeSet<_> = others.iter().chain([&HOST]).map(|secret| fingerprint(*secret)).collect();
        // In the daemon's own order.
        self.policy.set_access(callers.clone()).expect("access");
        self.policy.set_trusted_group(callers).expect("group");
    }

    /// Publishes `name`, offered to `audience`.
    async fn publish(&self, name: &str, audience: &[[u8; 32]]) -> Publishing {
        let audience: BTreeSet<_> = audience.iter().map(|secret| fingerprint(*secret)).collect();
        let (host, id) = (fingerprint(HOST), id(name));
        let ceiling = [HOST, DEVICE].map(fingerprint).into();
        let grant = Grant { grantee: host.clone(), scope: id.scope.clone(), audience_ceiling: ceiling, expires_at: u64::MAX };
        self.policy.grant(grant).expect("grant");
        let request = PublishRequest { id, label: Label("raw".into()), display: name.into(), audience: Some(audience) };
        self.policy.publish(&Session { caller: host.clone(), pinned_host: host, via: None }, request).await.expect("published")
    }

    fn seen_by(&self, secret: [u8; 32]) -> Tender {
        machine(secret, fingerprint(HOST), ToServer(self.server.dialer()))
    }
}

fn id(name: &str) -> PublicationId {
    PublicationId { scope: Scope("vessel/8".into()), name: name.into() }
}

async fn refused(opener: &Opener) -> Reason {
    let cannot = opener.connect().await.err().expect("it does not open");
    cannot.reason
}

/// Within a time far beyond every limit, which paused time gets to at once.
async fn soon<T>(work: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(600), work).await.expect("in time")
}

fn names(published: &[Published]) -> Vec<&str> {
    published.iter().map(|published| &*published.publication.name).collect()
}

#[tokio::test(start_paused = true)]
async fn it_lists_and_opens_what_is_offered_and_nothing_else() {
    let host = Host::start();
    let mut service = host.publish("service", &[DEVICE]).await;
    let _hidden = host.publish("hidden", &[HOST]).await;
    let tender = host.seen_by(DEVICE);

    let listed = tender.list().await.expect("listed");
    assert_eq!(names(&listed), ["service"]);
    assert_eq!(listed[0].standing, Ok(Protection::default()), "a list knows of no stream");

    let opener = tender.publication(id("service"));
    let mut connection = opener.connect().await.expect("opens");
    let incoming = service.incoming.recv().await.expect("the service is called");
    assert_eq!(incoming.caller, fingerprint(DEVICE));
    let mut far = incoming.stream;
    for outward in [true, false] {
        let (from, to) = if outward { (&mut connection.stream, &mut far) } else { (&mut far, &mut connection.stream) };
        let sent: Vec<u8> = (0..200_000_u32).flat_map(u32::to_le_bytes).collect();
        let mut came = vec![0; sent.len()];
        let (written, read) = tokio::join!(from.write_all(&sent), to.read_exact(&mut came));
        written.expect("written");
        read.expect("read");
        assert_eq!(came, sent);
    }
    let link = Link {
        from: fingerprint(DEVICE),
        to: fingerprint(HOST),
        source: Source::Observed,
        carrier: Some(carried().carrier),
        protection: Some(carried().protection),
    };
    assert_eq!(connection.protection, Protection { path: Some(vec![link]), end_to_end: Some(false), readers: Readers::default() });
    drop(connection);
    assert_eq!(far.read(&mut [0]).await.expect("ended"), 0, "a dropped stream ends");

    for name in ["hidden", "missing"] {
        assert_eq!(refused(&tender.publication(id(name))).await, Reason::NotPublished, "{name}");
    }
    drop(service);
    assert_eq!(refused(&opener).await, Reason::Unavailable { cause: UnavailableReason::PublisherUnavailable });
}

#[tokio::test(start_paused = true)]
async fn a_wrong_key_at_either_end_has_a_reason_of_its_own() {
    let host = Host::start();
    let mut service = host.publish("service", &[DEVICE]).await;

    let stranger = host.seen_by([7; 32]);
    assert_eq!(stranger.list().await, Err(Unanswered::NotTrusted));
    assert_eq!(refused(&stranger.publication(id("service"))).await, Reason::Refused { by: Refusal::Publisher });

    let other = machine(DEVICE, fingerprint([9; 32]), ToServer(host.server.dialer()));
    let answered = Some(fingerprint(HOST));
    assert_eq!(other.list().await, Err(Unanswered::WrongMachine { answered: answered.clone() }));
    assert_eq!(refused(&other.publication(id("service"))).await, Reason::WrongMachine { answered });
    assert!(service.incoming.try_recv().is_err(), "the service heard of neither");
}

#[tokio::test(start_paused = true)]
async fn a_watch_follows_the_list_until_this_key_is_no_longer_trusted() {
    let host = Host::start();
    let tender = host.seen_by(DEVICE);
    let mut watch = tender.watch();
    assert_eq!(soon(watch.next()).await, Some(Ok(vec![])));
    let _service = host.publish("service", &[DEVICE]).await;
    assert_eq!(names(&soon(watch.next()).await.expect("open").expect("listed")), ["service"]);
    // A quiet watch has no limit.
    timeout(Duration::from_secs(3600), watch.next()).await.expect_err("nothing changed");

    host.trust(&[]);
    assert_eq!(soon(watch.next()).await, Some(Err(Unanswered::NotTrusted)));
    assert_eq!(soon(watch.next()).await, None);
    assert_eq!(soon(tender.watch().next()).await, Some(Err(Unanswered::NotTrusted)));
}

#[tokio::test(start_paused = true)]
async fn a_watch_ends_with_its_stream() {
    let host = Host::start();
    let mut watch = host.seen_by(DEVICE).watch();
    assert_eq!(soon(watch.next()).await, Some(Ok(vec![])));
    drop(host);
    assert!(matches!(soon(watch.next()).await, Some(Err(Unanswered::NoAnswer(NoAnswer::Ended { .. })))));
    assert_eq!(soon(watch.next()).await, None);
}

/// Gives what it is told to, and counts how often it is asked.
struct Scripted {
    dials: Arc<AtomicUsize>,
    gives: Mutex<Vec<Result<DuplexStream, NoStream>>>,
}

impl Scripted {
    fn new(gives: Vec<Result<DuplexStream, NoStream>>) -> Self {
        Self { dials: Arc::default(), gives: Mutex::new(gives) }
    }
}

#[async_trait]
impl Dialer for Scripted {
    async fn dial(&self) -> Result<Dialed, Unanswered> {
        self.dials.fetch_add(1, SeqCst);
        let next = self.gives.lock().expect("lock").pop().expect("asked no more often");
        Ok(Dialed::new(Box::new(next?)))
    }
}

#[tokio::test(start_paused = true)]
async fn what_the_dialer_says_comes_through_as_it_was() {
    for cause in [NoStream::NotConnected, NoStream::Unreachable { detail: "no network".into() }] {
        let tender = machine(DEVICE, fingerprint(HOST), Scripted::new(vec![Err(cause.clone()), Err(cause.clone())]));
        assert_eq!(tender.list().await, Err(Unanswered::NoStream(cause.clone())));
        assert_eq!(refused(&tender.publication(id("service"))).await, Reason::NoStream { cause });
    }
}

async fn frame(stream: &mut DuplexStream) -> Vec<u8> {
    let mut frames = Frames::default();
    loop {
        let mut bytes = vec![0; frames.wants()];
        stream.read_exact(&mut bytes).await.expect("a frame");
        if let Some(body) = frames.take(&bytes).expect("a frame") {
            return body;
        }
    }
}

/// The host's side, up to the request.
async fn proven(stream: &mut DuplexStream) {
    let greeting = frame(stream).await;
    let (answer, challenge) = Challenge::new(&Key::from_secret(HOST), [9; 32], &greeting).expect("answer");
    stream.write_all(&answer).await.expect("written");
    assert_eq!(challenge.verify(&frame(stream).await), Ok(fingerprint(DEVICE)));
    frame(stream).await;
}

#[tokio::test(start_paused = true)]
async fn what_never_answers_is_given_up_by_the_programs_clock() {
    for reaches_request in [false, true] {
        let (near, mut far) = duplex(4096);
        let tender = machine(DEVICE, fingerprint(HOST), Scripted::new(vec![Ok(near)]));
        let start = Instant::now();
        let host = async {
            if reaches_request {
                sleep(Duration::from_secs(4)).await;
                proven(&mut far).await;
            }
        };
        let opener = tender.publication(id("service"));
        let (reason, ()) = tokio::join!(refused(&opener), host);
        assert_eq!(reason, Reason::NoAnswer { cause: NoAnswer::TooLate });
        assert_eq!(start.elapsed().as_secs(), if reaches_request { 14 } else { 10 }, "the answer has a limit of its own");
    }
}

// The right key, but the signature is of another conversation.
#[tokio::test(start_paused = true)]
async fn a_key_that_is_claimed_and_not_proven_is_the_wrong_machine() {
    let (near, mut far) = duplex(4096);
    let tender = machine(DEVICE, fingerprint(HOST), Scripted::new(vec![Ok(near)]));
    let host = async {
        frame(&mut far).await;
        let (another, _) = tender_protocol::Greeting::new([77; 32]);
        let (answer, _) = Challenge::new(&Key::from_secret(HOST), [9; 32], &another[4..]).expect("answer");
        far.write_all(&answer).await.expect("written");
    };
    let (listed, ()) = tokio::join!(tender.list(), host);
    assert_eq!(listed, Err(Unanswered::WrongMachine { answered: None }));
}

// Whatever `next` had when it was dropped, the one after goes on from there:
// while it connects, and at each byte of a list that came in part.
#[tokio::test(start_paused = true)]
async fn dropping_next_loses_nothing() {
    let (near, mut far) = duplex(4096);
    let dialer = Scripted::new(vec![Ok(near)]);
    let dials = dialer.dials.clone();
    let mut watch = machine(DEVICE, fingerprint(HOST), dialer).watch();
    let list = encode(&Response::Publications(vec![])).expect("a list");
    let host = async {
        sleep(Duration::from_secs(2)).await;
        proven(&mut far).await;
        for byte in &list {
            far.write_all(&[*byte]).await.expect("written");
            sleep(Duration::from_millis(100)).await;
        }
        for byte in &encode(&Response::Error(tender::Error::Denied)).expect("a refusal") {
            far.write_all(&[*byte]).await.expect("written");
            sleep(Duration::from_millis(100)).await;
        }
    };
    let caller = async {
        let mut dropped = 0;
        let mut told = Vec::new();
        while told.len() < 2 {
            match timeout(Duration::from_millis(30), watch.next()).await {
                Ok(next) => told.push(next.expect("open")),
                Err(_) => dropped += 1,
            }
        }
        assert!(dropped > list.len(), "dropped {dropped} times");
        assert_eq!(told, [Ok(vec![]), Err(Unanswered::NotTrusted)]);
    };
    tokio::join!(host, caller);
    assert_eq!(dials.load(SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_watch_ends_its_stream() {
    let (near, mut far) = duplex(4096);
    let mut watch = machine(DEVICE, fingerprint(HOST), Scripted::new(vec![Ok(near)])).watch();
    let host = async {
        proven(&mut far).await;
        far.write_all(&encode(&Response::Publications(vec![])).expect("a list")).await.expect("written");
    };
    let (first, ()) = tokio::join!(watch.next(), host);
    assert_eq!(first, Some(Ok(vec![])));
    drop(watch);
    assert_eq!(soon(far.read(&mut [0])).await.expect("ended"), 0);
}
