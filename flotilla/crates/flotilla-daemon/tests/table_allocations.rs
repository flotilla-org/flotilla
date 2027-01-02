//! #5730, #6224: what a table's reads, its watches and their connections allocate and hold, over the
//! daemon's HTTP and surface WebSocket. An isolated target: it counts through the process's allocator,
//! so its tests take turns ([`alone`]).
#![cfg(unix)]

use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::server::{HookEndpoint, MainHttp, MainSocketCaller};
use flotilla_discovery_testkit::fake_discovery;
use flotilla_protocol::HostName;
use flotilla_schema::{Kind, NewChange, Timestamp};
use flotilla_schema_sqlite_testkit::message;
use flotilla_state_machines::{
    machines::message::{Message, MessageBody, MessageSpec},
    Resource,
};
use flotilla_transport::traffic::Tracked;
use futures::{SinkExt, StreamExt};
use rigging_alloc::held::{self, grown};
use serde_json::{json, Value};
use std::{
    future::{poll_fn, Future},
    pin::pin,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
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

/// The turn of one test to count.
fn alone() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What clients hold of what the process does.
static CLIENTS: AtomicI64 = AtomicI64::new(0);

/// Does a client's `work`, whose allocations are not the daemon's.
async fn client<T>(work: impl Future<Output = T>) -> T {
    let mut work = pin!(work);
    poll_fn(|context| {
        let (polled, more) = grown(|| work.as_mut().poll(context));
        CLIENTS.fetch_add(more, Ordering::Relaxed);
        polled
    })
    .await
}

/// The bytes the daemon holds, its clients' apart.
fn served_bytes() -> i64 {
    held() - CLIENTS.load(Ordering::Relaxed)
}

/// The bytes the process holds.
fn held() -> i64 {
    rigging_alloc::process().sum().live_bytes()
}

/// The bytes it has allocated so far.
fn allocated_bytes() -> u64 {
    rigging_alloc::process().sum().allocated_bytes
}

/// A message whose body alone is over 600 bytes.
fn sent(index: usize, said: &str) -> Resource<Message> {
    let body = MessageBody::text(format!("{index:05} {said} {}", "a long story ".repeat(48))).expect("small body");
    let sample = message::sample();
    let spec = MessageSpec { body, ..sample.spec().clone() };
    sample.with_spec(spec)
}

struct Served {
    _directory: tempfile::TempDir,
    daemon: Arc<InProcessDaemon>,
    http: MainHttp,
}

/// A daemon whose store holds `messages` messages.
async fn served(messages: usize) -> Served {
    let directory = tempfile::tempdir().expect("directory");
    std::fs::write(directory.path().join("daemon.toml"), "machine_id = \"tables\"\n").expect("daemon.toml");
    let config = Arc::new(ConfigStore::with_base(directory.path()));
    let daemon = InProcessDaemon::new(vec![], config, fake_discovery(false), HostName::new("tables")).await;
    flotilla_daemon_testkit::engine::engine(&daemon);
    let written = daemon.decided_store().with_store(|store| {
        let mut write = store.write()?;
        let change = write.open_change(&NewChange::new("test", Timestamp(1)))?;
        for index in 0..messages {
            write.insert(&format!("m{index:05}"), &sent(index, "first"), change)?;
        }
        write.commit()
    });
    written.expect("write the messages");
    // The views read what was written in the background: no answer is measured beside them.
    daemon.views().caught_up().await;
    let http = MainHttp::for_daemon(&daemon, HookEndpoint::default());
    Served { _directory: directory, daemon, http }
}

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

    async fn socket(&self) -> WebSocketStream<Tracked<UnixStream>> {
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

    /// Message `index` with other contents.
    fn change(&self, index: usize, said: &str) {
        let written = self.daemon.decided_store().with_store(|store| {
            let home = store.home().to_owned();
            let mut write = store.write()?;
            let id = write.resolve(Resource::<Message>::CODE, &format!("m{index:05}"), &home)?.expect("the message");
            let current = write.load::<Resource<Message>>(id)?.expect("the message");
            write.update(&current, &sent(index, said), &NewChange::new("test", Timestamp(2)))?;
            write.commit()
        });
        written.expect("change the message");
    }

    /// Writes project `index`, which `projects`, a resource kind's table, serves.
    async fn project(&self, index: usize, said: &str) {
        let document = json!({
            "apiVersion": "flotilla.work/v1",
            "kind": "Project",
            "metadata": {"name": format!("p{index:05}")},
            "spec": {"display_name": said, "repositories": []},
        });
        let reads = self.daemon.resource_reads();
        reads.apply("flotilla", document).await.expect("write the project");
    }

    /// The bytes of the table's first answer, and how much more was held at most while a client read it.
    async fn first_answer(&self, query: &str) -> (usize, i64) {
        let mut client = self.connect().await;
        let request = format!("GET /tables/message/rows?limit=10000{query} HTTP/1.1\r\nHost: flotilla.local\r\nAccept: application/x-ndjson\r\nConnection: close\r\n\r\n");
        let mut read = 0;
        let mut buffer = vec![0; 1 << 16];
        rigging_alloc::reset_peak();
        let before = rigging_alloc::peak_bytes();
        client.write_all(request.as_bytes()).await.expect("ask");
        loop {
            match client.read(&mut buffer).await.expect("read") {
                0 => return (read, rigging_alloc::peak_bytes() - before),
                more => read += more,
            }
        }
    }

    /// What a connection that stays open holds more once it has sent the table's first answer.
    async fn kept_after_an_answer(&self) -> i64 {
        let mut client = self.connect().await;
        // The first answer also makes what is made once.
        answered(&mut client, 1).await;
        settled().await;
        let before = held();
        let read = answered(&mut client, 10_000).await;
        settled().await;
        assert!(read > 1 << 20, "the answer is {read} bytes");
        held() - before
    }
}

/// Asks for `limit` messages, and reads the whole answer of a connection that stays open: its bytes.
async fn answered(client: &mut Tracked<UnixStream>, limit: usize) -> usize {
    let request =
        format!("GET /tables/message/rows?limit={limit} HTTP/1.1\r\nHost: flotilla.local\r\nAccept: application/x-ndjson\r\n\r\n");
    client.write_all(request.as_bytes()).await.expect("ask");
    let mut answer = Vec::new();
    // The last chunk of the body.
    while !answer.ends_with(b"\r\n0\r\n\r\n") {
        assert_ne!(client.read_buf(&mut answer).await.expect("read"), 0, "the connection stays open");
    }
    answer.len()
}

async fn next(socket: &mut WebSocketStream<Tracked<UnixStream>>) -> String {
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

async fn send(socket: &mut WebSocketStream<Tracked<UnixStream>>, message: Value) {
    socket.send(Frame::Text(message.to_string().into())).await.expect("send");
}

/// Reads until `count` subscriptions have said `kind`.
async fn until(socket: &mut WebSocketStream<Tracked<UnixStream>>, kind: &str, count: usize) {
    let mut said = 0;
    while said < count {
        said += usize::from(is(&next(socket).await, kind));
    }
}

const WATCHES: usize = 16;

/// Lets the server finish what it has begun: the clock is paused, and moves only once nothing runs.
async fn settled() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

/// What each of [`WATCHES`] watches of `served`'s `table` holds beyond their one connection, once
/// open and after a change; and what telling them all of one change allocates.
async fn watched(served: &Served, table: &str, summary: &Value) -> (i64, i64, u64) {
    let mut socket = served.socket().await;
    let (mut each, mut allocated) = (Vec::new(), 0);
    for changes in [0, 2] {
        for index in 0..WATCHES {
            let mut subscribe = json!({"type": "subscribe", "id": format!("w{index}"), "table": table});
            subscribe.as_object_mut().expect("an object").extend(summary.as_object().expect("an object").clone());
            send(&mut socket, subscribe).await;
        }
        until(&mut socket, "synced", WATCHES).await;
        settled().await;
        // The first change also makes what is made once.
        for change in 0..changes {
            let from = allocated_bytes();
            let said = format!("{summary}{change}");
            match table {
                "projects" => served.project(3, &said).await,
                _ => served.change(3, &said),
            }
            until(&mut socket, "upsert", WATCHES).await;
            settled().await;
            allocated = allocated_bytes() - from;
        }
        // The connection's buffers stay when its watches end.
        let open = held();
        for index in 0..WATCHES {
            send(&mut socket, json!({"type": "unsubscribe", "id": format!("w{index}")})).await;
        }
        settled().await;
        each.push((open - held()) / WATCHES as i64);
    }
    (each[0], each[1], allocated)
}

// Behaviour (#5730): an open watch holds its query, its place in the logs and its counts, and no rows; a
// change allocates by the record it is of; and the first answer, however long, is never held whole,
// nor any of it by its connection once sent.
#[test]
fn a_table_read_holds_no_copy_of_its_records() {
    let _turn = alone();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let summary = json!({"count": "exact", "values": ["state"]});
        let resources = served(0).await;
        for index in 0..200 {
            resources.project(index, "first").await;
        }
        let (opened, after, _) = watched(&resources, "projects", &json!({})).await;
        println!("a watch of 200 projects holds {opened} bytes opened, {after} after a change");
        assert!(opened < 4096 && after < 4096, "a resource table's watch holds {opened} bytes, {after} after a change");
        let (few, many) = (served(1_000).await, served(10_000).await);
        for query in ["", "&count=exact&values=state", "&sort=-admitted_seq"] {
            let _ = few.first_answer(query).await;
            let ((few_bytes, few_peak), (bytes, peak)) = (few.first_answer(query).await, many.first_answer(query).await);
            println!("first answer{query}: 1,000 messages {few_bytes} bytes, {few_peak} held at most; 10,000 {bytes} bytes, {peak} held");
            assert!(bytes > 9 * few_bytes, "every message is read");
            // An order no index gives is kept as each row's sort values and place until the page is known.
            let kept = if query.contains("sort") { 10_000 * 2 * 128 } else { 0 };
            assert!(peak < few_peak + (1 << 20) + kept, "{query}: {peak} bytes held of an answer of {bytes}, {few_peak} of {few_bytes}");
        }
        let kept = few.kept_after_an_answer().await;
        println!("a connection holds {kept} bytes more once it has sent an answer");
        assert!(kept < 64 << 10, "a connection keeps {kept} bytes of an answer it has sent");
        for asked in [json!({}), summary] {
            let (_, _, of_few) = watched(&few, "message", &asked).await;
            let (opened, after, of_many) = watched(&many, "message", &asked).await;
            println!("a watch{asked} of 10,000 messages holds {opened} bytes opened, {after} after a change");
            println!("telling {WATCHES} watches of one change allocates {of_many} bytes among 10,000 messages, {of_few} among 1,000");
            assert!(opened < 4096, "{asked}: an opened watch holds {opened} bytes");
            assert!(after < 4096, "{asked}: a watch holds {after} bytes after a change");
            assert!(of_many < of_few + of_few / 2, "{asked}: a change allocates {of_many} bytes among 10,000, {of_few} among 1,000");
        }
    });
}

const CONNECTIONS: i64 = 20;

/// What `flotilla memory` says the live table connections hold, and how many there are.
fn connections_part() -> (i64, i64) {
    let part = held::report().parts.into_iter().find(|part| part.name == "live table connections");
    part.map_or((0, 0), |part| (part.bytes, part.items))
}

// Behaviour (#6224): a live table connection holds a small buffer each way, however large the answers
// it has sent, and the named part says what it holds.
#[test]
fn a_live_connection_holds_no_buffer_of_what_it_has_sent() {
    let _turn = alone();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let served = served(5_000).await;
        let subscribe = json!({"type": "subscribe", "id": "all", "table": "message"});
        // The first connection also makes what is made once.
        let mut first = served.socket().await;
        client(async {
            send(&mut first, subscribe.clone()).await;
            until(&mut first, "synced", 1).await;
            drop(first);
        })
        .await;
        settled().await;
        let before = served_bytes();
        let mut sockets = Vec::new();
        for _ in 0..CONNECTIONS {
            sockets.push(served.socket().await);
        }
        settled().await;
        // What each holds, by recording and as the named part says.
        let each = || ((served_bytes() - before) / CONNECTIONS, connections_part().0 / CONNECTIONS);
        let idle = each();
        let mut answer = 0;
        for socket in &mut sockets {
            answer = client(async {
                send(socket, subscribe.clone()).await;
                let mut read = 0;
                loop {
                    let message = next(socket).await;
                    read += message.len();
                    if is(&message, "synced") {
                        break read;
                    }
                }
            })
            .await;
        }
        settled().await;
        let after = each();
        println!("each of {CONNECTIONS} connections holds {idle:?} bytes idle, {after:?} after an answer of {answer}");
        assert!(answer > 3 << 20, "an answer is {answer} bytes");
        assert_eq!(connections_part().1, CONNECTIONS);
        for (recorded, said) in [idle, after] {
            assert!(recorded < 24 << 10, "a connection holds {recorded} bytes");
            // The rest is the watch's, which is another part, and the socket pair's.
            assert!((recorded - 8192..=recorded).contains(&said), "a connection holds {recorded} bytes, and its part says {said}");
        }

        // The read buffer grows for a client message that needs it, and is claimed.
        client(async { send(&mut sockets[0], json!({"type": "unsubscribe", "id": "x".repeat(60 << 10)})).await }).await;
        settled().await;
        let (recorded, said) = (served_bytes() - before - after.0 * CONNECTIONS, connections_part().0 - after.1 * CONNECTIONS);
        println!("one holds {recorded} bytes more after a message of 60 KiB, and its part says {said}");
        assert!(recorded < 72 << 10 && (recorded - said).abs() < 8192, "{recorded} bytes more, and its part says {said}");

        client(async { drop(sockets) }).await;
        settled().await;
        assert_eq!(connections_part(), (0, 0));
    });
}
