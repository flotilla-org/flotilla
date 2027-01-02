//! Docker Cloud Sandboxes translator: each verb is Docker's own operation, and
//! each answer is what Docker said. Waiting, idempotence and ownership are
//! drydockd's, as the declared [`Semantics`] leave them (see `capabilities`).
//! Commands and files go to each sandbox's own endpoint with a short-lived
//! credential the management API issues; drydock reaches the agent through a
//! process running `drydock-agent --bridge`, over Docker's interact WebSocket.
//! API contract: https://docs.docker.com/reference/api/sandboxes/api.yaml
use crate::{
    kit::{
        self, LABEL_TAG, MIB, StateTable, Vendor,
        api::{Api, Auth, Body, EXPLANATION_CHARS, Failure, Next, Paging, Text, cut, operation},
        guest::{Guest, GuestOutput},
        image::{check_prepare, check_prepared},
        image_user::{self, ImageUsers},
        relay::{Frame, Framing, relay},
    },
    module::*,
};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use drydock_protocol::*;
use drydock_transport::websocket::{
    DialError, TlsDialer, WebSocket, WebSocketDialer,
    tungstenite::{
        Message,
        http::{HeaderMap, HeaderValue, header},
    },
};
use futures::SinkExt;
use reqwest::Method;
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

const DOCKER: Vendor = Vendor("Docker Sandboxes");
/// The longest label value Docker holds, as its v0 API states it.
const LABEL_BYTES: usize = 256;
const DOCKER_HUB: Vendor = Vendor("Docker Hub");
const AGENT: &str = "/opt/drydock/drydock-agent";
const SUBPROTOCOL: &str = "sandboxes.v1";

/// Docker does not say who stopped a sandbox; a failed one carries its error
/// beside the state, and a degraded one is Docker's own word that it has lost
/// contact with it.
const STATES: StateTable = &[
    ("creating", Observation::Transitioning { phase: TransitionPhase::Preparing }),
    ("starting", kit::starting()),
    ("running", Observation::Running),
    ("stopping", kit::stopping()),
    ("stopped", Observation::Stopped { cause: None, kept: None }),
    ("deleting", Observation::Transitioning { phase: TransitionPhase::Destroying }),
    ("failed", Observation::Unknown { reason: UnknownReason::ProviderApiError }),
    ("degraded", Observation::Unknown { reason: UnknownReason::ProviderStateUnknown }),
];

// Docker's wire types (see the API contract above), only the fields read.
// Docker answers in protobuf's JSON form, which leaves out empty lists and
// zero numbers.
#[derive(Deserialize)]
struct Sandbox {
    uid: Text,
    core: Core,
    failure: Option<ErrorBody>,
}
#[derive(Deserialize)]
struct Core {
    status: Text,
    etag: Text,
    platform: Option<WirePlatform>,
    labels: Option<BTreeMap<String, String>>,
    endpoint: Option<Endpoint>,
}
#[derive(Deserialize)]
struct WirePlatform {
    os: Option<String>,
    architecture: Option<String>,
}
#[derive(Deserialize)]
struct Endpoint {
    uri: Option<String>,
}
/// One sandbox's network policy as Docker installed it.
#[derive(Deserialize)]
struct Policies {
    effective: Effective,
    exact: Exact,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Effective {
    mode: Text,
    #[serde(default)]
    allow_networks: Vec<Rule>,
}
/// An allowed network, and the policy layer that allowed it.
#[derive(Deserialize)]
struct Rule {
    layer: Option<String>,
}
#[derive(Deserialize)]
struct Exact {
    revision: Text,
    #[serde(default)]
    nodes: Vec<Node>,
}
#[derive(Deserialize)]
struct Node {
    source: Option<Source>,
}
#[derive(Deserialize)]
struct Source {
    origin: String,
}
#[derive(Deserialize)]
struct Issued {
    token: Text,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Executed {
    #[serde(default)]
    exit_code: i32,
    stdout: Option<String>,
    stderr: Option<String>,
    #[serde(default)]
    incomplete: bool,
}
#[derive(Deserialize)]
struct Process {
    name: Text,
}
#[derive(Deserialize)]
struct Output {
    chunk: Option<Chunk>,
    exited: Option<IgnoredAny>,
    code: Option<IgnoredAny>,
}
#[derive(Deserialize)]
struct Chunk {
    stream: Option<String>,
    data: Option<String>,
}
#[derive(Deserialize, Default)]
struct ErrorBody {
    #[serde(default)]
    code: String,
    message: Option<String>,
    #[serde(default)]
    details: Vec<Detail>,
}
#[derive(Deserialize)]
struct Detail {
    #[serde(rename = "@type", default)]
    kind: String,
    #[serde(rename = "retryDelay")]
    retry_delay: Option<String>,
}
/// A personal access token and its owner, which Docker Hub exchanges for an
/// access token.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pat {
    username: String,
    personal_access_token: String,
}
#[derive(Deserialize)]
struct Exchanged {
    access_token: Text,
}

pub struct DockerSandboxesModule {
    dialer: Arc<dyn WebSocketDialer>,
}
impl DockerSandboxesModule {
    pub fn new() -> std::io::Result<Self> {
        Ok(Self::with_dialer(Arc::new(TlsDialer::new()?)))
    }
    pub fn with_dialer(dialer: Arc<dyn WebSocketDialer>) -> Self {
        Self { dialer }
    }
}

/// Every key has a default.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    api_url: String,
    /// Where Docker Hub exchanges a personal access token for an access token.
    token_exchange_url: String,
    /// How often drydockd lists sandboxes.
    poll_seconds: u64,
    /// How long one command may run: Docker answers an exec once it ends.
    exec_seconds: u64,
    /// How long one file upload may take.
    upload_seconds: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            api_url: "https://connect.docker.com/sandboxes".into(),
            token_exchange_url: "https://hub.docker.com/v2/auth/token".into(),
            poll_seconds: 30,
            exec_seconds: 60,
            upload_seconds: 300,
        }
    }
}

#[async_trait]
impl Module for DockerSandboxesModule {
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn smallest_size(&self) -> Size {
        let (_, cpus, mib) = SHAPES[0];
        Size { cpus: cpus as f64, memory_bytes: mib * MIB, disk_bytes: None }
    }
    async fn configure(&self, name: &str, config: &ProviderConfiguration, http: Arc<dyn Network>) -> Result<Arc<dyn Provider>> {
        let settings: Settings =
            serde_json::from_value(json!(config.settings)).map_err(|e| refused(format!("invalid Docker Sandboxes settings: {e}")))?;
        if [settings.poll_seconds, settings.exec_seconds, settings.upload_seconds].contains(&0) {
            return Err(refused("Docker Sandboxes' poll, exec and upload settings must be positive"));
        }
        let api = Api::new(DOCKER, &settings.api_url, Auth::Bearer, http.clone())?.classify(classify);
        let hub = Api::new(DOCKER_HUB, &settings.token_exchange_url, Auth::Bearer, http)?.classify(|f| match f.status {
            401 | 403 => ProtocolError::CredentialRejected { reason: f.reason(&f.message()) },
            _ => f.standard(f.reason(&f.message())),
        });
        Ok(Arc::new(DockerSandboxes {
            image_users: ImageUsers::new(api.network().clone()),
            name: name.to_owned(),
            ownership: config.ownership,
            settings,
            api,
            hub,
            dialer: self.dialer.clone(),
            held: Default::default(),
        }))
    }
}

pub struct DockerSandboxes {
    name: String,
    ownership: Ownership,
    settings: Settings,
    api: Api,
    hub: Api,
    image_users: ImageUsers,
    dialer: Arc<dyn WebSocketDialer>,
    /// The access token last exchanged, for the credential it came from.
    held: kit::exchange::Exchanged,
}

/// Docker's errors carry a stable code, and Google's typed details: a quota
/// failure, and when to retry: https://docs.docker.com/reference/api/sandboxes/api.yaml#/components/schemas/Error
fn classify(f: &Failure) -> ProtocolError {
    let error = serde_json::from_slice::<ErrorBody>(f.body).unwrap_or_default();
    let message = error.message.map_or_else(|| f.message(), |message| cut(&message, EXPLANATION_CHARS));
    let reason = f.reason(&if error.code.is_empty() { message } else { format!("{}: {message}", error.code) });
    let retry_after = f.retry_after.or_else(|| error.details.iter().find_map(|d| d.retry_delay.as_deref().and_then(seconds)));
    match f.status {
        _ if error.details.iter().any(|d| d.kind == "type.googleapis.com/google.rpc.QuotaFailure") => {
            ProtocolError::QuotaExhausted { reason, refusals: vec![] }
        }
        // The sandbox changed between the read that gave its etag and the change.
        412 => ProtocolError::Unavailable { reason, retry_after, provider_error: None },
        _ => Failure { retry_after, ..*f }.standard(reason),
    }
}
/// A protobuf duration (`1.5s`) in whole seconds, rounded up.
fn seconds(duration: &str) -> Option<u64> {
    let seconds: f64 = duration.strip_suffix('s')?.parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then(|| seconds.ceil() as u64)
}
/// Docker's spec lists no platforms; create asks for this one, and Docker
/// refuses what it cannot place.
fn platform() -> Platform {
    Platform::new("linux", "amd64")
}

impl DockerSandboxes {
    /// The bearer for management calls: the access token Docker Hub exchanges
    /// the personal access token and its owner for, held until shortly before
    /// it expires.
    async fn access(&self, c: &Credentials) -> Result<Credentials> {
        let rejected = || ProtocolError::CredentialRejected {
            reason: r#"a Docker Sandboxes credential is {"username": …, "personal_access_token": …}"#.into(),
        };
        let credential = c.token().ok_or_else(rejected)?;
        let pat: Pat = serde_json::from_str(credential.expose()).map_err(|_| rejected())?;
        let exchange = async {
            let body = json!({"identifier": pat.username, "secret": pat.personal_access_token});
            let url = self.hub.url(&[])?;
            let operation = operation(&Method::POST, &url);
            let response = self.hub.send(Method::POST, url, Body::json(&body)?, c, false, &[]).await?;
            let exchanged: Exchanged = self.hub.answer(&operation, &response)?;
            Ok(Secret::new(String::from(exchanged.access_token)))
        };
        Ok(Credentials::new(Some(self.held.token(credential, exchange).await?)))
    }
    fn sandbox_url(&self, id: &str, rest: &[&str]) -> Result<reqwest::Url> {
        if id.is_empty() || id == "." || id == ".." {
            return Err(ProtocolError::not_found("not a Docker Sandboxes sandbox id"));
        }
        self.api.url(&[&["v1", "sandboxes", id][..], rest].concat())
    }
    async fn sandbox(&self, id: &str, c: &Credentials) -> Result<Sandbox> {
        self.api.get(self.sandbox_url(id, &[])?, c).await
    }
    /// A change of an existing sandbox, which Docker takes only with the etag
    /// of its last read.
    async fn change(&self, id: &str, method: Method, rest: &[&str], c: &Credentials) -> Result<()> {
        let etag = self.sandbox(id, c).await?.core.etag;
        let precondition = [(header::IF_MATCH, HeaderValue::from_str(&etag).map_err(|_| DOCKER.bad_response())?)];
        self.api.call_with::<IgnoredAny>(method, self.sandbox_url(id, rest)?, Body::None, c, &precondition).await.map(drop)
    }
    /// The sandbox's endpoint, and a credential for it carrying `permissions`.
    async fn endpoint(&self, id: &str, permissions: &[&str], c: &Credentials) -> Result<(Api, Credentials)> {
        let sandbox = self.sandbox(id, c).await?;
        let Some(uri) = sandbox.core.endpoint.and_then(|e| e.uri) else {
            let reason = format!("Docker Sandboxes states no endpoint for sandbox {id} while it is {}", &*sandbox.core.status);
            return Err(ProtocolError::unavailable(reason, None));
        };
        let endpoint = Api::new(DOCKER, &uri, Auth::Bearer, self.api.network().clone())?.classify(classify);
        let body = json!({"permissions": permissions});
        let issued: Issued = self.api.call(Method::POST, self.sandbox_url(id, &["endpoint-credentials"])?, Body::json(&body)?, c).await?;
        Ok((endpoint, Credentials::new(Some(Secret::new(String::from(issued.token))))))
    }
    /// A row as Docker gives it. No row carries the network policy, so its
    /// egress is advisory and its policy unstated; inspect reads both.
    fn environment(&self, v: Sandbox) -> Environment {
        let core = v.core;
        Environment {
            resources: None,
            id: v.uid.into(),
            provider: self.name.clone(),
            label: core.labels.as_ref().and_then(|l| l.get(LABEL_TAG)).cloned(),
            caller: Caller::tagged(core.labels.as_ref()),
            image_user: image_user::tagged(core.labels.as_ref()),
            state: kit::observe(STATES, &core.status),
            // Docker states CPUs and memory but no disk, and a size has all three.
            granted_size: None,
            egress: Enforcement::Advisory,
            platform: core.platform.and_then(|p| Some(Platform::new(p.os?, p.architecture?))),
            egress_measured: false,
            egress_policy: None,
            // Docker states when a sandbox was made, not when it reached its state.
            timestamp: None,
            vendor: Some(VendorState {
                state: core.status.into(),
                reason: v.failure.and_then(|f| f.message.or(Some(f.code)).filter(|r| !r.is_empty())),
                tags: core.labels,
            }),
            mounts: None,
            devices: vec![],
            disk: None,
        }
    }
}

/// Docker's sandbox shapes: a name, whole vCPUs and MiB of memory. Docker
/// takes no disk size.
const SHAPES: &[(&str, u64, u64)] = &[("Micro", 1, 2048), ("Small", 2, 4096), ("Medium", 4, 8192), ("Large", 8, 16384), ("XL", 16, 32768)];

/// The size as Docker's resources, when it is one of Docker's shapes.
fn resources(size: &Size) -> Result<Value> {
    let shape =
        SHAPES.iter().find(|(_, cpus, mib)| size.cpus == *cpus as f64 && size.memory_bytes == mib * MIB && size.disk_bytes.is_none());
    let Some((_, cpus, mib)) = shape else {
        let shapes: Vec<_> = SHAPES.iter().map(|(name, cpus, mib)| format!("{name} ({cpus} CPU / {mib} MiB)")).collect();
        return Err(refused(format!("Docker Sandboxes' supported shapes are {}, with no disk", shapes.join(", "))));
    };
    Ok(json!({"cpus": cpus, "memoryMib": mib}))
}
/// Docker's create takes a sandbox's own policy document, but installs it
/// beside the account's default layer, which allows every network: a live
/// deny-all document left the sandbox open. Its spec states no way to narrow
/// egress below that default, so only an open request is taken.
fn check_egress(request: &EgressRequest) -> Result<()> {
    match request {
        EgressRequest::Open => Ok(()),
        EgressRequest::DenyAll { .. } => Err(refused(
            "Docker Sandboxes installs a sandbox's own network policy beside the account's default layer, which allows every \
             network, so it cannot deny egress: ask for open egress",
        )),
    }
}

fn egress_model() -> EgressModel {
    EgressModel {
        side_effects: vec![EgressSideEffect {
            shapes: vec![EgressShape::Open],
            opens: vec![],
            note: "Docker's default policy layer allows every network.".into(),
        }],
        sources: vec![
            "https://docs.docker.com/reference/api/sandboxes/api.yaml#/components/schemas/NetworkPolicy".into(),
            "https://docs.docker.com/reference/api/sandboxes/api.yaml#/components/schemas/PolicyLayer".into(),
        ],
        ..EgressModel::unfiltered()
    }
}

#[async_trait]
impl Provider for DockerSandboxes {
    fn capabilities(&self) -> Capabilities {
        let remote = kit::remote_sandbox(egress_model());
        Capabilities {
            suspend_resume: true,
            // Docker's stop hibernates a sandbox whose backend preserves memory,
            // and its sandboxes have resumed with their processes running.
            suspend_preserves_memory: Some(true),
            egress: EgressCapability { routes: vec![EgressRoute::ExplicitProxy, EgressRoute::Open], ..remote.egress },
            bootstrap: BootstrapRoute::Upload,
            platforms: vec![platform()],
            // Docker pulls a public image by digest; its API takes no
            // credential for a private registry.
            image_routes: vec![ImageRoute::RegistryPull {
                auth: RegistryAuthKind::Anonymous,
                registration: CredentialRegistration::NotRequired,
                digest_references: true,
                tools_layer: ToolsLayer::Upload,
            }],
            // Create, stop and start answer once Docker accepts them; a repeated
            // one is Docker's to answer; list and delete reach the whole
            // account; and Docker starts a sandbox by id alone.
            semantics: Semantics { token_is_id: true, ..Semantics::default() },
            ..remote
        }
    }
    fn time_limits(&self) -> Vec<TimeLimit> {
        vec![TimeLimit::new(Operation::Files, self.settings.upload_seconds)]
    }
    fn ways_in(&self) -> Vec<WayIn> {
        vec![WayIn::Poll { interval_ms: self.settings.poll_seconds.saturating_mul(1000) }]
    }
    fn operations(&self) -> Operations<'_> {
        Operations { exec: Some(self), files: Some(self), suspend_resume: Some(self), ..Operations::default() }
    }
    /// Nothing is made at Docker: a sandbox runs the image by its digest.
    async fn prepare(&self, r: PrepareRequest, _: &Credentials) -> Result<Prepared> {
        let (_, platform) = check_prepare(DOCKER, &r, &[ImageRouteKind::RegistryPull], &platform())?;
        if r.image_pull.is_some() {
            return Err(refused("Docker Sandboxes pulls public images only: its API takes no registry credential"));
        }
        let image_user = self.image_users.read(&r.image_digest, &platform, None).await;
        Ok(Prepared {
            provider: self.name.clone(),
            id: r.image_digest.clone(),
            platform,
            image_digest: r.image_digest,
            tools_digest: r.tools_digest,
            image_user,
        })
    }
    /// One create, answered with Docker's row. The owner tag goes on only on a
    /// shared account; no policy goes on, since only open egress is taken.
    async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        check_prepared(DOCKER, &self.name, &r.prepared, &r.prepared.image_digest)?;
        check_egress(&r.egress)?;
        let caller = r.caller.as_ref().map(Caller::to_string);
        let mut labels = BTreeMap::from([(LABEL_TAG, r.label.as_str())]);
        labels.extend(caller.as_deref().map(|caller| (CALLER_TAG, caller)));
        if self.ownership == Ownership::SharedAccount {
            labels.insert(OWNER_TAG, &self.name);
        }
        let image_user = r.prepared.image_user.clone();
        let image_user_tag = image_user::tag(image_user.as_deref(), LABEL_BYTES);
        labels.extend(image_user_tag.as_deref().map(|user| (image_user::TAG, user)));
        let body = json!({
            "imageRef": r.prepared.image_digest,
            "platform": {"os": r.prepared.platform.os, "architecture": r.prepared.platform.architecture},
            "resources": resources(&r.size)?,
            "labels": labels,
        });
        let c = &self.access(c).await?;
        let created: Sandbox = self
            .api
            .call(Method::POST, self.api.url(&["v1", "sandboxes"])?, Body::json(&body)?, c)
            .await
            .map_err(ProvisionFailure::creating)?;
        Ok(Provisioned::Created(Environment { image_user, ..self.environment(created) }))
    }
    /// Every sandbox the credential's owner has, every page: Docker filters by
    /// no label, so drydockd applies ownership to the tags.
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        const PAGED: Paging = Paging { rows: Some("sandboxes"), cursor: "pageToken", next: Next::Body(&["nextPageToken"]) };
        let c = &self.access(c).await?;
        let url = self.api.url(&["v1", "sandboxes"])?;
        Ok(self.api.paged::<Sandbox>(url, &PAGED, c).await?.into_iter().map(|v| self.environment(v)).collect())
    }
    /// The sandbox and, while it runs, its installed network policy. Egress is
    /// enforced when Docker states a deny-all policy that holds the sandbox's
    /// own (`attached`) document and allows nothing that document did not: a
    /// deny-all mode alone has been seen beside a default layer allowing every
    /// network. Docker states a policy only for a running sandbox; in any other
    /// state egress is not stated.
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        let c = &self.access(c).await?;
        let sandbox = self.sandbox(id, c).await?;
        let running = &*sandbox.core.status == "running";
        let mut environment = self.environment(sandbox);
        if !running {
            return Ok(environment);
        }
        let policies: Policies = self.api.get(self.sandbox_url(id, &["network-policies"])?, c).await?;
        let own = policies.exact.nodes.iter().any(|n| n.source.as_ref().is_some_and(|s| s.origin == "attached"));
        let only_own = policies.effective.allow_networks.iter().all(|rule| rule.layer.as_deref() == Some("attached"));
        if &*policies.effective.mode == "denyAll" && own && only_own {
            environment.egress = Enforcement::Enforced;
        }
        environment.egress_policy = Some(policies.exact.revision.into());
        Ok(environment)
    }
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        self.change(id, Method::DELETE, &[], &self.access(c).await?).await
    }
    async fn reach(&self, id: &str, _: &Credentials) -> Result<Reach> {
        Ok(Reach::relay(&self.name, id))
    }
    /// A process running the agent's bridge, its stdin and stdout carried over
    /// Docker's interact WebSocket. A sandbox that isn't running fails with
    /// Docker's answer.
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
        let c = &self.access(c).await?;
        let (endpoint, scoped) = self.endpoint(id, &["sandboxesExec"], c).await?;
        let body = json!({"cmd": [AGENT, "--bridge"], "user": "root"});
        let process: Process = endpoint.call(Method::POST, endpoint.url(&["v1", "processes"])?, Body::json(&body)?, &scoped).await?;
        let pid = process.name.strip_prefix("processes/").filter(|p| !p.is_empty()).ok_or_else(|| DOCKER.bad_response())?;
        match self.attach(&endpoint, &scoped, &process.name, pid).await {
            Ok(socket) => Ok(relay(drydock_network::messages(socket), FRAMING)),
            Err(error) => {
                // The bridge would wait on stdin for good: end it, as far as Docker lets.
                let url = endpoint.url(&["v1", "processes", pid, "signal"])?;
                let kill = Body::json(&json!({"signal": "kill"}))?;
                if let Err(failed) = endpoint.call::<IgnoredAny>(Method::POST, url, kill, &scoped).await {
                    tracing::debug!(error = failed.class(), "the bridge of a failed relay was not ended");
                }
                Err(error)
            }
        }
    }
}

impl DockerSandboxes {
    /// The interact WebSocket to process `name`, attached from its first output.
    async fn attach(&self, endpoint: &Api, scoped: &Credentials, name: &str, pid: &str) -> Result<WebSocket> {
        let mut url = endpoint.url(&["v1", "processes", pid, "interact"])?;
        url.set_scheme("wss").map_err(|_| DOCKER.bad_response())?;
        let headers = HeaderMap::from_iter([
            (header::AUTHORIZATION, endpoint.key(scoped)?),
            (header::SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(SUBPROTOCOL)),
        ]);
        let mut socket = self.dialer.dial(url.as_str(), headers).await.map_err(|error| match error {
            DialError::Refused { status, body } => {
                classify(&Failure { vendor: DOCKER, operation: "interact", status, body: body.as_bytes(), retry_after: None })
            }
            DialError::Io(error) => ProtocolError::Unavailable {
                reason: "Docker Sandboxes interact transport failed".into(),
                retry_after: None,
                provider_error: Some(error.to_string()),
            },
        })?;
        let attach = json!({"attach": {"name": name, "resumeFrom": 0}});
        socket.send(Message::text(attach.to_string())).await.map_err(|error| ProtocolError::Unavailable {
            reason: "Docker Sandboxes interact attach failed".into(),
            retry_after: None,
            provider_error: Some(error.to_string()),
        })?;
        Ok(socket)
    }
}

/// Docker's interact frames: stdin out in base64, closed by its own frame;
/// back come output, its end, a heartbeat, or the error that ends it.
const FRAMING: Framing<Output> = Framing {
    vendor: DOCKER,
    stdin: |bytes| if bytes.is_empty() { json!({"closeStdin": true}) } else { json!({"stdin": STANDARD.encode(bytes)}) },
    output: |frame| {
        if frame.code.is_some() {
            tracing::debug!("Docker Sandboxes interact ended with an error frame");
        }
        if frame.exited.is_some() || frame.code.is_some() {
            return Some(Frame::End);
        }
        match frame.chunk.filter(|c| c.stream.as_deref() == Some("stdout")) {
            Some(chunk) => STANDARD.decode(chunk.data.unwrap_or_default()).ok().map(Frame::Stdout),
            None => Some(Frame::Other),
        }
    },
};

/// Stop and start. Docker starts a sandbox by id alone, so the token is the id.
#[async_trait]
impl SuspendResume for DockerSandboxes {
    async fn suspend(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        self.change(id, Method::POST, &["stop"], &self.access(c).await?).await?;
        Ok(ResumeToken { token: Secret::new(id) })
    }
    async fn resume(&self, id: &str, _: ResumeToken, c: &Credentials) -> Result<()> {
        self.change(id, Method::POST, &["start"], &self.access(c).await?).await
    }
}

/// Docker's exec takes an argv, and runs it as root to its end.
#[async_trait]
impl Guest for DockerSandboxes {
    fn vendor(&self) -> Vendor {
        DOCKER
    }
    async fn run(&self, id: &str, script: &str, env: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        self.run_argv(id, &["sh".into(), "-c".into(), script.into()], env, c).await
    }
    async fn run_argv(&self, id: &str, argv: &[String], env: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        let c = &self.access(c).await?;
        let (endpoint, scoped) = self.endpoint(id, &["sandboxesExec"], c).await?;
        let mut body = json!({"cmd": argv, "user": "root"});
        if !env.is_empty() {
            body["env"] = json!(env);
        }
        let url = endpoint.url(&["v1", "processes", "exec"])?;
        let deadline = Duration::from_secs(self.settings.exec_seconds);
        let v: Executed = endpoint.call_within(Method::POST, url, Body::json(&body)?, &scoped, deadline).await?;
        let bytes = |text: Option<String>| STANDARD.decode(text.unwrap_or_default()).map_err(|_| DOCKER.bad_response());
        let note = v.incomplete.then(|| "Docker Sandboxes kept only part of the command's output".to_owned());
        Ok(GuestOutput { note, ..GuestOutput::from_text(bytes(v.stdout)?, bytes(v.stderr)?, Some(v.exit_code.into())) })
    }
}
#[async_trait]
impl Exec for DockerSandboxes {
    async fn exec(&self, id: &str, r: ExecRequest, c: &Credentials) -> Result<ByteStream> {
        Guest::exec(self, id, r, c).await
    }
}

/// The file's directory first, since a write makes no parents.
#[async_trait]
impl GuestFiles for DockerSandboxes {
    async fn put(&self, id: &str, file: GuestFile, bytes: Bytes, c: &Credentials) -> Result<()> {
        let parent = std::path::Path::new(&file.path).parent().and_then(|p| p.to_str()).filter(|p| !p.is_empty());
        let parent = parent.ok_or_else(|| refused(format!("{} names no file", file.path)))?;
        let c = &self.access(c).await?;
        let (endpoint, scoped) = self.endpoint(id, &["sandboxesFilesWrite"], c).await?;
        let directory = Body::json(&json!({"path": parent, "parents": true}))?;
        endpoint.call::<IgnoredAny>(Method::PUT, endpoint.url(&["v1", "files", "directories"])?, directory, &scoped).await?;
        let mut url = endpoint.url(&["v1", "files", "content"])?;
        // The mode is an integer of permission bits, as JSON numbers are: 0o755 goes as 493.
        url.query_pairs_mut().append_pair("path", &file.path).append_pair("mode", &file.mode.to_string());
        let deadline = Duration::from_secs(self.settings.upload_seconds);
        let content = Body::Bytes(bytes, "application/octet-stream");
        endpoint.call_within::<IgnoredAny>(Method::PUT, url, content, &scoped, deadline).await.map(drop)
    }
}
