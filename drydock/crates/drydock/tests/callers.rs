//! One drydockd used by several callers, over its own socket: what each sees
//! and may act on, and the memory they share. The Tender instances are real
//! daemons in this process, the vendor the reference module, whose instances
//! model a machine and the engines on it.
#![cfg(unix)]
use axum::{
    Json,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use drydock::{
    HostConnection,
    client::{Client, Error, ProvisionError},
    config::Config,
    daemon::{Daemon, HostOption, ProviderApi, Seams},
    exposures::Timing,
};
use drydock_protocol::*;
use futures::StreamExt;
use hegel::generators as gs;
use rigging_http_client::{ChannelLabel, HttpClient, ReqwestHttpClient};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tender::{
    api::{PeerRoute, TRUSTED, TrustedInstance},
    daemon::Paths,
};
use tender_client::TenderControl;
use tender_types::{Availability, PublicationId, Scope, api::PublicationEntry, paths};
use tokio::sync::oneshot;

const GIB: u64 = 1 << 30;
const PATIENCE: Duration = Duration::from_secs(20);

struct Digests;
#[async_trait::async_trait]
impl drydock::launch::ImageResolver for Digests {
    async fn resolve(&self, image: &str) -> Result<String, Error> {
        Ok(image.into())
    }
}
fn private_dir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    // Short, for the sockets under it.
    let dir = tempfile::Builder::new().prefix("dc-").tempdir_in("/tmp").unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}
async fn eventually<T, F: Future<Output = Option<T>>>(what: &str, mut check: impl FnMut() -> F) -> T {
    let polled = async {
        loop {
            if let Some(found) = check().await {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(PATIENCE, polled).await.unwrap_or_else(|_| panic!("{what}"))
}

/// A Tender instance, which outlives the drydockd it publishes.
struct Tender {
    paths: Paths,
    daemon: Option<tender::daemon::Daemon>,
    _dir: tempfile::TempDir,
}
impl Tender {
    async fn start() -> Self {
        let dir = private_dir();
        let at = |name: &str| dir.path().join(name);
        let paths = Paths { config: at("c"), state: at("s"), runtime: at("r") };
        let daemon = Some(tender::daemon::Daemon::start(paths.clone()).await.unwrap());
        Self { paths, daemon, _dir: dir }
    }
    async fn restart(&mut self) {
        self.daemon.take().unwrap().shutdown().await;
        self.daemon = Some(tender::daemon::Daemon::start(self.paths.clone()).await.unwrap());
    }
    fn instance(&self) -> tender::api::Instance {
        self.daemon.as_ref().unwrap().instance()
    }
    fn fingerprint(&self) -> String {
        self.instance().fingerprint.0
    }
    async fn trust(&self, other: &Self) {
        let instance = other.instance();
        let route = Some(PeerRoute { ssh: None, socket: instance.peer_socket });
        let member = TrustedInstance { key: instance.key, name: "peer".into(), route };
        let http = ReqwestHttpClient::local(&paths::control_socket(&self.paths.runtime)).unwrap();
        let mut request = reqwest::Request::new(reqwest::Method::POST, format!("http://tender{TRUSTED}").parse().unwrap());
        request.headers_mut().insert("content-type", "application/json".parse().unwrap());
        *request.body_mut() = Some(serde_json::to_vec(&member).unwrap().into());
        let answer = http.execute(request, &ChannelLabel::Default).await.unwrap();
        assert!(answer.status().is_success(), "{answer:?}");
    }
    /// The live publication of drydockd at `publisher`.
    async fn published(&self) -> Option<PublicationEntry> {
        let list = TenderControl::open(&self.paths.runtime).unwrap().publications().await.ok()?;
        list.publications.into_iter().find(|p| p.publication.availability == Availability::Available)
    }
    /// drydockd as this instance's machine reaches it: through the Binding of
    /// what `publisher` published.
    async fn client(&self, publisher: &Self) -> Client {
        let id = PublicationId { scope: Scope::instance(&publisher.instance().fingerprint), name: "drydock/api".into() };
        let client = Client::local(paths::binding_path(&self.paths.runtime, &id)).unwrap();
        eventually("drydockd answers through the Binding", || async { client.hello().await.ok() }).await;
        client
    }
}

/// drydockd on a socket, over a host that outlives it, as vendors do.
struct Drydock {
    config: String,
    host: PathBuf,
    socket: PathBuf,
    tender: Result<PathBuf, String>,
    serving: Option<(oneshot::Sender<()>, tokio::task::JoinHandle<()>)>,
    dir: tempfile::TempDir,
}
impl Drydock {
    async fn start(config: &str, tender: Option<&Tender>) -> Self {
        let dir = private_dir();
        let host = dir.path().join("host.sock");
        let mut registry = drydock_host::reference::registry();
        let recipe = Recipe {
            service: service::Service { program: "engine".into(), ..Default::default() },
            requires: vec![],
            endpoint: Carried::Unix("/run/engine.sock".into()),
        };
        registry.insert("docker_engine".into(), Arc::new(drydock_host::docker_engine::DockerEngineModule));
        registry.insert("engine".into(), Arc::new(drydock_host::reference::CarriedReference(recipe)));
        let (served, at) = (drydock_host::Host::new(registry), host.clone());
        tokio::spawn(async move { served.serve_unix(at, std::future::pending()).await.unwrap() });
        let answering = Client::local(&host).unwrap();
        eventually("the host answers", || async { answering.hello().await.ok() }).await;
        let tender = tender.map(|t| t.paths.runtime.clone()).ok_or_else(|| "no Tender in this test".to_owned());
        let mut drydock = Self { config: config.into(), host, socket: dir.path().join("d.sock"), tender, serving: None, dir };
        drydock.serve().await;
        drydock
    }
    async fn serve(&mut self) {
        let run = self.dir.path().join("run");
        let connection = HostConnection::ExternalUnix { path: self.host.clone() };
        let option = HostOption { optional: false, name: "rust".into(), connection };
        let seams = Seams {
            tender: self.tender.clone(),
            timing: Timing { retry: Duration::from_millis(50), ..Default::default() },
            ..Seams::new(Arc::new(Digests))
        };
        let config = Config::parse(&self.config).unwrap();
        let daemon = Daemon::start_with_seams(config, &run, run.join("keys"), vec![option], seams).await.unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let socket = self.socket.clone();
        let task = tokio::spawn(async move {
            let stopped = async move { drop(stopped.await) };
            daemon.serve(&socket, stopped).await.unwrap();
        });
        self.serving = Some((stop, task));
        let client = self.local();
        eventually("drydockd answers", || async { client.hello().await.ok() }).await;
    }
    async fn stop(&mut self) {
        let (stop, task) = self.serving.take().unwrap();
        stop.send(()).unwrap();
        task.await.unwrap();
    }
    fn local(&self) -> Client {
        Client::local(&self.socket).unwrap()
    }
    /// The vendor's own side: a request drydockd never saw.
    fn vendor(&self) -> Client {
        Client::local(&self.host).unwrap()
    }
}

/// A reference instance of drydock's own account, with these settings.
fn provider(name: &str, module: &str, parent: Option<&str>, settings: &str) -> String {
    let parent = parent.map_or(String::new(), |p| format!("parent={{instance='{p}', endpoint={{unix='/run/{name}.sock'}}}}\n"));
    format!("[providers.{name}]\nmodule='{module}'\nownership='owned_account'\n{parent}settings={{owned=true, {settings}}}\n")
}
fn limit(gib: u64) -> String {
    format!("machine_memory={{limit_bytes={}}}", gib * GIB)
}
/// A machine with this much memory and two engines on it, which believe the
/// machine has more.
fn machine(gib: u64) -> String {
    provider("box", "reference", None, &format!("carries=['unix'], {}", limit(gib)))
        + &provider("rootless", "engine", Some("box"), &limit(1000))
        + &provider("rootful", "engine", Some("box"), &limit(1000))
}

async fn prepared(client: &Client, provider: &str) -> Prepared {
    let request = json!({"image_digest": "sha256:i", "tools_digest": "sha256:t", "size": size(GIB)});
    let request: PrepareRequest = serde_json::from_value(request).unwrap();
    ProviderApi::prepare(client, provider, &request).await.unwrap()
}
fn size(memory_bytes: u64) -> Size {
    Size { cpus: 3., memory_bytes, disk_bytes: None }
}
async fn request(client: &Client, provider: &str, label: &str, memory_bytes: u64) -> ProvisionRequest {
    ProvisionRequest {
        label: label.into(),
        prepared: prepared(client, provider).await,
        size: size(memory_bytes),
        egress: EgressRequest::Open,
        ssh_public_key: Some("ssh-ed25519 AAAA test".into()),
        mounts: vec![],
        caller: None,
    }
}
async fn provision(client: &Client, provider: &str, label: &str, memory_bytes: u64) -> Result<Environment, ProvisionError> {
    let request = request(client, provider, label, memory_bytes).await;
    Ok(ProviderApi::provision(client, provider, &request).await?.into_inner())
}
async fn listed(client: &Client, provider: &str) -> Vec<String> {
    let mut ids: Vec<String> = client.list(provider).await.unwrap().into_iter().map(|e| e.id).collect();
    ids.sort();
    ids
}
fn reason(error: Error) -> String {
    match error {
        Error::Protocol(ProtocolError::QuotaExhausted { reason } | ProtocolError::Refused { reason }) => reason,
        other => panic!("not a refusal: {other:?}"),
    }
}
fn assert_missing<T: std::fmt::Debug>(verb: &str, result: Result<T, Error>) {
    let missing = matches!(&result, Err(Error::Protocol(ProtocolError::NotFound { missing: Some(Missing::Environment), .. })));
    assert!(missing, "{verb}: {result:?}");
}

// #4982: a caller is who the connection says, and has its own environments
// alone, on every route that takes an environment or shows one. The same
// label is each caller's own. It holds across a restart of drydockd, which
// keeps no store.
#[tokio::test(flavor = "multi_thread")]
async fn each_caller_has_its_own_environments() {
    let (home, one, two) = (Tender::start().await, Tender::start().await, Tender::start().await);
    for member in [&one, &two] {
        home.trust(member).await;
        member.trust(&home).await;
    }
    let config = format!(
        "[publication]\naudience=['{}', '{}']\n{}",
        one.fingerprint(),
        two.fingerprint(),
        provider(
            "a",
            "reference",
            None,
            "agent=false, pause=true, storage=[{kind='volume', attach=['provision', 'running'], read_only=true}]"
        )
    );
    let mut drydock = Drydock::start(&config, Some(&home)).await;
    let clients = [drydock.local(), one.client(&home).await, two.client(&home).await];
    let callers = ["local".to_owned(), format!("tender-{}", one.fingerprint()), format!("tender-{}", two.fingerprint())];
    let mut streams = vec![];
    for client in &clients {
        let mut stream = ProviderApi::observe(client, None).await.unwrap();
        assert!(matches!(stream.next().await, Some(Ok(ObserveRecord::Snapshot { environments, .. })) if environments.is_empty()));
        streams.push(stream);
    }
    let mut made = vec![];
    for (client, caller) in clients.iter().zip(&callers) {
        let row = provision(client, "a", "crew", GIB).await.unwrap();
        assert_eq!(row.caller.as_ref().map(Caller::to_string).as_ref(), Some(caller));
        made.push(row.id);
    }
    for (stream, own) in streams.iter_mut().zip(&made) {
        let next = tokio::time::timeout(PATIENCE, stream.next()).await.unwrap();
        let Some(Ok(ObserveRecord::Event { event })) = next else { panic!("{next:?}") };
        assert_eq!((&event.id, event.label.as_deref()), (own, Some("crew")));
    }
    for restarted in [false, true] {
        if restarted {
            drydock.stop().await;
            drydock.serve().await;
            for client in &clients {
                eventually("drydockd answers again", || async { client.hello().await.ok() }).await;
            }
        }
        for (n, client) in clients.iter().enumerate() {
            assert_eq!(listed(client, "a").await, [made[n].clone()]);
            assert_eq!(client.inspect("a", &made[n]).await.unwrap().id, made[n]);
            let mut stream = ProviderApi::observe(client, None).await.unwrap();
            let Some(Ok(ObserveRecord::Snapshot { environments, .. })) = stream.next().await else { panic!("no snapshot") };
            assert_eq!(environments.iter().map(|e| &e.id).collect::<Vec<_>>(), [&made[n]]);
        }
        for (n, client) in clients.iter().enumerate() {
            let other = &made[(n + 1) % made.len()];
            refused_everywhere(client, "a", other).await;
        }
    }
    for (client, id) in clients.iter().zip(&made) {
        client.destroy("a", id).await.unwrap();
        assert_eq!(listed(client, "a").await, Vec::<String>::new());
    }
}
/// Every route that takes an environment answers for `id` as for an absent one.
async fn refused_everywhere(client: &Client, p: &str, id: &str) {
    let command: ExecRequest = serde_json::from_value(json!({"command": ["true"]})).unwrap();
    let mount: Mount = serde_json::from_value(json!({"storage": {"kind": "volume", "name": "v"}, "target": "/v"})).unwrap();
    let file: GuestFile = serde_json::from_value(json!({"path": "/f", "mode": 420})).unwrap();
    let service = service::Service { program: "s".into(), ..Default::default() };
    let inward: InwardRequest = serde_json::from_value(json!({"target": {"unix": "/s"}})).unwrap();
    let outward: OutwardRequest = serde_json::from_value(json!({"guest": {"unix": "/s"}, "destination": {"unix": "/d"}})).unwrap();
    let capture: EgressCaptureRequest =
        serde_json::from_value(json!({"upstream": {"unix": "/p"}, "ca_pem": "x", "proxy_authorization": "u:s"})).unwrap();
    let api: &dyn ProviderApi = client;
    assert_missing("inspect", api.inspect(p, id).await);
    assert_missing("destroy", api.destroy(p, id).await);
    assert_missing("reach", api.reach(p, id).await);
    assert_missing("suspend", api.suspend(p, id).await);
    assert_missing("pause", api.pause(p, id).await);
    assert_missing("resume", api.resume(p, id, &serde_json::from_value(json!({"token": "t"})).unwrap()).await);
    assert_missing("export", api.export(p, id).await);
    assert_missing("relay", api.relay(p, id).await.map(drop));
    assert_missing("exec", api.exec(p, id, &command).await.map(drop));
    assert_missing("attach", api.attach(p, id, &mount).await.map(drop));
    assert_missing("detach", api.detach(p, id, "/v").await);
    assert_missing("put_file", api.put_file(p, id, &file, Default::default()).await);
    assert_missing("put_service", api.put_service(p, id, "s", &service).await.map(drop));
    assert_missing("service", api.service(p, id, "s").await);
    assert_missing("services", api.services(p, id).await);
    assert_missing("remove_service", api.remove_service(p, id, "s", None).await);
    assert_missing("put_inward", api.put_inward(p, id, "s", &inward).await.map(drop));
    assert_missing("inward", api.inward(p, id, "s").await);
    assert_missing("inwards", api.inwards(p, id).await);
    assert_missing("remove_inward", api.remove_inward(p, id, "s").await);
    assert_missing("put_outward", api.put_outward(p, id, "s", &outward).await.map(drop));
    assert_missing("outward", api.outward(p, id, "s").await);
    assert_missing("outwards", api.outwards(p, id).await);
    assert_missing("remove_outward", api.remove_outward(p, id, "s").await);
    assert_missing("put_egress", api.put_egress(p, id, &capture).await);
    assert_missing("egress", api.egress(p, id).await);
    assert_missing("remove_egress", api.remove_egress(p, id).await);
    let (status, body) = client.wire(reqwest::Method::POST, &["v1", "providers", p, "environments", id, "shell"], &[], None).await.unwrap();
    assert_eq!((status, body["missing"].as_str()), (404, Some("environment")), "shell: {body}");
}

// A caller is never what a client says, and a connection from a name Tender
// does not know is nobody's.
#[tokio::test(flavor = "multi_thread")]
async fn a_caller_is_only_who_the_connection_says() {
    let home = Tender::start().await;
    let drydock = Drydock::start(&provider("a", "reference", None, ""), Some(&home)).await;
    let local = drydock.local();
    let claimed = ProvisionRequest { caller: Some(Caller::Tender("f00".into())), ..request(&local, "a", "x", GIB).await };
    reason(ProviderApi::provision(&local, "a", &claimed).await.unwrap_err().error);
    assert_eq!(listed(&local, "a").await, Vec::<String>::new());

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let socket = tokio::net::UnixSocket::new_stream().unwrap();
    socket.bind(drydock.dir.path().join("somebody")).unwrap();
    let mut stream = socket.connect(&drydock.socket).await.unwrap();
    stream.write_all(b"GET /v1/hello HTTP/1.1\r\nHost: drydock\r\n\r\n").await.unwrap();
    let mut answer = String::new();
    // The connection ends with the refusal.
    tokio::time::timeout(PATIENCE, stream.read_to_string(&mut answer)).await.unwrap().unwrap();
    assert!(answer.starts_with("HTTP/1.1 403 "), "{answer}");
}

// #4982: an environment made before callers were recorded has none, said as
// such. It is the local caller's, who made all of them, to see and destroy,
// and its label still names it; a Tender caller sees nothing of it.
#[tokio::test(flavor = "multi_thread")]
async fn an_environment_from_before_is_the_local_callers() {
    let (home, away) = (Tender::start().await, Tender::start().await);
    home.trust(&away).await;
    away.trust(&home).await;
    let config = format!("[publication]\naudience=['{}']\n{}", away.fingerprint(), provider("a", "reference", None, ""));
    let drydock = Drydock::start(&config, Some(&home)).await;
    let (local, remote) = (drydock.local(), away.client(&home).await);
    let before = provision(&drydock.vendor(), "a", "crew", GIB).await.unwrap().id;
    let row = client_row(&local, &before).await;
    assert_eq!((row.label.as_deref(), &row.caller), (Some("crew"), &None));
    assert_eq!(provision(&local, "a", "crew", GIB).await.unwrap().id, before);
    refused_everywhere(&remote, "a", &before).await;
    assert_ne!(provision(&remote, "a", "crew", GIB).await.unwrap().id, before);
    local.destroy("a", &before).await.unwrap();
    assert_eq!(listed(&local, "a").await, Vec::<String>::new());
    assert_eq!(listed(&remote, "a").await.len(), 1);
}
async fn client_row(client: &Client, id: &str) -> Environment {
    client.list("a").await.unwrap().into_iter().find(|e| e.id == id).unwrap()
}

// #4982: the publication reaches the audience the configuration names and no
// other member, is made again when Tender starts again, and ends with drydockd.
#[tokio::test(flavor = "multi_thread")]
async fn drydockd_publishes_itself_to_its_configured_audience() {
    let (mut home, one, two) = (Tender::start().await, Tender::start().await, Tender::start().await);
    for member in [&one, &two] {
        home.trust(member).await;
        member.trust(&home).await;
    }
    let config = format!("[publication]\naudience=['{}']\n{}", one.fingerprint(), provider("a", "reference", None, ""));
    let mut drydock = Drydock::start(&config, Some(&home)).await;
    one.client(&home).await;
    let entry = home.published().await.unwrap();
    assert_eq!(entry.endpoint.as_deref(), Some(drydock.socket.as_path()));
    let audience: Vec<String> = entry.publication.audience.iter().map(|f| f.0.clone()).collect();
    assert_eq!(audience, [one.fingerprint()]);

    home.restart().await;
    eventually("published again", || home.published()).await;
    drydock.stop().await;
    assert!(home.published().await.is_none());
}

#[derive(Clone)]
struct Made {
    id: String,
    provider: &'static str,
    gib: u64,
}
// #4982: the environments on a machine never hold more than its memory, by
// whichever instance they were made and whatever that instance believes the
// machine has. A provision is refused exactly when it does not fit, naming
// what is free and what was asked, and a destroy frees its memory; a
// suspended environment keeps it. Each instance's quota says what its own
// environments hold. CPUs are ceilings and are never refused.
// Sizes 0..=6 GiB on 10 GiB draw exact fits, overflows and an empty machine.
#[hegel::test]
fn a_machines_memory_is_never_handed_out_twice(tc: hegel::TestCase) {
    const LIMIT: u64 = 10;
    let names = ["box", "rootless", "rootful"];
    let steps: Vec<(usize, u64, usize)> = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(12)))
        .map(|_| {
            let provider = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
            (provider, tc.draw(gs::integers::<u64>().min_value(1).max_value(6)), tc.draw(gs::integers::<usize>().min_value(0).max_value(9)))
        })
        .collect();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    runtime.block_on(async {
        let drydock = Drydock::start(&machine(LIMIT), None).await;
        let client = drydock.local();
        let mut made: Vec<Made> = vec![];
        for (step, (provider, gib, act)) in steps.into_iter().enumerate() {
            let used: u64 = made.iter().map(|m| m.gib).sum();
            match act {
                0..=2 if !made.is_empty() => {
                    let gone = made.swap_remove(act % made.len());
                    client.destroy(gone.provider, &gone.id).await.unwrap();
                }
                3 if !made.is_empty() => {
                    client.suspend(made[0].provider, &made[0].id).await.unwrap();
                }
                _ => {
                    let provider = names[provider];
                    match provision(&client, provider, &format!("crew-{step}"), gib * GIB).await {
                        Ok(row) => {
                            assert!(used + gib <= LIMIT, "{gib} GiB beside {used}");
                            made.push(Made { id: row.id, provider, gib });
                        }
                        Err(failure) => {
                            assert!(used + gib > LIMIT, "{gib} GiB beside {used}: {:?}", failure.error);
                            assert_eq!(failure.left, Left::None);
                            let reason = reason(failure.error);
                            assert!(
                                reason.contains(&format!("{} GiB", LIMIT - used)) && reason.contains(&format!("{gib} GiB")),
                                "{reason}"
                            );
                        }
                    }
                }
            }
            for name in names {
                let own: Vec<&Made> = made.iter().filter(|m| m.provider == name).collect();
                let quota = client.quota(name).await.unwrap();
                let row = |kind| quota.resources.iter().find(|r| r.key.resource == kind).unwrap().clone();
                let (cpu, memory) = (row(ResourceKind::Cpu), row(ResourceKind::Memory));
                assert_eq!(cpu.in_use, Some(3. * own.len() as f64));
                assert_eq!(memory.in_use, Some((own.iter().map(|m| m.gib).sum::<u64>() * GIB) as f64));
                assert_eq!(memory.limit, Some((LIMIT * GIB) as f64));
            }
        }
    });
}

// #4982: provisions under way hold their memory, so of several at once only
// those that fit succeed, and one repeated for its label is one environment.
#[tokio::test(flavor = "multi_thread")]
async fn provisions_at_once_never_share_the_last_memory() {
    for round in 0..8 {
        let drydock = Drydock::start(&machine(10), None).await;
        let client = drydock.local();
        let asks = (0..9).map(|n| {
            let (client, provider) = (&client, ["box", "rootless", "rootful"][n % 3]);
            async move { provision(client, provider, &format!("crew-{n}"), 4 * GIB).await }
        });
        let answers = futures::future::join_all(asks).await;
        assert_eq!(answers.iter().filter(|a| a.is_ok()).count(), 2, "round {round}: {answers:?}");
        let first = answers.iter().position(Result::is_ok).unwrap();
        let provider = ["box", "rootless", "rootful"][first % 3];
        let label = format!("crew-{first}");
        let again = (0..3).map(|_| provision(&client, provider, &label, 4 * GIB));
        for row in futures::future::join_all(again).await {
            assert_eq!(row.unwrap().id, answers[first].as_ref().unwrap().id);
        }
    }
}

// #4982: a machine that grants its environment the whole of itself can be
// placed on when empty, whatever its slice allows and whatever size is asked,
// and then holds nothing else; nor is it placed beside anything.
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_machine_is_one_environments() {
    let whole = format!("carries=['unix'], machine_memory={{limit_bytes={}, whole=true}}", 10 * GIB);
    let config = provider("box", "reference", None, &whole) + &provider("rootless", "engine", Some("box"), &limit(1000));
    let drydock = Drydock::start(&config, None).await;
    let client = drydock.local();
    // The size the module grants is the machine's own, more than the slice's.
    let vessel = provision(&client, "box", "vessel", 16 * GIB).await.unwrap().id;
    for provider in ["box", "rootless"] {
        reason(provision(&client, provider, "beside", 1).await.unwrap_err().error);
    }
    client.destroy("box", &vessel).await.unwrap();
    let container = provision(&client, "rootless", "container", 1).await.unwrap().id;
    reason(provision(&client, "box", "vessel", GIB).await.unwrap_err().error);
    client.destroy("rootless", &container).await.unwrap();
    provision(&client, "box", "vessel", GIB).await.unwrap();
}

// #4982: memory that cannot be read is said, never counted as none: a size
// the vendor does not state, and an instance on the machine that does not
// answer. A module with no machine of ours has nothing to refuse by.
#[tokio::test(flavor = "multi_thread")]
async fn memory_that_cannot_be_read_refuses_and_says_so() {
    let unsized_box = format!("carries=['unix'], unsized_environments=true, {}", limit(10));
    let config = provider("box", "reference", None, &unsized_box)
        + &provider("rootless", "engine", Some("box"), &limit(1000))
        + &provider("cloud", "reference", None, "unsized_environments=true");
    let drydock = Drydock::start(&config, None).await;
    let client = drydock.local();
    let first = provision(&client, "box", "one", GIB).await.unwrap().id;
    let said = reason(provision(&client, "rootless", "two", GIB).await.unwrap_err().error);
    assert!(said.contains(&first), "{said}");
    let quota = client.quota("box").await.unwrap();
    assert!(quota.resources.iter().all(|row| row.in_use.is_none()), "{quota:?}");
    for label in ["one", "two"] {
        provision(&client, "cloud", label, 1000 * GIB).await.unwrap();
    }

    let fault = "fault={kind='unavailable', reason='the engine is down'}";
    let down = machine(10) + &provider("broken", "engine", Some("box"), &format!("{fault}, {}", limit(1000)));
    let drydock = Drydock::start(&down, None).await;
    let failure = provision(&drydock.local(), "box", "one", GIB).await.unwrap_err();
    assert_eq!(failure.left, Left::None);
    assert!(failure.error.to_string().contains("broken"), "{}", failure.error);
}

// The audience is who may use drydockd, so one that names nobody, or names
// someone in a form Tender would never match, is a mistake to report at start.
// glue: one parser check, by example.
#[test]
fn a_publication_names_its_audience_by_fingerprint() {
    let parse = |audience: &str| Config::parse(&format!("[publication]\naudience=[{audience}]\n"));
    assert!(parse(&format!("'{}'", "a1".repeat(32))).is_ok());
    for audience in ["", "'feta'", &format!("'{}'", "A1".repeat(32))] {
        assert!(parse(audience).is_err(), "{audience}");
    }
    assert!(Config::parse("[publication]\n").is_err());
}

/// A Docker Engine's API, as far as making, listing and removing containers:
/// it stands in for the engine process. Its list states no limits, as Docker's
/// does not.
#[derive(Clone, Default)]
struct Engine(Arc<Mutex<Vec<Value>>>);
impl Engine {
    fn serve(&self, socket: &Path) {
        let app =
            axum::Router::new().fallback(|State(engine): State<Engine>, request: Request| engine.answer(request)).with_state(self.clone());
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    }
    async fn answer(self, request: Request) -> Response {
        let (parts, body) = request.into_parts();
        let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        let path: Vec<&str> = parts.uri.path().trim_start_matches("/v1.44/").split('/').collect();
        let mut held = self.0.lock().unwrap();
        let at = |held: &[Value], id: &str| held.iter().position(|c| c["Id"] == id || c["Name"] == id);
        let missing = || (StatusCode::NOT_FOUND, Json(json!({"message": "No such container"}))).into_response();
        match (parts.method.as_str(), &path[..]) {
            ("GET", ["version"]) => Json(json!({"Os": "linux", "Arch": "amd64"})).into_response(),
            ("GET", ["info"]) => {
                let limits = json!({"MemoryLimit": true, "CpuCfsQuota": true, "SwapLimit": true});
                let mut info = json!({"NCPU": 8, "MemTotal": 10 * GIB, "ContainersRunning": held.len(), "SecurityOptions": []});
                info.as_object_mut().unwrap().extend(limits.as_object().unwrap().clone());
                Json(info).into_response()
            }
            ("GET", ["images", ..]) => Json(json!({"Id": "sha256:i", "Os": "linux", "Architecture": "amd64"})).into_response(),
            ("GET", ["containers", "json"]) => {
                let row = |c: &Value| {
                    json!({"Id": c["Id"], "ImageID": "sha256:i", "State": "running", "Labels": c["Config"]["Labels"],
                        "HostConfig": {"NetworkMode": "bridge"}})
                };
                Json(held.iter().map(row).collect::<Vec<_>>()).into_response()
            }
            ("POST", ["containers", "create"]) => {
                let query = parts.uri.query().unwrap();
                let name = query.split('&').find_map(|pair| pair.strip_prefix("name=")).unwrap();
                if at(&held, name).is_some() {
                    return (StatusCode::CONFLICT, Json(json!({"message": "name in use"}))).into_response();
                }
                let asked: Value = serde_json::from_slice(&body).unwrap();
                let id = format!("c{}", held.len());
                held.push(json!({"Id": id, "Name": name, "Image": "sha256:i", "State": {"Status": "running"},
                    "Config": {"Labels": asked["Labels"]}, "HostConfig": asked["HostConfig"]}));
                (StatusCode::CREATED, Json(json!({"Id": id, "Warnings": []}))).into_response()
            }
            ("POST", ["containers", _, "start"]) => StatusCode::NO_CONTENT.into_response(),
            ("GET", ["containers", id, "json"]) => at(&held, id).map_or_else(missing, |n| Json(held[n].clone()).into_response()),
            ("DELETE", ["containers", id]) => match at(&held, id) {
                Some(n) => {
                    held.remove(n);
                    StatusCode::NO_CONTENT.into_response()
                }
                None => missing(),
            },
            // The agent's upload, which ends the provision with its container made.
            ("POST", ["containers", _, "exec"]) => {
                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"message": "no exec here"}))).into_response()
            }
            other => panic!("the engine was asked {other:?}"),
        }
    }
}

// #4982, on an engine: the caller, and the memory each container holds, are
// what the engine keeps, so a drydockd and a host that never saw them made
// read them back. A container without a limit holds an amount nobody knows.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_keeps_who_has_what() {
    let (home, away) = (Tender::start().await, Tender::start().await);
    home.trust(&away).await;
    away.trust(&home).await;
    let dir = private_dir();
    let engine = Engine::default();
    engine.serve(&dir.path().join("engine.sock"));
    let config = format!(
        "[publication]\naudience=['{}']\n[providers.engine]\nmodule='docker_engine'\nsettings={{endpoint='unix://{}'}}\n",
        away.fingerprint(),
        dir.path().join("engine.sock").display()
    );
    let asks = |label: &str, gib: u64| {
        let image = json!({"provider": "engine", "id": "sha256:i", "platform": {"os": "linux", "architecture": "amd64"},
            "image_digest": "i", "tools_digest": "t"});
        let ask = json!({"label": label, "prepared": image, "size": size(gib * GIB), "ssh_public_key": "ssh-ed25519 AAAA"});
        serde_json::from_value::<ProvisionRequest>(ask).unwrap()
    };
    let mut made = vec![];
    for restarted in [false, true] {
        let mut drydock = Drydock::start(&config, Some(&home)).await;
        let clients = [drydock.local(), away.client(&home).await];
        if !restarted {
            for (client, gib) in clients.iter().zip([3, 4]) {
                // Launching the agent is another test's: what the vendor keeps is this one's.
                let _ = ProviderApi::provision(client, "engine", &asks("crew", gib)).await;
                made.push(listed(client, "engine").await);
            }
        }
        for ((client, own), gib) in clients.iter().zip(&made).zip([3, 4]) {
            assert_eq!(&listed(client, "engine").await, own);
            assert_eq!(client.inspect("engine", &own[0]).await.unwrap().granted_size, Some(size(gib * GIB)));
        }
        let quota = clients[0].quota("engine").await.unwrap();
        let memory = quota.resources.iter().find(|r| r.key.resource == ResourceKind::Memory).unwrap();
        assert_eq!((memory.in_use, memory.limit), (Some((7 * GIB) as f64), Some((10 * GIB) as f64)));
        for client in &clients {
            let said = reason(ProviderApi::provision(client, "engine", &asks("more", 4)).await.unwrap_err().error);
            assert!(said.contains("3 GiB") && said.contains("4 GiB"), "{said}");
        }
        drydock.stop().await;
    }
    assert!(made.iter().all(|own| own.len() == 1) && made[0] != made[1], "{made:?}");

    engine.0.lock().unwrap()[1]["HostConfig"]["Memory"] = json!(0);
    let drydock = Drydock::start(&config, Some(&home)).await;
    let said = reason(ProviderApi::provision(&drydock.local(), "engine", &asks("more", 1)).await.unwrap_err().error);
    // It is another caller's, whose environments are not named.
    assert!(!said.contains(&made[1][0]) && said.contains("another caller's"), "{said}");
}
