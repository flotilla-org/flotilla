//! What a hub does, whichever program it is: [`CASES`] over real WebSockets.
//! `tender-hub-server`'s tests run it on the ordinary server, and
//! `durable/run.py` on the Cloudflare one in `workerd`. [`tenders`] is what it is for:
//! real Tenders that reach each other through it.
//!
//! Each wait is for a message or a close, never for a time.

mod tenders;

use std::collections::BTreeSet;

use futures_util::{SinkExt, StreamExt};
use tender_hub::{Answer, Ask, Flow, HEARD, Hello, JOINED, LIMIT, MAX_DATA, Received, Refused, STILL_THERE, Settings, Tell, Why, cost};
use tender_protocol::Key;
use tender_types::Fingerprint;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    join,
    net::TcpStream,
};
use tokio_tungstenite::{WebSocketStream, client_async, tungstenite::Message};

pub use self::tenders::tenders;

/// Each case has a fleet of its own.
pub const CASES: &[&str] = &[
    "bytes_go_both_ways",
    "one_end_ends_and_the_other_goes_on",
    "a_slow_reader_stops_its_sender_and_nobody_else",
    "a_sender_that_goes_on_is_closed",
    "what_is_not_understood_is_closed",
    "one_that_leaves_closes_the_other",
    "a_key_that_isnt_accepted_is_refused",
    "fleets_are_apart",
    "a_home_speaks_for_itself_alone",
    "a_home_that_drops_a_key_closes_what_goes_to_it",
    "a_home_that_returns_with_a_shorter_list_closes_the_rest",
    "an_added_home_is_one",
    "a_watch_follows_the_homes",
    "the_hub_says_where_a_fleet_is",
];

/// What one of [`CASES`] left is still so once the hub has started again with the
/// same store.
pub const AFTER_A_RESTART: &[&str] = &["an_added_home_is_still_one"];

/// The hub's secret, in hex.
pub const SECRET: &str = "5ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7e75ec7";

/// What the hub's settings must name.
pub fn first_homes() -> impl Iterator<Item = Fingerprint> {
    CASES.iter().chain(&["elsewhere", tenders::FLEET]).map(|case| key(case, ATTIC).fingerprint())
}

pub fn settings() -> Settings {
    Settings::new(tender_hub::secret(SECRET).expect("hex"), first_homes())
}

/// Each fleet's first home.
const ATTIC: u8 = 1;
const CELLAR: u8 = 2;
const IPAD: u8 = 3;
const STRANGER: u8 = 9;

/// A key of the fleet called `fleet`.
fn key(fleet: &str, who: u8) -> Key {
    Key::from_secret(secret(fleet, who))
}

fn secret(fleet: &str, who: u8) -> [u8; 32] {
    let mut secret = [who; 32];
    for (index, byte) in fleet.bytes().enumerate() {
        secret[index % 31] ^= byte.rotate_left(index as u32 / 31);
    }
    secret
}

/// Runs one of [`CASES`] or [`AFTER_A_RESTART`] against the hub at `address`, and
/// panics if it fails.
pub async fn run(case: &str, address: &str) {
    let hub = Hub { address, fleet: case };
    match case {
        "bytes_go_both_ways" => bytes_go_both_ways(hub).await,
        "one_end_ends_and_the_other_goes_on" => one_end_ends_and_the_other_goes_on(hub).await,
        "a_slow_reader_stops_its_sender_and_nobody_else" => a_slow_reader_stops_its_sender_and_nobody_else(hub).await,
        "a_sender_that_goes_on_is_closed" => a_sender_that_goes_on_is_closed(hub).await,
        "what_is_not_understood_is_closed" => what_is_not_understood_is_closed(hub).await,
        "one_that_leaves_closes_the_other" => one_that_leaves_closes_the_other(hub).await,
        "a_key_that_isnt_accepted_is_refused" => a_key_that_isnt_accepted_is_refused(hub).await,
        "fleets_are_apart" => fleets_are_apart(hub).await,
        "a_home_speaks_for_itself_alone" => a_home_speaks_for_itself_alone(hub).await,
        "a_home_that_drops_a_key_closes_what_goes_to_it" => a_home_that_drops_a_key_closes_what_goes_to_it(hub).await,
        "a_home_that_returns_with_a_shorter_list_closes_the_rest" => a_home_that_returns_with_a_shorter_list_closes_the_rest(hub).await,
        "an_added_home_is_one" => drop(hub.cellar(&mut hub.attic().await).await),
        "a_watch_follows_the_homes" => a_watch_follows_the_homes(hub).await,
        "the_hub_says_where_a_fleet_is" => the_hub_says_where_a_fleet_is(hub).await,
        "an_added_home_is_still_one" => an_added_home_is_still_one(Hub { address, fleet: "an_added_home_is_one" }).await,
        _ => panic!("no case {case}"),
    }
}

#[derive(Clone, Copy)]
struct Hub<'a> {
    address: &'a str,
    fleet: &'a str,
}

impl Hub<'_> {
    fn place(self) -> Fingerprint {
        settings().place_of(&self.print(ATTIC)).expect("named").clone()
    }

    fn print(self, who: u8) -> Fingerprint {
        key(self.fleet, who).fingerprint()
    }

    fn prints<const N: usize>(self, who: [u8; N]) -> BTreeSet<Fingerprint> {
        who.map(|who| self.print(who)).into()
    }

    async fn dial(self, who: u8, ask: &Ask) -> End {
        self.dial_as(key(self.fleet, who), ask).await
    }

    async fn dial_as(self, key: Key, ask: &Ask) -> End {
        let (stream, place) = (TcpStream::connect(self.address).await.expect("the hub answers"), self.place());
        let (socket, _) = client_async(format!("ws://{}/{}", self.address, place.0), stream).await.expect("a WebSocket");
        let mut end = End { socket, flow: Flow::default() };
        let (hello, greeting) = Hello::new(rand());
        end.send(hello).await;
        let Next::Message(answer) = end.next().await else { panic!("closed too soon") };
        for message in greeting.ask(&key, &place, &answer, ask).expect("the hub's own key") {
            end.send(message).await;
        }
        end
    }

    /// A home's own connection, once the hub knows that it accepts `keys`.
    async fn home<const N: usize>(self, who: u8, keys: [u8; N]) -> End {
        let mut home = self.dial(who, &Ask::Home(self.prints(keys))).await;
        assert_eq!(home.answer().await, Answer::Told);
        home
    }

    /// The first home, which accepts the other home and the device.
    async fn attic(self) -> End {
        self.home(ATTIC, [CELLAR, IPAD]).await
    }

    /// The other home, which the first adds.
    async fn cellar(self, attic: &mut End) -> End {
        let ask = Ask::Home(self.prints([ATTIC, IPAD]));
        let mut cellar = self.dial(CELLAR, &ask).await;
        assert_eq!(cellar.answer().await, Answer::NotApproved);
        attic.tell(&Tell::AddHome(self.print(CELLAR))).await;
        assert_eq!(cellar.answer().await, Answer::Told);
        cellar.send(ask.write()).await;
        assert_eq!(cellar.answer().await, Answer::Told);
        cellar
    }

    /// A stream from the device to the home whose own connection is `attic`.
    async fn pair(self, attic: &mut End) -> (End, End) {
        self.joined(IPAD, ATTIC, attic).await
    }

    async fn joined(self, from: u8, to: u8, home: &mut End) -> (End, End) {
        let mut asking = self.dial(from, &Ask::Reach(self.print(to))).await;
        let Answer::Wanted { ticket } = home.answer().await else { panic!("nobody is wanted") };
        let mut taking = self.dial(to, &Ask::Take(ticket)).await;
        for end in [&mut asking, &mut taking] {
            assert_eq!(end.next().await, Next::Message(JOINED.into()));
        }
        (asking, taking)
    }
}

/// No two are the same, which is all that a test's greeting needs.
fn rand() -> [u8; 32] {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut bytes = [0; 32];
    bytes[..8].copy_from_slice(&NEXT.fetch_add(1, Ordering::Relaxed).to_be_bytes());
    bytes
}

struct End {
    socket: WebSocketStream<TcpStream>,
    flow: Flow,
}

#[derive(Debug, Eq, PartialEq)]
enum Next {
    Message(Vec<u8>),
    Closed(u16),
}

impl End {
    async fn next(&mut self) -> Next {
        loop {
            match self.socket.next().await.expect("a close says why").expect("a message") {
                Message::Binary(message) => return Next::Message(message.into()),
                Message::Close(Some(frame)) => return Next::Closed(frame.code.into()),
                Message::Close(None) => panic!("a close says why"),
                _ => {}
            }
        }
    }

    /// The hub's next answer, which it is told was read.
    async fn answer(&mut self) -> Answer {
        let Next::Message(message) = self.next().await else { panic!("closed too soon") };
        let answer = Answer::read(&message).expect("an answer");
        if !matches!(answer, Answer::Refused(_)) {
            self.send(HEARD.into()).await;
        }
        answer
    }

    async fn tell(&mut self, tell: &Tell) {
        self.send(tell.write()).await;
        assert_eq!(self.answer().await, Answer::Told);
    }

    async fn refused(&mut self) -> Refused {
        let Answer::Refused(refused) = self.answer().await else { panic!("not refused") };
        self.closed(Why::Refused).await;
        refused
    }

    async fn send(&mut self, message: Vec<u8>) {
        self.socket.send(Message::Binary(message.into())).await.expect("sent");
    }

    /// Sends what there is room for, and gives how much that was.
    async fn fill(&mut self, bytes: &[u8]) -> usize {
        let mut sent = 0;
        while sent < bytes.len() && self.flow.room() > 0 {
            let size = self.flow.room().min(bytes.len() - sent);
            let message = self.flow.data(&bytes[sent..sent + size]);
            self.send(message).await;
            sent += size;
        }
        sent
    }

    /// Sends `bytes` and its end, and gives all that comes until the far end's.
    async fn exchange(&mut self, mut bytes: &[u8]) -> Vec<u8> {
        let (mut came, mut sent_end, mut got_end) = (Vec::new(), false, false);
        loop {
            bytes = &bytes[self.fill(bytes).await..];
            if bytes.is_empty() && !sent_end {
                let end = self.flow.end();
                self.send(end).await;
                sent_end = true;
            }
            if sent_end && got_end {
                return came;
            }
            self.receive(&mut came, &mut got_end).await;
        }
    }

    async fn receive(&mut self, came: &mut Vec<u8>, got_end: &mut bool) {
        let Next::Message(message) = self.next().await else { panic!("closed too soon") };
        match self.flow.receive(&message).expect("understood") {
            Received::Data(data) => {
                came.extend_from_slice(data);
                self.flow.took(data);
            }
            Received::Room => {}
            Received::End => *got_end = true,
        }
        // Once both have ended the hub closes, and nobody waits for this.
        if let Some(taken) = self.flow.tell().filter(|_| !*got_end) {
            self.send(taken).await;
        }
    }

    async fn closed(&mut self, why: Why) {
        loop {
            if let Next::Closed(code) = self.next().await {
                return assert_eq!(code, why.code());
            }
        }
    }
}

fn bytes(count: usize) -> Vec<u8> {
    (0..count).map(|index| (index * 31 / 7) as u8).collect()
}

async fn bytes_go_both_ways(hub: Hub<'_>) {
    let mut attic = hub.attic().await;
    let (mut one, mut other) = hub.pair(&mut attic).await;
    let (sent, answered) = (bytes(5 * LIMIT + 3), bytes(3 * LIMIT + 1));
    let (at_one, at_other) = join!(one.exchange(&sent), other.exchange(&answered));
    assert!(at_one == answered && at_other == sent);
    one.closed(Why::Done).await;
    other.closed(Why::Done).await;
}

async fn one_end_ends_and_the_other_goes_on(hub: Hub<'_>) {
    let mut attic = hub.attic().await;
    let (mut asking, mut answering) = hub.pair(&mut attic).await;
    let answer = bytes(2 * LIMIT);
    let asked = asking.exchange(b"what is it?");
    let answered = async {
        let (mut came, mut ended) = (Vec::new(), false);
        while !ended {
            answering.receive(&mut came, &mut ended).await;
        }
        assert_eq!(came, b"what is it?");
        answering.send_all(&answer).await;
    };
    let (came, ()) = join!(asked, answered);
    assert!(came == answer);
}

impl End {
    /// Sends `bytes` and the end, hearing only of room.
    async fn send_all(&mut self, mut bytes: &[u8]) {
        loop {
            bytes = &bytes[self.fill(bytes).await..];
            if bytes.is_empty() {
                let end = self.flow.end();
                return self.send(end).await;
            }
            let Next::Message(message) = self.next().await else { panic!("closed too soon") };
            assert_eq!(self.flow.receive(&message), Ok(Received::Room));
        }
    }
}

async fn a_slow_reader_stops_its_sender_and_nobody_else(hub: Hub<'_>) {
    let mut attic = hub.attic().await;
    let (mut sender, mut slow) = hub.pair(&mut attic).await;
    let all = bytes(4 * LIMIT);
    let sent = sender.fill(&all).await;
    assert!(sent < LIMIT && sender.flow.room() == 0, "it stops by itself");
    let (mut one, mut other) = hub.pair(&mut attic).await;
    let (at_one, at_other) = join!(one.exchange(&all), other.exchange(&all));
    assert!(at_one == all && at_other == all);
    let (_, came) = join!(sender.exchange(&all[sent..]), slow.exchange(&[]));
    assert!(came == all, "and all of it arrives once it reads");
}

async fn a_sender_that_goes_on_is_closed(hub: Hub<'_>) {
    let mut attic = hub.attic().await;
    let (mut sender, mut slow) = hub.pair(&mut attic).await;
    let message = [&[0][..], &bytes(MAX_DATA)].concat();
    for _ in 0..=LIMIT / cost(&message) {
        sender.send(message.clone()).await;
    }
    sender.closed(Why::SlowReader).await;
    slow.closed(Why::SlowReader).await;
    let (mut one, mut other) = hub.pair(&mut attic).await;
    join!(one.exchange(b"still"), other.exchange(b"here"));
}

async fn what_is_not_understood_is_closed(hub: Hub<'_>) {
    let mut attic = hub.attic().await;
    let (mut one, mut other) = hub.pair(&mut attic).await;
    one.send(vec![9]).await;
    one.closed(Why::NotUnderstood).await;
    other.closed(Why::NotUnderstood).await;
    let (mut one, mut other) = hub.pair(&mut attic).await;
    one.socket.send(Message::text("\0bytes")).await.expect("sent");
    one.closed(Why::NotUnderstood).await;
    other.closed(Why::NotUnderstood).await;
    attic.send(vec![0, 1]).await;
    attic.closed(Why::NotUnderstood).await;
}

async fn one_that_leaves_closes_the_other(hub: Hub<'_>) {
    let mut attic = hub.attic().await;
    let (mut one, mut other) = hub.pair(&mut attic).await;
    one.fill(b"last words").await;
    one.socket.close(None).await.expect("closed");
    assert_eq!(other.next().await, Next::Message([&[0], &b"last words"[..]].concat()));
    other.closed(Why::Left).await;
}

async fn a_key_that_isnt_accepted_is_refused(hub: Hub<'_>) {
    let attic = hub.attic().await;
    assert_eq!(hub.dial(STRANGER, &Ask::Reach(hub.print(ATTIC))).await.refused().await, Refused::NotApproved);
    for ask in [Ask::Home(BTreeSet::new()), Ask::Watch(hub.prints([ATTIC]))] {
        assert_eq!(hub.dial(STRANGER, &ask).await.answer().await, Answer::NotApproved);
    }
    // With the home gone nobody can say that, of the device either.
    let mut watch = hub.dial(IPAD, &Ask::Watch(hub.prints([ATTIC]))).await;
    drop(attic);
    while watch.answer().await != Answer::Connected(BTreeSet::new()) {}
    for who in [IPAD, STRANGER] {
        assert_eq!(hub.dial(who, &Ask::Reach(hub.print(ATTIC))).await.refused().await, Refused::NotConnected);
    }
}

async fn fleets_are_apart(hub: Hub<'_>) {
    let _attic = hub.attic().await;
    let elsewhere = Hub { fleet: "elsewhere", ..hub };
    let mut theirs = elsewhere.attic().await;
    // Nothing that one fleet's key asks finds the other's machine.
    let mut watch = elsewhere.dial(IPAD, &Ask::Watch(hub.prints([ATTIC]))).await;
    assert_eq!(watch.answer().await, Answer::Connected(BTreeSet::new()));
    let mut reaching = elsewhere.dial(IPAD, &Ask::Reach(hub.print(ATTIC))).await;
    assert_eq!(reaching.refused().await, Refused::NotConnected);
    // Nor may it ask at the other's place.
    let mut there = hub.dial_as(key("elsewhere", IPAD), &Ask::Reach(hub.print(ATTIC))).await;
    assert_eq!(there.refused().await, Refused::NotApproved);
    let (mut one, mut other) = elsewhere.pair(&mut theirs).await;
    join!(one.exchange(b"their own"), other.exchange(b"goes on"));
}

async fn a_home_speaks_for_itself_alone(hub: Hub<'_>) {
    let mut attic = hub.attic().await;
    let mut cellar = hub.cellar(&mut attic).await;
    cellar.tell(&Tell::Accepts(hub.prints([STRANGER]))).await;
    // Each is let in by the one and not by the other.
    assert_eq!(hub.dial(IPAD, &Ask::Reach(hub.print(CELLAR))).await.refused().await, Refused::NotApproved);
    assert_eq!(hub.dial(STRANGER, &Ask::Reach(hub.print(ATTIC))).await.refused().await, Refused::NotApproved);
    for (from, to, home) in [(IPAD, ATTIC, &mut attic), (STRANGER, CELLAR, &mut cellar)] {
        let (mut one, mut other) = hub.joined(from, to, home).await;
        join!(one.exchange(b"let"), other.exchange(b"in"));
    }
}

async fn a_home_that_drops_a_key_closes_what_goes_to_it(hub: Hub<'_>) {
    let mut attic = hub.attic().await;
    let mut cellar = hub.cellar(&mut attic).await;
    let (mut one, mut other) = hub.pair(&mut attic).await;
    let (mut to_cellar, mut at_cellar) = hub.joined(IPAD, CELLAR, &mut cellar).await;
    let mut watch = hub.dial(IPAD, &Ask::Watch(hub.prints([ATTIC]))).await;
    assert_eq!(watch.answer().await, Answer::Connected(hub.prints([ATTIC])));
    attic.tell(&Tell::Accepts(hub.prints([CELLAR]))).await;
    one.closed(Why::TakenOut).await;
    other.closed(Why::TakenOut).await;
    assert_eq!(watch.answer().await, Answer::NotApproved);
    let (came, _) = join!(to_cellar.exchange(b"still"), at_cellar.exchange(b"here"));
    assert_eq!(came, b"here");
    attic.tell(&Tell::Accepts(hub.prints([CELLAR, IPAD]))).await;
    assert_eq!(watch.answer().await, Answer::Connected(hub.prints([ATTIC])), "it hears that it may again");
}

async fn a_home_that_returns_with_a_shorter_list_closes_the_rest(hub: Hub<'_>) {
    let mut attic = hub.attic().await;
    attic.tell(&Tell::AddHome(hub.print(CELLAR))).await;
    let (mut one, mut other) = hub.pair(&mut attic).await;
    let (mut from_cellar, mut at_attic) = hub.joined(CELLAR, ATTIC, &mut attic).await;
    let mut watch = hub.dial(IPAD, &Ask::Watch(hub.prints([ATTIC, CELLAR]))).await;
    assert_eq!(watch.answer().await, Answer::Connected(hub.prints([ATTIC])));
    attic.socket.close(None).await.expect("closed");
    assert_eq!(watch.answer().await, Answer::Connected(BTreeSet::new()));
    one.fill(b"meanwhile").await;
    assert_eq!(other.next().await, Next::Message([&[0], &b"meanwhile"[..]].concat()));
    let _attic = hub.home(ATTIC, [CELLAR]).await;
    one.closed(Why::TakenOut).await;
    other.closed(Why::TakenOut).await;
    join!(from_cellar.exchange(b"still"), at_attic.exchange(b"here"));
}

async fn an_added_home_is_still_one(hub: Hub<'_>) {
    let _cellar = hub.home(CELLAR, [IPAD]).await;
    assert_eq!(hub.dial(IPAD, &Ask::Reach(hub.print(ATTIC))).await.refused().await, Refused::NotConnected);
    assert_eq!(hub.dial(STRANGER, &Ask::Home(BTreeSet::new())).await.answer().await, Answer::NotApproved);
}

async fn a_watch_follows_the_homes(hub: Hub<'_>) {
    let mut attic = hub.attic().await;
    let mut watch = hub.dial(IPAD, &Ask::Watch(hub.prints([ATTIC, CELLAR, STRANGER]))).await;
    assert_eq!(watch.answer().await, Answer::Connected(hub.prints([ATTIC])));
    let cellar = hub.cellar(&mut attic).await;
    assert_eq!(watch.answer().await, Answer::Connected(hub.prints([ATTIC, CELLAR])));
    attic.socket.close(None).await.expect("closed");
    assert_eq!(watch.answer().await, Answer::Connected(hub.prints([CELLAR])));
    drop(cellar);
    assert_eq!(watch.answer().await, Answer::Connected(BTreeSet::new()));
    watch.send(STILL_THERE.into()).await;
    assert_eq!(watch.next().await, Next::Message(STILL_THERE.into()));
    assert_eq!(hub.dial(IPAD, &Ask::Reach(hub.print(ATTIC))).await.refused().await, Refused::NotConnected);
}

async fn the_hub_says_where_a_fleet_is(hub: Hub<'_>) {
    for (home, status, body) in [(ATTIC, "200", &hub.place().0[..]), (CELLAR, "404", "no such fleet here")] {
        let mut stream = TcpStream::connect(hub.address).await.expect("the hub answers");
        let asked = format!("GET /address/{} HTTP/1.1\r\nHost: hub\r\nConnection: close\r\n\r\n", hub.print(home).0);
        stream.write_all(asked.as_bytes()).await.expect("sent");
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.expect("an answer");
        assert!(answer.starts_with(&format!("HTTP/1.1 {status}")) && answer.contains(body), "{answer}");
    }
}
