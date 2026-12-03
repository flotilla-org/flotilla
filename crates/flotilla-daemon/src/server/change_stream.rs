//! HTTP adapter for the listener-independent ADR 0064 stream. Paths and framed CBOR bodies
//! are independent of Unix sockets and SSH forwarding; the router serves them.

use std::{collections::BTreeSet, path::PathBuf, sync::Arc, time::Duration};

use flotilla_schema::{Code, KindCode, Timestamp};
use flotilla_schema_sqlite::{
    stream::{self, Follower, Frame, Service, FRAMING, HEADER_LEN},
    StoreError,
};
use flotilla_store::load_metrics::ReplicationLoadMetrics;
use futures::StreamExt;
use tokio::io::AsyncWriteExt;

/// Rounds failing one after another before a follower gives the home up until its link reconnects.
const MAX_CONSECUTIVE_FAILURES: u32 = 5;
const IO_DEADLINE: Duration = Duration::from_secs(15);
// The producer waits 15 seconds for a frame. Allow another five seconds for the
// routed request and response so its specific failure reaches the follower.
const ROUTED_PULL_DEADLINE: Duration = Duration::from_secs(20);

fn transport(error: impl std::fmt::Display) -> StoreError {
    StoreError::Stream(error.to_string())
}

pub(super) const CONTENT_TYPE: &str = "application/vnd.flotilla.log+cbor";

/// The cursor is issued by peer-only routed dispatch; HTTP continues that same
/// worker. No HTTP request can spawn an additional blocking producer.
pub(super) use flotilla_protocol::peer::CHANGE_STREAM_SESSION_HEADER as SESSION_HEADER;

pub(super) fn body(
    daemon: Arc<flotilla_core::in_process::InProcessDaemon>,
    peer: String,
    session: String,
) -> impl futures::Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send + 'static {
    futures::stream::try_unfold((daemon, peer, session, false), |(daemon, peer, session, done)| async move {
        if done {
            return Ok(None);
        }
        let value = match daemon.next_change_stream_frame(&peer, None, None, Some(session.clone())).await {
            Ok(value) => value,
            Err(message) => {
                let frame = Frame::Failure { message }.encode().map_err(std::io::Error::other)?;
                return Ok(Some((bytes::Bytes::from(frame), (daemon, peer, session, true))));
            }
        };
        let flotilla_protocol::CommandValue::ChangeStreamFrame { frame, .. } = value else {
            return Err(std::io::Error::other("unexpected stream response"));
        };
        let done = matches!(Frame::decode(&frame).map_err(std::io::Error::other)?, Frame::Keepalive { .. });
        Ok(Some((bytes::Bytes::from(frame), (daemon, peer, session, done))))
    })
}

/// One encoded point read, as the record route's body.
pub(super) async fn query_record(service: Arc<Service>, kind: &str, name: &str, now: Timestamp) -> Result<Vec<u8>, String> {
    let kind = KindCode(Code::parse(kind).map_err(|e| e.to_string())?);
    let name = name.to_owned();
    tokio::task::spawn_blocking(move || service.query(kind, &name, now)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

/// Surface point read: one local lookup, then one query through the home's forwarded HTTP
/// socket when absent. Gate callers use the service's local watermark and never call this API.
pub async fn read_record(
    service: Arc<Service>,
    identity: flotilla_schema::Identity,
    client: &reqwest::Client,
    now: impl Fn() -> Timestamp,
) -> Result<stream::ReadResult, String> {
    let lookup = identity.clone();
    let local = tokio::task::spawn_blocking(move || {
        service.with_reader(|store| {
            let mut read = store.read()?;
            read.resolve(lookup.kind, &lookup.name, &lookup.home)?.map(|id| read.load_snapshot(id)).transpose().map(Option::flatten)
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    if let Some(value) = local {
        return Ok(stream::ReadResult { value: Some(value), remote: false, age_micros: 0 });
    }
    let mut url = reqwest::Url::parse(&format!("http://flotilla.local{}", stream::RECORD_PATH)).map_err(|error| error.to_string())?;
    url.query_pairs_mut().append_pair("kind", identity.kind.as_str()).append_pair("name", &identity.name);
    let response = client
        .get(url)
        .timeout(IO_DEADLINE)
        .send()
        .await
        .map_err(|error| error.to_string())?
        .error_for_status()
        .map_err(|error| error.to_string())?;
    let mut body = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|error| error.to_string())?;
        if bytes.len().saturating_add(chunk.len()) > HEADER_LEN + FRAMING.limits.max_message {
            return Err("record response exceeds frame limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    match Frame::decode(&bytes).map_err(|error| error.to_string())? {
        Frame::Read { home, value, served_at } => {
            if home != identity.home {
                return Err("record response is from another home".into());
            }
            if value.as_ref().is_some_and(|value| value.home != identity.home || value.kind != identity.kind || value.name != identity.name)
            {
                return Err("record response is from another identity/home".into());
            }
            Ok(stream::ReadResult { value, remote: true, age_micros: now().since(served_at).max(0) })
        }
        _ => Err("home returned a non-read frame".into()),
    }
}

/// Connected homes are searched until one holds the record. A failed or missing
/// socket makes absence unknown, so an unsuccessful search reports unreachable.
pub(super) struct DecidedHomeReads {
    pub(super) service: Arc<Service>,
    pub(super) peers: Arc<std::sync::Mutex<std::collections::BTreeMap<String, Option<PathBuf>>>>,
    pub(super) clients: std::sync::Mutex<std::collections::BTreeMap<PathBuf, reqwest::Client>>,
    pub(super) clock: Arc<dyn flotilla_resources::Clock>,
}

#[async_trait::async_trait]
impl flotilla_engine_messages::ports::HomeReads for DecidedHomeReads {
    async fn find(&self, kind: KindCode, name: &str) -> Result<Option<stream::ReadResult>, String> {
        let peers = self.peers.lock().expect("decided peers").clone();
        self.clients.lock().expect("home clients").retain(|socket, _| peers.values().any(|live| live.as_ref() == Some(socket)));
        let mut unreachable = Vec::new();
        for (home, socket) in peers {
            let Some(socket) = socket else {
                unreachable.push(format!("{home}: no forwarded record socket"));
                continue;
            };
            let identity = flotilla_schema::Identity { kind, name: name.to_owned(), home: home.clone() };
            let clock = Arc::clone(&self.clock);
            let client = {
                let mut clients = self.clients.lock().expect("home clients");
                if !clients.contains_key(&socket) {
                    match http_client(&socket) {
                        Ok(client) => {
                            clients.insert(socket.clone(), client);
                        }
                        Err(error) => {
                            unreachable.push(format!("{home}: {error}"));
                            continue;
                        }
                    }
                }
                clients[&socket].clone()
            };
            match read_record(Arc::clone(&self.service), identity, &client, move || Timestamp::from_datetime(&clock.now())).await {
                Ok(read) if read.value.is_some() => return Ok(Some(read)),
                Ok(_) => {}
                Err(error) => unreachable.push(format!("{home}: {error}")),
            }
        }
        if !unreachable.is_empty() {
            return Err(format!("home unreachable: {}", unreachable.join("; ")));
        }
        Ok(None)
    }
}

/// One installed round: the homes its keepalive says its server holds, and what it installed.
#[derive(Debug, Default)]
pub(super) struct Round {
    homes: Vec<String>,
    received: stream::Received,
}

/// Counts a round into the replication load metrics: a failure, or what it installed.
fn count(metrics: &ReplicationLoadMetrics, result: &Result<Round, String>) {
    match result {
        Ok(round) => {
            if round.received.snapshot {
                metrics.snapshots.increment();
            }
            metrics.events_applied.add(round.received.applied);
        }
        Err(_) => metrics.stream_failures.increment(),
    }
}

/// The homes whose change streams this host has paused, for routing scenarios that prove a
/// decision does not depend on what a home writes after the pause reaching this host. A held
/// home's rounds are fetched but not installed, and its follower waits for the release before
/// asking again. A home's log replicates whole, since a follower's store keeps every home's
/// prefix, so a hold pauses the home's whole stream at a point rather than some of its kinds.
///
/// Production daemons never hold a home: the set stays empty, and each round costs one read of it.
#[derive(Clone)]
pub struct StreamHolds(Arc<tokio::sync::watch::Sender<BTreeSet<String>>>);

impl Default for StreamHolds {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::watch::Sender::new(BTreeSet::new())))
    }
}

impl StreamHolds {
    /// Nothing `home` commits after this returns is installed here until [`release`](Self::release).
    pub fn hold(&self, home: &str) {
        self.0.send_modify(|held| {
            held.insert(home.to_owned());
        });
    }

    pub fn release(&self, home: &str) {
        self.0.send_modify(|held| {
            held.remove(home);
        });
    }

    fn is_held(&self, home: &str) -> bool {
        self.0.borrow().contains(home)
    }

    async fn released(&self, home: &str) {
        let mut held = self.0.subscribe();
        // The sender lives in `self`, so the channel cannot close while this waits.
        let _ = held.wait_for(|held| !held.contains(home)).await;
    }
}

/// The stream query for one round of `home`'s log through `peer`: the peer's own log, or another
/// home's the peer passes on.
fn stream_query(peer: &str, home: &str, after: Option<u64>, session: Option<String>) -> flotilla_protocol::Command {
    use flotilla_protocol::{Command, CommandAction, NodeId};
    let home = (home != peer).then(|| home.to_owned());
    Command::builder().node_id(NodeId::new(peer)).action(CommandAction::QueryChangeStream { home, after, session }).build()
}

/// One round of `home`'s log through `peer`, which is `home` itself or a peer passing it on.
/// It selects the socket transport when available, otherwise command routing.
pub(super) async fn follow_round(
    service: Arc<Service>,
    peer: &str,
    home: &str,
    client: Option<&reqwest::Client>,
    router: &super::remote_commands::RemoteCommandRouter,
    holds: &StreamHolds,
) -> Result<Round, String> {
    match client {
        Some(client) => {
            use flotilla_protocol::CommandValue;
            let after = service
                .has_watermark(home)
                .then(|| service.watermark(home))
                .transpose()
                .map_err(|e| e.to_string())?
                .map(|mark| mark.home_seq);
            let command = stream_query(peer, home, after, None);
            let value = tokio::time::timeout(ROUTED_PULL_DEADLINE, router.dispatch_replication_query(command))
                .await
                .map_err(|_| "routed stream timed out")??;
            let CommandValue::ChangeStreamFrame { session, frame } = value else {
                return Err(format!("unexpected routed stream response: {value:?}"));
            };
            match follow_connection(Arc::clone(&service), home, peer != home, client, &session, &frame, holds).await {
                Ok(round) => Ok(round),
                Err(HttpRoundError::RouteUnavailable(error)) => {
                    tracing::debug!(%peer, %home, %error, "peer socket unavailable; using peer route for this round");
                    routed_round(service, peer, home, router, holds).await
                }
                Err(HttpRoundError::Failed(error)) => Err(error),
            }
        }
        None => routed_round(service, peer, home, router, holds).await,
    }
}

async fn routed_round(
    service: Arc<Service>,
    peer: &str,
    home: &str,
    router: &super::remote_commands::RemoteCommandRouter,
    holds: &StreamHolds,
) -> Result<Round, String> {
    use flotilla_protocol::CommandValue;
    let after =
        service.has_watermark(home).then(|| service.watermark(home)).transpose().map_err(|e| e.to_string())?.map(|mark| mark.home_seq);
    let mut session = None;
    let mut spool = tokio::fs::File::from_std(tempfile::tempfile().map_err(|e| e.to_string())?);
    loop {
        let command = stream_query(peer, home, after, session);
        let value = tokio::time::timeout(ROUTED_PULL_DEADLINE, router.dispatch_replication_query(command))
            .await
            .map_err(|_| "routed stream timed out")??;
        let CommandValue::ChangeStreamFrame { session: next, frame } = value else {
            return Err(format!("unexpected routed stream response: {value:?}"));
        };
        let end = matches!(Frame::decode(&frame).map_err(|e| e.to_string())?, Frame::Keepalive { .. });
        spool.write_all(&frame).await.map_err(|e| e.to_string())?;
        if end {
            break;
        }
        session = Some(next);
    }
    spool.flush().await.map_err(|e| e.to_string())?;
    install_spool(service, home, peer != home, spool.into_std().await, holds).await
}

/// Records a round of `home`'s log, followed directly or through `via`, in the host's fleet health.
fn report(
    daemon: &flotilla_core::in_process::InProcessDaemon,
    service: &Service,
    home: &str,
    via: Option<&flotilla_protocol::NodeId>,
    result: &Result<Round, String>,
) {
    use flotilla_projections::fleet::ChangeStreamUpdate;
    let watermark = service.watermark(home).expect("cached watermark").home_seq;
    let update = match result {
        Ok(_) => ChangeStreamUpdate::Healthy { watermark, at: daemon.clock().now() },
        Err(error) => ChangeStreamUpdate::Failure { watermark: Some(watermark), message: error.clone() },
    };
    daemon.report_change_stream(&flotilla_protocol::NodeId::new(home), via, update);
}

/// Every reachable home is followed over its socket or command route. Dropping the
/// returned task cancels this generation; failures retry from the last committed prefix.
pub(super) fn follow(
    daemon: Arc<flotilla_core::in_process::InProcessDaemon>,
    home: String,
    socket: Option<PathBuf>,
    router: super::remote_commands::RemoteCommandRouter,
    holds: StreamHolds,
    metrics: Arc<ReplicationLoadMetrics>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        use flotilla_projections::fleet::ChangeStreamUpdate;
        let service = daemon.decided_store();
        let peer = flotilla_protocol::NodeId::new(&home);
        daemon.report_change_stream(
            &peer,
            None,
            ChangeStreamUpdate::Progress(service.watermark(&home).expect("cached watermark").home_seq),
        );
        let client = match socket.as_deref().map(http_client).transpose() {
            Ok(client) => client,
            Err(error) => {
                daemon.report_change_stream(&peer, None, ChangeStreamUpdate::Failure { watermark: None, message: error.clone() });
                tracing::warn!(%home, %error, "home client unavailable");
                return;
            }
        };
        let mut failures: u32 = 0;
        // The other homes this peer passes on, each followed through it while its link lasts:
        // the set ends with this task.
        let own = service.home().to_owned();
        let mut relayed = std::collections::BTreeSet::new();
        let mut relays = tokio::task::JoinSet::new();
        loop {
            holds.released(&home).await;
            let result = follow_round(Arc::clone(&service), &home, &home, client.as_ref(), &router, &holds).await;
            count(&metrics, &result);
            report(&daemon, &service, &home, None, &result);
            // The home holds each round open until its log advances, so the next round starts at
            // once. A failed round is retried at once from the committed prefix; a home that fails
            // every round in a row is given up until its link reconnects, which starts a new
            // follower.
            match result {
                Ok(round) => {
                    failures = 0;
                    for other in round.homes {
                        if other != own && other != home && relayed.insert(other.clone()) {
                            relays.spawn(relay(
                                Arc::clone(&daemon),
                                Arc::clone(&service),
                                home.clone(),
                                other,
                                client.clone(),
                                router.clone(),
                                holds.clone(),
                                Arc::clone(&metrics),
                            ));
                        }
                    }
                }
                Err(error) => {
                    failures += 1;
                    if failures >= MAX_CONSECUTIVE_FAILURES {
                        tracing::warn!(%home, %error, failures, "decided stream keeps failing; following again when the link reconnects");
                        return;
                    }
                    tracing::debug!(%home, %error, "decided stream disconnected; resuming");
                }
            }
        }
    })
}

/// Follows `home`'s log through `peer`, which passes it on, until the peer's link ends (the
/// caller drops this task) or every round fails in a row. Applying another home's entries is
/// idempotent, so the same home followed through two peers converges.
#[allow(clippy::too_many_arguments)]
async fn relay(
    daemon: Arc<flotilla_core::in_process::InProcessDaemon>,
    service: Arc<Service>,
    peer: String,
    home: String,
    client: Option<reqwest::Client>,
    router: super::remote_commands::RemoteCommandRouter,
    holds: StreamHolds,
    metrics: Arc<ReplicationLoadMetrics>,
) {
    let mut failures: u32 = 0;
    let via = flotilla_protocol::NodeId::new(&peer);
    loop {
        holds.released(&home).await;
        let result = follow_round(Arc::clone(&service), &peer, &home, client.as_ref(), &router, &holds).await;
        count(&metrics, &result);
        report(&daemon, &service, &home, Some(&via), &result);
        match result {
            Ok(_) => failures = 0,
            Err(error) => {
                failures += 1;
                if failures >= MAX_CONSECUTIVE_FAILURES {
                    tracing::warn!(%peer, %home, %error, failures, "relayed stream keeps failing; following again when the link reconnects");
                    return;
                }
                tracing::debug!(%peer, %home, %error, "relayed stream disconnected; resuming");
            }
        }
    }
}

fn http_client(socket: &std::path::Path) -> Result<reqwest::Client, String> {
    rigging_tls::client_builder()
        .unix_socket(socket)
        .connect_timeout(IO_DEADLINE)
        .read_timeout(ROUTED_PULL_DEADLINE)
        .build()
        .map_err(|e| e.to_string())
}

#[derive(Debug)]
enum HttpRoundError {
    RouteUnavailable(reqwest::Error),
    Failed(String),
}

impl From<String> for HttpRoundError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

async fn follow_connection(
    service: Arc<Service>,
    home: &str,
    relayed: bool,
    client: &reqwest::Client,
    session: &str,
    first: &[u8],
    holds: &StreamHolds,
) -> Result<Round, HttpRoundError> {
    // The peer-issued session fixes the cursor; HTTP only continues that round.
    let target = format!("http://flotilla.local{}", stream::PATH);
    let mut spool = tokio::fs::File::from_std(tempfile::tempfile().map_err(|e| e.to_string())?);
    spool.write_all(first).await.map_err(|e| e.to_string())?;
    if matches!(Frame::decode(first).map_err(|e| e.to_string())?, Frame::Keepalive { .. }) {
        spool.flush().await.map_err(|e| e.to_string())?;
        return install_spool(service, home, relayed, spool.into_std().await, holds).await.map_err(Into::into);
    }
    let response = client
        .get(target)
        .header(SESSION_HEADER, session)
        .send()
        .await
        .map_err(
            |error| if error.is_connect() { HttpRoundError::RouteUnavailable(error) } else { HttpRoundError::Failed(error.to_string()) },
        )?
        .error_for_status()
        .map_err(|error| {
            if error.status() == Some(reqwest::StatusCode::NOT_FOUND) {
                HttpRoundError::RouteUnavailable(error)
            } else {
                HttpRoundError::Failed(error.to_string())
            }
        })?;
    // Stage a complete round on disk before acquiring the writer. This keeps frame memory
    // bounded and preserves atomic snapshot install without holding a lock over network waits.
    let mut body = response.bytes_stream();
    let mut pending = Vec::new();
    let mut expected = HEADER_LEN;
    let mut complete = false;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        let mut remaining = chunk.as_ref();
        while !remaining.is_empty() {
            if complete {
                return Err("frames after round keepalive".to_owned().into());
            }
            let take = (expected - pending.len()).min(remaining.len());
            pending.extend_from_slice(&remaining[..take]);
            remaining = &remaining[take..];
            if pending.len() == HEADER_LEN && expected == HEADER_LEN {
                let header: &[u8; HEADER_LEN] = pending.as_slice().try_into().map_err(|_| "invalid header length".to_owned())?;
                expected = HEADER_LEN + FRAMING.body_len(header).map_err(|e| e.to_string())?;
                if expected == HEADER_LEN {
                    return Err("empty CBOR frame".to_owned().into());
                }
            }
            if pending.len() == expected {
                let frame = Frame::decode(&pending).map_err(|e| e.to_string())?;
                if let Frame::Failure { message } = frame {
                    return Err(message.into());
                }
                complete = matches!(frame, Frame::Keepalive { .. });
                spool.write_all(&pending).await.map_err(|e| e.to_string())?;
                pending.clear();
                expected = HEADER_LEN;
            }
        }
    }
    if !pending.is_empty() || !complete {
        return Err("truncated home stream".to_owned().into());
    }
    spool.flush().await.map_err(|e| e.to_string())?;
    install_spool(service, home, relayed, spool.into_std().await, holds).await.map_err(Into::into)
}

/// Installs a staged round, `relayed` when a peer passed it on; the homes its keepalive says the
/// server holds. A held home's round is dropped: the spool was complete before the hold is read,
/// so nothing the home committed after the hold is installed.
async fn install_spool(
    service: Arc<Service>,
    home: &str,
    relayed: bool,
    mut spool: std::fs::File,
    holds: &StreamHolds,
) -> Result<Round, String> {
    if holds.is_held(home) {
        tracing::debug!(%home, "change stream held; dropping round");
        return Ok(Round::default());
    }
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Seek};
        spool.rewind().map_err(transport)?;
        let mut held = Vec::new();
        let received = flotilla_schema::reads::within(&flotilla_schema::reads::caller("replication follower"), || {
            service.with_store(|store| {
                let mut follower = if relayed { Follower::relayed(store) } else { Follower::new(store) };
                follower.receive(&home, |sink| loop {
                    let mut header = [0; HEADER_LEN];
                    spool.read_exact(&mut header).map_err(transport)?;
                    let length = FRAMING.body_len(&header).map_err(transport)?;
                    let mut frame = header.to_vec();
                    frame.resize(HEADER_LEN + length, 0);
                    spool.read_exact(&mut frame[HEADER_LEN..]).map_err(transport)?;
                    let end = match Frame::decode(&frame)? {
                        Frame::Keepalive { homes, .. } => {
                            held = homes;
                            true
                        }
                        _ => false,
                    };
                    sink(&frame)?;
                    if end {
                        return Ok(());
                    }
                })
            })
        })?;
        Ok::<_, StoreError>(Round { homes: held, received })
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flotilla_schema::KindRegistry;
    use flotilla_schema_sqlite::stream::Watermark;
    use flotilla_test_support::TestSocketDir;
    use tokio::io::AsyncReadExt;

    // The real Unix HTTP client talks to an in-process stand-in that enforces its method/path
    // and delivers deliberately fragmented ADR 0063 frames. No TCP listener or external daemon.
    #[tokio::test]
    async fn http_client_obeys_route_and_applies_fragmented_frames() {
        for (known, failed) in [(false, false), (true, false), (true, true)] {
            let dir = TestSocketDir::new();
            let socket = dir.socket_path("stream.sock");
            let listener = match tokio::net::UnixListener::bind(&socket) {
                Ok(listener) => listener,
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
                Err(error) => panic!("bind: {error}"),
            };
            let store_dir = tempfile::tempdir().expect("dir");
            let service = Arc::new(Service::open(&store_dir.path().join("store.sqlite"), "replica", KindRegistry::new()).expect("store"));
            if known {
                service
                    .with_store(|store| {
                        Follower::new(store).receive("home", |sink| {
                            sink(&Frame::Keepalive { home: "home".into(), watermark: Watermark::ZERO, homes: Vec::new() }.encode()?)
                        })
                    })
                    .expect("baseline");
            }
            // A persisted zero watermark proves an empty baseline after restart too.
            drop(service);
            let service = Arc::new(Service::open(&store_dir.path().join("store.sqlite"), "replica", KindRegistry::new()).expect("restart"));
            let peer = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).await.expect("request");
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).expect("UTF-8");
                assert_eq!(request.lines().next(), Some("GET /apis/flotilla.work/v1/change-stream HTTP/1.1"));
                assert!(request.contains("x-flotilla-change-stream-session: peer-session"));
                let frames = if failed {
                    vec![Frame::Failure { message: "home/rs/large: resource exceeds assembly limit".into() }]
                } else {
                    vec![
                        Frame::End { home: "home".into(), home_seq: 0 },
                        Frame::Keepalive {
                            home: "home".into(),
                            watermark: Watermark { home_seq: 0, applied_through: Timestamp(7) },
                            homes: Vec::new(),
                        },
                    ]
                };
                let bytes: Vec<u8> = frames.iter().flat_map(|frame| frame.encode().expect("encode")).collect();
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/vnd.flotilla.log+cbor\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",bytes.len()).as_bytes()).await.expect("headers");
                for chunk in bytes.chunks(3) {
                    socket.write_all(chunk).await.expect("chunk");
                    tokio::task::yield_now().await;
                }
            });
            let result = follow_connection(
                Arc::clone(&service),
                "home",
                false,
                &http_client(&socket).unwrap(),
                "peer-session",
                &Frame::Begin { home: "home".into(), home_seq: 0 }.encode().unwrap(),
                &StreamHolds::default(),
            )
            .await;
            if failed {
                assert!(
                    matches!(result, Err(HttpRoundError::Failed(ref message)) if message == "home/rs/large: resource exceeds assembly limit")
                );
            } else {
                result.expect("HTTP continuation");
            }
            peer.await.expect("stand-in");
            assert_eq!(
                service.with_store(|store| store.read()?.watermark("home")).expect("mark").applied_through,
                if failed { Timestamp::ZERO } else { Timestamp(7) }
            );
        }
    }

    // A peer pauses after Begin. Its incomplete download must not lock out gates, another
    // home's apply transaction, or this host's own serving. The old implementation held
    // with_store across this pause; the timeout would fail until the peer was released.
    #[tokio::test(start_paused = true)]
    async fn stalled_download_leaves_store_and_watermark_available() {
        let dir = TestSocketDir::new();
        let socket = dir.socket_path("stall.sock");
        let listener = match tokio::net::UnixListener::bind(&socket) {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("bind: {error}"),
        };
        let store_dir = tempfile::tempdir().expect("dir");
        let service = Arc::new(Service::open(&store_dir.path().join("store.sqlite"), "replica", KindRegistry::new()).expect("store"));
        let (sent, first) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).await.expect("request");
                request.push(byte[0]);
            }
            let rest: Vec<u8> = [
                Frame::End { home: "home".into(), home_seq: 0 },
                Frame::Keepalive {
                    home: "home".into(),
                    watermark: Watermark { home_seq: 0, applied_through: Timestamp(7) },
                    homes: Vec::new(),
                },
            ]
            .iter()
            .flat_map(|frame| frame.encode().expect("frame"))
            .collect();
            socket
                .write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", rest.len()).as_bytes())
                .await
                .expect("headers");
            sent.send(()).expect("sent");
            wait.await.expect("release");
            socket.write_all(&rest).await.expect("rest");
        });
        let target = Arc::clone(&service);
        let follow = tokio::spawn(async move {
            follow_connection(
                target,
                "home",
                false,
                &http_client(&socket).unwrap(),
                "peer-session",
                &Frame::Begin { home: "home".into(), home_seq: 0 }.encode().unwrap(),
                &StreamHolds::default(),
            )
            .await
        });
        first.await.expect("first frame sent");
        // Let the client consume Begin and block on the deliberately withheld next frame.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let other = Arc::clone(&service);
        let concurrent = tokio::task::spawn_blocking(move || {
            assert_eq!(other.watermark("home")?, Watermark::ZERO);
            other.with_store(|store| {
                Follower::new(store).receive("other", |sink| {
                    sink(
                        &Frame::Keepalive {
                            home: "other".into(),
                            watermark: Watermark { home_seq: 0, applied_through: Timestamp(3) },
                            homes: Vec::new(),
                        }
                        .encode()?,
                    )
                })
            })?;
            other.serve(Some(0), Timestamp(4), |_| Ok(()))?;
            Ok::<_, StoreError>(())
        });
        let progress = tokio::time::timeout(Duration::from_secs(2), concurrent).await;
        release.send(()).expect("release peer");
        peer.await.expect("peer");
        follow.await.expect("follow task").expect("complete round");
        progress.expect("network wait must not hold writer").expect("concurrent task").expect("local operations");
        assert_eq!(service.watermark("home").expect("mark").applied_through, Timestamp(7));
        assert_eq!(service.watermark("other").expect("other mark").applied_through, Timestamp(3));
    }

    // A routed miss is exactly one encoded point query to the home. Even an absent result
    // retains remote provenance and the age of the home time that served it.
    #[tokio::test]
    async fn routed_record_miss_uses_one_home_query_with_age() {
        for exists in [false, true] {
            let dir = TestSocketDir::new();
            let socket = dir.socket_path("read.sock");
            let listener = match tokio::net::UnixListener::bind(&socket) {
                Ok(listener) => listener,
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
                Err(error) => panic!("bind: {error}"),
            };
            let store_dir = tempfile::tempdir().expect("dir");

            let mut kinds = KindRegistry::new();
            kinds
                .register_table_set(flotilla_schema::TableSet {
                    mode: flotilla_schema::SchemaMode::Stored,
                    kind: "TestRecord".into(),
                    code: KindCode::new("ms"),
                    indexes: vec![],
                    edges: vec![],
                    edge_names: vec![],
                    tables: vec![flotilla_schema::Table {
                        name: "test_record".into(),
                        role: flotilla_schema::TableRole::Root,
                        parent: None,
                        field: String::new(),
                        key: vec![],
                        own_key: 0,
                        columns: vec![],
                        guards: vec![],
                        enums: vec![],
                        generated: vec![],
                        fields: vec![],
                        field_aliases: vec![],
                        subject: None,
                        described: vec![],
                        aliases: vec![],
                        retired: vec![],
                    }],
                })
                .expect("test descriptor");
            let service = Arc::new(Service::open(&store_dir.path().join("registered.sqlite"), "replica", kinds).expect("registered store"));
            let value = exists.then(|| flotilla_schema_sqlite::Snapshot {
                kind: KindCode::new("ms"),
                name: "a&b".into(),
                home: "home".into(),
                version: 1,
                rows: flotilla_schema::Rows {
                    tables: vec![vec![flotilla_schema::Row { key: vec![], values: vec![] }]],
                    ..Default::default()
                },
                cause: None,
                created_at: None,
                entries: Vec::new(),
            });
            let remote = value.clone();
            let peer = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).await.expect("request");
                    request.push(byte[0]);
                }
                assert_eq!(
                    String::from_utf8(request).expect("UTF-8").lines().next(),
                    Some("GET /apis/flotilla.work/v1/record?kind=ms&name=a%26b HTTP/1.1")
                );
                let bytes = Frame::Read { home: "home".into(), value: remote, served_at: Timestamp(9) }.encode().expect("frame");
                socket
                    .write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len()).as_bytes())
                    .await
                    .expect("headers");
                socket.write_all(&bytes).await.expect("body");
            });
            let identity = flotilla_schema::Identity { kind: KindCode::new("ms"), name: "a&b".into(), home: "home".into() };
            let result = read_record(Arc::clone(&service), identity.clone(), &http_client(&socket).unwrap(), || Timestamp(12))
                .await
                .expect("routed read");
            peer.await.expect("strict stand-in");
            assert!(result.remote);
            assert_eq!(result.age_micros, 3);
            assert_eq!(result.value, value);
            if let Some(value) = value {
                service
                    .with_store(|store| {
                        let mut write = store.write()?;
                        write.restore(&value)?;
                        write.commit()
                    })
                    .expect("seed local replica");
                // The listener is gone: a local hit must not attempt a home query.
                let local =
                    read_record(Arc::clone(&service), identity, &http_client(&socket).unwrap(), || Timestamp(15)).await.expect("local hit");
                assert!(!local.remote);
                assert_eq!(local.age_micros, 0);
                assert_eq!(local.value, Some(value));
            }
        }
    }
}
