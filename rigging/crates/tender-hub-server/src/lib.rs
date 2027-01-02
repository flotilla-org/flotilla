//! The hub as an ordinary server: sockets, a store for each fleet and a log
//! around [`tender_hub`]'s rules.
//!
//! It speaks plain HTTP, for a proxy before it that has the certificate. A
//! WebSocket to `/<place>` is a caller of that fleet, and `/address/<fingerprint>`
//! says where the place of the fleet with that first home is.

mod log;

use std::{
    collections::BTreeMap,
    convert::Infallible,
    fmt::Write as _,
    fs,
    io::{self, Cursor, Write as _},
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use rigging_sqlite::file::{File, Options};
use tender_hub::{Act, Kept, LIMIT, Place, Settings, Why, cost, unkept};
use tender_hub_store::{STORE, keep, open};
use tender_types::Fingerprint;
use time::OffsetDateTime;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, Chain, Join, join},
    net::{
        TcpListener, TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    select, spawn,
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    WebSocketStream, accept_async_with_config,
    tungstenite::{
        Bytes, Message,
        protocol::{CloseFrame, WebSocketConfig},
    },
};

use self::log::Log;

/// As much as a home's whole list may be. The rules say how much of it a caller may send when.
const MAX_MESSAGE: usize = 64 * 1024;
/// The most a request's line and headers may be.
const MAX_HEAD: usize = 16 * 1024;
/// How long a caller has for its request, and, once it is closed, to read what
/// was sent and close too.
const PATIENCE: Duration = Duration::from_secs(10);
/// Every caller asks for a sign of life more often than this. One that is quiet
/// for longer is gone, whatever its socket says.
const QUIET: Duration = Duration::from_secs(150);
/// Before accepting again, when that failed.
const ACCEPT_AGAIN: Duration = Duration::from_millis(100);
/// The most that may wait for one connection, whatever its far end says it has
/// taken. By the rules it is [`LIMIT`], and a few words of the hub's own.
const MAX_WAITING: usize = 2 * LIMIT;

/// The places of every fleet that the settings name, with their stores open.
pub struct Hub {
    settings: Settings,
    places: BTreeMap<Fingerprint, Mutex<State>>,
    log: Log,
}

struct State {
    next: u64,
    place: Place<u64>,
    store: File,
    connections: BTreeMap<u64, Connection>,
}

/// What the rest of the hub holds of a connection. Dropping it ends it.
struct Connection {
    /// Bounded by the rules, and by `waiting`.
    outward: mpsc::UnboundedSender<Outward>,
    /// The cost of what is in `outward`.
    waiting: Arc<AtomicUsize>,
    /// Closes it without sending the rest.
    cut: oneshot::Sender<Why>,
}

enum Outward {
    Message(Bytes),
    Close(Why),
}

type Socket = WebSocketStream<Join<Chain<Cursor<Vec<u8>>, OwnedReadHalf>, OwnedWriteHalf>>;
type WebSocketError = tokio_tungstenite::tungstenite::Error;

fn random() -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// The hub's secret in `directory`, made when there is none. Every fleet's
/// address is made from it, so it is to be kept with care.
pub fn secret(directory: &Path) -> io::Result<[u8; 32]> {
    let path = directory.join("secret");
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(&path) {
        Ok(mut file) => {
            let secret = random()?;
            file.write_all(hex(&secret).as_bytes())?;
            file.sync_all()?;
            Ok(secret)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let text = fs::read_to_string(&path)?;
            tender_hub::secret(text.trim()).ok_or_else(|| io::Error::other(format!("{} is not 64 hex digits", path.display())))
        }
        Err(error) => Err(error),
    }
}

impl Hub {
    /// The hub that keeps its stores and log in `directory`.
    pub fn open(directory: &Path, settings: Settings) -> io::Result<Self> {
        let mut places = BTreeMap::new();
        for name in settings.places() {
            let Some(vouched) = settings.place(name) else { continue };
            let store = File::open(&directory.join("fleets").join(format!("{}.sqlite", name.0)), &STORE, Options::default())
                .map_err(io::Error::other)?;
            let stored = open(&store, name, &vouched.first_home).map_err(io::Error::other)?;
            let place = Place::new(vouched.key, stored.homes);
            places.insert(name.clone(), Mutex::new(State { next: 0, place, store, connections: BTreeMap::new() }));
        }
        Ok(Self { settings, places, log: Log::open(directory.join("log"))? })
    }

    /// Serves `listener` until the future is dropped. Connections already open go on.
    pub async fn serve(self, listener: TcpListener) -> Infallible {
        let hub = Arc::new(self);
        loop {
            let (stream, _) = match listener.accept().await {
                Ok(accepted) => accepted,
                // One caller's failure, or too many open files for now: others may still come.
                Err(error) => {
                    tracing::warn!(%error, "accepting a connection failed");
                    sleep(ACCEPT_AGAIN).await;
                    continue;
                }
            };
            let hub = hub.clone();
            spawn(async move {
                if let Err(error) = hub.connection(stream).await {
                    tracing::debug!(%error, "a connection ended");
                }
            });
        }
    }

    async fn connection(&self, stream: TcpStream) -> Result<(), WebSocketError> {
        let _ = stream.set_nodelay(true);
        let (mut read, mut write) = stream.into_split();
        let greeted = async {
            let head = head(&mut read).await?;
            let path = path(&head).unwrap_or_default();
            let Some((name, place)) = self.places.get_key_value(&Fingerprint(path.trim_start_matches('/').to_owned())) else {
                let found = path.strip_prefix("/address/").and_then(|home| self.settings.place_of(&Fingerprint(home.to_owned())));
                write.write_all(answer(found).as_bytes()).await?;
                write.shutdown().await?;
                return Ok(None);
            };
            let config = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
            let stream = join(Cursor::new(head).chain(read), write);
            Ok::<_, WebSocketError>(Some((name, place, accept_async_with_config(stream, Some(config)).await?)))
        };
        let Ok(greeted) = timeout(PATIENCE, greeted).await else { return Ok(()) };
        let Some((name, place, socket)) = greeted? else { return Ok(()) };
        let (outward, sending) = mpsc::unbounded_channel();
        let (cut, when_cut) = oneshot::channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let fleet = Fleet { log: &self.log, name, state: place };
        let id = {
            let random = random().map_err(WebSocketError::Io)?;
            let mut state = fleet.state();
            state.next += 1;
            let id = state.next;
            state.connections.insert(id, Connection { outward, waiting: waiting.clone(), cut });
            let acts = state.place.arrive(id, random);
            fleet.act(&mut state, None, acts, &Bytes::new());
            id
        };
        Arrived { fleet, id, waiting }.carry(socket, sending, when_cut).await
    }
}

/// A request's line and headers, up to the empty line.
async fn head(read: &mut OwnedReadHalf) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        // A caller sends nothing after them before it is answered.
        if head.len() > MAX_HEAD || read.take(MAX_HEAD as u64).read_buf(&mut head).await? == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(head)
}

fn path(head: &[u8]) -> Option<&str> {
    let line = head.split(|byte| *byte == b'\r').next()?;
    let mut words = str::from_utf8(line).ok()?.split(' ');
    words.next().filter(|method| *method == "GET")?;
    words.next()
}

fn answer(found: Option<&Fingerprint>) -> String {
    let (status, body) = found.map_or(("404 Not Found", "no such fleet here"), |place| ("200 OK", &place.0));
    format!("HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

/// One fleet's place, and where what happens there is logged.
#[derive(Clone, Copy)]
struct Fleet<'a> {
    log: &'a Log,
    name: &'a Fingerprint,
    state: &'a Mutex<State>,
}

impl Fleet<'_> {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does `acts`, which came of `message`, from `from` if anyone.
    fn act(&self, state: &mut State, from: Option<u64>, acts: Vec<Act<u64>>, message: &Bytes) {
        let mut flooded = Vec::new();
        let mut acts = acts.into_iter();
        while let Some(act) = acts.next() {
            match act {
                // What a home accepts goes with its connection, and that with this program.
                Act::Store(Kept::Accepts(..) | Kept::Gone(_)) => {}
                Act::Store(home) => {
                    if let Err(error) = keep(&state.store, &home) {
                        tracing::error!(%error, "a fleet's new home couldn't be kept");
                        self.act(state, None, unkept(acts.collect()), message);
                        flooded.extend(from);
                        break;
                    }
                }
                Act::Say(to, message) => flooded.extend(state.send(to, message.into())),
                Act::Pass(to) => flooded.extend(state.send(to, message.clone())),
                Act::Close(which, why) => {
                    if let Some(connection) = state.connections.remove(&which) {
                        let _ = if why.after_the_rest() {
                            connection.outward.send(Outward::Close(why)).map_err(drop)
                        } else {
                            connection.cut.send(why).map_err(drop)
                        };
                    }
                }
                Act::Keep(_) => {}
                Act::Log(event) => self.log.write(self.name, &event, OffsetDateTime::now_utc()),
            }
        }
        for connection in flooded {
            if state.connections.remove(&connection).is_some() {
                let acts = state.place.left(connection);
                self.act(state, None, acts, &Bytes::new());
            }
        }
    }
}

impl State {
    /// Gives the connection back when it reads too little to send it more.
    fn send(&self, to: u64, message: Bytes) -> Option<u64> {
        let connection = self.connections.get(&to)?;
        let cost = cost(&message);
        if connection.waiting.fetch_add(cost, Ordering::Relaxed) + cost > MAX_WAITING {
            return Some(to);
        }
        let _ = connection.outward.send(Outward::Message(message));
        None
    }
}

/// A connection the rules know of, until this is dropped.
struct Arrived<'a> {
    fleet: Fleet<'a>,
    id: u64,
    waiting: Arc<AtomicUsize>,
}

impl Drop for Arrived<'_> {
    fn drop(&mut self) {
        let mut state = self.fleet.state();
        state.connections.remove(&self.id);
        let acts = state.place.left(self.id);
        self.fleet.act(&mut state, None, acts, &Bytes::new());
    }
}

impl Arrived<'_> {
    fn message(&self, message: &Bytes) {
        let mut state = self.fleet.state();
        let acts = state.place.message(self.id, message);
        self.fleet.act(&mut state, Some(self.id), acts, message);
    }

    async fn carry(
        self,
        socket: Socket,
        mut outward: mpsc::UnboundedReceiver<Outward>,
        mut cut: oneshot::Receiver<Why>,
    ) -> Result<(), WebSocketError> {
        let (mut sink, mut source) = socket.split();
        let why = {
            let reading = async {
                while let Ok(Some(message)) = timeout(QUIET, source.next()).await {
                    match message? {
                        Message::Binary(message) => self.message(&message),
                        // Nothing is sent as text, and the rules refuse an empty message.
                        Message::Text(_) => self.message(&Bytes::new()),
                        _ => {}
                    }
                }
                Ok(())
            };
            let sending = async {
                while let Some(next) = outward.recv().await {
                    match next {
                        Outward::Message(message) => {
                            let cost = cost(&message);
                            sink.send(Message::Binary(message)).await?;
                            self.waiting.fetch_sub(cost, Ordering::Relaxed);
                        }
                        Outward::Close(why) => return Ok::<_, WebSocketError>(Some(why)),
                    }
                }
                // Forgotten for reading too little.
                Ok(None)
            };
            select! {
                read = reading => return read,
                sent = sending => match sent? {
                    Some(why) => why,
                    None => cut.try_recv().unwrap_or(Why::SlowReader),
                },
                Ok(why) = &mut cut => why,
            }
        };
        drop((self, outward));
        let goodbye = async {
            sink.send(Message::Close(Some(CloseFrame { code: why.code().into(), reason: why.to_string().into() }))).await?;
            // Closing while the far end still sends could lose what it has yet to read.
            while let Some(message) = source.next().await {
                message?;
            }
            Ok(())
        };
        timeout(PATIENCE, goodbye).await.unwrap_or(Ok(()))
    }
}
