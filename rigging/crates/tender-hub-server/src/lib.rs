//! The hub as an ordinary server: sockets around [`tender_hub`]'s rules.
//!
//! A connection to `/<place>/<ticket>` is joined to the next with the same path.
//! Nobody proves a key yet, so this is for tests alone.

use std::{
    collections::BTreeMap,
    convert::Infallible,
    future::pending,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use tender_hub::{Act, Joins, Why};
use tokio::{
    net::{TcpListener, TcpStream},
    select, spawn,
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async_with_config,
    tungstenite::{
        Bytes, Message,
        handshake::server::{Request, Response},
        protocol::{CloseFrame, WebSocketConfig},
    },
};

/// Far more than the rules allow, which say why they refuse a message.
const MAX_MESSAGE: usize = 64 * 1024;
/// How long a caller has for the WebSocket's own greeting, and, once it is
/// closed, to read what was sent and close too.
const PATIENCE: Duration = Duration::from_secs(10);
/// Before accepting again, when that failed.
const ACCEPT_AGAIN: Duration = Duration::from_millis(100);

/// Serves `listener` until the future is dropped. Connections already open go on.
pub async fn serve(listener: TcpListener) -> Infallible {
    let hub = Arc::new(Hub::default());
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

#[derive(Default)]
struct Hub(Mutex<State>);

#[derive(Default)]
struct State {
    next: u64,
    joins: BTreeMap<String, Joins<u64>>,
    connections: BTreeMap<u64, Connection>,
}

/// What the rest of the hub holds of a connection. Dropping it ends it.
struct Connection {
    /// Bounded by the rules: what waits here is what the reader hasn't taken.
    outward: mpsc::UnboundedSender<Outward>,
    /// Closes it without sending the rest.
    cut: oneshot::Sender<Why>,
}

enum Outward {
    Message(Bytes),
    Close(Why),
}

type Socket = WebSocketStream<TcpStream>;
type WebSocketError = tokio_tungstenite::tungstenite::Error;

impl Hub {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn connection(&self, stream: TcpStream) -> Result<(), WebSocketError> {
        let _ = stream.set_nodelay(true);
        let mut path = String::new();
        let config = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
        let read_path = |request: &Request, response: Response| {
            request.uri().path().clone_into(&mut path);
            Ok(response)
        };
        let Ok(socket) = timeout(PATIENCE, accept_hdr_async_with_config(stream, read_path, Some(config))).await else { return Ok(()) };
        let socket = socket?;
        let (place, ticket) = path.trim_start_matches('/').split_once('/').unwrap_or_default();
        let (outward, sending) = mpsc::unbounded_channel();
        let (cut, when_cut) = oneshot::channel();
        let arrived = {
            let mut state = self.state();
            state.next += 1;
            let id = state.next;
            state.connections.insert(id, Connection { outward, cut });
            let acts = state.joins.entry(place.to_owned()).or_default().arrive(ticket, id);
            state.act(acts, &Bytes::new());
            Arrived { hub: self, place, id }
        };
        arrived.carry(socket, sending, when_cut).await
    }
}

impl State {
    fn act(&mut self, acts: Vec<Act<u64>>, message: &Bytes) {
        for act in acts {
            match act {
                Act::Say(to, message) => self.send(to, Bytes::from_static(message)),
                Act::Pass(to) => self.send(to, message.clone()),
                Act::Close(which, why) => {
                    if let Some(connection) = self.connections.remove(&which) {
                        let _ = if why.after_the_rest() {
                            connection.outward.send(Outward::Close(why)).map_err(drop)
                        } else {
                            connection.cut.send(why).map_err(drop)
                        };
                    }
                }
            }
        }
    }

    fn send(&self, to: u64, message: Bytes) {
        if let Some(connection) = self.connections.get(&to) {
            let _ = connection.outward.send(Outward::Message(message));
        }
    }
}

/// A connection the rules know of, until this is dropped.
struct Arrived<'a> {
    hub: &'a Hub,
    place: &'a str,
    id: u64,
}

impl Drop for Arrived<'_> {
    fn drop(&mut self) {
        let mut state = self.hub.state();
        state.connections.remove(&self.id);
        let Some(joins) = state.joins.get_mut(self.place) else { return };
        let acts = joins.left(self.id);
        if joins.is_empty() {
            state.joins.remove(self.place);
        }
        state.act(acts, &Bytes::new());
    }
}

impl Arrived<'_> {
    fn message(&self, message: &Bytes) {
        let mut state = self.hub.state();
        let acts = state.joins.get_mut(self.place).map(|joins| joins.message(self.id, message)).unwrap_or_default();
        state.act(acts, message);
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
                while let Some(message) = source.next().await {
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
                        Outward::Message(message) => sink.send(Message::Binary(message)).await?,
                        Outward::Close(why) => return Ok::<_, WebSocketError>(why),
                    }
                }
                pending().await
            };
            select! {
                read = reading => return read,
                sent = sending => sent?,
                Ok(why) = &mut cut => why,
            }
        };
        tracing::debug!(connection = self.id, %why, "closing a connection");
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
