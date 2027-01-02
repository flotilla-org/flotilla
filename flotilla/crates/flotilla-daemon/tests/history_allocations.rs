//! What reading a kind's log as a table allocates, over the daemon's HTTP and surface WebSocket. An
//! isolated target: it counts through the process's allocator, so its one test owns it.
#![cfg(unix)]

use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::server::{HookEndpoint, MainHttp, MainSocketCaller};
use flotilla_discovery_testkit::fake_discovery;
use flotilla_protocol::HostName;
use flotilla_schema::{By, NewChange, Timestamp};
use flotilla_schema_sqlite_testkit::message;
use flotilla_state_machines::{
    machines::message::{Message, MessageBody, MessageSpec},
    Resource,
};
use flotilla_transport::traffic::Tracked;
use futures::{future::join_all, SinkExt, StreamExt};
use rigging_alloc::{counted, Counts};
use serde_json::json;
use std::{
    future::{poll_fn, Future},
    pin::pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, Message as Frame},
    WebSocketStream,
};

#[global_allocator]
static ALLOCATOR: rigging_alloc::PeakAllocator = rigging_alloc::PeakAllocator;

const RECORDS: usize = 2_000;
/// Each record's entries: it is made, and then edited.
const ENTRIES: usize = 5;
const ROWS: u64 = (RECORDS * ENTRIES) as u64;

/// What clients allocate of what the process does.
static CLIENTS: Mutex<Counts> = Mutex::new(Counts { allocations: 0, allocated_bytes: 0, frees: 0, freed_bytes: 0 });

/// Does a client's `work`, whose allocations are not the daemon's.
async fn client<T>(work: impl Future<Output = T>) -> T {
    let mut work = pin!(work);
    poll_fn(|context| {
        let (polled, more) = counted(|| work.as_mut().poll(context));
        *CLIENTS.lock().expect("the clients' counts") += more;
        polled
    })
    .await
}

/// What the daemon has allocated so far: its bytes and how many times.
fn allocated() -> (u64, u64) {
    let (all, clients) = (rigging_alloc::process().sum(), *CLIENTS.lock().expect("the clients' counts"));
    (all.allocated_bytes - clients.allocated_bytes, all.allocations - clients.allocations)
}

/// A message whose body alone is over 600 bytes.
fn sent(index: usize, said: usize) -> Resource<Message> {
    let body = MessageBody::text(format!("{index:05} {said} {}", "a long story ".repeat(48))).expect("small body");
    let sample = message::sample();
    let spec = MessageSpec { body, ..sample.spec().clone() };
    sample.with_spec(spec)
}

struct Served {
    _directory: tempfile::TempDir,
    _daemon: Arc<InProcessDaemon>,
    http: MainHttp,
}

/// A daemon whose store holds [`RECORDS`] messages, each with [`ENTRIES`] entries of as many changes.
async fn served() -> Served {
    let directory = tempfile::tempdir().expect("directory");
    std::fs::write(directory.path().join("daemon.toml"), "machine_id = \"history\"\n").expect("daemon.toml");
    let config = Arc::new(ConfigStore::with_base(directory.path()));
    let daemon = InProcessDaemon::new(vec![], config, fake_discovery(false), HostName::new("history")).await;
    flotilla_daemon_testkit::engine::engine(&daemon);
    for round in 0..ENTRIES {
        let written = daemon.decided_store().with_store(|store| {
            let mut write = store.write()?;
            for index in 0..RECORDS {
                let (name, at) = (format!("message-of-some-length-{index:05}"), (round * RECORDS + index) as i64);
                let change = NewChange { by: By::person(&format!("p{}", index % 9)), ..NewChange::new("test", Timestamp(at * 1_000)) };
                let home = write.home().to_owned();
                match write.resolve(<Resource<Message> as flotilla_schema::Kind>::CODE, &name, &home)? {
                    None => drop(write.insert(&name, &sent(index, round), &change)?),
                    Some(id) => {
                        let current = write.load::<Resource<Message>>(id)?.expect("the message");
                        write.update(&current, &sent(index, round), &change)?;
                    }
                }
            }
            write.commit()
        });
        written.expect("write the messages");
    }
    // The views read what was written in the background: no answer is measured beside them.
    daemon.views().caught_up().await;
    let http = MainHttp::for_daemon(&daemon, HookEndpoint::default());
    Served { _directory: directory, _daemon: daemon, http }
}

/// What an answer was, and what the daemon allocated for it.
#[derive(Debug, Clone, Copy)]
struct Cost {
    sent: u64,
    bytes: u64,
    allocations: u64,
    /// The most held at once beyond what was before.
    peak: i64,
}

impl Cost {
    fn tell(&self, what: &str) {
        let Cost { sent, bytes, allocations, peak } = self;
        println!(
            "{what}: {sent} bytes sent, {bytes} allocated ({:.2} for each sent), {allocations} allocations ({:.3} for each row), {peak} held at most",
            *bytes as f64 / *sent as f64,
            *allocations as f64 / ROWS as f64
        );
    }
}

/// What the daemon allocates while clients do `work`, which gives the bytes they were sent.
async fn cost(work: impl Future<Output = u64>) -> Cost {
    settled().await;
    let before = allocated();
    rigging_alloc::reset_peak();
    let held = rigging_alloc::peak_bytes();
    let sent = work.await;
    let after = allocated();
    Cost { sent, bytes: after.0 - before.0, allocations: after.1 - before.1, peak: rigging_alloc::peak_bytes() - held }
}

/// Lets the server finish what it has begun: the clock is paused, and moves only once nothing runs.
async fn settled() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

type Socket = WebSocketStream<Tracked<UnixStream>>;

impl Served {
    async fn connect(&self) -> Tracked<UnixStream> {
        let (client, mut server) = UnixStream::pair().expect("socket pair");
        let http = self.http.clone();
        tokio::spawn(async move {
            let first = server.read_u8().await.expect("a request");
            http.serve(server, first, MainSocketCaller::Local).await
        });
        Tracked::new(client)
    }

    /// The bytes of one read of the log's first `limit` rows, as `accept` says.
    async fn answer(&self, accept: &str, query: &str, limit: u64) -> u64 {
        let mut client = self.connect().await;
        let request = format!("GET /tables/message.log/rows?limit={limit}{query} HTTP/1.1\r\nHost: flotilla.local\r\nAccept: {accept}\r\nConnection: close\r\n\r\n");
        let mut read = 0;
        let mut buffer = vec![0; 1 << 16];
        client.write_all(request.as_bytes()).await.expect("ask");
        loop {
            match client.read(&mut buffer).await.expect("read") {
                0 => return read,
                more => read += more as u64,
            }
        }
    }

    async fn socket(&self) -> Socket {
        let stream = self.connect().await;
        client(async {
            let mut request = "ws://flotilla.local/v1/surface".into_client_request().expect("a request");
            request.headers_mut().insert("sec-websocket-protocol", "flotilla.surface.v1+json".parse().expect("a protocol"));
            let (mut socket, _) = tokio_tungstenite::client_async(request, stream).await.expect("the surface");
            assert!(is(&next(&mut socket).await, "hello"));
            socket
        })
        .await
    }
}

async fn next(socket: &mut Socket) -> String {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(30), socket.next()).await.expect("in time").expect("open").expect("frame");
        if let Frame::Text(text) = frame {
            return text.to_string();
        }
    }
}

/// Whether `message`, as the server writes one, is of type `kind`: read without parsing its rows.
fn is(message: &str, kind: &str) -> bool {
    assert!(!message.contains(r#""type":"error""#), "{message}");
    message.contains(&format!(r#""type":"{kind}""#))
}

async fn subscribe(socket: &mut Socket, id: usize) {
    let subscribe = json!({"type": "subscribe", "id": format!("log-{id}"), "table": "message.log", "limit": ROWS});
    client(socket.send(Frame::Text(subscribe.to_string().into()))).await.expect("send");
}

/// The bytes sent to `socket` until its watch has its first answer.
async fn opened(socket: &mut Socket) -> u64 {
    client(async {
        let mut read = 0;
        loop {
            let message = next(socket).await;
            read += message.len() as u64;
            if is(&message, "synced") {
                return read;
            }
        }
    })
    .await
}

#[test]
fn a_log_is_read_without_allocating_for_each_row() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let served = served().await;
        for (encoding, accept) in [("JSON", "application/x-ndjson"), ("CBOR", "application/cbor-seq")] {
            for (order, query) in [
                ("oldest", ""),
                ("newest", "&sort=-at"),
                ("oldest, filtered", "&where=sequence%20%3E%200%20%26%26%20cause%20!%3D%20%22Delete%22"),
            ] {
                // The first answer also makes what is made once, and a page of one row what any page is.
                served.answer(accept, query, 1).await;
                let one = cost(served.answer(accept, query, 1)).await;
                let all = cost(served.answer(accept, query, ROWS)).await;
                one.tell(&format!("{encoding}, {order} first, one row"));
                all.tell(&format!("{encoding}, {order} first, {ROWS} rows"));
                // A row costs what its message does, and the lookup of the change that wrote it: each
                // here has its own, and SQLite's statement cache copies the statement's text for it.
                let (rows, sent) = (ROWS - 1, all.sent - one.sent);
                let (allocations, bytes) = (all.allocations - one.allocations, all.bytes - one.bytes);
                assert!(allocations * 10 < rows * 12, "{encoding}, {order}: {allocations} allocations for {rows} rows");
                assert!(bytes < sent * 5, "{encoding}, {order}: {bytes} bytes allocated for {sent} sent");
            }
        }

        let mut costs = Vec::new();
        for subscribers in [1, 1, 5] {
            let mut sockets = Vec::new();
            for _ in 0..subscribers {
                sockets.push(served.socket().await);
            }
            let cost = cost(async {
                for (id, socket) in sockets.iter_mut().enumerate() {
                    subscribe(socket, id).await;
                }
                join_all(sockets.iter_mut().map(opened)).await.into_iter().sum()
            })
            .await;
            cost.tell(&format!("{subscribers} subscribers"));
            costs.push(cost);
        }
        // The first of them also makes what is made once.
        let (one, five) = (costs[1], costs[2]);
        assert!(five.sent >= one.sent * 5, "five answers");
        assert!(five.bytes * 2 < one.bytes * 3, "{} bytes for five, {} for one", five.bytes, one.bytes);
        // Opening a table costs each of them the same whatever it holds.
        let more = (five.allocations - one.allocations) / 4;
        assert!(more * 2 < ROWS, "{more} allocations for each after the first");
    });
}
