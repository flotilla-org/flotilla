//! [`Hub`] over the hub's own rules, with no sockets and a paused clock.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::pending,
    io,
    pin::pin,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use futures_channel::mpsc;
use futures_util::{SinkExt, StreamExt, future::poll_immediate};
use tender_client::{
    Key, NoStream, Platform,
    hub::{Answer, Home, Hub, HubPlatform, Members, Tell, WebSocket},
};
use tender_hub::{Act, LIMIT, Place, Row, Settings, Vouched};
use tender_types::{Fingerprint, hub::HubAddress};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, split},
    join, spawn,
    time::{Instant, sleep, timeout},
};

const ATTIC: u8 = 1;
const CELLAR: u8 = 2;
const IPAD: u8 = 3;

fn key(secret: u8) -> Key {
    Key::from_secret([secret; 32])
}

fn print(secret: u8) -> Fingerprint {
    key(secret).fingerprint()
}

fn prints<const N: usize>(secrets: [u8; N]) -> BTreeSet<Fingerprint> {
    secrets.map(print).into()
}

/// A hub in this process, and the way to it.
#[derive(Clone)]
struct Here(Arc<Mutex<State>>);

struct State {
    place: Place<u64>,
    rows: BTreeMap<Fingerprint, Row>,
    sockets: BTreeMap<u64, mpsc::UnboundedSender<io::Result<Vec<u8>>>>,
    next: u64,
    /// When each dial came.
    dials: Vec<Instant>,
    /// Whether it can be reached.
    up: bool,
    /// Whether the network carries anything.
    silent: bool,
}

fn vouched() -> Vouched {
    let settings = Settings::new([7; 32], [print(ATTIC)]);
    settings.place(settings.place_of(&print(ATTIC)).expect("named")).expect("vouched for")
}

impl Here {
    fn new() -> Self {
        let rows = [(ATTIC, true), (CELLAR, true), (IPAD, false)];
        let rows: BTreeMap<_, _> = rows.map(|(who, home)| (print(who), Row { key: print(who), home, out: false })).into();
        let place = Place::new(vouched(), "store".into(), rows.values().cloned());
        Self(Arc::new(Mutex::new(State { place, rows, sockets: BTreeMap::new(), next: 0, dials: Vec::new(), up: true, silent: false })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().expect("no panic")
    }

    fn hub(&self, who: u8) -> Hub {
        let address = HubAddress::new("https://hub.example", &vouched().key.fingerprint()).expect("an address");
        Hub::new(address, key(who), Arc::new(self.clone()))
    }

    /// Every connection is gone, and what it remembered of them.
    fn restart(&self, up: bool) {
        let mut state = self.state();
        state.sockets.clear();
        state.place = Place::new(vouched(), "store".into(), state.rows.values().cloned().collect::<Vec<_>>());
        state.up = up;
    }

    fn dials(&self) -> usize {
        self.state().dials.len()
    }
}

impl State {
    fn act(&mut self, acts: Vec<Act<u64>>, message: &[u8]) {
        for act in acts {
            match act {
                Act::Store(rows) => self.rows.extend(rows.into_iter().map(|row| (row.key.clone(), row))),
                Act::Say(to, message) => self.send(to, message),
                Act::Pass(to) => self.send(to, message.to_vec()),
                Act::Close(which, _) => drop(self.sockets.remove(&which)),
                Act::Keep(_) | Act::Log(_) => {}
            }
        }
    }

    fn send(&self, to: u64, message: Vec<u8>) {
        if let Some(socket) = self.sockets.get(&to).filter(|_| !self.silent) {
            let _ = socket.unbounded_send(Ok(message));
        }
    }
}

#[async_trait]
impl Platform for Here {
    async fn sleep(&self, time: Duration) {
        sleep(time).await;
    }

    fn random(&self) -> io::Result<[u8; 32]> {
        static NEXT: AtomicU8 = AtomicU8::new(0);
        Ok([NEXT.fetch_add(1, Ordering::Relaxed); 32])
    }
}

#[async_trait]
impl HubPlatform for Here {
    async fn web_socket(&self, url: &str) -> io::Result<Box<dyn WebSocket>> {
        assert_eq!(url, format!("wss://hub.example/{}", vouched().key.fingerprint().0));
        let (hear, heard) = mpsc::unbounded();
        let (say, mut said) = mpsc::channel::<Vec<u8>>(1);
        let id = {
            let mut state = self.state();
            state.dials.push(Instant::now());
            if !state.up {
                return Err(io::ErrorKind::ConnectionRefused.into());
            }
            state.next += 1;
            let id = state.next;
            state.sockets.insert(id, hear);
            let acts = state.place.arrive(id, [id as u8; 32]);
            state.act(acts, &[]);
            id
        };
        let hub = self.clone();
        spawn(async move {
            while let Some(message) = said.next().await {
                let mut state = hub.state();
                if !state.silent {
                    let acts = state.place.message(id, &message);
                    state.act(acts, &message);
                }
            }
            let mut state = hub.state();
            state.sockets.remove(&id);
            let acts = state.place.left(id);
            state.act(acts, &[]);
        });
        Ok(Box::new(Near { heard, say }))
    }
}

struct Near {
    heard: mpsc::UnboundedReceiver<io::Result<Vec<u8>>>,
    say: mpsc::Sender<Vec<u8>>,
}

mod near {
    use std::{
        pin::Pin,
        task::{Context, Poll},
    };

    use futures_util::{Sink, Stream};

    use super::*;

    impl Stream for Near {
        type Item = io::Result<Vec<u8>>;

        fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            self.heard.poll_next_unpin(context)
        }
    }

    impl Sink<Vec<u8>> for Near {
        type Error = io::Error;

        fn poll_ready(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.say.poll_ready_unpin(context).map_err(io::Error::other)
        }

        fn start_send(mut self: Pin<&mut Self>, message: Vec<u8>) -> io::Result<()> {
            self.say.start_send_unpin(message).map_err(io::Error::other)
        }

        fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.say.poll_flush_unpin(context).map_err(io::Error::other)
        }

        fn poll_close(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.say.poll_close_unpin(context).map_err(io::Error::other)
        }
    }
}

/// A home that takes every stream that is wanted, and says back what comes on it.
async fn serve(hub: Hub, mut home: Home) {
    while let Ok(answer) = home.next().await {
        let Answer::Wanted { ticket } = answer else { continue };
        let hub = hub.clone();
        spawn(async move {
            let (mut read, mut write) = split(hub.take(ticket).await.expect("taken"));
            tokio::io::copy(&mut read, &mut write).await?;
            write.shutdown().await
        });
    }
}

async fn attic(here: &Here) -> tokio::task::JoinHandle<()> {
    let hub = here.hub(ATTIC);
    let home = hub.home().await.expect("a home");
    spawn(serve(hub, home))
}

fn gone(cause: &Option<Result<BTreeSet<Fingerprint>, NoStream>>) -> bool {
    matches!(cause, Some(Err(NoStream::Unreachable { .. })))
}

#[tokio::test(start_paused = true)]
async fn a_stream_carries_all_of_it_both_ways() {
    let here = Here::new();
    let _attic = attic(&here).await;
    let stream = here.hub(IPAD).reach(&print(ATTIC)).await.expect("a stream");
    let all: Vec<u8> = (0..3 * LIMIT + 17).map(|index| (index % 251) as u8).collect();
    let (mut read, mut write) = split(stream);
    let mut came = Vec::new();
    let (written, read) = join!(
        async {
            write.write_all(&all).await?;
            write.shutdown().await
        },
        read.read_to_end(&mut came)
    );
    written.expect("written");
    read.expect("read");
    assert!(came == all);
}

#[tokio::test(start_paused = true)]
async fn a_reader_that_stops_stops_the_writer() {
    let here = Here::new();
    let hub = here.hub(ATTIC);
    let mut home = hub.home().await.expect("a home");
    let asking = here.hub(IPAD);
    let asking = spawn(async move { asking.reach(&print(ATTIC)).await.expect("a stream") });
    let ticket = loop {
        if let Answer::Wanted { ticket } = home.next().await.expect("an answer") {
            break ticket;
        }
    };
    let mut slow = hub.take(ticket).await.expect("taken");
    let mut fast = asking.await.expect("joined");
    let message = [7; 1000];
    let mut sent = 0;
    while let Ok(written) = timeout(Duration::from_secs(1), fast.write(&message)).await {
        sent += written.expect("written");
    }
    assert!(sent < LIMIT, "{sent}");
    let mut came = vec![0; sent];
    slow.read_exact(&mut came).await.expect("all of it");
    fast.write_all(&message).await.expect("and there is room again");
}

#[tokio::test(start_paused = true)]
async fn a_watch_goes_on_after_the_hub_restarts() {
    let here = Here::new();
    let _attic = attic(&here).await;
    let mut watch = here.hub(IPAD).watch([print(ATTIC), print(CELLAR)]);
    assert_eq!(watch.next().await, Some(Ok(prints([ATTIC]))));
    // Long enough that the next dial is a first try again.
    assert!(timeout(Duration::from_secs(600), watch.next()).await.is_err(), "nothing changes");
    here.restart(false);
    assert!(gone(&watch.next().await));
    let before = here.dials();
    assert!(gone(&watch.next().await), "another failure than that it closed");
    assert!(timeout(Duration::from_secs(600), watch.next()).await.is_err(), "the same failure isn't given again");
    let dials = here.state().dials[before..].to_vec();
    let waits: Vec<_> = dials.windows(2).map(|pair| (pair[1] - pair[0]).as_secs_f64()).collect();
    assert!(waits[0] <= 2.0 && waits.iter().all(|wait| *wait <= 60.1), "{waits:?}");
    assert!(waits[waits.len() - 1] >= 30.0, "it waits longer each time: {waits:?}");
    here.restart(true);
    assert_eq!(watch.next().await, Some(Ok(prints([]))), "the list is given again");
}

#[tokio::test(start_paused = true)]
async fn a_silent_hub_is_noticed_in_25_seconds() {
    let here = Here::new();
    let _attic = attic(&here).await;
    let hub = here.hub(IPAD);
    let mut watch = hub.watch([print(ATTIC)]);
    assert_eq!(watch.next().await, Some(Ok(prints([ATTIC]))));
    let mut stream = hub.reach(&print(ATTIC)).await.expect("a stream");
    here.state().silent = true;
    let since = Instant::now();
    let (noticed, read) = join!(watch.next(), stream.read_u8());
    assert!(gone(&noticed));
    assert_eq!(read.expect_err("it ends").kind(), io::ErrorKind::TimedOut);
    assert!(since.elapsed() <= Duration::from_millis(25_100), "{:?}", since.elapsed());
}

#[tokio::test(start_paused = true)]
async fn a_new_watch_dials_at_once() {
    let here = Here::new();
    here.restart(false);
    let hub = here.hub(IPAD);
    let mut old = hub.watch([print(ATTIC)]);
    assert!(gone(&old.next().await));
    assert!(timeout(Duration::from_secs(600), old.next()).await.is_err(), "by now it waits long");
    here.restart(true);
    let (before, now) = (here.dials(), Instant::now());
    assert_eq!(hub.watch([print(ATTIC)]).next().await, Some(Ok(prints([]))));
    assert_eq!((here.dials() - before, now.elapsed()), (1, Duration::ZERO));
}

#[tokio::test(start_paused = true)]
async fn a_dropped_next_loses_nothing() {
    let here = Here::new();
    let mut watch = here.hub(IPAD).watch([print(ATTIC)]);
    for _ in 0..3 {
        assert!(poll_immediate(pin!(watch.next())).await.is_none());
    }
    assert_eq!(watch.next().await, Some(Ok(prints([]))));
    assert_eq!(here.dials(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_key_taken_out_ends_its_watch_and_streams() {
    let here = Here::new();
    let _attic = attic(&here).await;
    let hub = here.hub(IPAD);
    let mut watch = hub.watch([print(ATTIC)]);
    assert_eq!(watch.next().await, Some(Ok(prints([ATTIC]))));
    let mut stream = hub.reach(&print(ATTIC)).await.expect("a stream");
    let mut cellar = here.hub(CELLAR).home().await.expect("a home");
    assert_eq!(cellar.next().await, Ok(Answer::Out(prints([]))));
    cellar.tell(&Tell::Changes { into: Members::default(), out: Members { homes: prints([]), devices: prints([IPAD]) } });
    assert_eq!(cellar.next().await, Ok(Answer::Out(prints([IPAD]))));
    assert_eq!(cellar.next().await, Ok(Answer::Told));
    assert!(stream.read_u8().await.is_err());
    assert_eq!(watch.next().await, Some(Err(NoStream::NotApproved)));
    assert_eq!(watch.next().await, None);
    assert_eq!(hub.reach(&print(ATTIC)).await.err(), Some(NoStream::NotApproved));
}

#[tokio::test(start_paused = true)]
async fn what_keeps_a_stream_away_is_said() {
    let here = Here::new();
    let hub = here.hub(IPAD);
    assert_eq!(hub.reach(&print(ATTIC)).await.err(), Some(NoStream::NotConnected));
    // A home that is there and takes nothing.
    let _home = here.hub(ATTIC).home().await.expect("a home");
    let asked = Instant::now();
    assert!(matches!(hub.reach(&print(ATTIC)).await.err(), Some(NoStream::Unreachable { .. })));
    assert_eq!(asked.elapsed(), Duration::from_secs(10));
    let elsewhere = HubAddress::new("https://hub.example", &print(9)).expect("an address");
    struct Another(Here);
    #[async_trait]
    impl Platform for Another {
        async fn sleep(&self, _: Duration) {
            pending().await
        }
        fn random(&self) -> io::Result<[u8; 32]> {
            self.0.random()
        }
    }
    #[async_trait]
    impl HubPlatform for Another {
        async fn web_socket(&self, _: &str) -> io::Result<Box<dyn WebSocket>> {
            self.0.web_socket(&format!("wss://hub.example/{}", vouched().key.fingerprint().0)).await
        }
    }
    let another = Hub::new(elsewhere, key(IPAD), Arc::new(Another(here)));
    let Some(Err(NoStream::Unreachable { detail })) = another.watch([]).next().await else { panic!("another hub answered") };
    assert!(detail.contains("not the hub"), "{detail}");
}
