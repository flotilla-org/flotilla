//! What a hub does, whichever program it is: [`CASES`] over real WebSockets.
//! `tender-hub-server`'s tests run it on the ordinary server, and
//! `durable/run.py` on the Cloudflare one in `workerd`.
//!
//! Every wait is for a message or a close, never for a time.

use futures_util::{SinkExt, StreamExt};
use tender_hub::{Flow, JOINED, LIMIT, MAX_DATA, Received, Why, cost};
use tokio::{join, net::TcpStream};
use tokio_tungstenite::{WebSocketStream, client_async, tungstenite::Message};

pub const CASES: &[&str] = &[
    "bytes_go_both_ways",
    "one_end_ends_and_the_other_goes_on",
    "a_slow_reader_stops_its_sender_and_nobody_else",
    "a_sender_that_goes_on_is_closed",
    "what_is_not_understood_is_closed",
    "one_that_leaves_closes_the_other",
    "places_are_apart",
];

/// Runs one of [`CASES`] against the hub at `address`, and panics if it fails.
pub async fn run(case: &str, address: &str) {
    let hub = Hub { address, case };
    match case {
        "bytes_go_both_ways" => bytes_go_both_ways(hub).await,
        "one_end_ends_and_the_other_goes_on" => one_end_ends_and_the_other_goes_on(hub).await,
        "a_slow_reader_stops_its_sender_and_nobody_else" => a_slow_reader_stops_its_sender_and_nobody_else(hub).await,
        "a_sender_that_goes_on_is_closed" => a_sender_that_goes_on_is_closed(hub).await,
        "what_is_not_understood_is_closed" => what_is_not_understood_is_closed(hub).await,
        "one_that_leaves_closes_the_other" => one_that_leaves_closes_the_other(hub).await,
        "places_are_apart" => places_are_apart(hub).await,
        _ => panic!("no case {case}"),
    }
}

#[derive(Clone, Copy)]
struct Hub<'a> {
    address: &'a str,
    /// Each case has places of its own.
    case: &'a str,
}

impl Hub<'_> {
    async fn dial(self, place: &str, ticket: &str) -> End {
        let stream = TcpStream::connect(self.address).await.expect("the hub answers");
        let url = format!("ws://{}/{}-{place}/{ticket}", self.address, self.case);
        let (socket, _) = client_async(url, stream).await.expect("a WebSocket");
        End { socket, flow: Flow::default() }
    }

    /// Two ends that the hub has joined.
    async fn pair(self, ticket: &str) -> (End, End) {
        let (mut one, mut other) = join!(self.dial("place", ticket), self.dial("place", ticket));
        for end in [&mut one, &mut other] {
            assert_eq!(end.next().await, Next::Message(JOINED.into()));
        }
        (one, other)
    }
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
    let (mut one, mut other) = hub.pair("t").await;
    let (sent, answered) = (bytes(5 * LIMIT + 3), bytes(3 * LIMIT + 1));
    let (at_one, at_other) = join!(one.exchange(&sent), other.exchange(&answered));
    assert!(at_one == answered && at_other == sent);
    one.closed(Why::Done).await;
    other.closed(Why::Done).await;
}

async fn one_end_ends_and_the_other_goes_on(hub: Hub<'_>) {
    let (mut asking, mut answering) = hub.pair("t").await;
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
    let (mut sender, mut slow) = hub.pair("slow").await;
    let all = bytes(4 * LIMIT);
    let sent = sender.fill(&all).await;
    assert!(sent < LIMIT && sender.flow.room() == 0, "it stops by itself");
    let (mut one, mut other) = hub.pair("quick").await;
    let (at_one, at_other) = join!(one.exchange(&all), other.exchange(&all));
    assert!(at_one == all && at_other == all);
    let (_, came) = join!(sender.exchange(&all[sent..]), slow.exchange(&[]));
    assert!(came == all, "and all of it arrives once it reads");
}

async fn a_sender_that_goes_on_is_closed(hub: Hub<'_>) {
    let (mut sender, mut slow) = hub.pair("slow").await;
    let message = [&[0][..], &bytes(MAX_DATA)].concat();
    for _ in 0..=LIMIT / cost(&message) {
        sender.send(message.clone()).await;
    }
    sender.closed(Why::SlowReader).await;
    slow.closed(Why::SlowReader).await;
    let (mut one, mut other) = hub.pair("quick").await;
    join!(one.exchange(b"still"), other.exchange(b"here"));
}

async fn what_is_not_understood_is_closed(hub: Hub<'_>) {
    let (mut one, mut other) = hub.pair("t").await;
    one.send(vec![9]).await;
    one.closed(Why::NotUnderstood).await;
    other.closed(Why::NotUnderstood).await;
    let (mut one, mut other) = hub.pair("text").await;
    one.socket.send(Message::text("\0bytes")).await.expect("sent");
    one.closed(Why::NotUnderstood).await;
    other.closed(Why::NotUnderstood).await;
    let mut alone = hub.dial("place", "alone").await;
    alone.send(vec![0, 1]).await;
    alone.closed(Why::NotUnderstood).await;
}

async fn one_that_leaves_closes_the_other(hub: Hub<'_>) {
    let (mut one, mut other) = hub.pair("t").await;
    one.fill(b"last words").await;
    one.socket.close(None).await.expect("closed");
    assert_eq!(other.next().await, Next::Message([&[0], &b"last words"[..]].concat()));
    other.closed(Why::Left).await;
}

async fn places_are_apart(hub: Hub<'_>) {
    let mut first = hub.dial("here", "t").await;
    let mut elsewhere = hub.dial("there", "t").await;
    let mut second = hub.dial("here", "t").await;
    let (at_first, at_second) = join!(first.joined(b"1"), second.joined(b"2"));
    assert_eq!((&at_first[..], &at_second[..]), (&b"2"[..], &b"1"[..]));
    let mut third = hub.dial("there", "t").await;
    let (at_elsewhere, at_third) = join!(elsewhere.joined(b"3"), third.joined(b"4"));
    assert_eq!((&at_elsewhere[..], &at_third[..]), (&b"4"[..], &b"3"[..]));
}

impl End {
    async fn joined(&mut self, bytes: &[u8]) -> Vec<u8> {
        assert_eq!(self.next().await, Next::Message(JOINED.into()));
        self.exchange(bytes).await
    }
}
