//! Replication over each home's HTTP front door (ADR 0064 stream). The router serves this home's
//! rounds and point reads to another host's flotillad; [`Replication`] follows every other home
//! through the local endpoint of its front door, as this host's Tender binds it, and reads a
//! record missing here there.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use bytes::Bytes;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_engine_store::{
    store::StoreError,
    stream::{self, Follower, Frame, Service, FRAMING, HEADER_LEN},
};
use flotilla_protocol::{versions::Interface, NodeId};
use flotilla_provisioning::engine::controller::DoorChanges;
use flotilla_schema::{
    reads::{carry, operation},
    Code, KindCode, Timestamp,
};
use flotilla_store::load_metrics::ReplicationLoadMetrics;
use http_body_util::BodyExt;
use tokio::io::AsyncWriteExt;
use tokio_util::task::AbortOnDropHandle;
use tracing::{debug, info, warn, Instrument};

use super::people::{keep_same, OtherHome};

/// The wait before asking a door again after its first failed round in a row; each further one
/// doubles it, up to [`MAX_BACKOFF`].
const FIRST_BACKOFF: Duration = Duration::from_secs(1);
/// The longest a follower waits before asking a home's door again, whatever the home asked for.
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// How long a request waits for the door to answer.
pub(super) const IO_DEADLINE: Duration = Duration::from_secs(15);
// The producer holds a quiet round for ten seconds and waits fifteen for each frame to be taken.
// Allow another five seconds for the frame to cross, so its specific failure reaches the follower.
const FRAME_DEADLINE: Duration = Duration::from_secs(20);

fn transport(error: impl std::fmt::Display) -> StoreError {
    StoreError::Stream(error.to_string())
}

pub(super) const CONTENT_TYPE: &str = "application/vnd.flotilla.log+cbor";

/// The response header in which a home that serves a round of its log names its daemon's run, which
/// each start of flotillad makes anew.
pub(super) const RUN_HEADER: &str = "flotilla-run";

/// The body of one round of this home's log: the producer's frames as they come.
pub(super) fn body(
    round: tokio::sync::mpsc::Receiver<Vec<u8>>,
) -> impl futures::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    futures::stream::unfold(round, |mut round| async move { round.recv().await.map(|frame| (Ok(Bytes::from(frame)), round)) })
}

/// One encoded point read, as the record route's body.
pub(super) async fn query_record(service: Arc<Service>, kind: &str, name: &str, now: Timestamp) -> Result<Vec<u8>, String> {
    let kind = KindCode(Code::parse(kind).map_err(|e| e.to_string())?);
    let name = name.to_owned();
    tokio::task::spawn_blocking(carry(move || service.query(kind, &name, now))).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

/// Why a request at a front door failed, and how long the home asked to be left before the next.
#[derive(Debug)]
pub(super) struct Unanswered {
    pub(super) message: String,
    pub(super) retry_after: Option<Duration>,
}

impl From<String> for Unanswered {
    fn from(message: String) -> Self {
        Self { message, retry_after: None }
    }
}

impl From<&str> for Unanswered {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// A GET of `target` at the front door whose local endpoint is `door`, stating this host's
/// `fleet`, once its head is answered with success; a refusal is the door's message, with the wait
/// it asks for.
async fn get(door: &Path, target: &str, fleet: Option<&str>) -> Result<hyper::Response<hyper::body::Incoming>, Unanswered> {
    let request = async {
        let stream = flotilla_transport::traffic::connect_unix(door).await.map_err(|error| format!("its front door: {error}"))?;
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.map_err(|error| error.to_string())?;
        tokio::spawn(connection.instrument(operation("front door call")));
        let mut request = hyper::Request::get(target)
            .header(hyper::header::HOST, "flotilla.local")
            .header(flotilla_protocol::versions::HEADER, Interface::Hosts.range().to_string());
        if let Some(fleet) = fleet {
            request = request.header(flotilla_protocol::result_set::FLEET_HEADER, fleet);
        }
        let request = request.body(http_body_util::Empty::<Bytes>::new()).map_err(|error| error.to_string())?;
        sender.send_request(request).await.map_err(|error| error.to_string())
    };
    let response = tokio::time::timeout(IO_DEADLINE, request).await.map_err(|_| "its front door did not answer".to_owned())??;
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let retry_after = response
        .headers()
        .get(hyper::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .map(Duration::from_secs);
    let body = tokio::time::timeout(IO_DEADLINE, response.into_body().collect()).await;
    let message = body
        .ok()
        .and_then(Result::ok)
        .and_then(|body| serde_json::from_slice::<serde_json::Value>(&body.to_bytes()).ok())
        .and_then(|body| body.get("message").and_then(serde_json::Value::as_str).map(str::to_owned))
        .unwrap_or_default();
    Err(Unanswered { message: format!("its front door answered {status}: {message}"), retry_after })
}

/// The next chunk of a response body, or why there is none.
async fn chunk(body: &mut hyper::body::Incoming) -> Result<Option<Bytes>, String> {
    loop {
        let frame = tokio::time::timeout(FRAME_DEADLINE, body.frame()).await.map_err(|_| "its front door stopped sending".to_owned())?;
        match frame {
            None => return Ok(None),
            Some(Err(error)) => return Err(error.to_string()),
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    return Ok(Some(data));
                }
            }
        }
    }
}

/// Surface point read: one local lookup, then one query at the home's front door, through `door`,
/// when absent. Gate callers use the service's local watermark and never call this API.
pub async fn read_record(
    service: Arc<Service>,
    identity: flotilla_schema::Identity,
    door: &Path,
    fleet: Option<&str>,
    now: impl Fn() -> Timestamp,
) -> Result<stream::ReadResult, String> {
    let lookup = identity.clone();
    let local = tokio::task::spawn_blocking(carry(move || {
        service.with_reader(|store| {
            let mut read = store.read()?;
            read.resolve(lookup.kind, &lookup.name, &lookup.home)?.map(|id| read.load_snapshot(id)).transpose().map(Option::flatten)
        })
    }))
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    if let Some(value) = local {
        return Ok(stream::ReadResult { value: Some(value), remote: false, age_micros: 0 });
    }
    let target = format!(
        "{}?{}",
        stream::RECORD_PATH,
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("kind", identity.kind.as_str())
            .append_pair("name", &identity.name)
            .finish()
    );
    // The home may answer through another process (Tender): its answer is the runtime's own work.
    let _busy = rigging_process::busy::busy();
    let mut body = get(door, &target, fleet).await.map_err(|unanswered| unanswered.message)?.into_body();
    let mut bytes = Vec::new();
    while let Some(chunk) = chunk(&mut body).await? {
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

/// The homes followed, each through its front door, and the task following it.
type Followed = BTreeMap<String, Following>;

struct Following {
    door: PathBuf,
    // Dropping them stops following.
    _task: AbortOnDropHandle<()>,
    _people: AbortOnDropHandle<()>,
}

/// Followed homes are searched until one holds the record. A failed read makes absence unknown,
/// so an unsuccessful search reports unreachable.
struct DoorReads {
    service: Arc<Service>,
    followed: Weak<Mutex<Followed>>,
    clock: Arc<dyn flotilla_resources::Clock>,
    /// This host's fleet, which each read states.
    fleet: Option<String>,
}

#[async_trait::async_trait]
impl flotilla_engine_messages::ports::HomeReads for DoorReads {
    async fn find(&self, kind: KindCode, name: &str) -> Result<Option<stream::ReadResult>, String> {
        let doors: Vec<(String, PathBuf)> = match self.followed.upgrade() {
            Some(followed) => followed.lock().expect("followed homes").iter().map(|(home, f)| (home.clone(), f.door.clone())).collect(),
            None => Vec::new(),
        };
        let mut unreachable = Vec::new();
        for (home, door) in doors {
            let identity = flotilla_schema::Identity { kind, name: name.to_owned(), home: home.clone() };
            let clock = Arc::clone(&self.clock);
            match read_record(Arc::clone(&self.service), identity, &door, self.fleet.as_deref(), move || {
                Timestamp::from_datetime(&clock.now())
            })
            .await
            {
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

    fn followed(&self) -> BTreeSet<String> {
        self.followed.upgrade().map(|followed| followed.lock().expect("followed homes").keys().cloned().collect()).unwrap_or_default()
    }
}

/// This host's following of every other home's log through the home's front door. Which homes,
/// and where their doors are, is told from outside: from the Bindings this account's Tender holds.
pub struct Replication {
    daemon: Arc<InProcessDaemon>,
    holds: StreamHolds,
    metrics: Arc<ReplicationLoadMetrics>,
    followed: Arc<Mutex<Followed>>,
}

impl Replication {
    /// Following nothing yet; a record missing here is read at the homes it comes to follow.
    pub fn new(daemon: Arc<InProcessDaemon>, holds: StreamHolds, metrics: Arc<ReplicationLoadMetrics>) -> Self {
        let followed = Arc::new(Mutex::new(Followed::new()));
        let reads = DoorReads {
            service: daemon.decided_store(),
            followed: Arc::downgrade(&followed),
            clock: daemon.clock_for_scenarios(),
            fleet: daemon.fleet_name().map(str::to_owned),
        };
        if let Err(error) = daemon.message_primitives().install_home_reads(Arc::new(reads)) {
            debug!(%error, "engine home reads already installed");
        }
        Self { daemon, holds, metrics, followed }
    }

    /// Follows `home` through the front door whose local endpoint is `door`, unless it is followed
    /// there already. The home is linked while it is followed. `doors` is told of the home when a run
    /// of its daemon first answers there: a restart that Tender does not see leaves the door's
    /// Binding as it was, and a call the earlier run left unanswered waits on nothing else.
    pub async fn follow(&self, home: &str, door: PathBuf, doors: &DoorChanges) {
        if home == self.daemon.node_id().as_str() {
            return;
        }
        {
            let mut followed = self.followed.lock().expect("followed homes");
            if followed.get(home).is_some_and(|following| following.door == door) {
                return;
            }
            info!(%home, door = %door.display(), "following a home through its front door");
            let anew = Arc::new(tokio::sync::Notify::new());
            let following = follow(
                Arc::clone(&self.daemon),
                home.to_owned(),
                door.clone(),
                self.holds.clone(),
                Arc::clone(&self.metrics),
                doors.clone(),
                Arc::clone(&anew),
            );
            let task = tokio::spawn(following.instrument(operation("replication follower")));
            let other = OtherHome { home: home.to_owned(), door: door.clone(), fleet: self.daemon.fleet_name().map(str::to_owned) };
            let people = keep_same(Arc::clone(self.daemon.fleet_people()), other, anew);
            let people = tokio::spawn(people.instrument(operation("people follower")));
            let following = Following { door, _task: AbortOnDropHandle::new(task), _people: AbortOnDropHandle::new(people) };
            followed.insert(home.to_owned(), following);
        }
        self.daemon.set_home_linked(&NodeId::new(home), true).await;
    }

    /// Stops following `home`: its front door is withdrawn or unreachable.
    pub async fn unfollow(&self, home: &str) {
        let removed = self.followed.lock().expect("followed homes").remove(home).is_some();
        if removed {
            info!(%home, "stopped following a home: its front door is gone");
            self.daemon.set_home_linked(&NodeId::new(home), false).await;
        }
    }

    /// The homes followed.
    pub fn followed(&self) -> BTreeSet<String> {
        self.followed.lock().expect("followed homes").keys().cloned().collect()
    }
}

/// What one installed round installed.
#[derive(Debug, Default)]
pub(super) struct Round {
    received: stream::Received,
}

/// Counts a round into the replication load metrics: a failure, or what it installed.
fn count(metrics: &ReplicationLoadMetrics, result: &Result<Round, Unanswered>) {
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

/// Records a round of `home`'s log in the host's fleet health: a failed one says why, and when its
/// door is asked again.
fn report(daemon: &InProcessDaemon, service: &Service, home: &str, result: &Result<Round, Unanswered>, wait: Duration) {
    use flotilla_projections::fleet::ChangeStreamUpdate;
    let watermark = service.watermark(home).expect("cached watermark").home_seq;
    let update = match result {
        Ok(_) => ChangeStreamUpdate::Healthy { watermark, at: daemon.clock().now() },
        Err(error) => ChangeStreamUpdate::Failure {
            watermark: Some(watermark),
            message: format!("{}; asking its front door again in {}s", error.message, wait.as_secs()),
        },
    };
    daemon.report_change_stream(&NodeId::new(home), update);
}

/// The wait before asking a door again after `failures` failed rounds in a row, or as long as the
/// home asked, within [`MAX_BACKOFF`] either way.
pub(super) fn backoff(failures: u32, retry_after: Option<Duration>) -> Duration {
    retry_after.unwrap_or_else(|| FIRST_BACKOFF.saturating_mul(1_u32 << failures.saturating_sub(1).min(5))).min(MAX_BACKOFF)
}

/// Follows `home` through `door` until the task is dropped, which happens once Tender holds no
/// available Binding of the door. After a round succeeds the next starts at once from the last
/// committed prefix, since the home holds a round open until its log advances. After a failure,
/// the door is asked again after a backoff, because a door that stays published may have an
/// unhealthy home behind it. `doors` is told as each run of the home's daemon first answers, whether
/// or not the round it opens can then be installed; the daemon is told that the home answers once a
/// round of that run is installed, and with it what the home says of its build, and once a round
/// succeeds after failures.
async fn follow(
    daemon: Arc<InProcessDaemon>,
    home: String,
    door: PathBuf,
    holds: StreamHolds,
    metrics: Arc<ReplicationLoadMetrics>,
    doors: DoorChanges,
    answers_anew: Arc<tokio::sync::Notify>,
) {
    use flotilla_projections::fleet::ChangeStreamUpdate;
    let service = daemon.decided_store();
    let node = NodeId::new(&home);
    daemon.report_change_stream(&node, ChangeStreamUpdate::Progress(service.watermark(&home).expect("cached watermark").home_seq));
    let mut failures: u32 = 0;
    let mut answering = None;
    let mut anew = true;
    loop {
        holds.released(&home).await;
        let result = match open(&service, &home, &door, daemon.fleet_name()).await {
            Ok(opened) => {
                let run = opened.headers().get(RUN_HEADER).cloned();
                if run != answering {
                    answering = run;
                    anew = true;
                    doors.changed(&home);
                    answers_anew.notify_one();
                }
                receive(Arc::clone(&service), &home, opened, &holds).await
            }
            Err(unanswered) => Err(unanswered),
        };
        count(&metrics, &result);
        let wait = match &result {
            Ok(_) => Duration::ZERO,
            Err(error) => backoff(failures.saturating_add(1), error.retry_after),
        };
        report(&daemon, &service, &home, &result, wait);
        match result {
            Ok(_) => {
                if failures > 0 {
                    info!(%home, failures, "change stream resumed");
                }
                if anew || failures > 0 {
                    daemon.home_answers(&node, anew);
                }
                anew = false;
                failures = 0;
            }
            Err(error) => {
                failures = failures.saturating_add(1);
                warn!(%home, error = %error.message, failures, wait_secs = wait.as_secs(), "change stream round failed; asking its front door again");
                tokio::time::sleep(wait).await;
            }
        }
    }
}

/// One round of `home`'s log through its front door at `door`, staged on disk and installed.
#[cfg(test)]
pub(super) async fn round(
    service: Arc<Service>,
    home: &str,
    door: &Path,
    holds: &StreamHolds,
    fleet: Option<&str>,
) -> Result<Round, Unanswered> {
    let opened = open(&service, home, door, fleet).await?;
    receive(service, home, opened, holds).await
}

/// Asks `home`, through its front door at `door`, for a round of its log from the last committed
/// prefix: the answer's head, its frames still to come.
async fn open(
    service: &Service,
    home: &str,
    door: &Path,
    fleet: Option<&str>,
) -> Result<hyper::Response<hyper::body::Incoming>, Unanswered> {
    let after =
        service.has_watermark(home).then(|| service.watermark(home)).transpose().map_err(|e| e.to_string())?.map(|mark| mark.home_seq);
    let target = match after {
        Some(after) => format!("{}?after={after}", stream::PATH),
        None => stream::PATH.to_owned(),
    };
    // The home may answer through another process (Tender): its answer is the runtime's own work.
    let _busy = rigging_process::busy::busy();
    get(door, &target, fleet).await
}

/// Takes the round of `home`'s log that `response` opened, staged on disk and installed.
async fn receive(
    service: Arc<Service>,
    home: &str,
    response: hyper::Response<hyper::body::Incoming>,
    holds: &StreamHolds,
) -> Result<Round, Unanswered> {
    // Stage a complete round on disk before acquiring the writer. This keeps frame memory
    // bounded and preserves atomic snapshot install without holding a lock over network waits.
    let mut spool = tokio::fs::File::from_std(tempfile::tempfile().map_err(|e| e.to_string())?);
    let mut body = response.into_body();
    let mut pending = Vec::new();
    let mut expected = HEADER_LEN;
    let mut complete = false;
    // A tail round waits on the home's log before its first frame; the rest follows at once.
    let mut busy = None;
    while let Some(chunk) = chunk(&mut body).await? {
        busy.get_or_insert_with(rigging_process::busy::busy);
        let mut remaining = chunk.as_ref();
        while !remaining.is_empty() {
            if complete {
                return Err("frames after round keepalive".into());
            }
            let take = (expected - pending.len()).min(remaining.len());
            pending.extend_from_slice(&remaining[..take]);
            remaining = &remaining[take..];
            if pending.len() == HEADER_LEN && expected == HEADER_LEN {
                let header: &[u8; HEADER_LEN] = pending.as_slice().try_into().map_err(|_| "invalid header length".to_owned())?;
                expected = HEADER_LEN + FRAMING.body_len(header).map_err(|e| e.to_string())?;
                if expected == HEADER_LEN {
                    return Err("empty CBOR frame".into());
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
    drop(busy);
    if !pending.is_empty() || !complete {
        return Err("truncated home stream".into());
    }
    spool.flush().await.map_err(|e| e.to_string())?;
    install_spool(service, home, spool.into_std().await, holds).await.map_err(Unanswered::from)
}

/// Installs a staged round. A held home's round is dropped: the spool was complete before the
/// hold is read, so nothing the home committed after the hold is installed.
async fn install_spool(service: Arc<Service>, home: &str, mut spool: std::fs::File, holds: &StreamHolds) -> Result<Round, String> {
    if holds.is_held(home) {
        debug!(%home, "change stream held; dropping round");
        return Ok(Round::default());
    }
    let home = home.to_owned();
    tokio::task::spawn_blocking(carry(move || {
        use std::io::{Read, Seek};
        spool.rewind().map_err(transport)?;
        let received = flotilla_schema::reads::within(&flotilla_schema::reads::caller("replication follower"), || {
            service.with_store(|store| {
                Follower::new(store).receive(&home, |sink| loop {
                    let mut header = [0; HEADER_LEN];
                    spool.read_exact(&mut header).map_err(transport)?;
                    let length = FRAMING.body_len(&header).map_err(transport)?;
                    let mut frame = header.to_vec();
                    frame.resize(HEADER_LEN + length, 0);
                    spool.read_exact(&mut frame[HEADER_LEN..]).map_err(transport)?;
                    let end = matches!(Frame::decode(&frame)?, Frame::Keepalive { .. });
                    sink(&frame)?;
                    if end {
                        return Ok(());
                    }
                })
            })
        })?;
        // Replication writes the home's view: a reader after the round reads what it brought.
        flotilla_engine_store::views::Views::of(&service.store())?.bring_up(&home)?;
        Ok::<_, StoreError>(Round { received })
    }))
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}
