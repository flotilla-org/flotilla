//! The account's Tender daemon, running beside a test daemon as it runs beside `flotillad`: on a
//! thread and runtime of its own, as a process of its own would be.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    path::PathBuf,
    sync::Mutex,
    thread::JoinHandle,
    time::Duration,
};

use flotilla_provider_runtime::{http_channel_label, ChannelLabel, HttpClient, ReqwestHttpClient};
use tender::{
    daemon::{Daemon, Paths},
    ssh::{Identity, SshTender},
    Session, Tender,
};
use tender_types::{
    api::{
        BindingEntry, Diagnostics, Event, Instance, PeerRoute, PublicationEntry, PublicationList, PublishEndpoint, TrustedInstance,
        BINDINGS, DIAGNOSTICS, EVENTS, IDENTITY, PUBLICATIONS, PUBLISH, TRUSTED,
    },
    BindingState, Publication, PublicationId,
};
use tokio::{runtime::Handle, sync::oneshot};

use super::route::Route;

pub struct TestTender {
    pub runtime: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    /// Tender's own runtime, in real time.
    real_time: Handle,
    /// The way to each instance it trusts, by fingerprint.
    routes: Mutex<BTreeMap<String, Route>>,
}

impl TestTender {
    /// Starts Tender with its directories under `root`, laid out as `TENDER_ROOT=<root>` finds them
    /// for a command run on this host, once its control socket answers.
    pub fn start(root: &std::path::Path) -> Self {
        let paths = Paths { config: root.join("config"), state: root.join("state"), runtime: root.join("runtime") };
        let runtime = paths.runtime.clone();
        let (stop, stopped) = oneshot::channel();
        let (started, ready) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("Tender's runtime");
            let handle = runtime.handle().clone();
            runtime.block_on(async move {
                let daemon = Daemon::start(paths).await.expect("Tender starts");
                started.send(handle).expect("the test waits");
                let _ = stopped.await;
                daemon.shutdown().await;
            });
        });
        let real_time = ready.recv().expect("Tender started");
        Self { runtime, stop: Some(stop), thread: Some(thread), real_time, routes: Mutex::default() }
    }

    /// Its live publications, as its control API lists them.
    pub async fn publications(&self) -> Vec<PublicationEntry> {
        let listing: PublicationList = self.control(reqwest::Method::GET, PUBLICATIONS, None).await;
        listing.publications
    }

    /// Its Bindings, as its control API lists them.
    pub async fn bindings(&self) -> Vec<BindingEntry> {
        self.control(reqwest::Method::GET, BINDINGS, None).await
    }

    /// Publishes `request` under this instance's own scope, as `tender publish` does.
    pub async fn publish(&self, request: &PublishEndpoint) -> Publication {
        self.control(reqwest::Method::POST, PUBLISH, Some(serde_json::to_vec(request).expect("publication"))).await
    }

    /// The instance, as its control API names it.
    pub async fn identity(&self) -> Instance {
        self.control(reqwest::Method::GET, IDENTITY, None).await
    }

    /// Trusts `other` as `name`, reached at its peer socket on this machine through a [`Route`]
    /// of its own, which [`TestTender::route`] cuts and heals.
    pub async fn trust(&self, other: &Instance, name: &str) {
        let route = {
            let mut routes = self.routes.lock().expect("routes");
            let socket = self.runtime.with_file_name(format!("r{}", routes.len()));
            let route = routes.entry(other.fingerprint.0.clone()).or_insert_with(|| Route::open(socket, &other.peer_socket));
            PeerRoute::local(route.socket.clone())
        };
        let member = TrustedInstance { key: other.key.clone(), name: name.to_owned(), route: Some(route) };
        let _: serde_json::Value = self.control(reqwest::Method::POST, TRUSTED, Some(serde_json::to_vec(&member).expect("member"))).await;
    }

    /// Trusts `other` as `name` by its key alone, with no way of its own to it: a machine that
    /// dials in, or one another instance relays to.
    pub async fn trust_key(&self, other: &Instance, name: &str) {
        let member = TrustedInstance { key: other.key.clone(), name: name.to_owned(), route: None };
        let _: serde_json::Value = self.control(reqwest::Method::POST, TRUSTED, Some(serde_json::to_vec(&member).expect("member"))).await;
    }

    /// Follows Tender's events until its Binding of `id` is as `holds` says, given its state, or
    /// `None` while there is none, and gives where that Binding is.
    pub async fn until_bound(&self, id: &PublicationId, holds: impl Fn(Option<&BindingState>) -> bool + Send + 'static) -> PathBuf {
        let (id, runtime) = (id.clone(), self.runtime.clone());
        let binding = tender_types::paths::binding_path(&runtime, &id);
        self.in_real_time("the Binding", async move {
            let client = ReqwestHttpClient::local(&tender_types::paths::control_socket(&runtime)).expect("control client");
            let request = reqwest::Request::new(reqwest::Method::GET, format!("http://tender{EVENTS}").parse().expect("url"));
            let mut events =
                client.execute_streaming(request, &http_channel_label("GET", EVENTS)).await.expect("Tender's events").into_body();
            let (mut read, mut state, mut current) = (Vec::new(), None, false);
            loop {
                while let Some(end) = read.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = read.drain(..=end).collect();
                    match serde_json::from_slice(&line).expect("an event") {
                        Event::Binding { binding } if binding.publication == id => state = Some(binding.state),
                        Event::BindingRemoved { publication } if publication == id => state = None,
                        Event::Current => current = true,
                        _ => continue,
                    }
                    if current && holds(state.as_ref()) {
                        return;
                    }
                }
                read.extend_from_slice(&events.chunk().await.expect("the feed").expect("Tender runs"));
            }
        })
        .await;
        binding
    }

    /// The publications `host` lists to this instance, asked at its peer socket now.
    pub async fn listed_by(&self, host: &Instance) -> BTreeSet<PublicationId> {
        let (client, session) = self.caller_of(host);
        let listed = self.in_real_time("the listing", async move { client.browse(&session).await }).await.expect("the host answers");
        listed.into_iter().map(|publication| publication.id).collect()
    }

    /// Opens `id` at `host`'s peer socket by name, whether or not this instance is listed it.
    pub async fn open_at(&self, host: &Instance, id: &PublicationId) -> Result<(), tender::Error> {
        let (client, session, id) = {
            let (client, session) = self.caller_of(host);
            (client, session, id.clone())
        };
        self.in_real_time("the stream", async move { client.connect(&session, &id).await.map(drop) }).await
    }

    /// This instance as a caller of `host`, under its own key.
    fn caller_of(&self, host: &Instance) -> (SshTender, Session) {
        let identity = Identity::load_or_create(&self.runtime.with_file_name("state").join("identity")).expect("this instance's key");
        let session = Session { caller: identity.fingerprint(), pinned_host: host.fingerprint.clone(), via: None };
        (SshTender::new(host.peer_socket.clone(), host.fingerprint.clone(), vec![identity]).expect("peer client"), session)
    }

    /// Runs `work` in Tender's real time, which bounds it, while the test's virtual time stands.
    async fn in_real_time<T: Send + 'static>(&self, what: &str, work: impl Future<Output = T> + Send + 'static) -> T {
        let _busy = rigging_process::busy::busy();
        let bounded = async move { tokio::time::timeout(Duration::from_secs(30), work).await };
        self.real_time.spawn(bounded).await.expect("the work ends").unwrap_or_else(|_| panic!("{what} never came"))
    }

    /// Cuts or heals the way from this instance to `other`, which it trusts.
    pub(crate) fn route(&self, other: &Instance, up: bool) {
        let routes = self.routes.lock().expect("routes");
        let route = routes.get(&other.fingerprint.0).unwrap_or_else(|| panic!("no route to {}", other.fingerprint.0));
        if up {
            route.heal();
        } else {
            route.cut();
        }
    }

    /// Waits until this instance holds an available Binding of `other`'s front door: Tender
    /// follows a new member, and binds its publications, in its own time.
    pub async fn bound_to_front_door_of(&self, other: &Instance) {
        let scope = tender_types::Scope::instance(&other.fingerprint);
        self.until(&format!("an available Binding of {}'s front door", other.fingerprint.0), BINDINGS, |bindings: Vec<BindingEntry>| {
            bindings.iter().any(|binding| {
                binding.publication.scope == scope
                    && flotilla_protocol::result_set::front_door(&binding.publication.name).is_some()
                    && matches!(binding.state, tender_types::BindingState::Available { .. })
            })
        })
        .await;
    }

    /// Waits until this instance has a direct route to `other`, or, unless `direct`, until it has
    /// none: another instance both trust may still relay it. What is bound stays on the route it
    /// took while that lasts, as Tender leaves it.
    pub(crate) async fn reaches_directly(&self, other: &Instance, direct: bool) {
        let what = if direct { "a direct route" } else { "an end to the direct route" };
        self.until(&format!("{what} to {}", other.fingerprint.0), DIAGNOSTICS, |found: Diagnostics| {
            found.routes.iter().any(|route| route.instance == other.fingerprint && route.hops == 1) == direct
        })
        .await;
    }

    /// Reads `path` until `done` holds of its answer.
    async fn until<T: serde::de::DeserializeOwned>(&self, what: &str, path: &str, done: impl Fn(T) -> bool) {
        for _ in 0..600 {
            if done(self.control(reqwest::Method::GET, path, None).await) {
                return;
            }
            // Tender's work is real time: the runtime counts the wait as its own.
            let _ = tokio::task::spawn_blocking(|| std::thread::sleep(std::time::Duration::from_millis(50))).await;
        }
        panic!("Tender never held {what}");
    }

    async fn control<T: serde::de::DeserializeOwned>(&self, method: reqwest::Method, path: &str, body: Option<Vec<u8>>) -> T {
        let http = ReqwestHttpClient::local(&tender_types::paths::control_socket(&self.runtime)).expect("control client");
        let mut request = reqwest::Request::new(method, format!("http://tender{path}").parse().expect("url"));
        request.headers_mut().insert(reqwest::header::ACCEPT, reqwest::header::HeaderValue::from_static("application/json"));
        if let Some(body) = body {
            request.headers_mut().insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
            *request.body_mut() = Some(body.into());
        }
        // Tender is another process's work: the runtime waits on it as its own.
        let _busy = rigging_process::busy::busy();
        let response = HttpClient::execute(&http, request, &ChannelLabel::Default).await.expect("Tender answers");
        serde_json::from_slice(response.body())
            .unwrap_or_else(|error| panic!("{path}: {error}: {}", String::from_utf8_lossy(response.body())))
    }
}

impl Drop for TestTender {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
