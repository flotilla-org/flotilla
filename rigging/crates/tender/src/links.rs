//! Links between instances, and the routes learned over them.
//!
//! A link is one authenticated stream between two instances, held open as its
//! control stream. Once up it is symmetric: either end opens streams to the
//! other over it, whoever dialed. The dialer opens them through its own
//! [`Dial`]; the end that accepted asks the dialer for one with
//! [`Frame::Open`], and the dialer opens a fresh stream to it and hands it over
//! ([`crate::ssh`]'s `Adopt`), then serves it as it serves its own listener.
//! Every stream still authenticates end to end, so a link only carries bytes.
//! A stream opened over a link ends with it, as an SSH session's channels end
//! with the session.
//!
//! Each end tells the other, in [`Frame::Routes`], every instance it reaches
//! and by which path. A route is a live link to an instance, or a neighbour's
//! path to it through one; nothing else is a route, and an instance with none
//! is unavailable. Routes through a link go when it closes, or when its far
//! end stops listing them.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    task::{Context, Poll},
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tender_protocol::{MAX_RELAY_HOPS, OPEN_TIMEOUT, Request, Response};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf, ReadHalf, WriteHalf, split},
    select, spawn,
    sync::{mpsc, oneshot, watch},
    task::AbortHandle,
    time::timeout,
};

use crate::{
    ByteStream, Dial, Error, Fingerprint, Route, Router,
    api::RouteStatus,
    protection::{Carried, Protection},
    ssh::{Identity, client_handshake, read_control, write_control},
};

/// The longest path a route may take, counting its last hop: a relayed
/// stream crosses at most this many instances after the caller.
const MAX_PATH: usize = MAX_RELAY_HOPS as usize;

/// One instance the sender reaches: `path` is the hops after the sender, the
/// last of them `instance` itself.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reach {
    instance: Fingerprint,
    path: Vec<Fingerprint>,
}

/// What each end of a link writes on its control stream.
#[derive(Serialize, Deserialize)]
pub(crate) enum Frame {
    /// Every instance the sender reaches, other than itself and the receiver.
    /// It replaces the sender's previous table: leaving one out withdraws it.
    Routes(Vec<Reach>),
    /// From the end that accepted the link: open a stream to me, and hand it
    /// over as `Adopt` with this token.
    Open(u64),
    /// From the dialer: the stream asked for with this token could not be
    /// opened, so the end that asked fails now rather than at its deadline.
    Refused(u64),
}

/// This instance's live links and the routes learned over them. Clones share
/// them.
#[derive(Clone)]
pub struct Links {
    shared: Arc<Shared>,
}

struct Shared {
    own: Fingerprint,
    identity: Identity,
    table: Mutex<Table>,
    changes: watch::Sender<()>,
    /// Streams this instance serves as if its own listener accepted them: the
    /// ones it opens back to an end that asked for one.
    serve: mpsc::UnboundedSender<Arrival>,
}

/// A stream to serve.
pub(crate) struct Arrival {
    pub(crate) stream: ByteStream,
    /// What carried it, where this instance saw that.
    pub(crate) carried: Option<Carried>,
    /// The key at the far end of the encrypted connection it came in, if one
    /// did: only that key may ask for anything on it.
    pub(crate) encrypted_with: Option<Fingerprint>,
}

impl Arrival {
    pub(crate) fn new(stream: ByteStream, carried: Option<Carried>) -> Self {
        Self { stream, carried, encrypted_with: None }
    }
}

/// Held only for bookkeeping: whatever runs under it, including an
/// [`Entry`]'s drop, must not block or await. Frames go out through channels
/// whose sends return at once.
#[derive(Default)]
struct Table {
    next_link: u64,
    next_token: u64,
    links: BTreeMap<u64, Entry>,
    /// Each reachable instance's paths, one per next hop, the primary first.
    /// A path starts at the next hop and ends at the instance.
    routes: BTreeMap<Fingerprint, Vec<Vec<Fingerprint>>>,
    /// What carries the streams this instance opens to each neighbour.
    carried: BTreeMap<Fingerprint, Carried>,
}

impl Table {
    /// The link a stream to `peer` opens over: one this end dialed, if any.
    fn outbound(&self, peer: &Fingerprint) -> Option<(&Entry, &Arc<dyn Dial>)> {
        self.links.values().filter(|entry| &entry.peer == peer).find_map(|entry| Some((entry, entry.dial.as_ref()?)))
    }

    /// What carries a stream opened to `peer` now: the link this end dialed, or
    /// else the first it accepted, which is the one that [`Links`] asks.
    fn carries(&self, peer: &Fingerprint) -> Option<Carried> {
        match self.outbound(peer) {
            Some((_, dial)) => dial.carried(),
            None => self.links.values().find(|entry| &entry.peer == peer)?.arrived.clone(),
        }
    }
}

struct Entry {
    peer: Fingerprint,
    /// How this end opens streams to the peer: present when it dialed the link.
    dial: Option<Arc<dyn Dial>>,
    /// What carried it here, where this instance saw that of one it accepted.
    arrived: Option<Carried>,
    /// The table to tell the peer. Only the latest is written, however many
    /// changes a slow peer has not yet read.
    advertised: watch::Sender<Option<Vec<Reach>>>,
    /// `Open` and `Refused` frames, one per stream asked for.
    requests: mpsc::UnboundedSender<Frame>,
    /// The peer's latest table: each instance it reaches, with its path.
    learned: BTreeMap<Fingerprint, Vec<Fingerprint>>,
    /// Streams asked of the dialer and not yet handed over.
    pending: BTreeMap<u64, oneshot::Sender<ByteStream>>,
    ended: watch::Sender<bool>,
    tasks: Vec<AbortHandle>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
        self.ended.send_replace(true);
    }
}

/// A link this instance dialed. Dropping it closes the link.
pub struct Link {
    links: Weak<Shared>,
    id: u64,
    ended: watch::Receiver<bool>,
}

impl Link {
    /// Waits until the link closes, from either end.
    pub async fn closed(&mut self) {
        let _ = self.ended.wait_for(|ended| *ended).await;
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Some(shared) = self.links.upgrade() {
            Links { shared }.remove(self.id);
        }
    }
}

impl Links {
    pub(crate) fn new(identity: Identity, serve: mpsc::UnboundedSender<Arrival>) -> Self {
        Self {
            shared: Arc::new(Shared {
                own: identity.fingerprint(),
                identity,
                table: Mutex::new(Table::default()),
                changes: watch::channel(()).0,
                serve,
            }),
        }
    }

    /// Dial `peer` and hold a link to it until the [`Link`] is dropped or
    /// either end closes it. The far end admits only an instance it lets
    /// connect, as a relay admits its upstream.
    pub async fn connect(&self, dial: Arc<dyn Dial>, peer: &Fingerprint) -> Result<Link, Error> {
        let stream = timeout(OPEN_TIMEOUT, async {
            let mut stream = dial.dial(peer).await.map_err(|_| Error::Unavailable)?;
            client_handshake(&mut stream, &self.shared.identity, peer).await?;
            write_control(&mut stream, &Request::Link).await.map_err(|_| Error::Unavailable)?;
            match read_control(&mut stream).await.map_err(|_| Error::Unavailable)? {
                Response::Open => Ok(stream),
                Response::Error(error) => Err(error),
                _ => Err(Error::Unavailable),
            }
        })
        .await
        .map_err(|_| Error::Deadline)??;
        let id = self.register(peer.clone(), Some(dial), None, stream);
        // Subscribed after `register` releases the lock, so the link's tasks
        // may already have closed it and removed its entry: a link that
        // closed as soon as it opened reads as already ended.
        let ended = self.shared.table.lock().expect("links lock").links.get(&id).map(|entry| entry.ended.subscribe());
        let ended = ended.unwrap_or_else(|| watch::channel(true).1);
        Ok(Link { links: Arc::downgrade(&self.shared), id, ended })
    }

    /// Hold a link `peer` dialed, which the server has authenticated and admitted.
    pub(crate) fn accept(&self, peer: Fingerprint, stream: ByteStream, arrived: Option<Carried>) {
        self.register(peer, None, arrived, stream);
    }

    /// The stream an end asked for with `token`, which the link's dialer,
    /// `caller`, has just opened. One asked for over an encrypted link must
    /// come encrypted too.
    pub(crate) fn adopt(&self, caller: &Fingerprint, token: u64, carried: Option<&Carried>) -> Option<oneshot::Sender<ByteStream>> {
        let encrypted = |carried: Option<&Carried>| carried.is_some_and(|carried| carried.end_to_end);
        let mut table = self.shared.table.lock().expect("links lock");
        let theirs = table.links.values_mut().filter(|entry| &entry.peer == caller);
        let mut alike = theirs.filter(|entry| encrypted(carried) || !encrypted(entry.arrived.as_ref()));
        alike.find_map(|entry| entry.pending.remove(&token))
    }

    /// How this instance reaches `host`: directly, or through the next hop of
    /// its primary route. `None` while no live link leads there.
    pub fn route(&self, host: &Fingerprint) -> Option<Route> {
        let table = self.shared.table.lock().expect("links lock");
        let next = table.routes.get(host)?.first()?.first()?.clone();
        Some(Route { instance: host.clone(), via: (&next != host).then_some(next) })
    }

    /// Every reachable instance with its next hop and fallbacks.
    pub fn routes(&self) -> Vec<RouteStatus> {
        let table = self.shared.table.lock().expect("links lock");
        table
            .routes
            .iter()
            .map(|(instance, paths)| RouteStatus {
                instance: instance.clone(),
                next_hop: paths[0][0].clone(),
                hops: paths[0].len(),
                fallbacks: paths[1..].iter().map(|path| path[0].clone()).collect(),
            })
            .collect()
    }

    /// How a stream to `host` by way of `next` is protected now: the path the
    /// links learned, and what this end sees of its own link. `None` while no
    /// live link leads there that way.
    pub fn protection(&self, host: &Fingerprint, next: &Fingerprint) -> Option<Protection> {
        let table = self.shared.table.lock().expect("links lock");
        let path = table.routes.get(host)?.iter().find(|path| path.first() == Some(next))?;
        Some(Protection::along(&self.shared.own, path, table.carried.get(next).cloned()))
    }

    /// Told whenever a route comes, goes or changes, or what carries one does.
    pub fn changes(&self) -> watch::Receiver<()> {
        self.shared.changes.subscribe()
    }

    /// Close every link to a peer `keep` refuses.
    pub fn retain(&self, keep: impl Fn(&Fingerprint) -> bool) {
        let mut table = self.shared.table.lock().expect("links lock");
        let before = table.links.len();
        table.links.retain(|_, entry| keep(&entry.peer));
        if table.links.len() != before {
            self.changed(&mut table);
        }
    }

    fn register(&self, peer: Fingerprint, dial: Option<Arc<dyn Dial>>, arrived: Option<Carried>, stream: ByteStream) -> u64 {
        let (requests, asked) = mpsc::unbounded_channel();
        let advertised = watch::channel(None).0;
        let tables = advertised.subscribe();
        let (reader, writer) = split(stream);
        let mut table = self.shared.table.lock().expect("links lock");
        let id = table.next_link;
        table.next_link += 1;
        let weak = Arc::downgrade(&self.shared);
        let tasks = vec![
            spawn(write_frames(writer, tables, asked, weak.clone(), id)).abort_handle(),
            spawn(read_frames(reader, weak, id)).abort_handle(),
        ];
        let ended = watch::channel(false).0;
        let entry = Entry { peer, dial, arrived, advertised, requests, learned: BTreeMap::new(), pending: BTreeMap::new(), ended, tasks };
        table.links.insert(id, entry);
        self.changed(&mut table);
        id
    }

    fn remove(&self, id: u64) {
        let mut table = self.shared.table.lock().expect("links lock");
        if table.links.remove(&id).is_some() {
            self.changed(&mut table);
        }
    }

    /// Take a peer's new table. Paths that would loop back here, or run
    /// past the hop bound, are not routes; a malformed table closes the link.
    fn learn(&self, id: u64, reaches: Vec<Reach>) -> Result<(), ()> {
        let mut table = self.shared.table.lock().expect("links lock");
        let Some(entry) = table.links.get_mut(&id) else { return Ok(()) };
        let mut learned = BTreeMap::new();
        let mut listed = BTreeSet::new();
        for reach in reaches {
            let distinct: BTreeSet<_> = reach.path.iter().collect();
            if reach.path.last() != Some(&reach.instance)
                || distinct.len() != reach.path.len()
                || distinct.contains(&entry.peer)
                || !listed.insert(reach.instance.clone())
            {
                return Err(());
            }
            if reach.path.len() < MAX_PATH && !distinct.contains(&self.shared.own) {
                learned.insert(reach.instance, reach.path);
            }
        }
        if entry.learned != learned {
            entry.learned = learned;
            self.changed(&mut table);
        }
        Ok(())
    }

    /// The far end asks this one, its dialer, for a stream: open one through
    /// the link's dialer and hand it over, then serve it. Only the end that
    /// accepted a link may ask.
    fn reverse(&self, id: u64, token: u64) -> Result<(), ()> {
        let (peer, dial, ended, requests) = {
            let table = self.shared.table.lock().expect("links lock");
            let Some(entry) = table.links.get(&id) else { return Ok(()) };
            (entry.peer.clone(), entry.dial.clone().ok_or(())?, entry.ended.subscribe(), entry.requests.clone())
        };
        let identity = self.shared.identity.clone();
        let serve = self.shared.serve.clone();
        spawn(async move {
            let opened = timeout(OPEN_TIMEOUT, async {
                let mut stream = dial.dial(&peer).await.ok()?;
                client_handshake(&mut stream, &identity, &peer).await.ok()?;
                write_control(&mut stream, &Request::Adopt(token)).await.ok()?;
                matches!(read_control(&mut stream).await, Ok(Response::Open)).then_some(stream)
            })
            .await;
            match opened {
                Ok(Some(stream)) => {
                    let _ = serve.send(Arrival::new(Tied::stream(stream, ended), dial.carried()));
                }
                _ => {
                    let _ = requests.send(Frame::Refused(token));
                }
            }
        });
        Ok(())
    }

    /// The dialer could not open the stream asked for with `token`: fail its
    /// wait now. Only the dialer may say so.
    fn refused(&self, id: u64, token: u64) -> Result<(), ()> {
        let mut table = self.shared.table.lock().expect("links lock");
        let Some(entry) = table.links.get_mut(&id) else { return Ok(()) };
        if entry.dial.is_some() {
            return Err(());
        }
        entry.pending.remove(&token);
        Ok(())
    }

    /// Recompute the routes, tell each peer its table where it changed, and
    /// tell watchers.
    fn changed(&self, table: &mut Table) {
        let routes = choose_routes(&table.links, &table.routes);
        let carried: BTreeMap<_, _> =
            table.links.values().filter_map(|entry| Some((entry.peer.clone(), table.carries(&entry.peer)?))).collect();
        let changed = routes != table.routes || carried != table.carried;
        table.routes = routes;
        table.carried = carried;
        for entry in table.links.values_mut() {
            let reaches = advertised(&table.routes, &entry.peer);
            entry.advertised.send_if_modified(|current| {
                let changed = current.as_ref() != Some(&reaches);
                if changed {
                    *current = Some(reaches);
                }
                changed
            });
        }
        if changed {
            self.shared.changes.send_replace(());
        }
    }
}

/// For each instance, its shortest path through each next hop: a direct link,
/// or a peer's path with the peer in front. The shortest comes first; ties
/// keep the current next hop, then go to the lowest fingerprint.
fn choose_routes(
    links: &BTreeMap<u64, Entry>,
    current: &BTreeMap<Fingerprint, Vec<Vec<Fingerprint>>>,
) -> BTreeMap<Fingerprint, Vec<Vec<Fingerprint>>> {
    let mut candidates: BTreeMap<Fingerprint, Vec<Vec<Fingerprint>>> = BTreeMap::new();
    for entry in links.values() {
        candidates.entry(entry.peer.clone()).or_default().push(vec![entry.peer.clone()]);
        for (instance, path) in &entry.learned {
            candidates.entry(instance.clone()).or_default().push([std::slice::from_ref(&entry.peer), path].concat());
        }
    }
    for (instance, paths) in &mut candidates {
        let incumbent = current.get(instance).and_then(|paths| paths.first()).map(|path| &path[0]);
        paths.sort_by(|left, right| {
            left.len().cmp(&right.len()).then((Some(&left[0]) != incumbent).cmp(&(Some(&right[0]) != incumbent))).then(left.cmp(right))
        });
        let mut hops = BTreeSet::new();
        paths.retain(|path| hops.insert(path[0].clone()));
    }
    candidates
}

/// What to tell `peer`: for every other instance, the best path that does not
/// pass through `peer`, and is short enough for `peer` to use.
fn advertised(routes: &BTreeMap<Fingerprint, Vec<Vec<Fingerprint>>>, peer: &Fingerprint) -> Vec<Reach> {
    routes
        .iter()
        .filter(|(instance, _)| *instance != peer)
        .filter_map(|(instance, paths)| {
            let path = paths.iter().find(|path| path.len() < MAX_PATH && !path.contains(peer))?;
            Some(Reach { instance: instance.clone(), path: path.clone() })
        })
        .collect()
}

async fn write_frames(
    mut writer: WriteHalf<ByteStream>,
    mut tables: watch::Receiver<Option<Vec<Reach>>>,
    mut requests: mpsc::UnboundedReceiver<Frame>,
    links: Weak<Shared>,
    id: u64,
) {
    loop {
        let frame = select! {
            changed = tables.changed() => {
                if changed.is_err() { break }
                let Some(reaches) = tables.borrow_and_update().clone() else { continue };
                Frame::Routes(reaches)
            }
            request = requests.recv() => {
                let Some(request) = request else { break };
                request
            }
        };
        if let Err(error) = write_control(&mut writer, &frame).await {
            // A frame over the control bound, such as a table of too many
            // instances, closes the link: say so where it can be seen.
            if error.kind() == io::ErrorKind::Other {
                tracing::warn!(%error, "link closed: a frame could not be written");
            } else {
                tracing::debug!(%error, "link closed while writing");
            }
            break;
        }
    }
    if let Some(shared) = links.upgrade() {
        Links { shared }.remove(id);
    }
}

async fn read_frames(mut reader: ReadHalf<ByteStream>, links: Weak<Shared>, id: u64) {
    loop {
        let Ok(frame) = read_control::<Frame>(&mut reader).await else { break };
        let Some(shared) = links.upgrade() else { return };
        let links = Links { shared };
        let handled = match frame {
            Frame::Routes(reaches) => links.learn(id, reaches),
            Frame::Open(token) => links.reverse(id, token),
            Frame::Refused(token) => links.refused(id, token),
        };
        if handled.is_err() {
            tracing::debug!("link closed on a frame its peer may not send");
            break;
        }
    }
    if let Some(shared) = links.upgrade() {
        Links { shared }.remove(id);
    }
}

/// Opens a stream to a linked instance over the link, whoever dialed it: its
/// own dialer where this end dialed, else by asking the far end for one. An
/// instance with no live link is not dialed at all.
#[async_trait]
impl Dial for Links {
    async fn dial(&self, instance: &Fingerprint) -> io::Result<ByteStream> {
        let handed = {
            let mut table = self.shared.table.lock().expect("links lock");
            let outbound = table.outbound(instance).map(|(entry, dial)| (dial.clone(), entry.ended.subscribe()));
            match outbound {
                Some(outbound) => Err(outbound),
                None => {
                    let token = table.next_token;
                    table.next_token += 1;
                    let entry = table
                        .links
                        .values_mut()
                        .find(|entry| &entry.peer == instance)
                        .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no live link"))?;
                    let (sender, handed) = oneshot::channel();
                    entry.pending.retain(|_, waiting| !waiting.is_closed());
                    entry.pending.insert(token, sender);
                    entry.requests.send(Frame::Open(token)).map_err(|_| io::Error::from(io::ErrorKind::ConnectionAborted))?;
                    Ok((handed, entry.ended.subscribe()))
                }
            }
        };
        match handed {
            Err((dial, ended)) => Ok(Tied::stream(dial.dial(instance).await?, ended)),
            Ok((handed, ended)) => {
                let stream = handed.await.map_err(|_| io::Error::new(io::ErrorKind::ConnectionAborted, "the link closed"))?;
                Ok(Tied::stream(stream, ended))
            }
        }
    }
}

impl Router for Links {
    fn next_hop(&self, host: &Fingerprint) -> Option<Fingerprint> {
        self.route(host).map(|route| route.via.unwrap_or(route.instance))
    }
}

/// A stream opened over a link, which fails once the link has closed.
struct Tied {
    stream: ByteStream,
    /// Done once the link has closed; `None` after that.
    ended: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl Tied {
    fn stream(stream: ByteStream, mut ended: watch::Receiver<bool>) -> ByteStream {
        let ended = Box::pin(async move {
            // A link whose entry has gone has closed too.
            let _ = ended.wait_for(|ended| *ended).await;
        });
        Box::new(Self { stream, ended: Some(ended) })
    }

    fn check(&mut self, context: &mut Context<'_>) -> io::Result<()> {
        if let Some(ended) = &mut self.ended
            && ended.as_mut().poll(context).is_ready()
        {
            self.ended = None;
        }
        match self.ended {
            Some(_) => Ok(()),
            None => Err(io::Error::new(io::ErrorKind::ConnectionAborted, "the link closed")),
        }
    }
}

impl AsyncRead for Tied {
    fn poll_read(mut self: Pin<&mut Self>, context: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        self.check(context)?;
        Pin::new(&mut self.stream).poll_read(context, buffer)
    }
}

impl AsyncWrite for Tied {
    fn poll_write(mut self: Pin<&mut Self>, context: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        self.check(context)?;
        Pin::new(&mut self.stream).poll_write(context, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(context)?;
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(name: &str) -> Fingerprint {
        Fingerprint(name.into())
    }

    fn reach(path: &[&str]) -> Reach {
        Reach { instance: fp(path.last().expect("a path")), path: path.iter().map(|hop| fp(hop)).collect() }
    }

    /// Links whose instance holds a link accepted from `peer`, the first.
    fn linked(peer: &str) -> (Links, tokio::io::DuplexStream) {
        let links = Links::new(Identity::from_secret([7; 32]), mpsc::unbounded_channel().0);
        let (near, far) = tokio::io::duplex(1024);
        links.accept(fp(peer), Box::new(near), None);
        (links, far)
    }

    // A peer's path is a route only if it neither loops back through this
    // instance nor runs past the hop bound; a table that names a path not
    // ending at its instance, repeats a hop, names the peer itself or lists
    // an instance twice, even in an entry that is not a route, is malformed,
    // and closes the link.
    #[tokio::test]
    async fn only_loop_free_bounded_paths_are_learned() {
        let (links, _far) = linked("b");
        let own = links.shared.own.0.clone();
        let long: Vec<String> = (0..MAX_PATH).map(|hop| format!("h{hop}")).collect();
        let long: Vec<&str> = long.iter().map(String::as_str).collect();
        links.learn(0, vec![reach(&["c"]), reach(&[&own, "d"]), reach(&long)]).expect("well formed");
        let reached: Vec<_> = links.routes().into_iter().map(|route| route.instance).collect();
        assert_eq!(reached, vec![fp("b"), fp("c")], "neither the loop through here nor the overlong path");
        for malformed in [
            vec![Reach { instance: fp("c"), path: vec![fp("d")] }],
            vec![reach(&["c", "c"])],
            vec![reach(&["b", "c"])],
            vec![reach(&["c"]), reach(&["d", "c"])],
            vec![reach(&[&own, "c"]), reach(&["c"])],
        ] {
            assert!(links.learn(0, malformed).is_err());
        }
    }

    // A peer is told no path that passes through it, nor one it could not
    // extend within the hop bound; it is told the best other path instead.
    #[test]
    fn advertised_paths_avoid_their_receiver() {
        let long: Vec<_> = (0..MAX_PATH).map(|hop| fp(&format!("h{hop}"))).collect();
        let routes = BTreeMap::from([
            (fp("c"), vec![vec![fp("b"), fp("c")], vec![fp("d"), fp("e"), fp("c")]]),
            (fp("b"), vec![vec![fp("b")]]),
            (fp("x"), vec![vec![fp("b"), fp("x")]]),
            (long.last().cloned().expect("a hop"), vec![long.clone()]),
        ]);
        assert_eq!(advertised(&routes, &fp("b")), vec![reach(&["d", "e", "c"])]);
        assert_eq!(advertised(&routes, &fp("d")), vec![reach(&["b"]), reach(&["b", "c"]), reach(&["b", "x"])]);
    }
}
