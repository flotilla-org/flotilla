use std::{
    cell::{RefCell, RefMut},
    collections::{BTreeMap, BTreeSet},
};

use js_sys::Uint8Array;
use rigging_sqlite::durable::Durable;
use serde::{Deserialize, Serialize};
use tender_hub::{Act, Kept as Stored, Place as Rules, Settings, Standing, Why, secret, unkept};
use tender_hub_store::{STORE, keep, open, place};
use tender_types::Fingerprint;
use wasm_bindgen::prelude::wasm_bindgen;
use worker::{
    Context, DurableObject, Env, Error, Request, Response, Result, State, WebSocket, WebSocketIncomingMessage, WebSocketPair,
    console_error, console_log, durable_object, event,
};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = crypto, js_name = getRandomValues)]
    fn random_values(bytes: &Uint8Array) -> Uint8Array;
}

fn random() -> [u8; 32] {
    let mut bytes = [0; 32];
    random_values(&Uint8Array::new_with_length(32)).copy_to(&mut bytes);
    bytes
}

fn settings(env: &Env) -> Result<Settings> {
    let secret = secret(&env.secret("HUB_SECRET")?.to_string()).ok_or("HUB_SECRET is not 64 hex digits")?;
    let homes = env.var("FIRST_HOMES")?.to_string();
    Ok(Settings::new(secret, homes.split_whitespace().map(|home| Fingerprint(home.to_owned()))))
}

/// One fleet's place. The runtime may drop it while its connections are quiet, and
/// make it again for the next message: each keeps what it needs for that.
#[durable_object]
pub struct Place {
    state: State,
    env: Env,
    held: RefCell<Option<Held>>,
}

struct Held {
    name: Fingerprint,
    rules: Rules<u32>,
    store: Durable,
    sockets: BTreeMap<u32, WebSocket>,
    last: u32,
}

/// What the runtime keeps with a connection.
#[derive(Serialize, Deserialize)]
struct Kept {
    id: u32,
    /// `None` for one that hasn't yet said what it wants.
    standing: Option<Standing<u32>>,
}

impl Place {
    /// The place, made again when the runtime has dropped it. `name` is known to
    /// a request, and the store has it afterwards.
    fn held(&self, name: Option<Fingerprint>) -> Result<RefMut<'_, Held>> {
        let mut held = self.held.borrow_mut();
        if held.is_none() {
            let store = Durable::open(&self.state, &STORE).map_err(said)?;
            let name = match name {
                Some(name) => name,
                None => place(&store).map_err(said)?.ok_or("nobody has connected here")?,
            };
            let vouched = settings(&self.env)?.place(&name).ok_or("the settings no longer name this fleet")?;
            let stored = open(&store, &name, &vouched.first_home).map_err(said)?;
            let rules = Rules::new(vouched.key, stored.homes);
            let mut made = Held { name, rules, store, sockets: BTreeMap::new(), last: 0 };
            made.again(self.state.get_websockets(), stored.accepts);
            *held = Some(made);
        }
        RefMut::filter_map(held, Option::as_mut).map_err(|_| "no place".into())
    }

    fn left(&self, socket: &WebSocket) -> Result<()> {
        if let Some(Kept { id, .. }) = socket.deserialize_attachment()? {
            let mut held = self.held(None)?;
            held.sockets.remove(&id);
            let acts = held.rules.left(id);
            held.act(None, acts, &[]);
        }
        Ok(())
    }
}

fn said(error: rigging_sqlite::Error) -> Error {
    Error::RustError(error.to_string())
}

impl Held {
    fn again(&mut self, sockets: Vec<WebSocket>, accepts: BTreeMap<Fingerprint, BTreeSet<Fingerprint>>) {
        let mut standings = Vec::new();
        for socket in sockets {
            let Ok(Some(Kept { id, standing })) = socket.deserialize_attachment::<Kept>() else { continue };
            self.last = self.last.max(id);
            match standing {
                Some(standing) => {
                    standings.push((id, standing));
                    self.sockets.insert(id, socket);
                }
                // What its key is to be proven by is gone: it calls again.
                None => close(&socket, Why::Crowded),
            }
        }
        let acts = self.rules.resume(standings, accepts);
        self.act(None, acts, &[]);
    }

    /// Does what the rules say. A socket that can't be sent to is closing, and the
    /// runtime tells of that.
    fn act(&mut self, from: Option<u32>, acts: Vec<Act<u32>>, message: &[u8]) {
        let mut acts = acts.into_iter();
        while let Some(act) = acts.next() {
            match act {
                Act::Store(stored) => {
                    if let Err(error) = keep(&self.store, &stored) {
                        console_error!("what a home said couldn't be kept: {error}");
                        if matches!(stored, Stored::Gone(_)) {
                            continue;
                        }
                        self.act(None, unkept(acts.collect()), message);
                        if let Some((id, socket)) = from.and_then(|id| Some((id, self.sockets.remove(&id)?))) {
                            close(&socket, Why::Left);
                            let acts = self.rules.left(id);
                            self.act(None, acts, &[]);
                        }
                        return;
                    }
                }
                Act::Say(to, message) => self.send(to, &message),
                Act::Pass(to) => self.send(to, message),
                Act::Close(which, why) => {
                    if let Some(socket) = self.sockets.remove(&which) {
                        close(&socket, why);
                    }
                }
                Act::Keep(id) => {
                    if let Some(socket) = self.sockets.get(&id)
                        && let Err(error) = socket.serialize_attachment(Kept { id, standing: self.rules.standing(id) })
                    {
                        console_error!("a connection's standing couldn't be kept: {error}");
                    }
                }
                // Every line of the log goes here, where a second destination would be added.
                Act::Log(event) => console_log!("{}", event.line(&self.name, None)),
            }
        }
    }

    fn send(&self, to: u32, message: &[u8]) {
        if let Some(socket) = self.sockets.get(&to) {
            let _ = socket.send_with_bytes(message);
        }
    }
}

fn close(socket: &WebSocket, why: Why) {
    let _ = socket.serialize_attachment(());
    let _ = socket.close(Some(why.code()), Some(why.to_string()));
}

impl DurableObject for Place {
    fn new(state: State, env: Env) -> Self {
        Self { state, env, held: RefCell::default() }
    }

    async fn fetch(&self, request: Request) -> Result<Response> {
        let name = Fingerprint(request.path().trim_start_matches('/').to_owned());
        let mut held = self.held(Some(name))?;
        let WebSocketPair { client, server } = WebSocketPair::new()?;
        self.state.accept_web_socket(&server);
        held.last += 1;
        let id = held.last;
        server.serialize_attachment(Kept { id, standing: None })?;
        held.sockets.insert(id, server);
        let acts = held.rules.arrive(id, random());
        held.act(None, acts, &[]);
        Response::from_websocket(client)
    }

    async fn websocket_message(&self, socket: WebSocket, message: WebSocketIncomingMessage) -> Result<()> {
        let mut held = self.held(None)?;
        // None once it is closed.
        let Some(Kept { id, .. }) = socket.deserialize_attachment()? else { return Ok(()) };
        let message = match message {
            WebSocketIncomingMessage::Binary(message) => message,
            // Nothing is sent as text, and the rules refuse an empty message.
            WebSocketIncomingMessage::String(_) => Vec::new(),
        };
        let acts = held.rules.message(id, &message);
        held.act(Some(id), acts, &message);
        Ok(())
    }

    async fn websocket_close(&self, socket: WebSocket, _code: usize, _reason: String, _was_clean: bool) -> Result<()> {
        self.left(&socket)
    }

    async fn websocket_error(&self, socket: WebSocket, _error: Error) -> Result<()> {
        self.left(&socket)
    }
}

#[event(fetch)]
async fn main(request: Request, env: Env, _context: Context) -> Result<Response> {
    let settings = settings(&env)?;
    let path = request.path();
    let path = path.trim_start_matches('/');
    if let Some(home) = path.strip_prefix("address/") {
        return match settings.place_of(&Fingerprint(home.to_owned())) {
            Some(place) => Response::ok(&place.0),
            None => Response::error("no such fleet here", 404),
        };
    }
    // Before an object is made for it: a place that nobody vouches for costs nothing.
    if settings.place(&Fingerprint(path.to_owned())).is_none() {
        return Response::error("no such fleet here", 404);
    }
    if request.headers().get("Upgrade")?.is_none_or(|upgrade| !upgrade.eq_ignore_ascii_case("websocket")) {
        return Response::error("this is a hub, which speaks WebSocket", 426);
    }
    env.durable_object("PLACE")?.id_from_name(path)?.get_stub()?.fetch_with_request(request).await
}
