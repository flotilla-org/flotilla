//! Two ends that encrypt what a hub carries between them, with a stand-in for
//! the hub, in memory, that records, changes, leaves out and repeats.

use std::{
    collections::BTreeSet,
    future::{Future, pending},
    io,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicUsize, Ordering::SeqCst},
        mpsc,
    },
    thread,
    time::Duration,
};

use async_trait::async_trait;
use futures_util::future::join_all;
use hegel::{TestCase, generators as gs};
use tender::{
    ByteStream, Dial, Grant, PublicationId, PublishRequest, Published as Publishing, Scope, Session, Tender as _, Tunnel,
    memory::MemoryTender,
    ssh::{Identity, Server},
};
use tender_client::{Dialed, Dialer, Key, Machine, NoAnswer, NoStream, Platform, Protection, Reason, Refusal, Tender, Unanswered};
use tender_types::{
    Fingerprint, Label,
    protection::{Carried, Carrier, LinkProtection, Reader, Readers, Source},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy, copy_bidirectional, duplex, split},
    net::{TcpListener, TcpStream},
    runtime::{Builder, Handle, Runtime},
    spawn,
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep, timeout},
};

const HOST: [u8; 32] = [1; 32];
const DEVICE: [u8; 32] = [2; 32];
const HUB: [u8; 32] = [3; 32];
const SERVICE: &str = "a-name-no-hub-should-hear";
/// Far beyond every limit, which paused time gets to at once.
const LONG: Duration = Duration::from_secs(600);

fn fingerprint(secret: [u8; 32]) -> Fingerprint {
    Key::from_secret(secret).fingerprint()
}

/// How the hub's own links are protected: it reads what it carries.
fn hub() -> Carried {
    Carried { carrier: Carrier::Other("hub".into()), protection: LinkProtection { encrypted: true, host_key: None }, end_to_end: false }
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

/// What the hub does to what it carries, at one place in the bytes that go one way.
#[derive(Clone, Copy, Debug)]
enum Fault {
    Change,
    LeaveOut(usize),
    Repeat(usize),
}

#[derive(Clone, Copy, Debug)]
struct Meddling {
    fault: Fault,
    outward: bool,
    at: usize,
}

/// Where the hub takes a connection.
#[derive(Clone)]
enum To {
    /// To the machine, as encrypted by the two ends.
    Tunnel(Arc<Server>),
    /// To the machine's own listener, which takes unencrypted streams.
    Plain(Arc<Server>),
    Nowhere,
}

#[derive(Clone)]
struct Hub(Arc<Inside>);

struct Inside {
    to: Mutex<To>,
    meddling: Option<Meddling>,
    /// Every byte it carried, each way.
    record: [Mutex<Vec<u8>>; 2],
    meddled: AtomicUsize,
    dials: AtomicUsize,
    carrying: Mutex<Vec<JoinHandle<()>>>,
}

impl Hub {
    fn new(to: To, meddling: Option<Meddling>) -> Self {
        Self(Arc::new(Inside {
            to: Mutex::new(to),
            meddling,
            record: Default::default(),
            meddled: AtomicUsize::new(0),
            dials: AtomicUsize::new(0),
            carrying: Mutex::default(),
        }))
    }

    async fn join(&self) -> io::Result<ByteStream> {
        let to = self.0.to.lock().expect("lock").clone();
        let (near, hub_near) = duplex(64 * 1024);
        let far: ByteStream = match to {
            To::Tunnel(server) => {
                let (hub_far, far) = duplex(64 * 1024);
                server.serve_tunnel(Box::new(far), hub());
                Box::new(hub_far)
            }
            To::Plain(server) => server.dialer().dial(&server.policy.host()).await?,
            To::Nowhere => return Err(io::ErrorKind::ConnectionRefused.into()),
        };
        self.0.dials.fetch_add(1, SeqCst);
        let ((near_read, near_write), (far_read, far_write)) = (split(hub_near), split(far));
        let hub = self.clone();
        self.0.carrying.lock().expect("lock").push(spawn(async move {
            let mut outward = JoinSet::new();
            outward.spawn(hub.clone().carry(true, near_read, far_write));
            // Until the machine closes it; the caller may not be looking.
            hub.carry(false, far_read, near_write).await;
        }));
        Ok(Box::new(near))
    }

    async fn carry(self, outward: bool, mut from: impl AsyncRead + Unpin, mut to: impl AsyncWrite + Unpin) {
        let mut bytes = vec![0; 16 * 1024];
        while let Ok(count @ 1..) = from.read(&mut bytes).await {
            let start = {
                let mut record = self.0.record[usize::from(outward)].lock().expect("lock");
                record.extend(&bytes[..count]);
                record.len() - count
            };
            let mut passed = bytes[..count].to_vec();
            if let Some(Meddling { fault, outward: way, at }) = self.0.meddling
                && way == outward
                && let Some(at) = at.checked_sub(start).filter(|at| *at < count)
            {
                self.0.meddled.fetch_add(1, SeqCst);
                match fault {
                    Fault::Change => passed[at] ^= 1,
                    Fault::LeaveOut(length) => drop(passed.drain(at..count.min(at + length))),
                    Fault::Repeat(length) => {
                        let again = passed[at..count.min(at + length)].to_vec();
                        passed.splice(at..at, again);
                    }
                }
            }
            if to.write_all(&passed).await.is_err() {
                return;
            }
        }
        let _ = to.shutdown().await;
    }

    fn cut(&self) {
        self.0.carrying.lock().expect("lock").drain(..).for_each(|carrying| carrying.abort());
    }

    fn holds(&self, what: &[u8]) -> bool {
        self.0.record.iter().any(|record| record.lock().expect("lock").windows(what.len()).any(|held| held == what))
    }

    /// What means nothing in TLS 1.3, and is ignored whatever it holds: the
    /// version in a record's header, the type there of an encrypted one, whose
    /// own is inside, and a record there for old middleboxes (RFC 8446, section
    /// 5; `rustls` authenticates the type that it has to be).
    fn touched_only_what_tls_ignores(&self, Meddling { fault, outward, at }: Meddling) -> bool {
        const FOR_MIDDLEBOXES: u8 = 20;
        const ENCRYPTED: u8 = 23;
        let record = self.0.record[usize::from(outward)].lock().expect("lock");
        let mut start = 0;
        loop {
            let header = &record[start..start + 5];
            let end = start + 5 + usize::from(u16::from_be_bytes([header[3], header[4]]));
            if at < end {
                let length = if let Fault::LeaveOut(length) | Fault::Repeat(length) = fault { length } else { 1 };
                let ignored = if header[0] == ENCRYPTED { 0..3 } else { 1..3 };
                let in_header = matches!(fault, Fault::Change) && ignored.contains(&(at - start));
                return in_header || (header[0] == FOR_MIDDLEBOXES && at + length <= end);
            }
            start = end;
        }
    }

    /// The device, through this hub to the machine.
    fn device(&self, secret: [u8; 32]) -> Tender {
        self.device_to(secret, HOST)
    }

    fn device_to(&self, secret: [u8; 32], machine: [u8; 32]) -> Tender {
        Tender::over(Machine::encrypted(Key::from_secret(secret), fingerprint(machine), self.clone(), Lent::default()))
    }
}

#[async_trait]
impl Dialer for Hub {
    async fn dial(&self) -> Result<Dialed, Unanswered> {
        let stream = self.join().await.map_err(|_| NoStream::NotConnected)?;
        let reader = Reader { instance: fingerprint(HUB), source: Source::Observed };
        Ok(Dialed {
            carried: Some(hub()),
            end_to_end: Some(false),
            readers: Readers { known: vec![reader], others: Some(false) },
            ..Dialed::new(stream)
        })
    }
}

#[async_trait]
impl Dial for Hub {
    async fn dial(&self, _: &Fingerprint) -> io::Result<ByteStream> {
        self.join().await
    }
}

fn start(secret: [u8; 32], trusted: &[[u8; 32]]) -> Arc<Server> {
    let identity = Identity::from_secret(secret);
    let policy = MemoryTender::new(identity.fingerprint());
    let callers: BTreeSet<_> = trusted.iter().chain([&secret]).map(|secret| fingerprint(*secret)).collect();
    policy.set_access(callers.clone()).expect("access");
    policy.set_trusted_group(callers).expect("group");
    Arc::new(Server::in_process(identity, policy).expect("server"))
}

fn id() -> PublicationId {
    PublicationId { scope: Scope("vessel/8".into()), name: SERVICE.into() }
}

/// Publishes the service to everyone `server` trusts.
async fn publish(server: &Server, trusted: &[[u8; 32]]) -> Publishing {
    let host = server.policy.host();
    let audience: BTreeSet<_> = trusted.iter().map(|secret| fingerprint(*secret)).chain([host.clone()]).collect();
    let grant = Grant { grantee: host.clone(), scope: id().scope, audience_ceiling: audience.clone(), expires_at: u64::MAX };
    server.policy.grant(grant).expect("grant");
    let request = PublishRequest { id: id(), label: Label("raw".into()), display: SERVICE.into(), audience: Some(audience) };
    server.policy.publish(&Session { caller: host.clone(), pinned_host: host, via: None }, request).await.expect("published")
}

async fn soon<T>(work: impl Future<Output = T>) -> T {
    timeout(LONG, work).await.expect("in time")
}

async fn refusal(tender: &Tender) -> Reason {
    soon(tender.publication(id()).connect()).await.err().expect("it does not open").reason
}

fn end_to_end(protection: &Protection) {
    assert_eq!(protection.end_to_end, Some(true));
    assert_eq!(protection.readers, Readers { known: vec![], others: Some(false) });
    assert!(protection.to_string().ends_with("encrypted end to end; no instance between can read it"), "{protection}");
}

#[tokio::test(start_paused = true)]
async fn the_hub_holds_nothing_it_can_read_and_both_ends_say_so() {
    let host = start(HOST, &[DEVICE]);
    let mut service = publish(&host, &[DEVICE]).await;
    let hub = Hub::new(To::Tunnel(host.clone()), None);
    let tender = hub.device(DEVICE);
    assert_eq!(tender.list().await.expect("listed").len(), 1);
    let mut connection = tender.publication(id()).connect().await.expect("opens");
    let mut incoming = service.incoming.recv().await.expect("the service is called");

    connection.stream.write_all(b"what the device says").await.expect("written");
    let mut came = [0; 20];
    incoming.stream.read_exact(&mut came).await.expect("read");
    assert_eq!(&came, b"what the device says");
    incoming.stream.write_all(b"what the service says").await.expect("written");
    let mut came = [0; 21];
    connection.stream.read_exact(&mut came).await.expect("read");
    assert_eq!(&came, b"what the service says");

    assert_eq!(incoming.caller, fingerprint(DEVICE));
    end_to_end(&connection.protection);
    end_to_end(&Protection::arriving(&fingerprint(HOST), &incoming.caller, incoming.via.as_ref(), incoming.carried));
    assert_eq!(connection.protection.path.as_ref().expect("a path")[0].carrier, Some(hub_carrier()));

    assert!(hub.0.record.iter().all(|record| !record.lock().expect("lock").is_empty()));
    let keys = [HOST, DEVICE].map(|secret| Key::from_secret(secret).public_bytes());
    for what in [SERVICE.as_bytes(), b"vessel/8", b"tender-ssh-v1", b"what the", &keys[0], &keys[1]] {
        assert!(!hub.holds(what), "{}", String::from_utf8_lossy(what));
    }
    assert_eq!(hub.0.dials.load(SeqCst), 1, "a second service needs no second connection");
}

fn hub_carrier() -> Carrier {
    hub().carrier
}

/// Calls the service and keeps an echo going until it fails: what the service
/// was sent, and what it got; and whether the conversation ended by failing.
async fn converse(hub: &Hub, service: &mut Publishing) -> (Vec<u8>, Vec<u8>, bool) {
    let (mut sent, mut got) = (Vec::new(), Vec::new());
    let connected = soon(hub.device(DEVICE).publication(id()).connect()).await;
    let Ok(mut connection) = connected else { return (sent, got, true) };
    let mut incoming = service.incoming.recv().await.expect("the service is called");
    assert_eq!(incoming.caller, fingerprint(DEVICE));
    for round in 0..40_u8 {
        let message: Vec<u8> = (0..100).map(|byte| byte ^ round).collect();
        sent.extend(&message);
        let service = async {
            let mut bytes = [0; 100];
            let mut read = 0;
            while read < bytes.len() {
                match incoming.stream.read(&mut bytes[read..]).await {
                    Ok(count @ 1..) => {
                        got.extend(&bytes[read..read + count]);
                        read += count;
                    }
                    _ => return,
                }
            }
            let _ = incoming.stream.write_all(&bytes).await;
        };
        let device = async {
            let mut back = [0; 100];
            connection.stream.write_all(&message).await?;
            connection.stream.read_exact(&mut back).await?;
            assert_eq!(back[..], message);
            io::Result::Ok(())
        };
        if soon(async { tokio::join!(service, device) }).await.1.is_err() {
            return (sent, got, true);
        }
    }
    (sent, got, false)
}

// Wherever it does it, in the greetings of TLS or long after, and whichever way.
#[hegel::test]
fn a_hub_that_meddles_gets_the_connection_closed_and_nothing_altered_arrives(tc: TestCase) {
    let length = tc.draw(gs::integers::<usize>().min_value(1).max_value(400));
    let fault = match tc.draw(gs::integers::<u8>().max_value(2)) {
        0 => Fault::Change,
        1 => Fault::LeaveOut(length),
        _ => Fault::Repeat(length),
    };
    let meddling = Meddling { fault, outward: tc.draw(gs::booleans()), at: tc.draw(gs::integers::<usize>().max_value(4000)) };
    paused().block_on(async {
        let host = start(HOST, &[DEVICE]);
        let mut service = publish(&host, &[DEVICE]).await;
        let hub = Hub::new(To::Tunnel(host.clone()), Some(meddling));
        let (sent, got, failed) = converse(&hub, &mut service).await;
        assert!(hub.0.meddled.load(SeqCst) > 0, "40 rounds pass more than 4000 bytes each way");
        assert!(failed || hub.touched_only_what_tls_ignores(meddling), "{meddling:?} went unnoticed");
        assert!(sent.starts_with(&got), "{meddling:?}");
    });
}

fn paused() -> Runtime {
    Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime")
}

#[tokio::test(start_paused = true)]
async fn a_hub_that_leaves_it_alone_gets_none_of_that() {
    let host = start(HOST, &[DEVICE]);
    let mut service = publish(&host, &[DEVICE]).await;
    let (sent, got, failed) = converse(&Hub::new(To::Tunnel(host.clone()), None), &mut service).await;
    assert!(!failed);
    assert_eq!(sent, got);
}

// It answers with a key of its own, and calls the machine with it, which even
// trusts that key for a service of its own.
#[tokio::test(start_paused = true)]
async fn a_hub_that_answers_in_the_others_place_gets_nowhere() {
    let in_place = start(HUB, &[DEVICE]);
    let mut theirs = publish(&in_place, &[DEVICE]).await;
    let tender = Hub::new(To::Tunnel(in_place.clone()), None).device(DEVICE);
    let answered = Some(fingerprint(HUB));
    assert_eq!(soon(tender.list()).await, Err(Unanswered::WrongMachine { answered: answered.clone() }));
    assert_eq!(refusal(&tender).await, Reason::WrongMachine { answered });
    assert!(theirs.incoming.try_recv().is_err());

    // The device's own greeting, passed on inside what the hub's key encrypts.
    let host = start(HOST, &[DEVICE, HUB]);
    let mut service = publish(&host, &[DEVICE, HUB]).await;
    let over = Hub::new(To::Tunnel(host.clone()), None);
    let between = Passing(Tunnel::new(&Identity::from_secret(HUB), fingerprint(HOST), Arc::new(over), hub()));
    let device = Tender::over(Machine::new(Key::from_secret(DEVICE), fingerprint(HOST), between, Lent::default()));
    assert!(matches!(soon(device.list()).await, Err(Unanswered::NoAnswer(NoAnswer::Ended { .. }))));
    assert!(matches!(refusal(&device).await, Reason::NoAnswer { cause: NoAnswer::Ended { .. } }));
    assert!(service.incoming.try_recv().is_err());
}

struct Passing(Tunnel);

#[async_trait]
impl Dialer for Passing {
    async fn dial(&self) -> Result<Dialed, Unanswered> {
        let stream = self.0.dial(&fingerprint(HOST)).await.map_err(|error| NoStream::Unreachable { detail: error.to_string() })?;
        Ok(Dialed::new(stream))
    }
}

#[tokio::test(start_paused = true)]
async fn neither_end_takes_an_unencrypted_connection() {
    let host = start(HOST, &[DEVICE]);
    let mut service = publish(&host, &[DEVICE]).await;

    let to_tunnel = Hub::new(To::Tunnel(host.clone()), None);
    let plain = Tender::over(Machine::new(Key::from_secret(DEVICE), fingerprint(HOST), to_tunnel, Lent::default()));
    // What TLS says of it is no frame of Tender's.
    assert!(matches!(refusal(&plain).await, Reason::Unknown { .. } | Reason::NoAnswer { .. }));

    let to_plain = Hub::new(To::Plain(host.clone()), None);
    assert!(matches!(refusal(&to_plain.device(DEVICE)).await, Reason::NoAnswer { .. }));
    assert!(!to_plain.holds(SERVICE.as_bytes()) && !to_plain.holds(b"tender-ssh-v1"), "the device asked for nothing");
    assert!(service.incoming.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn an_app_tells_the_reasons_apart() {
    let host = start(HOST, &[DEVICE]);
    let _service = publish(&host, &[DEVICE]).await;
    let hub = Hub::new(To::Tunnel(host.clone()), None);

    let stranger = hub.device([7; 32]);
    assert_eq!(stranger.list().await, Err(Unanswered::NotTrusted));
    assert_eq!(refusal(&stranger).await, Reason::Refused { by: Refusal::Publisher });
    assert_eq!(refusal(&hub.device_to(DEVICE, [9; 32])).await, Reason::WrongMachine { answered: Some(fingerprint(HOST)) });
    let nowhere = Hub::new(To::Nowhere, None);
    assert_eq!(refusal(&nowhere.device(DEVICE)).await, Reason::NoStream { cause: NoStream::NotConnected });
}

// A key that nobody here knows, which says nothing at all: as many of it as the
// machine serves at once keep a device out for no longer than the limit.
#[tokio::test(start_paused = true)]
async fn a_key_that_is_not_trusted_holds_little_and_not_for_long() {
    let host = start(HOST, &[DEVICE]);
    let hub = Hub::new(To::Tunnel(host.clone()), None);
    let mut held = Vec::new();
    for _ in 0..256 {
        let stranger = Identity::from_secret([7; 32]);
        held.push(Tunnel::new(&stranger, fingerprint(HOST), Arc::new(hub.clone()), self::hub()));
    }
    let mut quiet = soon(held[0].dial(&fingerprint(HOST))).await.expect("its key is proven");
    let machine = fingerprint(HOST);
    let sent = timeout(Duration::from_secs(1), quiet.write_all(&[7; 256 * 1024])).await;
    assert!(!matches!(sent, Ok(Ok(()))), "no more than a little is taken");
    let others = held[1..].iter().map(|tunnel| tunnel.dial(&machine));
    let others = soon(join_all(others)).await;
    assert!(others.iter().filter(|stream| stream.is_ok()).count() > 100, "the machine is full of them");

    sleep(Duration::from_secs(11)).await;
    assert!(hub.0.carrying.lock().expect("lock").iter().all(JoinHandle::is_finished));
    assert_eq!(hub.device(DEVICE).list().await, Ok(vec![]));
}

#[tokio::test(start_paused = true)]
async fn a_device_taken_out_is_told_and_its_connection_goes() {
    let host = start(HOST, &[DEVICE]);
    let hub = Hub::new(To::Tunnel(host.clone()), None);
    let mut watch = hub.device(DEVICE).watch();
    assert_eq!(soon(watch.next()).await, Some(Ok(vec![])));
    timeout(LONG, watch.next()).await.expect_err("a trusted one stays");
    host.policy.set_access([fingerprint(HOST)].into()).expect("access");
    assert_eq!(soon(watch.next()).await, Some(Err(Unanswered::NotTrusted)));
    sleep(Duration::from_secs(11)).await;
    assert!(hub.0.carrying.lock().expect("lock").iter().all(JoinHandle::is_finished));
}

#[tokio::test(start_paused = true)]
async fn losing_the_connection_ends_all_on_it_and_the_next_thing_asked_dials_again() {
    let host = start(HOST, &[DEVICE]);
    let mut service = publish(&host, &[DEVICE]).await;
    let hub = Hub::new(To::Tunnel(host.clone()), None);
    let tender = hub.device(DEVICE);
    let mut watch = tender.watch();
    soon(watch.next()).await.expect("open").expect("listed");
    let mut connection = tender.publication(id()).connect().await.expect("opens");
    let _incoming = service.incoming.recv().await.expect("the service is called");
    assert_eq!(hub.0.dials.load(SeqCst), 1);

    let start = Instant::now();
    hub.cut();
    let error = connection.stream.read(&mut [0]).await.expect_err("cut");
    assert!(error.to_string().starts_with("the encrypted connection was lost: "), "{error}");
    let Some(Err(Unanswered::NoAnswer(NoAnswer::Ended { detail }))) = watch.next().await else { panic!("the watch ends") };
    assert!(detail.starts_with("the encrypted connection was lost: "), "{detail}");
    assert_eq!(start.elapsed(), Duration::ZERO);

    assert_eq!(tender.list().await.expect("listed").len(), 1);
    assert_eq!(hub.0.dials.load(SeqCst), 2);
}

// Two Tenders linked through the hub, each opening the other's service: the
// one that dialed, and the one that has to ask it for a stream.
#[tokio::test(start_paused = true)]
async fn a_link_through_the_hub_is_encrypted_whichever_end_opens() {
    let (one, other) = (start(HOST, &[DEVICE]), start(DEVICE, &[HOST]));
    let hub_to_one = Hub::new(To::Tunnel(one.clone()), None);
    let tunnel = Tunnel::new(other.identity(), fingerprint(HOST), Arc::new(hub_to_one.clone()), hub());
    let _link = soon(other.links().connect(Arc::new(tunnel), &fingerprint(HOST))).await.expect("linked");

    for (from, secret, to, theirs) in [(&other, DEVICE, &one, HOST), (&one, HOST, &other, DEVICE)] {
        let (peer, mut service) = (fingerprint(theirs), publish(to, &[secret]).await);
        end_to_end(&from.links().protection(&peer, &peer).expect("linked"));
        let way = Linked(from.clone(), peer.clone());
        let tender = Tender::over(Machine::new(Key::from_secret(secret), peer, way, Lent::default()));
        let mut connection = soon(tender.publication(id()).connect()).await.expect("opens");
        let mut incoming = service.incoming.recv().await.expect("the service is called");
        connection.stream.write_all(b"k").await.expect("written");
        assert_eq!(soon(incoming.stream.read_u8()).await.expect("read"), b'k');
        assert_eq!(incoming.caller, fingerprint(secret));
        end_to_end(&Protection::arriving(&fingerprint(theirs), &incoming.caller, None, incoming.carried));
    }
    assert!(!hub_to_one.holds(SERVICE.as_bytes()));
    assert_eq!(hub_to_one.0.dials.load(SeqCst), 1);
}

struct Linked(Arc<Server>, Fingerprint);

#[async_trait]
impl Dialer for Linked {
    async fn dial(&self) -> Result<Dialed, Unanswered> {
        let stream = self.0.links().dial(&self.1).await.map_err(|error| NoStream::Unreachable { detail: error.to_string() })?;
        Ok(Dialed::new(stream))
    }
}

/// A clock that never comes to anything, and the machine's Tender on a thread of its own.
struct Elsewhere(Handle, Hub);

#[async_trait]
impl Dialer for Elsewhere {
    async fn dial(&self) -> Result<Dialed, Unanswered> {
        let hub = self.1.clone();
        let joined = self.0.spawn(async move { hub.join().await }).await.expect("ran");
        Ok(Dialed::new(joined.map_err(|_| NoStream::NotConnected)?))
    }
}

struct NoClock(AtomicU8);

#[async_trait]
impl Platform for NoClock {
    async fn sleep(&self, _: Duration) {
        pending().await
    }

    fn random(&self) -> io::Result<[u8; 32]> {
        Ok([self.0.fetch_add(1, SeqCst); 32])
    }
}

#[test]
fn a_program_with_no_runtime_has_it_too() {
    let (ready, started) = mpsc::channel();
    let (stop, stopped) = oneshot::channel::<()>();
    let machine = thread::spawn(move || {
        let runtime = Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let host = start(HOST, &[DEVICE]);
            let mut service = publish(&host, &[DEVICE]).await;
            ready.send((runtime.handle().clone(), Hub::new(To::Tunnel(host.clone()), None))).expect("waited for");
            let mut incoming = service.incoming.recv().await.expect("the service is called");
            let key = incoming.stream.read_u8().await.expect("read");
            incoming.stream.write_u8(key + 1).await.expect("written");
            let _ = stopped.await;
        });
    });
    let (handle, hub) = started.recv().expect("started");
    let way = Elsewhere(handle, hub);
    let tender = Tender::over(Machine::encrypted(Key::from_secret(DEVICE), fingerprint(HOST), way, NoClock(AtomicU8::new(0))));
    futures_executor::block_on(async {
        assert_eq!(tender.list().await.expect("listed").len(), 1);
        let mut connection = tender.publication(id()).connect().await.expect("opens");
        connection.stream.write_u8(7).await.expect("written");
        assert_eq!(connection.stream.read_u8().await.expect("read"), 8);
    });
    stop.send(()).expect("waiting");
    machine.join().expect("the machine's thread");
}

/// Reaches the hub by a socket, and keeps time, as the runtime that asks or as
/// `home`, which outlives those that use them.
#[derive(Clone)]
struct BySocket {
    at: SocketAddr,
    home: Option<Handle>,
    lent: Arc<Lent>,
}

#[async_trait]
impl Dialer for BySocket {
    async fn dial(&self) -> Result<Dialed, Unanswered> {
        let connecting = TcpStream::connect(self.at);
        let Some(home) = &self.home else { return Ok(Dialed::new(Box::new(connecting.await.expect("connected")))) };
        let (near, mut far) = duplex(64 * 1024);
        home.spawn(async move { copy_bidirectional(&mut connecting.await.expect("connected"), &mut far).await });
        Ok(Dialed::new(Box::new(near)))
    }
}

#[async_trait]
impl Platform for BySocket {
    async fn sleep(&self, time: Duration) {
        match &self.home {
            Some(home) => home.spawn(sleep(time)).await.expect("slept"),
            None => sleep(time).await,
        }
    }

    fn random(&self) -> io::Result<[u8; 32]> {
        self.lent.random()
    }
}

fn runtime() -> Runtime {
    Builder::new_current_thread().enable_all().build().expect("runtime")
}

/// What is left of a connection that one runtime dialed and another shares,
/// once the first has gone: how the other's stream then does, and how many
/// connections there were after it opened one more.
fn outlives_the_runtime_that_dialed(owned: bool) -> (io::Result<u8>, usize) {
    let home = Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("runtime");
    let (hub, at) = home.block_on(async {
        let host = start(HOST, &[DEVICE]);
        let mut service = publish(&host, &[DEVICE]).await;
        let hub = Hub::new(To::Tunnel(host.clone()), None);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bound");
        let at = listener.local_addr().expect("address");
        let joins = hub.clone();
        spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.expect("accepted");
                let mut joined = joins.join().await.expect("joined");
                spawn(async move { copy_bidirectional(&mut socket, &mut joined).await });
            }
        });
        spawn(async move {
            let _host = host;
            while let Some(incoming) = service.incoming.recv().await {
                let (mut read, mut write) = split(incoming.stream);
                spawn(async move { copy(&mut read, &mut write).await });
            }
        });
        (hub, at)
    });
    let way = BySocket { at, home: owned.then(|| home.handle().clone()), lent: Arc::default() };
    let tender = Tender::over(Machine::encrypted(Key::from_secret(DEVICE), fingerprint(HOST), way.clone(), way));
    let open = || async {
        let mut connection = tender.publication(id()).connect().await.expect("opens");
        echo(&mut connection.stream).await.expect("echoed");
        connection.stream
    };

    let (first, second) = (runtime(), runtime());
    let of_first = first.block_on(open());
    // Without a home the first must go on for the second to be served at all.
    let mut of_second = if owned { second.block_on(open()) } else { first.block_on(open()) };
    assert_eq!(hub.0.dials.load(SeqCst), 1);
    drop(of_first);
    drop(first);
    let echoed = second.block_on(echo(&mut of_second));
    second.block_on(open());
    (echoed, hub.0.dials.load(SeqCst))
}

async fn echo(stream: &mut ByteStream) -> io::Result<u8> {
    stream.write_u8(7).await?;
    stream.read_u8().await
}

#[test]
fn a_connection_that_no_runtime_of_its_users_owns_outlives_the_one_that_dialed() {
    let (echoed, dials) = outlives_the_runtime_that_dialed(true);
    assert_eq!((echoed.expect("goes on"), dials), (7, 1));
}

// A socket of the runtime that dialed goes with it, which is said, and the next
// thing asked dials from where it is asked.
#[test]
fn a_connection_that_goes_with_the_runtime_that_dialed_says_so() {
    let (echoed, dials) = outlives_the_runtime_that_dialed(false);
    let error = echoed.expect_err("gone").to_string();
    assert!(error.starts_with("the encrypted connection was lost: "), "{error}");
    assert_eq!(dials, 2);
}
