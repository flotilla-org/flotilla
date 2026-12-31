//! flotillad as purser's controller: each captured vessel's client, the credentials it puts and
//! their bindings to clients, kept at the purser a scope names through this account's Tender.
//!
//! One control stream per purser is held open while this daemon keeps anything there; purser
//! keeps this controller's clients for as long as it is open. When it ends it is opened again at
//! once, up to a limit of failures in a row, and every (re)connect puts all this daemon holds
//! there and then the full set of its clients, so purser drops any client the set leaves out.
//! Past the limit the next put opens it again. There is no other timer: purser's lease covers
//! the gap.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex as StdMutex, Weak},
};

use flotilla_credentials::capture::{CapturedCredential, CapturedEgress, HeaderForm};
use flotilla_environment::environment::{EgressCapture, VesselError};
use futures::future::BoxFuture;
use purser_types::{Action, Binding, Client, Control, ControlError, Credential, Destination, Form, Header, Material, Unnamed};
use sha2::Digest;
use tender_client::ControlError as TenderError;
use tender_types::{api::BindingEntry, BindingState, UnavailableReason};
use tokio::{sync::Mutex, task::JoinHandle};
use tracing::{info, warn};

use super::tender_link::TenderControl;

/// The names purser publishes its endpoints under, in its scope.
pub(crate) const CONTROL: &str = "purser/control";
pub(crate) const PROXY: &str = "purser/proxy";
/// Reconnects in a row that may fail after the control stream ends, before waiting for the next put.
const RECONNECT_LIMIT: u32 = 3;
/// The code purser refuses a client put with while it holds no event stream of its controller, as
/// one that started again does until the controller has reconnected.
const NOT_CONNECTED: &str = "controller_not_connected";

/// A purser's two endpoints, as this host's Tender binds them.
#[derive(Clone)]
pub(crate) struct Endpoints {
    pub control: PathBuf,
    pub proxy: PathBuf,
}

/// Captured vessels' clients and credentials, at the pursers their scopes name.
pub(crate) struct Purser {
    resolver: Resolver,
    /// This daemon's identity at every purser.
    controller: String,
    links: StdMutex<BTreeMap<String, Arc<Link>>>,
    vessels: StdMutex<BTreeMap<String, Captured>>,
}

/// A captured vessel: the purser it uses and its client there.
#[derive(Clone)]
struct Captured {
    scope: String,
    client: String,
}

impl Purser {
    pub(crate) fn new(tender: Result<PathBuf, String>, controller: String) -> Arc<Self> {
        Arc::new(Self { resolver: Resolver::Tender(tender), controller, links: StdMutex::default(), vessels: StdMutex::default() })
    }

    /// `scope`'s purser as this host's Tender binds it, or why it does not resolve.
    pub(crate) async fn resolve(&self, scope: &str) -> Result<Endpoints, VesselError> {
        self.resolver.resolve(scope).await
    }

    /// Captures `environment`'s egress to `scope`'s purser under a fresh client of `group`, which
    /// `apply` hands the vessel before anything in it reaches out. Of private addresses the client
    /// reaches the `host:port`s in `private` and those of the credentials bound to it. A vessel
    /// captured before (re-adoption) takes a new secret under the same client, which outlives a
    /// failure here; any other's goes with it.
    pub(crate) async fn capture(
        &self,
        environment: &str,
        scope: &str,
        private: &[String],
        group: Option<String>,
        apply: impl AsyncFnOnce(&EgressCapture) -> Result<(), VesselError>,
    ) -> Result<(), VesselError> {
        let endpoints = self.resolve(scope).await?;
        let link = self.link(scope);
        let client = format!("{}/{environment}", self.controller);
        let secret = secret();
        let mut spec = Client {
            controller: self.controller.clone(),
            group,
            credential_sha256: format!("{:x}", sha2::Sha256::digest(secret.as_bytes())),
            // Bound credentials name their destinations, which purser then ends TLS for.
            destinations: Vec::new(),
            private: Vec::new(),
            // Any public HTTPS host is spliced unread; nothing is injected unless bound.
            unnamed: Some(Unnamed { action: Action::Tunnel, ports: vec![443] }),
            lease_seconds: None,
        };
        for named in private {
            let (host, port) = purser_types::destination(named).ok_or_else(|| format!("private host {named} is not host:port"))?;
            // Named, so that a port `unnamed` leaves out is reached too.
            reach(&mut spec, host, port, Action::Tunnel);
        }
        let ca_pem = link.put_client(&client, spec).await?;
        let capture = EgressCapture { upstream: endpoints.proxy, ca_pem, proxy_authorization: format!("{client}:{secret}") };
        if let Err(error) = apply(&capture).await {
            // One captured before is still `release`'s to forget.
            if !self.captured(environment) {
                if let Err(forgotten) = link.forget(&client).await {
                    warn!(%environment, error = %forgotten, "the client of a vessel that was not captured stays at purser until its lease lapses");
                }
            }
            return Err(error.within(format_args!("capture the vessel's egress through purser `{scope}`")));
        }
        self.vessels.lock().expect("captured vessels").insert(environment.to_owned(), Captured { scope: scope.to_owned(), client });
        info!(%environment, %scope, "vessel egress captured");
        Ok(())
    }

    /// Deletes `environment`'s client, its bindings and its own credentials; shared credentials stay.
    pub(crate) async fn release(&self, environment: &str) -> Result<(), String> {
        let Some(captured) = self.vessels.lock().expect("captured vessels").get(environment).cloned() else { return Ok(()) };
        self.link(&captured.scope).forget(&captured.client).await?;
        self.vessels.lock().expect("captured vessels").remove(environment);
        Ok(())
    }

    /// [`CapturedEgress::put`], saying whether purser refused it or gave no answer.
    pub(crate) async fn put_credential(&self, environment: &str, credential: CapturedCredential<'_>) -> Result<(), VesselError> {
        let captured = self
            .vessels
            .lock()
            .expect("captured vessels")
            .get(environment)
            .cloned()
            .ok_or_else(|| format!("environment {environment} is not captured"))?;
        let owner = if credential.shared { self.controller.as_str() } else { captured.client.as_str() };
        // Purser's generations only rise; this daemon's clock orders its own puts.
        let generation = u64::try_from(flotilla_resources::clock::now().timestamp_millis()).unwrap_or_default();
        let link = self.link(&captured.scope);
        let mut named = BTreeSet::new();
        for header in credential.headers {
            let mut id = format!("{owner}/{}@{}", credential.name, header.destination);
            // A credential at purser is one header, so another for the same destination is another.
            if !named.insert(header.destination.clone()) {
                id = format!("{id}/{}", header.name);
            }
            let spec = Credential {
                destinations: vec![header.destination.clone()],
                header: Header {
                    name: header.name.to_owned(),
                    form: match header.form {
                        HeaderForm::Bearer => Form::Bearer,
                        HeaderForm::Basic { username } => Form::Basic { username },
                        HeaderForm::Raw => Form::Raw,
                    },
                },
                material: Material(credential.material.to_owned()),
                generation,
                expires_at: None,
            };
            link.put_bound(&captured.client, &id, spec, credential.shared).await?;
            info!(%environment, credential = %id, destination = %header.destination, "credential put and bound at purser");
        }
        Ok(())
    }

    fn link(&self, scope: &str) -> Arc<Link> {
        let mut links = self.links.lock().expect("purser links");
        links
            .entry(scope.to_owned())
            .or_insert_with(|| {
                Arc::new_cyclic(|me| Link {
                    me: me.clone(),
                    scope: scope.to_owned(),
                    resolver: self.resolver.clone(),
                    controller: self.controller.clone(),
                    state: Mutex::default(),
                })
            })
            .clone()
    }
}

impl CapturedEgress for Purser {
    fn captured(&self, environment: &str) -> bool {
        self.vessels.lock().expect("captured vessels").contains_key(environment)
    }

    fn put<'a>(&'a self, environment: &'a str, credential: CapturedCredential<'a>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { Ok(self.put_credential(environment, credential).await?) })
    }
}

/// One purser: what this daemon keeps there, and its control stream.
struct Link {
    me: Weak<Link>,
    scope: String,
    resolver: Resolver,
    controller: String,
    state: Mutex<LinkState>,
}

#[derive(Default)]
struct LinkState {
    /// The control client while its event stream is open.
    control: Option<Arc<Control>>,
    ca_pem: String,
    held: Held,
    watch: Option<JoinHandle<()>>,
}

/// Everything this daemon keeps at one purser, put again on every (re)connect.
#[derive(Default)]
struct Held {
    clients: BTreeMap<String, Client>,
    credentials: BTreeMap<String, Credential>,
    /// Credentials of this daemon's own, for every client bound to them; the others go with their client.
    shared: BTreeSet<String>,
    bindings: BTreeMap<String, Binding>,
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Some(watch) = self.state.get_mut().watch.take() {
            watch.abort();
        }
    }
}

impl Link {
    /// Puts `client` and returns the CA its vessel trusts. A client put again (a re-capture) keeps
    /// reaching the destinations of the credentials still bound to it. When the put fails, what was
    /// held stays: the client as it was, with the secret its vessel has, or none.
    async fn put_client(&self, id: &str, mut client: Client) -> Result<String, VesselError> {
        let mut state = self.state.lock().await;
        let held = &state.held;
        let bound =
            held.bindings.values().filter(|binding| binding.client == id).filter_map(|binding| held.credentials.get(&binding.credential));
        for (host, port) in
            bound.flat_map(|credential| credential.destinations.iter().filter_map(|destination| purser_types::destination(destination)))
        {
            reach(&mut client, host, port, Action::Terminate);
        }
        let before = state.held.clients.insert(id.to_owned(), client.clone());
        let put = match self.connected(&mut state).await {
            Ok(control) => control.put_client(id, &client).await.map_err(|error| self.failed("client", error)),
            Err(error) => Err(error),
        };
        if put.is_err() {
            match before {
                Some(before) => state.held.clients.insert(id.to_owned(), before),
                None => state.held.clients.remove(id),
            };
        }
        put.map(|()| state.ca_pem.clone())
    }

    /// Puts `credential` and binds it to `client`, which then ends TLS for its destinations and
    /// reaches them on private addresses.
    async fn put_bound(&self, client: &str, id: &str, credential: Credential, shared: bool) -> Result<(), VesselError> {
        let mut state = self.state.lock().await;
        let held = &mut state.held;
        let mut spec = held.clients.get(client).cloned().ok_or_else(|| format!("purser `{}` holds no client {client}", self.scope))?;
        for destination in &credential.destinations {
            let (host, port) =
                purser_types::destination(destination).ok_or_else(|| format!("credential destination {destination} is not host:port"))?;
            reach(&mut spec, host, port, Action::Terminate);
        }
        held.clients.insert(client.to_owned(), spec.clone());
        held.credentials.insert(id.to_owned(), credential.clone());
        if shared {
            held.shared.insert(id.to_owned());
        }
        let binding_id = format!("{client}+{id}");
        let binding = Binding { client: client.to_owned(), credential: id.to_owned() };
        held.bindings.insert(binding_id.clone(), binding.clone());
        let control = self.connected(&mut state).await?;
        control.put_credential(id, &credential).await.map_err(|error| self.failed("credential", error))?;
        control.put_client(client, &spec).await.map_err(|error| self.failed("client", error))?;
        control.put_binding(&binding_id, &binding).await.map_err(|error| self.failed("binding", error))
    }

    /// Deletes `client`, its bindings and the credentials that are its own.
    async fn forget(&self, client: &str) -> Result<(), VesselError> {
        let mut state = self.state.lock().await;
        let held = &mut state.held;
        held.clients.remove(client);
        let bindings: Vec<String> =
            held.bindings.iter().filter(|(_, binding)| binding.client == client).map(|(id, _)| id.clone()).collect();
        let prefix = format!("{client}/");
        let credentials: Vec<String> = held.credentials.keys().filter(|id| id.starts_with(&prefix)).cloned().collect();
        for id in &bindings {
            held.bindings.remove(id);
        }
        for id in &credentials {
            held.credentials.remove(id);
        }
        // Not connected: nothing to delete now, and the next connect's full set drops the client.
        let Some(control) = state.control.clone() else { return Ok(()) };
        for id in &bindings {
            self.deleted("binding", control.delete_binding(id).await)?;
        }
        self.deleted("client", control.delete_client(client).await)?;
        for id in &credentials {
            self.deleted("credential", control.delete_credential(id).await)?;
        }
        Ok(())
    }

    /// The control client, opening the event stream and putting everything held when it is not open.
    async fn connected(&self, state: &mut LinkState) -> Result<Arc<Control>, VesselError> {
        if let Some(control) = &state.control {
            return Ok(control.clone());
        }
        let endpoints = self.resolver.resolve(&self.scope).await?;
        let control = Arc::new(Control::new(&endpoints.control).map_err(|error| self.failed("control", error))?);
        let (connected, events) = control.events(&self.controller).await.map_err(|error| self.failed("event stream", error))?;
        let status = control.status().await.map_err(|error| self.failed("status", error))?;
        let held = &state.held;
        for (id, credential) in &held.credentials {
            self.replayed("credential", id, control.put_credential(id, credential).await)?;
        }
        for (id, client) in &held.clients {
            self.replayed("client", id, control.put_client(id, client).await)?;
        }
        for (id, binding) in &held.bindings {
            self.replayed("binding", id, control.put_binding(id, binding).await)?;
        }
        let clients: Vec<String> = held.clients.keys().cloned().collect();
        control.put_controller_clients(&self.controller, &clients).await.map_err(|error| self.failed("full client set", error))?;
        info!(scope = %self.scope, boot_id = %connected.boot_id, clients = clients.len(), "purser control stream open");
        let me = self.me.clone();
        state.watch = Some(tokio::spawn(Box::pin(async move {
            let ended = events.ended().await;
            if let Some(link) = me.upgrade() {
                link.ended(ended.to_string()).await;
            }
        }) as BoxFuture<'static, ()>));
        state.ca_pem = status.ca_pem;
        state.control = Some(control.clone());
        Ok(control)
    }

    /// The control stream ended: open it again at once, up to the limit of failures in a row.
    fn ended(&self, reason: String) -> BoxFuture<'_, ()> {
        Box::pin(self.reconnect(reason))
    }

    async fn reconnect(&self, reason: String) {
        let mut state = self.state.lock().await;
        state.control = None;
        // This task is the watch: dropping its handle detaches it.
        state.watch = None;
        warn!(scope = %self.scope, %reason, "purser control stream ended; reconnecting");
        for attempt in 1..=RECONNECT_LIMIT {
            match self.connected(&mut state).await {
                Ok(_) => return,
                Err(error) => warn!(scope = %self.scope, attempt, %error, "purser reconnect failed"),
            }
        }
        warn!(scope = %self.scope, "purser unreachable after {RECONNECT_LIMIT} reconnects; the next put reconnects");
    }

    /// The outcome of putting a held `what` again. One purser refuses fails its own vessel's puts
    /// alone, never the connection every vessel shares.
    fn replayed(&self, what: &str, id: &str, outcome: Result<(), ControlError>) -> Result<(), VesselError> {
        match outcome.map_err(|error| self.failed(what, error)) {
            Err(VesselError::Refused(error)) => {
                warn!(%id, %error, "purser refused what this daemon holds there; going on without it");
                Ok(())
            }
            outcome => outcome,
        }
    }

    /// The outcome of deleting a `what`, which a purser that started again since no longer has.
    fn deleted(&self, what: &str, outcome: Result<(), ControlError>) -> Result<(), VesselError> {
        match outcome {
            Err(error) if error.status() != Some(404) => Err(self.failed(&format!("{what} deletion"), error)),
            _ => Ok(()),
        }
    }

    fn failed(&self, what: &str, error: ControlError) -> VesselError {
        let message = format!("purser `{}` {what}: {error}", self.scope);
        match error {
            ControlError::Refused { status, body } if status < 500 && body.code != NOT_CONNECTED => VesselError::Refused(message),
            _ => VesselError::Unanswered(message),
        }
    }
}

/// Where pursers are found.
#[derive(Clone)]
enum Resolver {
    /// Through the Bindings of this account's Tender, at its runtime directory.
    Tender(Result<PathBuf, String>),
    /// Endpoints given, by scope, which a test may move.
    #[cfg(test)]
    Fixed(Arc<StdMutex<BTreeMap<String, Endpoints>>>),
}

impl Resolver {
    async fn resolve(&self, scope: &str) -> Result<Endpoints, VesselError> {
        match self {
            Self::Tender(tender) => resolve(tender, scope).await,
            #[cfg(test)]
            Self::Fixed(endpoints) => endpoints
                .lock()
                .expect("fixed endpoints")
                .get(scope)
                .cloned()
                .ok_or_else(|| VesselError::Unanswered(format!("purser scope `{scope}` does not resolve"))),
        }
    }
}

/// `scope`'s purser as the Tender at `runtime` binds it.
async fn resolve(tender: &Result<PathBuf, String>, scope: &str) -> Result<Endpoints, VesselError> {
    let unresolved = |error: VesselError| error.within(format_args!("purser scope `{scope}` does not resolve"));
    let runtime = tender.as_ref().map_err(|reason| unresolved(format!("this host reaches no Tender instance: {reason}").into()))?;
    let bindings = TenderControl::open(runtime).map_err(|reason| unresolved(reason.into()))?.bindings().await.map_err(|error| {
        let message = format!("this host's Tender did not list its Bindings: {error}");
        unresolved(match error {
            TenderError::Refused { status, .. } if !status.is_server_error() => VesselError::Refused(message),
            _ => VesselError::Unanswered(message),
        })
    })?;
    let endpoint = |name: &str| bound(&bindings, scope, name).map_err(|error| unresolved(error.within(name)));
    Ok(Endpoints { control: endpoint(CONTROL)?, proxy: endpoint(PROXY)? })
}

/// The local endpoint of the available Binding of `scope`'s `name`. One missing is no refusal: the
/// vessel was placed by a scope that resolved, and a Tender or purser that starts again publishes
/// its endpoints anew.
fn bound(bindings: &[BindingEntry], scope: &str, name: &str) -> Result<PathBuf, VesselError> {
    let binding = bindings
        .iter()
        .filter(|binding| binding.publication.scope.0 == scope && binding.publication.name == name)
        .min_by_key(|binding| !matches!(binding.state, BindingState::Available { .. }));
    match binding.map(|binding| (&binding.state, binding.local_endpoint.as_path())) {
        Some((BindingState::Available { .. }, endpoint)) => Ok(endpoint.to_path_buf()),
        Some((BindingState::Unavailable { reason, .. }, _)) => Err(VesselError::Unanswered(match reason {
            UnavailableReason::PublisherUnavailable => "its publisher is unavailable".into(),
            UnavailableReason::RouteUnavailable => "no route reaches it".into(),
            UnavailableReason::Withdrawn => "it is withdrawn".into(),
        })),
        Some((BindingState::Revoked, _)) => Err("its audience no longer admits this machine".into()),
        None => Err(VesselError::Unanswered("this host holds no Binding of it".into())),
    }
}

/// Has `client` reach `host:port`, on a private address too, by `action`, or by ending TLS where it
/// already does.
fn reach(client: &mut Client, host: String, port: u16, action: Action) {
    let address = format!("{host}:{port}");
    if !client.private.contains(&address) {
        client.private.push(address);
    }
    match client.destinations.iter_mut().find(|named| named.host == host && named.port == port) {
        Some(named) if named.action == Action::Terminate => {}
        Some(named) => named.action = action,
        None => client.destinations.push(Destination { host, port, action }),
    }
}

/// A client secret: 244 random bits.
fn secret() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// A purser of its own, and a controller whose scopes resolve to endpoints a test gives it.
#[cfg(test)]
pub(super) mod testing {
    use std::{os::unix::fs::DirBuilderExt, path::Path};

    use base64::{engine::general_purpose::STANDARD, Engine};
    use purser::{authority, config::Config, Running};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixStream,
    };

    use super::*;

    pub(crate) type Fixed = Arc<StdMutex<BTreeMap<String, Endpoints>>>;

    /// A purser under `dir`'s directory `name`.
    pub(crate) async fn start_purser(dir: &Path, name: &str) -> (Running, Endpoints) {
        start_purser_with(dir, name, |_| {}).await
    }

    /// As [`start_purser`], its configuration changed by `adjust`.
    pub(crate) async fn start_purser_with(dir: &Path, name: &str, adjust: impl FnOnce(&mut Config)) -> (Running, Endpoints) {
        let private = dir.join(name);
        std::fs::DirBuilder::new().mode(0o700).create(&private).expect("purser directory");
        let (ca_certificate, ca_key) = authority::generate(&private, "Test proxy CA").expect("proxy CA");
        let endpoints = Endpoints { control: private.join("control.sock"), proxy: private.join("proxy.sock") };
        let mut config = Config {
            listen: None,
            proxy_socket: Some(endpoints.proxy.clone()),
            control_socket: endpoints.control.clone(),
            ca_certificate,
            ca_key,
            upstream_roots: None,
            lease_seconds: 3600,
            grace_seconds: 1,
            allow_loopback: false,
        };
        adjust(&mut config);
        (Running::start(&config).await.expect("purser starts"), endpoints)
    }

    /// The status purser answers a `CONNECT` to `destination` sent as `authorization`.
    pub(crate) async fn connect(proxy: &Path, destination: &str, authorization: &str) -> u16 {
        let mut stream = UnixStream::connect(proxy).await.expect("proxy socket");
        let request = format!(
            "CONNECT {destination} HTTP/1.1\r\nHost: {destination}\r\nProxy-Authorization: Basic {}\r\n\r\n",
            STANDARD.encode(authorization)
        );
        stream.write_all(request.as_bytes()).await.expect("CONNECT sent");
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.expect("response head"));
        }
        String::from_utf8(head).expect("ASCII head").split(' ').nth(1).and_then(|status| status.parse().ok()).expect("status")
    }

    /// The action purser's log gives the CONNECTs it answered, in order.
    pub(crate) fn connect_actions(logs: &flotilla_log_testkit::Logs) -> Vec<String> {
        logs.lines()
            .iter()
            .filter(|line| line.contains("CONNECT answered"))
            .filter_map(|line| {
                line.split("action=")
                    .nth(1)
                    .and_then(|rest| rest.split([' ', '}', ':']).next())
                    .map(|action| action.trim_matches('"').to_owned())
            })
            .collect()
    }

    impl Purser {
        pub(crate) fn fixed(controller: &str) -> (Arc<Self>, Fixed) {
            let fixed = Fixed::default();
            let purser = Arc::new(Self {
                resolver: Resolver::Fixed(fixed.clone()),
                controller: controller.into(),
                links: StdMutex::default(),
                vessels: StdMutex::default(),
            });
            (purser, fixed)
        }

        /// The clients this controller keeps at `scope`'s purser, by id.
        pub(crate) async fn clients(&self, scope: &str) -> BTreeMap<String, Client> {
            self.link(scope).state.lock().await.held.clients.clone()
        }

        /// The credentials and bindings this controller holds at `scope`'s purser, by id.
        pub(crate) async fn held(&self, scope: &str) -> (Vec<String>, Vec<String>) {
            let link = self.link(scope);
            let state = link.state.lock().await;
            (state.held.credentials.keys().cloned().collect(), state.held.bindings.keys().cloned().collect())
        }

        /// What purser writes `material` in for this controller's vessels at `scope`: each
        /// destination, header and form.
        pub(crate) async fn writes(&self, scope: &str, material: &str) -> Vec<(String, String, Form)> {
            let link = self.link(scope);
            let state = link.state.lock().await;
            let credentials = state.held.credentials.values().filter(|credential| credential.material.0 == material);
            credentials
                .flat_map(|credential| {
                    let header = &credential.header;
                    credential.destinations.iter().map(|to| (to.clone(), header.name.clone(), header.form.clone()))
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use flotilla_credentials::capture::InjectedHeader;
    use purser::authority::{self, Authority};
    use tempfile::TempDir;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use tokio_rustls::{rustls::crypto::ring, TlsAcceptor};

    use super::{
        testing::{connect, connect_actions, start_purser, start_purser_with},
        *,
    };

    const SCOPE: &str = "fleet";
    // A port the vessel's client neither names nor tunnels unnamed.
    const UNNAMED: &str = "unnamed.example:80";

    fn controller(endpoints: &Endpoints) -> (Arc<Purser>, testing::Fixed) {
        let (purser, fixed) = Purser::fixed("node-a");
        fixed.lock().expect("fixed endpoints").insert(SCOPE.to_owned(), endpoints.clone());
        (purser, fixed)
    }

    /// Captures `environment`, returning what its vessel was handed.
    async fn captured(purser: &Purser, environment: &str) -> EgressCapture {
        let mut handed = None;
        purser
            .capture(environment, SCOPE, &[], Some("convoy".into()), async |capture| {
                handed = Some(capture.clone());
                Ok(())
            })
            .await
            .expect("captured");
        handed.expect("the vessel was handed its capture")
    }

    // Behaviour: a captured vessel is handed purser's proxy endpoint and CA, and a client
    // secret purser admits; releasing the vessel deletes the client, after which it is refused.
    #[tokio::test(start_paused = true)]
    async fn a_captured_vessel_is_admitted_by_purser_until_it_is_released() {
        let dir = TempDir::new().expect("temporary directory");
        let (_running, endpoints) = start_purser(dir.path(), "one").await;
        let (purser, _) = controller(&endpoints);

        let capture = captured(&purser, "env-1").await;
        let admitted = connect(&endpoints.proxy, UNNAMED, &capture.proxy_authorization).await;
        purser.release("env-1").await.expect("released");
        let released = connect(&endpoints.proxy, UNNAMED, &capture.proxy_authorization).await;

        assert_eq!(capture.upstream, endpoints.proxy);
        assert!(capture.ca_pem.contains("BEGIN CERTIFICATE"), "{}", capture.ca_pem);
        assert_eq!(admitted, 403, "authenticated, and refused only the unnamed destination");
        assert_eq!(released, 407);
    }

    // Behaviour: a vessel that could not be handed its capture leaves no client at purser and
    // is not captured.
    #[tokio::test(start_paused = true)]
    async fn a_capture_the_vessel_refuses_leaves_no_client() {
        let dir = TempDir::new().expect("temporary directory");
        let (_running, endpoints) = start_purser(dir.path(), "one").await;
        let (purser, _) = controller(&endpoints);
        let mut handed = None;

        let refused = purser
            .capture("env-1", SCOPE, &[], None, async |capture| {
                handed = Some(capture.proxy_authorization.clone());
                Err("no transparent proxy".into())
            })
            .await;

        let authorization = handed.expect("the vessel was offered its capture");
        assert!(refused.expect_err("refused").to_string().contains("no transparent proxy"));
        assert!(!purser.captured("env-1"));
        assert_eq!(connect(&endpoints.proxy, UNNAMED, &authorization).await, 407);
    }

    // Behaviour: a scope that does not resolve refuses the capture before the vessel is handed anything.
    #[tokio::test(start_paused = true)]
    async fn a_scope_that_does_not_resolve_refuses_the_capture() {
        let dir = TempDir::new().expect("temporary directory");
        let (_running, endpoints) = start_purser(dir.path(), "one").await;
        let (purser, _) = controller(&endpoints);
        let mut applied = false;

        let refused = purser
            .capture("env-1", "elsewhere", &[], None, async |_| {
                applied = true;
                Ok(())
            })
            .await;

        assert!(refused.expect_err("refused").to_string().contains("purser scope `elsewhere` does not resolve"));
        assert!(!applied);
    }

    /// Whether `endpoints`' purser comes to admit `capture`'s vessel. The reconnect is the
    /// controller's own task: this waits for its outcome, with no timer, so paused time never jumps
    /// under the reconnect's socket traffic.
    async fn admitted_in_time(endpoints: &Endpoints, capture: &EgressCapture) -> bool {
        for _ in 0..1000 {
            if connect(&endpoints.proxy, UNNAMED, &capture.proxy_authorization).await == 403 {
                return true;
            }
            tokio::task::yield_now().await;
        }
        false
    }

    // Behaviour: when purser's control stream ends, the controller reconnects at once to the
    // purser its scope now names and puts all it holds there, so a vessel captured before is
    // admitted by the purser that replaced the first.
    #[tokio::test(start_paused = true)]
    async fn a_replaced_purser_is_given_the_full_set_on_reconnect() {
        let dir = TempDir::new().expect("temporary directory");
        let (first, endpoints) = start_purser(dir.path(), "one").await;
        let (purser, fixed) = controller(&endpoints);
        let capture = captured(&purser, "env-1").await;
        let (_second, replaced) = start_purser(dir.path(), "two").await;
        let unknown_before = connect(&replaced.proxy, UNNAMED, &capture.proxy_authorization).await;
        fixed.lock().expect("fixed endpoints").insert(SCOPE.to_owned(), replaced.clone());

        first.stop().await.expect("first purser stops");
        let admitted = admitted_in_time(&replaced, &capture).await;

        assert_eq!(unknown_before, 407);
        assert!(admitted, "the replaced purser never admitted the captured vessel");
    }
    // Behaviour: a vessel captured again (re-adoption) keeps purser ending TLS for the
    // destinations of the credentials still bound to it, rather than tunnelling them unsigned.
    #[tokio::test(start_paused = true)]
    async fn a_recaptured_vessel_keeps_its_bound_destinations_terminated() {
        let dir = TempDir::new().expect("temporary directory");
        let (_running, endpoints) = start_purser(dir.path(), "one").await;
        let (purser, _) = controller(&endpoints);
        let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
        // The current-thread runtime runs purser's tasks on this thread, under this default.
        let _logging = tracing::dispatcher::set_default(&dispatch);
        captured(&purser, "env-1").await;
        let header = InjectedHeader { destination: "localhost:1".into(), name: "authorization", form: HeaderForm::Bearer };
        let credential = CapturedCredential { name: "forge", shared: false, headers: vec![header], material: "token" };
        purser.put("env-1", credential).await.expect("credential put");

        let again = captured(&purser, "env-1").await;
        connect(&endpoints.proxy, "localhost:1", &again.proxy_authorization).await;

        assert_eq!(connect_actions(&logs), ["terminate"]);
    }
    // Behaviour: a captured vessel reaches a public HTTPS host no credential names through a
    // tunnel, while a destination a bound credential names is terminated.
    #[tokio::test(start_paused = true)]
    async fn an_unnamed_https_host_is_tunnelled_and_a_bound_one_terminated() {
        let dir = TempDir::new().expect("temporary directory");
        let (_running, endpoints) = start_purser(dir.path(), "one").await;
        let (purser, _) = controller(&endpoints);
        let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
        // The current-thread runtime runs purser's tasks on this thread, under this default.
        let _logging = tracing::dispatcher::set_default(&dispatch);
        let capture = captured(&purser, "env-1").await;
        let header = InjectedHeader { destination: "localhost:1".into(), name: "authorization", form: HeaderForm::Bearer };
        let credential = CapturedCredential { name: "forge", shared: false, headers: vec![header], material: "token" };
        purser.put("env-1", credential).await.expect("credential put");

        // localhost stands in for a public host: admitted without dialling anything real, then
        // refused only by purser's private-address rule.
        connect(&endpoints.proxy, "localhost:443", &capture.proxy_authorization).await;
        connect(&endpoints.proxy, "localhost:1", &capture.proxy_authorization).await;

        assert_eq!(connect_actions(&logs), ["tunnel", "terminate"]);
    }

    /// An HTTPS server for `localhost` on a port of its own, under `certificate` and `key`'s CA,
    /// which answers a request with the authorization it carried.
    // rustls deprecates ring's provider for lacking post-quantum key exchange; the workspace selects it.
    #[allow(deprecated)]
    async fn forge(certificate: &Path, key: &Path) -> u16 {
        let authority = Authority::load(certificate, key, Arc::new(ring::default_provider())).expect("forge authority");
        let acceptor = TlsAcceptor::from(authority.server_config("localhost", true, vec![b"http/1.1".to_vec()]).expect("forge TLS"));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("forge listener");
        let port = listener.local_addr().expect("forge address").port();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                // Purser may hold one connection open while it sends on another.
                tokio::spawn(async move {
                    let Ok(mut stream) = acceptor.accept(stream).await else { return };
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        let Ok(byte) = stream.read_u8().await else { return };
                        head.push(byte);
                    }
                    let head = String::from_utf8(head).expect("ASCII head");
                    let signed = head.lines().find_map(|line| line.strip_prefix("authorization: ")).unwrap_or("none");
                    let answer = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{signed}", signed.len());
                    stream.write_all(answer.as_bytes()).await.expect("answer");
                    let _ = stream.shutdown().await;
                });
            }
        });
        port
    }

    // Behaviour: a captured vessel reaches the private address of a credential bound to it, whose
    // request purser signs and the forge answers, and still does once captured again. A private
    // address neither bound nor declared is refused. Loopback stands in for the lab's network,
    // which this purser counts as private.
    #[tokio::test]
    async fn a_bound_forge_on_a_private_address_answers_and_an_undeclared_one_is_refused() {
        let dir = TempDir::new().expect("temporary directory");
        let (forge_ca, forge_key) = authority::generate(dir.path(), "Test forge CA").expect("forge CA");
        let port = forge(&forge_ca, &forge_key).await;
        let (running, endpoints) = start_purser_with(dir.path(), "one", |config| {
            config.listen = Some("127.0.0.1:0".parse().expect("address"));
            config.upstream_roots = Some(forge_ca);
            config.allow_loopback = true;
        })
        .await;
        let (purser, _) = controller(&endpoints);
        captured(&purser, "env-1").await;
        let header = InjectedHeader {
            destination: format!("localhost:{port}"),
            name: "authorization",
            form: HeaderForm::Basic { username: "crew".into() },
        };
        let credential = CapturedCredential { name: "lab-forgejo", shared: false, headers: vec![header], material: "token" };
        purser.put("env-1", credential).await.expect("credential put");
        let capture = captured(&purser, "env-1").await;

        let (client, secret) = capture.proxy_authorization.split_once(':').expect("client:secret");
        let proxy = reqwest::Proxy::all(format!("http://{}", running.address().expect("TCP listener"))).expect("proxy");
        let vessel = rigging_tls::client_builder()
            .proxy(proxy.basic_auth(client, secret))
            .add_root_certificate(reqwest::Certificate::from_pem(capture.ca_pem.as_bytes()).expect("purser's CA"))
            .build()
            .expect("the vessel's HTTP client");
        let answer = vessel.get(format!("https://localhost:{port}/")).send().await.expect("the forge answers");
        let undeclared = connect(&endpoints.proxy, "127.0.0.1:443", &capture.proxy_authorization).await;

        // crew:token
        assert_eq!(answer.text().await.expect("the signed request"), "Basic Y3Jldzp0b2tlbg==");
        assert_eq!(undeclared, 403);
    }

    // Behaviour: a private host its instance declares is reached on the port it is declared with
    // and no other, written in any case and any number of times; purser still never reaches its own
    // host's loopback for being declared.
    #[tokio::test]
    async fn a_declared_private_host_is_reached_on_its_port_alone() {
        let dir = TempDir::new().expect("temporary directory");
        let (_running, endpoints) = start_purser_with(dir.path(), "one", |config| config.allow_loopback = true).await;
        let (_strict, never_loopback) = start_purser(dir.path(), "strict").await;
        let (purser, fixed) = controller(&endpoints);
        fixed.lock().expect("fixed endpoints").insert("strict".into(), never_loopback.clone());
        let cache = TcpListener::bind("127.0.0.1:0").await.expect("cache listener");
        let undeclared = TcpListener::bind("127.0.0.1:0").await.expect("undeclared listener");
        let port = |listener: &TcpListener| listener.local_addr().expect("address").port();
        let private = [format!("LocalHost:{}", port(&cache)), format!("localhost:{}", port(&cache))];

        let mut reached = Vec::new();
        for (scope, proxy) in [(SCOPE, &endpoints.proxy), ("strict", &never_loopback.proxy)] {
            let mut authorization = String::new();
            purser
                .capture("env-1", scope, &private, None, async |capture| {
                    authorization.clone_from(&capture.proxy_authorization);
                    Ok(())
                })
                .await
                .expect("captured");
            for destination in [&cache, &undeclared] {
                reached.push(connect(proxy, &format!("localhost:{}", port(destination)), &authorization).await);
            }
            reached.push(connect(proxy, "localhost:443", &authorization).await);
        }

        assert_eq!(reached, [200, 403, 403, 403, 403, 403]);
    }

    // Behaviour: a purser that gives no answer fails the capture as unanswered and one that refuses
    // it as refused; either way nothing of the vessel stays held, so no reconnect puts it again.
    #[tokio::test(start_paused = true)]
    async fn a_failed_capture_says_whether_purser_answered_and_holds_no_client() {
        let dir = TempDir::new().expect("temporary directory");
        let (running, endpoints) = start_purser(dir.path(), "one").await;
        // Its client of `env-1` has the id of `node-a`'s of `b/env-1`, which purser then refuses.
        let (other, other_fixed) = Purser::fixed("node-a/b");
        other_fixed.lock().expect("fixed endpoints").insert(SCOPE.to_owned(), endpoints.clone());
        let others = captured(&other, "env-1").await;
        let (purser, _) = controller(&endpoints);

        let refused = purser.capture("b/env-1", SCOPE, &[], None, async |_| Ok(())).await;
        let held_refused = purser.clients(SCOPE).await;
        let still_admitted = connect(&endpoints.proxy, UNNAMED, &others.proxy_authorization).await;
        running.stop().await.expect("purser stops");
        let (unreached, _) = controller(&endpoints);
        let unanswered = unreached.capture("env-2", SCOPE, &[], None, async |_| Ok(())).await;
        let held_unanswered = unreached.clients(SCOPE).await;

        assert!(matches!(&refused, Err(VesselError::Refused(why)) if why.contains("other_controller")), "{refused:?}");
        assert!(matches!(unanswered, Err(VesselError::Unanswered(_))), "{unanswered:?}");
        assert_eq!(still_admitted, 403, "the client whose id was asked for stays its own controller's");
        assert!(held_refused.is_empty() && held_unanswered.is_empty(), "{held_refused:?} {held_unanswered:?}");
    }

    // Behaviour: a credential purser refuses fails its own put alone. The purser that replaces that
    // one still takes the rest of what is held, and captures other vessels.
    #[tokio::test(start_paused = true)]
    async fn a_refused_credential_costs_no_other_vessel_its_capture() {
        let dir = TempDir::new().expect("temporary directory");
        let (first, endpoints) = start_purser(dir.path(), "one").await;
        let (purser, fixed) = controller(&endpoints);
        let capture = captured(&purser, "env-1").await;
        let header = InjectedHeader { destination: "localhost:1".into(), name: "authorization", form: HeaderForm::Bearer };
        let credential = CapturedCredential { name: "account", shared: true, headers: vec![header], material: "to\nken" };

        let refused = purser.put_credential("env-1", credential).await;
        let (_second, replaced) = start_purser(dir.path(), "two").await;
        fixed.lock().expect("fixed endpoints").insert(SCOPE.to_owned(), replaced.clone());
        first.stop().await.expect("first purser stops");
        let admitted = admitted_in_time(&replaced, &capture).await;

        assert!(matches!(refused, Err(VesselError::Refused(_))), "{refused:?}");
        assert!(admitted, "the refused credential kept the replaced purser from the captured vessel");
        captured(&purser, "env-2").await;
    }

    // Behaviour: a vessel whose client purser no longer has, as one that started again under the
    // release does not, is released all the same.
    #[tokio::test(start_paused = true)]
    async fn a_vessel_whose_client_purser_lost_is_released() {
        let dir = TempDir::new().expect("temporary directory");
        let (_running, endpoints) = start_purser(dir.path(), "one").await;
        let (purser, _) = controller(&endpoints);
        captured(&purser, "env-1").await;
        Control::new(&endpoints.control).expect("control").delete_client("node-a/env-1").await.expect("client lost");

        purser.release("env-1").await.expect("released");

        assert!(!purser.captured("env-1"));
    }

    // Behaviour: a vessel captured before whose capture again gets no answer keeps the client and
    // secret it has, for the purser that comes back, until it is released. A credential put
    // meanwhile is unanswered too.
    #[tokio::test(start_paused = true)]
    async fn a_recapture_without_an_answer_keeps_the_vessels_client_until_its_release() {
        let dir = TempDir::new().expect("temporary directory");
        let (first, endpoints) = start_purser(dir.path(), "one").await;
        let (purser, fixed) = controller(&endpoints);
        let capture = captured(&purser, "env-1").await;
        let before = purser.clients(SCOPE).await;
        first.stop().await.expect("purser stops");

        let again = purser.capture("env-1", SCOPE, &[], None, async |_| Ok(())).await;
        let after = purser.clients(SCOPE).await;
        let header = InjectedHeader { destination: "localhost:1".into(), name: "authorization", form: HeaderForm::Bearer };
        let credential = CapturedCredential { name: "forge", shared: false, headers: vec![header], material: "token" };
        let put = purser.put_credential("env-1", credential).await;
        let (_second, replaced) = start_purser(dir.path(), "two").await;
        fixed.lock().expect("fixed endpoints").insert(SCOPE.to_owned(), replaced.clone());
        captured(&purser, "env-2").await;
        let admitted = connect(&replaced.proxy, UNNAMED, &capture.proxy_authorization).await;
        purser.release("env-1").await.expect("released");

        assert!(matches!(again, Err(VesselError::Unanswered(_))), "{again:?}");
        assert!(matches!(put, Err(VesselError::Unanswered(_))), "{put:?}");
        assert_eq!(after, before);
        assert_eq!(admitted, 403, "authenticated by the secret it was first given");
        assert_eq!(purser.clients(SCOPE).await.into_keys().collect::<Vec<_>>(), ["node-a/env-2"]);
    }
}
