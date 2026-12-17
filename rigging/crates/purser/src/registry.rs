//! Clients, credentials and bindings as the control API put them, and the
//! two questions the proxy asks of them: who is this client and what may it
//! reach, and which headers does a request to a destination get.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Mutex,
    time::Duration,
};

use tokio::{sync::watch, time::Instant};

use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderName, HeaderValue};
use purser_types::{Action, Binding, Client, Credential, Form, destination};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;

/// A destination: lowercase host (IPv6 in brackets) and port.
pub type Target = (String, u16);

/// Headers a credential may not be written as: they frame the message or
/// address the proxy, so overwriting them would change what is forwarded.
const RESERVED_HEADERS: &[&str] =
    &["host", "connection", "content-length", "transfer-encoding", "te", "trailer", "upgrade", "keep-alive", "proxy-connection"];

pub struct Registry {
    state: Mutex<State>,
    lease: Duration,
    grace: Duration,
}

#[derive(Default)]
struct State {
    clients: HashMap<String, ClientEntry>,
    credentials: HashMap<String, CredentialEntry>,
    bindings: HashMap<String, Binding>,
    /// How many event streams each controller has open.
    controllers: HashMap<String, usize>,
    epochs: u64,
}

struct ClientEntry {
    spec: Client,
    hash: [u8; 32],
    destinations: HashMap<Target, Action>,
    private: HashSet<Target>,
    /// Ports on which a destination the client does not name is tunnelled.
    unnamed: HashSet<u16>,
    lease: Duration,
    /// New connections are refused from here on; none while the
    /// controller has a stream open.
    expires: Option<Instant>,
    /// Open connections close at this: the lease's end plus the grace.
    close: watch::Sender<Option<Instant>>,
    /// Which put made this client, so connections admitted before a delete
    /// never act as a client later put under the same id.
    epoch: u64,
}

struct CredentialEntry {
    spec: Credential,
    destinations: HashSet<Target>,
    name: HeaderName,
    value: HeaderValue,
}

/// Why a put was refused. Messages never quote the body.
#[derive(Debug)]
pub enum PutError {
    Invalid(&'static str),
    Conflict(&'static str),
    /// The client's controller has no event stream open.
    NotConnected,
    /// The id is held by a client of another controller.
    OtherController,
}

/// A client let through `CONNECT`.
#[derive(Clone, Debug)]
pub struct Admission {
    pub client: String,
    pub group: Option<String>,
    pub action: Action,
    /// The client lets the destination resolve to a private address.
    pub private: bool,
    /// When the client's open connections must close.
    pub close: watch::Receiver<Option<Instant>>,
    pub epoch: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Admit {
    /// Missing, malformed or unknown client credential, or an expired lease.
    Unauthenticated,
    /// The client does not name the destination.
    NotNamed { client: String, group: Option<String> },
}

impl Registry {
    pub fn new(lease: Duration, grace: Duration) -> Self {
        Self { state: Mutex::default(), lease, grace }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("registry")
    }

    /// Puts a client whole, held by its controller's open stream.
    pub fn put_client(&self, id: &str, spec: Client) -> Result<(), PutError> {
        let hash = hex32(&spec.credential_sha256).ok_or(PutError::Invalid("credential_sha256 must be 64 hex digits"))?;
        let mut destinations = HashMap::new();
        for named in &spec.destinations {
            let target =
                destination(&format!("{}:{}", named.host, named.port)).ok_or(PutError::Invalid("a destination host is not valid"))?;
            if destinations.insert(target, named.action).is_some_and(|action| action != named.action) {
                return Err(PutError::Invalid("a destination is named twice with different actions"));
            }
        }
        let private = spec
            .private
            .iter()
            .map(|text| destination(text))
            .collect::<Option<_>>()
            .ok_or(PutError::Invalid("a private destination is not host:port"))?;
        let unnamed = match &spec.unnamed {
            None => HashSet::new(),
            Some(unnamed) if unnamed.action != Action::Tunnel => {
                return Err(PutError::Invalid("a destination the client does not name may only be tunnelled"));
            }
            Some(unnamed) if unnamed.ports.is_empty() => return Err(PutError::Invalid("unnamed needs at least one port")),
            Some(unnamed) => unnamed.ports.iter().copied().collect(),
        };
        if spec.controller.is_empty() {
            return Err(PutError::Invalid("the controller id is empty"));
        }
        let lease = spec.lease_seconds.map(Duration::from_secs).unwrap_or(self.lease);
        let mut state = self.state();
        if !state.controllers.contains_key(&spec.controller) {
            return Err(PutError::NotConnected);
        }
        // Clients whose connections have all closed are forgotten.
        let now = Instant::now();
        state.clients.retain(|_, held| held.close.borrow().is_none_or(|close| now < close));
        if state.clients.get(id).is_some_and(|held| held.spec.controller != spec.controller) {
            return Err(PutError::OtherController);
        }
        // A put again lifts the deadline of the connections already open.
        let (close, epoch) = match state.clients.remove(id) {
            Some(held) => {
                held.close.send_replace(None);
                (held.close, held.epoch)
            }
            None => {
                state.epochs += 1;
                (watch::Sender::new(None), state.epochs)
            }
        };
        state.clients.insert(id.to_owned(), ClientEntry { spec, hash, destinations, private, unnamed, lease, expires: None, close, epoch });
        Ok(())
    }

    /// A stream of the controller's opened: its clients whose lease has not
    /// lapsed are held again.
    pub fn controller_opened(&self, controller: &str) {
        let mut state = self.state();
        *state.controllers.entry(controller.to_owned()).or_default() += 1;
        let now = Instant::now();
        for held in state.clients.values_mut().filter(|held| held.spec.controller == controller) {
            if held.expires.is_some_and(|expires| now < expires) {
                held.expires = None;
                held.close.send_replace(None);
            }
        }
    }

    /// A stream of the controller's closed: once none is left open, each of
    /// its clients' leases starts.
    pub fn controller_closed(&self, controller: &str) {
        let mut state = self.state();
        let Some(open) = state.controllers.get_mut(controller) else { return };
        *open -= 1;
        if *open > 0 {
            return;
        }
        state.controllers.remove(controller);
        let now = Instant::now();
        for held in state.clients.values_mut().filter(|held| held.spec.controller == controller && held.expires.is_none()) {
            let expires = now + held.lease;
            held.expires = Some(expires);
            held.close.send_replace(Some(expires + self.grace));
        }
    }

    /// Deletes the controller's clients that `keep` leaves out.
    pub fn reconcile(&self, controller: &str, keep: &HashSet<String>) {
        let mut state = self.state();
        let dropped: Vec<String> = state
            .clients
            .iter()
            .filter(|(id, held)| held.spec.controller == controller && !keep.contains(*id))
            .map(|(id, _)| id.clone())
            .collect();
        let close = Instant::now() + self.grace;
        for id in dropped {
            if let Some(held) = state.clients.remove(&id) {
                held.close.send_replace(Some(close));
            }
        }
    }

    /// Removes the client at once: requests on its open connections are
    /// refused from now on, and the connections close after the grace, so
    /// streams already answered can finish. A lapsed lease, by contrast, lets
    /// requests continue until the close, since a driver may only be late.
    pub fn delete_client(&self, id: &str) -> bool {
        let Some(held) = self.state().clients.remove(id) else { return false };
        held.close.send_replace(Some(Instant::now() + self.grace));
        true
    }

    pub fn put_credential(&self, id: &str, spec: Credential) -> Result<(), PutError> {
        let destinations = spec
            .destinations
            .iter()
            .map(|text| destination(text))
            .collect::<Option<_>>()
            .ok_or(PutError::Invalid("a destination is not host:port"))?;
        let name = HeaderName::from_bytes(spec.header.name.to_ascii_lowercase().as_bytes())
            .ok()
            .filter(|name| !RESERVED_HEADERS.contains(&name.as_str()) && !name.as_str().starts_with("proxy-"))
            .ok_or(PutError::Invalid("the header name is not one a credential may be written as"))?;
        if spec.material.0.contains(['\r', '\n']) {
            return Err(PutError::Invalid("the material contains CR or LF"));
        }
        let text = match &spec.header.form {
            Form::Bearer => format!("Bearer {}", spec.material.0),
            Form::Basic { username } if username.contains(':') => return Err(PutError::Invalid("a basic username cannot contain ':'")),
            Form::Basic { username } => format!("Basic {}", STANDARD.encode(format!("{username}:{}", spec.material.0))),
            Form::Raw => spec.material.0.clone(),
        };
        let mut value = HeaderValue::from_str(&text).map_err(|_| PutError::Invalid("the material is not a valid header value"))?;
        value.set_sensitive(true);
        let mut state = self.state();
        if let Some(held) = state.credentials.get(id) {
            if held.spec == spec {
                return Ok(());
            }
            if spec.generation <= held.spec.generation {
                return Err(PutError::Conflict("a credential put must be identical or of a newer generation"));
            }
        }
        state.credentials.insert(id.to_owned(), CredentialEntry { spec, destinations, name, value });
        Ok(())
    }

    pub fn delete_credential(&self, id: &str) -> bool {
        self.state().credentials.remove(id).is_some()
    }

    /// A binding may name a client or credential not yet put; it takes
    /// effect once both are.
    pub fn put_binding(&self, id: &str, binding: Binding) -> Result<(), PutError> {
        self.state().bindings.insert(id.to_owned(), binding);
        Ok(())
    }

    pub fn delete_binding(&self, id: &str) -> bool {
        self.state().bindings.remove(id).is_some()
    }

    /// Identifies the client from its `Proxy-Authorization` and finds what it
    /// may do with `target`.
    pub fn admit(&self, proxy_authorization: Option<&HeaderValue>, target: &Target) -> Result<Admission, Admit> {
        let (id, secret) = proxy_authorization.and_then(basic).ok_or(Admit::Unauthenticated)?;
        // Hashed before the lookup, so an unknown id takes as long as a wrong secret.
        let presented: [u8; 32] = Sha256::digest(secret.as_bytes()).into();
        let state = self.state();
        let now = Instant::now();
        let entry =
            state.clients.get(&id).filter(|entry| entry.expires.is_none_or(|expires| now < expires)).ok_or(Admit::Unauthenticated)?;
        if !bool::from(presented.ct_eq(&entry.hash)) {
            return Err(Admit::Unauthenticated);
        }
        let not_named = || Admit::NotNamed { client: id.clone(), group: entry.spec.group.clone() };
        let action = match entry.destinations.get(target) {
            Some(action) => *action,
            None if entry.unnamed.contains(&target.1) => Action::Tunnel,
            None => return Err(not_named()),
        };
        Ok(Admission {
            group: entry.spec.group.clone(),
            action,
            private: entry.private.contains(target),
            close: entry.close.subscribe(),
            epoch: entry.epoch,
            client: id,
        })
    }

    /// Checks again, for one request inside a terminated connection, that the
    /// client still terminates `target` (a lapsed lease does not stop requests
    /// on a connection already open; its closing does), and returns the headers the request
    /// gets, in credential id order: each from a credential bound to the
    /// client that names the target and has not expired.
    pub fn request(&self, client: &str, epoch: u64, target: &Target) -> Result<Vec<(HeaderName, HeaderValue)>, Admit> {
        let state = self.state();
        let entry = state.clients.get(client).filter(|entry| entry.epoch == epoch).ok_or(Admit::Unauthenticated)?;
        if entry.destinations.get(target) != Some(&Action::Terminate) {
            return Err(Admit::NotNamed { client: client.to_owned(), group: entry.spec.group.clone() });
        }
        let now = OffsetDateTime::now_utc();
        let bound: BTreeMap<&str, &CredentialEntry> = state
            .bindings
            .values()
            .filter(|binding| binding.client == client)
            .filter_map(|binding| state.credentials.get_key_value(&binding.credential))
            .filter(|(_, credential)| credential.destinations.contains(target))
            .filter(|(_, credential)| credential.spec.expires_at.is_none_or(|expires| expires > now))
            .map(|(id, credential)| (id.as_str(), credential))
            .collect();
        Ok(bound.into_values().map(|credential| (credential.name.clone(), credential.value.clone())).collect())
    }
}

/// `Basic base64(id:secret)` as `(id, secret)`.
fn basic(value: &HeaderValue) -> Option<(String, String)> {
    let text = value.to_str().ok()?;
    let (scheme, encoded) = text.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = String::from_utf8(STANDARD.decode(encoded.trim()).ok()?).ok()?;
    let (id, secret) = decoded.split_once(':')?;
    Some((id.to_owned(), secret.to_owned()))
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut bytes = [0; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(bytes)
}
