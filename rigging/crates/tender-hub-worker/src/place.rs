use std::{cell::RefCell, collections::BTreeMap};

use serde::{Deserialize, Serialize};
use tender_hub::{Act, Joins, Standing};
use worker::{
    Context, DurableObject, Env, Error, Request, Response, Result, State, WebSocket, WebSocketIncomingMessage, WebSocketPair,
    durable_object, event,
};

/// One place's connections. The runtime may drop it while they are quiet, and
/// make it again for the next message: each keeps what it needs for that.
#[durable_object]
pub struct Place {
    state: State,
    held: RefCell<Held>,
}

#[derive(Default)]
struct Held {
    joins: Joins<u32>,
    sockets: BTreeMap<u32, WebSocket>,
}

/// What the runtime keeps with a connection.
#[derive(Serialize, Deserialize)]
struct Kept {
    id: u32,
    standing: Standing<u32>,
}

impl Held {
    fn again(sockets: Vec<WebSocket>) -> Self {
        let kept = |socket: WebSocket| socket.deserialize_attachment::<Kept>().ok().flatten().map(|kept| (kept, socket));
        let (mut standings, mut held) = (Vec::new(), Self::default());
        for (Kept { id, standing }, socket) in sockets.into_iter().filter_map(kept) {
            standings.push((id, standing));
            held.sockets.insert(id, socket);
        }
        held.joins = Joins::resume(standings);
        held
    }

    /// Does what the rules say. A socket that can't be sent to is closing, and the runtime tells of that.
    fn act(&mut self, acts: Vec<Act<u32>>, message: &[u8]) {
        for act in acts {
            match act {
                Act::Say(to, message) => self.send(to, message),
                Act::Pass(to) => self.send(to, message),
                Act::Close(which, why) => {
                    if let Some(socket) = self.sockets.remove(&which) {
                        let _ = socket.serialize_attachment(());
                        let _ = socket.close(Some(why.code()), Some(why.to_string()));
                    }
                }
            }
        }
    }

    fn send(&self, to: u32, message: &[u8]) {
        if let Some(socket) = self.sockets.get(&to) {
            let _ = socket.send_with_bytes(message);
        }
    }

    fn keep(&self, id: u32) -> Result<()> {
        match (self.sockets.get(&id), self.joins.standing(id)) {
            (Some(socket), Some(standing)) => socket.serialize_attachment(Kept { id, standing }),
            _ => Ok(()),
        }
    }

    fn left(&mut self, socket: &WebSocket) -> Result<()> {
        if let Some(Kept { id, .. }) = socket.deserialize_attachment()? {
            self.sockets.remove(&id);
            let acts = self.joins.left(id);
            self.act(acts, &[]);
        }
        Ok(())
    }
}

impl DurableObject for Place {
    fn new(state: State, _env: Env) -> Self {
        let held = Held::again(state.get_websockets()).into();
        Self { state, held }
    }

    async fn fetch(&self, request: Request) -> Result<Response> {
        let path = request.path();
        let ticket = path.trim_start_matches('/').split_once('/').unwrap_or_default().1;
        let WebSocketPair { client, server } = WebSocketPair::new()?;
        self.state.accept_web_socket(&server);
        let mut held = self.held.borrow_mut();
        let id = held.sockets.last_key_value().map_or(0, |(last, _)| last + 1);
        held.sockets.insert(id, server);
        let acts = held.joins.arrive(ticket, id);
        if let Some(Act::Say(other, _)) = acts.first() {
            held.keep(*other)?;
        }
        held.keep(id)?;
        held.act(acts, &[]);
        Response::from_websocket(client)
    }

    async fn websocket_message(&self, socket: WebSocket, message: WebSocketIncomingMessage) -> Result<()> {
        // None once it is closed.
        let Some(Kept { id, standing }) = socket.deserialize_attachment()? else { return Ok(()) };
        let message = match message {
            WebSocketIncomingMessage::Binary(message) => message,
            // Nothing is sent as text, and the rules refuse an empty message.
            WebSocketIncomingMessage::String(_) => Vec::new(),
        };
        let mut held = self.held.borrow_mut();
        let acts = held.joins.message(id, &message);
        if held.joins.standing(id).is_some_and(|now| now != standing) {
            held.keep(id)?;
        }
        held.act(acts, &message);
        Ok(())
    }

    async fn websocket_close(&self, socket: WebSocket, _code: usize, _reason: String, _was_clean: bool) -> Result<()> {
        self.held.borrow_mut().left(&socket)
    }

    async fn websocket_error(&self, socket: WebSocket, _error: Error) -> Result<()> {
        self.held.borrow_mut().left(&socket)
    }
}

#[event(fetch)]
async fn main(request: Request, env: Env, _context: Context) -> Result<Response> {
    if request.headers().get("Upgrade")?.is_none_or(|upgrade| !upgrade.eq_ignore_ascii_case("websocket")) {
        return Response::error("this is a hub, which speaks WebSocket", 426);
    }
    let path = request.path();
    let Some((place, _)) = path.trim_start_matches('/').split_once('/') else { return Response::error("no such place", 404) };
    env.durable_object("PLACE")?.id_from_name(place)?.get_stub()?.fetch_with_request(request).await
}
