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
use purser_types::{Action, Binding, Client, Control, Credential, Destination, Form, Header, Material, Unnamed};
use sha2::Digest;
use tender_types::{api::BindingEntry, BindingState, UnavailableReason};
use tokio::{sync::Mutex, task::JoinHandle};
use tracing::{info, warn};

use super::tender_link::TenderControl;

/// The names purser publishes its endpoints under, in its scope.
pub(crate) const CONTROL: &str = "purser/control";
pub(crate) const PROXY: &str = "purser/proxy";
/// Reconnects in a row that may fail after the control stream ends, before waiting for the next put.
const RECONNECT_LIMIT: u32 = 3;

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
    pub(crate) async fn resolve(&self, scope: &str) -> Result<Endpoints, String> {
        self.resolver.resolve(scope).await
    }

    /// Captures `environment`'s egress to `scope`'s purser under a fresh client of `group`, which
    /// `apply` hands the vessel before anything in it reaches out. A vessel captured before
    /// (re-adoption) takes a new secret under the same client.
    pub(crate) async fn capture(
        &self,
        environment: &str,
        scope: &str,
        group: Option<String>,
        apply: impl AsyncFnOnce(&EgressCapture) -> Result<(), VesselError>,
    ) -> Result<(), VesselError> {
        let endpoints = self.resolve(scope).await?;
        let link = self.link(scope);
        let client = format!("{}/{environment}", self.controller);
        let secret = secret();
        let spec = Client {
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
        let ca_pem = link.put_client(&client, spec).await?;
        let capture = EgressCapture { upstream: endpoints.proxy, ca_pem, proxy_authorization: format!("{client}:{secret}") };
        if let Err(error) = apply(&capture).await {
            if let Err(forgotten) = link.forget(&client).await {
                warn!(%environment, error = %forgotten, "the client of a vessel that was not captured stays at purser until its lease lapses");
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
        Box::pin(async move {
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
        })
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
    /// ending TLS for the destinations of the credentials still bound to it.
    async fn put_client(&self, id: &str, mut client: Client) -> Result<String, String> {
        let mut state = self.state.lock().await;
        let held = &state.held;
        let bound =
            held.bindings.values().filter(|binding| binding.client == id).filter_map(|binding| held.credentials.get(&binding.credential));
        for (host, port) in
            bound.flat_map(|credential| credential.destinations.iter().filter_map(|destination| purser_types::destination(destination)))
        {
            terminate(&mut client, host, port);
        }
        state.held.clients.insert(id.to_owned(), client.clone());
        let control = self.connected(&mut state).await?;
        control.put_client(id, &client).await.map_err(|error| self.refused("client", error))?;
        Ok(state.ca_pem.clone())
    }

    /// Puts `credential` and binds it to `client`, which then ends TLS for its destinations.
    async fn put_bound(&self, client: &str, id: &str, credential: Credential, shared: bool) -> Result<(), String> {
        let mut state = self.state.lock().await;
        let held = &mut state.held;
        let mut spec = held.clients.get(client).cloned().ok_or_else(|| format!("purser `{}` holds no client {client}", self.scope))?;
        let mut widened = false;
        for destination in &credential.destinations {
            let (host, port) =
                purser_types::destination(destination).ok_or_else(|| format!("credential destination {destination} is not host:port"))?;
            widened |= terminate(&mut spec, host, port);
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
        control.put_credential(id, &credential).await.map_err(|error| self.refused("credential", error))?;
        if widened {
            control.put_client(client, &spec).await.map_err(|error| self.refused("client", error))?;
        }
        control.put_binding(&binding_id, &binding).await.map_err(|error| self.refused("binding", error))
    }

    /// Deletes `client`, its bindings and the credentials that are its own.
    async fn forget(&self, client: &str) -> Result<(), String> {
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
            control.delete_binding(id).await.map_err(|error| self.refused("binding deletion", error))?;
        }
        control.delete_client(client).await.map_err(|error| self.refused("client deletion", error))?;
        for id in &credentials {
            control.delete_credential(id).await.map_err(|error| self.refused("credential deletion", error))?;
        }
        Ok(())
    }

    /// The control client, opening the event stream and putting everything held when it is not open.
    async fn connected(&self, state: &mut LinkState) -> Result<Arc<Control>, String> {
        if let Some(control) = &state.control {
            return Ok(control.clone());
        }
        let endpoints = self.resolver.resolve(&self.scope).await?;
        let control = Arc::new(Control::new(&endpoints.control).map_err(|error| self.refused("control", error))?);
        let (connected, events) = control.events(&self.controller).await.map_err(|error| self.refused("event stream", error))?;
        let status = control.status().await.map_err(|error| self.refused("status", error))?;
        let held = &state.held;
        for (id, credential) in &held.credentials {
            control.put_credential(id, credential).await.map_err(|error| self.refused("credential", error))?;
        }
        for (id, client) in &held.clients {
            control.put_client(id, client).await.map_err(|error| self.refused("client", error))?;
        }
        for (id, binding) in &held.bindings {
            control.put_binding(id, binding).await.map_err(|error| self.refused("binding", error))?;
        }
        let clients: Vec<String> = held.clients.keys().cloned().collect();
        control.put_controller_clients(&self.controller, &clients).await.map_err(|error| self.refused("full client set", error))?;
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

    fn refused(&self, what: &str, error: purser_types::ControlError) -> String {
        format!("purser `{}` {what}: {error}", self.scope)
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
    async fn resolve(&self, scope: &str) -> Result<Endpoints, String> {
        match self {
            Self::Tender(tender) => resolve(tender, scope).await,
            #[cfg(test)]
            Self::Fixed(endpoints) => endpoints
                .lock()
                .expect("fixed endpoints")
                .get(scope)
                .cloned()
                .ok_or_else(|| format!("purser scope `{scope}` does not resolve")),
        }
    }
}

/// `scope`'s purser as the Tender at `runtime` binds it.
async fn resolve(tender: &Result<PathBuf, String>, scope: &str) -> Result<Endpoints, String> {
    let unresolved = |reason: String| format!("purser scope `{scope}` does not resolve: {reason}");
    let runtime = tender.as_ref().map_err(|reason| unresolved(format!("this host reaches no Tender instance: {reason}")))?;
    let bindings = TenderControl::open(runtime)
        .map_err(unresolved)?
        .bindings()
        .await
        .map_err(|error| unresolved(format!("this host's Tender did not list its Bindings: {error}")))?;
    let endpoint = |name: &str| bound(&bindings, scope, name).map_err(|reason| unresolved(format!("{name}: {reason}")));
    Ok(Endpoints { control: endpoint(CONTROL)?, proxy: endpoint(PROXY)? })
}

/// The local endpoint of the available Binding of `scope`'s `name`.
fn bound(bindings: &[BindingEntry], scope: &str, name: &str) -> Result<PathBuf, String> {
    let binding = bindings
        .iter()
        .filter(|binding| binding.publication.scope.0 == scope && binding.publication.name == name)
        .min_by_key(|binding| !matches!(binding.state, BindingState::Available { .. }));
    match binding.map(|binding| (&binding.state, binding.local_endpoint.as_path())) {
        Some((BindingState::Available { .. }, endpoint)) => Ok(endpoint.to_path_buf()),
        Some((BindingState::Unavailable { reason, .. }, _)) => Err(match reason {
            UnavailableReason::PublisherUnavailable => "its publisher is unavailable".into(),
            UnavailableReason::RouteUnavailable => "no route reaches it".into(),
            UnavailableReason::Withdrawn => "it is withdrawn".into(),
        }),
        Some((BindingState::Revoked, _)) => Err("its audience no longer admits this machine".into()),
        None => Err("this host holds no Binding of it".into()),
    }
}

/// Has `client` end TLS for `host:port`, returning whether that widened it.
fn terminate(client: &mut Client, host: String, port: u16) -> bool {
    match client.destinations.iter_mut().find(|named| named.host == host && named.port == port) {
        Some(named) if named.action == Action::Terminate => false,
        Some(named) => {
            named.action = Action::Terminate;
            true
        }
        None => {
            client.destinations.push(Destination { host, port, action: Action::Terminate });
            true
        }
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
        let private = dir.join(name);
        std::fs::DirBuilder::new().mode(0o700).create(&private).expect("purser directory");
        let (ca_certificate, ca_key) = authority::generate(&private, "Test proxy CA").expect("proxy CA");
        let endpoints = Endpoints { control: private.join("control.sock"), proxy: private.join("proxy.sock") };
        let config = Config {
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
    use flotilla_credentials::capture::InjectedHeader;
    use tempfile::TempDir;

    use super::{
        testing::{connect, connect_actions, start_purser},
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
            .capture(environment, SCOPE, Some("convoy".into()), async |capture| {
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
            .capture("env-1", SCOPE, None, async |capture| {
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
            .capture("env-1", "elsewhere", None, async |_| {
                applied = true;
                Ok(())
            })
            .await;

        assert!(refused.expect_err("refused").to_string().contains("purser scope `elsewhere` does not resolve"));
        assert!(!applied);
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
        // The reconnect is the controller's own task: wait for its outcome. No timer here, so
        // paused time never jumps under the reconnect's socket traffic.
        let mut admitted = false;
        for _ in 0..1000 {
            admitted = connect(&replaced.proxy, UNNAMED, &capture.proxy_authorization).await == 403;
            if admitted {
                break;
            }
            tokio::task::yield_now().await;
        }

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
}
