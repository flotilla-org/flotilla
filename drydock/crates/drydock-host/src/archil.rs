//! Archil sandboxes translator: each verb is Archil's own operation, and each
//! answer is what Archil said. Waiting, idempotence and ownership are
//! drydockd's, as the declared [`Semantics`] leave them (see `capabilities`).
//! Commands, files and the relay go through Archil's process WebSocket
//! ([`wire`]), whose protocol Archil does not publish: it is taken from its
//! SDKs, and kept behind this module's boundary.
//! API contract: https://docs.archil.com/api-reference/introduction.md, with
//! the fields its published reference leaves out (labels and list filters) as
//! Archil's own SDKs type them: `@archildata/api-types` 0.0.123 (`index.d.ts`).
//! The operator's trial of 2026-12-11 (drydock#420) is what the module
//! believes where the two disagree.
//!
//! A sandbox carries up to 32 labels, set at create and immutable after. The
//! label goes on as `flotilla.label`, encoded into the characters Archil's
//! label values take ([`kit::labels`]), and, on a shared account, the owner
//! tag as `drydock.provider`; Archil's list filters on the owner tag. Labels are
//! not exclusive: drydockd takes up a label's sandbox from the list.
use crate::{
    kit::{
        self, LABEL_TAG, MIB, StateTable, Vendor,
        api::{Api, Auth, Body, EXPLANATION_CHARS, Failure, Text, cut, sensitive},
        egress::ipv6,
        guest::{Guest, GuestOutput},
        image::{check_prepare, check_prepared},
        image_user::{self, ImageUsers},
    },
    module::*,
};
use async_trait::async_trait;
use chrono::DateTime;
use drydock_protocol::*;
use drydock_transport::websocket::{
    DialError, TlsDialer, WebSocketDialer,
    tungstenite::http::{HeaderMap, header},
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

const ARCHIL: Vendor = Vendor("Archil");
/// The longest label value Archil holds.
const LABEL_CHARS: usize = 63;
/// How long a process connection may take to answer `started`: the
/// connection call, the WebSocket dial and the start together.
const START_SECONDS: u64 = 60;
/// Where the tools image puts the agent, whose bridge the relay runs.
const AGENT: &str = "/opt/drydock/drydock-agent";

/// Archil's sandbox states. `pausing` and `stopping` are on their way to
/// `paused` (memory kept) and `stopped` (memory discarded); `exited` is a
/// sandbox whose guest ended by itself. Who paused a sandbox is in
/// `exit_reason` only, as free text, which the row carries as Archil's words
/// and reads no cause from. `failed` lost its memory to a fault and boots from
/// its disk again on a start.
const STATES: StateTable = &[
    ("pending", kit::starting()),
    ("running", Observation::Running),
    ("pausing", kit::stopping()),
    ("paused", Observation::Stopped { cause: None, kept: None }),
    ("stopping", kit::stopping()),
    ("stopped", Observation::Stopped { cause: None, kept: None }),
    ("exited", kit::stopped(StopCause::GuestHalted)),
    ("failed", Observation::Unknown { reason: UnknownReason::ProviderApiError }),
    ("deleting", Observation::Transitioning { phase: TransitionPhase::Destroying }),
    ("deleted", Observation::Gone { cause: None }),
];

// Archil's wire types (see the API contract above), only the fields read.
// Every answer is an envelope, `{"success": true, "data": …}`.
#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}
#[derive(Deserialize)]
struct Sandbox {
    sandbox_id: Text,
    status: Text,
    vcpu_count: Option<u64>,
    mem_size_mib: Option<u64>,
    #[serde(default)]
    labels: Option<BTreeMap<String, String>>,
    platform: Option<String>,
    exit_reason: Option<String>,
    created_at: Option<String>,
    running_at: Option<String>,
    finished_at: Option<String>,
}
#[derive(Deserialize)]
struct SandboxList {
    #[serde(default)]
    sandboxes: Vec<Sandbox>,
}
/// A list's envelope: the cursor is beside `data`, not in it.
#[derive(Deserialize)]
struct ListEnvelope {
    data: SandboxList,
    #[serde(rename = "nextCursor")]
    next_cursor: Option<String>,
}
/// The policy Archil states a sandbox runs under.
#[derive(Deserialize)]
struct Network {
    egress: Option<Value>,
    /// Archil's managed free-plan allowlist.
    #[serde(default)]
    managed: bool,
}
/// Where a process connection goes: `endpoint`, with `token` as a
/// WebSocket subprotocol (Archil's SDKs keep it out of the URL).
#[derive(Deserialize)]
struct Connection {
    endpoint: String,
    token: String,
}
#[derive(Deserialize, Default)]
struct ErrorBody {
    error: Option<String>,
    code: Option<String>,
}

pub struct ArchilModule {
    dialer: Arc<dyn WebSocketDialer>,
}
impl ArchilModule {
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
    /// The region's control plane. An API key works only in the region it
    /// was made in.
    api_url: String,
    /// How often drydockd lists sandboxes.
    poll_seconds: u64,
    /// How long one command may run: Archil ends it then (`timeout_seconds`).
    exec_seconds: u64,
    /// How long one file upload may take.
    upload_seconds: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            api_url: "https://control.green.us-east-1.aws.prod.archil.com".into(),
            poll_seconds: 30,
            exec_seconds: 60,
            upload_seconds: 300,
        }
    }
}

#[async_trait]
impl Module for ArchilModule {
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn smallest_size(&self) -> Size {
        Size { cpus: CPUS.0 as f64, memory_bytes: MEMORY_MIB.0 * MIB, disk_bytes: None }
    }
    async fn configure(
        &self,
        name: &str,
        config: &ProviderConfiguration,
        http: Arc<dyn crate::module::Network>,
    ) -> Result<Arc<dyn Provider>> {
        let settings: Settings =
            serde_json::from_value(json!(config.settings)).map_err(|e| refused(format!("invalid Archil settings: {e}")))?;
        if [settings.poll_seconds, settings.exec_seconds, settings.upload_seconds].contains(&0) {
            return Err(refused("Archil's poll, exec and upload settings must be positive"));
        }
        if config.ownership == Ownership::SharedAccount {
            label_value(name, "instance name")?;
        }
        let api = Api::new(ARCHIL, &settings.api_url, Auth::Bearer, http)?.classify(classify);
        let image_users = ImageUsers::new(api.network().clone());
        Ok(Arc::new(Archil { name: name.to_owned(), ownership: config.ownership, settings, api, image_users, dialer: self.dialer.clone() }))
    }
}

pub struct Archil {
    name: String,
    ownership: Ownership,
    settings: Settings,
    api: Api,
    image_users: ImageUsers,
    dialer: Arc<dyn WebSocketDialer>,
}

/// Archil's errors carry a stable `code` beside the message:
/// https://docs.archil.com/api-reference/introduction.md#response-format
fn classify(f: &Failure) -> ProtocolError {
    let body = serde_json::from_slice::<ErrorBody>(f.body).unwrap_or_default();
    let message = body.error.as_deref().map_or_else(|| f.message(), |m| cut(m, EXPLANATION_CHARS));
    let explanation = match &body.code {
        Some(code) => format!("{code}: {message}"),
        None => message,
    };
    let reason = f.reason(&explanation);
    match (f.status, body.code.as_deref()) {
        // Sandboxes are off on this control plane: asking again cannot help.
        (503, Some("not_enabled")) => ProtocolError::Refused { reason },
        _ => f.standard(reason),
    }
}

/// Archil sizes a sandbox in whole vCPUs and MiB of memory, and takes no
/// disk size: the root filesystem is an Archil disk, billed as it is used.
/// https://docs.archil.com/api-reference/sandboxes/create-sandbox.md
const CPUS: (u64, u64) = (1, 32);
const MEMORY_MIB: (u64, u64) = (256, 65536);

/// The size as Archil's create fields, when Archil takes it as it is.
fn shape(size: &Size) -> Result<Value> {
    let cpus = (size.cpus.is_finite() && size.cpus.fract() == 0.0 && size.cpus >= 0.0).then_some(size.cpus as u64);
    let memory = size.memory_bytes.is_multiple_of(MIB).then_some(size.memory_bytes / MIB);
    match (cpus, memory, size.disk_bytes) {
        (Some(cpus), Some(memory), None) if (CPUS.0..=CPUS.1).contains(&cpus) && (MEMORY_MIB.0..=MEMORY_MIB.1).contains(&memory) => {
            Ok(json!({"vcpu_count": cpus, "mem_size_mib": memory}))
        }
        _ => Err(refused(format!(
            "Archil sandbox size: {}..{} whole vCPUs and {}..{} MiB of memory in whole MiB, with no disk (a sandbox's root \
             filesystem is an Archil disk that grows as it is written)",
            CPUS.0, CPUS.1, MEMORY_MIB.0, MEMORY_MIB.1
        ))),
    }
}

/// The label as Archil holds it: encoded ([`kit::labels`]), since Archil's
/// label values take only letters, digits, `.`, `_` and `-`, and refused
/// when the encoded form is longer than Archil's 63 characters, never cut.
fn label_tag(label: &str) -> Result<String> {
    let encoded = kit::labels::encode(label);
    if encoded.is_empty() {
        return Err(refused("Archil keeps the label as a sandbox label value, which is never empty"));
    }
    if encoded.len() > LABEL_CHARS {
        return Err(refused(format!(
            "Archil keeps the label as a sandbox label value of at most 63 characters, and {label:?} takes {} there: \
             letters, digits, '.' and '-' take one each, any other byte three",
            encoded.len()
        )));
    }
    Ok(encoded)
}

/// The egress of `environment` under the policy Archil states: enforced when
/// [`enforced`], its identity a digest of the policy as stated.
fn stated(environment: &mut Environment, network: Network) {
    if enforced(&network) {
        environment.egress = Enforcement::Enforced;
    }
    let stated = json!({"egress": network.egress, "managed": network.managed});
    environment.egress_policy = Some(kit::digest(&stated.to_string()));
}

/// A label key or value as Archil holds one: 1 to 63 letters, digits, `.`,
/// `_` or `-`. Anything else is refused, never cut or rewritten.
fn label_value<'a>(value: &'a str, what: &str) -> Result<&'a str> {
    let fits = (1..=LABEL_CHARS).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if fits {
        return Ok(value);
    }
    Err(refused(format!(
        "Archil keeps the {what} as a sandbox label value, which holds 1 to 63 letters, digits, '.', '_' or '-': {value:?} does not fit"
    )))
}

/// The egress request as Archil's network policy; none for open egress, which
/// is Archil's default on a paid plan. Deny-all is `default: deny`, and each
/// destination one `allow` entry: an IPv4 address or CIDR, or a domain.
/// Archil's rules name no port, and it routes no IPv6:
/// https://docs.archil.com/compute/sandboxes/firewall.md
fn policy(request: &EgressRequest) -> Result<Option<Value>> {
    let EgressRequest::DenyAll { direct } = request else { return Ok(None) };
    let mut allow = Vec::new();
    for destination in direct {
        let entry = match destination {
            Destination::HostPort { .. } => {
                return Err(refused("Archil's egress rules name no port: an allowed destination is reachable on every port"));
            }
            Destination::Host { host } => host.as_str(),
            // A single address goes as the address, the form the trial applied.
            Destination::Cidr { cidr } => cidr.as_str().strip_suffix("/32").unwrap_or(cidr.as_str()),
        };
        if ipv6(entry) {
            return Err(refused("Archil's egress rules take IPv4 only: a sandbox has no IPv6 route out"));
        }
        allow.push(entry);
    }
    allow.sort_unstable();
    allow.dedup();
    Ok(Some(json!({"egress": {"default": "deny", "allow": allow}})))
}
/// Whether the policy Archil states is one drydock asked for and that limits
/// egress: a deny default, not Archil's managed free-plan allowlist.
fn enforced(network: &Network) -> bool {
    !network.managed && network.egress.as_ref().and_then(|e| e.get("default")).and_then(Value::as_str) == Some("deny")
}

fn egress_model() -> EgressModel {
    const FIREWALL: &str = "https://docs.archil.com/compute/sandboxes/firewall.md";
    use EgressShape::*;
    EgressModel {
        shapes: vec![Open, DenyAll, AllowAddresses, AllowDomains],
        // Archil applies the policy outside the guest; root in the guest
        // cannot bypass it (operator's trial).
        enforced: EnforcementSite::OutsideGuest,
        side_effects: vec![
            EgressSideEffect {
                shapes: vec![AllowAddresses],
                opens: vec![],
                note: "An allowed IPv4 address or range is reachable on every port and protocol: Archil's rules name no port.".into(),
            },
            EgressSideEffect {
                shapes: vec![AllowDomains],
                opens: vec![],
                note: "A domain rule opens DNS to the sandbox's resolvers, which an address-only policy keeps closed. Under domain \
                       rules Archil matches connections by TLS SNI or HTTP Host and denies TCP connections that name no host."
                    .into(),
            },
            EgressSideEffect {
                shapes: vec![Open],
                opens: vec![],
                note: "On Archil's Free plan a sandbox created without a policy gets Archil's managed allowlist of package \
                       registries, Git hosts and model APIs, not open egress; inspect reports it."
                    .into(),
            },
        ],
        mutable_while_running: true,
        sources: vec![
            FIREWALL.into(),
            "https://docs.archil.com/api-reference/sandboxes/update-sandbox-network.md".into(),
            "drydock#420: the operator's trial of 2026-12-11".into(),
        ],
    }
}

impl Archil {
    fn sandbox_url(&self, id: &str, rest: &[&str]) -> Result<reqwest::Url> {
        if id.is_empty() || id == "." || id == ".." {
            return Err(ProtocolError::not_found("not an Archil sandbox id"));
        }
        self.api.url(&[&["api", "sandboxes", id][..], rest].concat())
    }
    async fn sandbox(&self, id: &str, c: &Credentials) -> Result<Sandbox> {
        Ok(self.api.get::<Envelope<Sandbox>>(self.sandbox_url(id, &[])?, c).await?.data)
    }
    /// A lifecycle change, answered once Archil has accepted it.
    async fn change(&self, id: &str, change: &str, c: &Credentials) -> Result<Sandbox> {
        let url = self.sandbox_url(id, &[change])?;
        Ok(self.api.call::<Envelope<Sandbox>>(Method::POST, url, Body::None, c).await?.data)
    }
    /// A row as Archil gives it. Its label is the `flotilla.label` label
    /// decoded (none when drydock did not write it), and its tags are its
    /// labels as Archil holds them.
    fn environment(&self, v: Sandbox) -> Environment {
        let state = kit::observe(STATES, &v.status);
        let time = match &*v.status {
            "pending" => v.created_at,
            "running" => v.running_at,
            _ => v.finished_at,
        };
        let image_user = image_user::tagged(v.labels.as_ref());
        Environment {
            resources: None,
            id: v.sandbox_id.into(),
            label: v.labels.as_ref().and_then(|l| l.get(LABEL_TAG)).and_then(|l| kit::labels::decode(l)),
            caller: Caller::tagged(v.labels.as_ref()),
            provider: self.name.clone(),
            state,
            // Archil states vCPUs and memory, and no disk size.
            granted_size: match (v.vcpu_count.filter(|n| *n > 0), v.mem_size_mib.filter(|n| *n > 0)) {
                (Some(cpus), Some(mib)) => Some(Size { cpus: cpus as f64, memory_bytes: mib.saturating_mul(MIB), disk_bytes: None }),
                _ => None,
            },
            // A row states no policy; inspect reads it.
            egress: Enforcement::Advisory,
            platform: v.platform.filter(|p| ["amd64", "arm64"].contains(&p.as_str())).map(|p| Platform::new("linux", p)),
            egress_measured: false,
            egress_policy: None,
            timestamp: time.and_then(|t| DateTime::parse_from_rfc3339(&t).ok()).map(|t| t.with_timezone(&chrono::Utc).into()),
            vendor: Some(VendorState { state: v.status.into(), reason: v.exit_reason.filter(|r| !r.is_empty()), tags: v.labels }),
            mounts: None,
            image_user,
            devices: vec![],
            disk: None,
        }
    }
}

#[async_trait]
impl Provider for Archil {
    fn capabilities(&self) -> Capabilities {
        let remote = kit::remote_sandbox(egress_model());
        Capabilities {
            suspend_resume: true,
            // Pause snapshots memory and processes to the sandbox's disk; the
            // trial resumed them with the same boot id.
            suspend_preserves_memory: Some(true),
            bootstrap: BootstrapRoute::Upload,
            platforms: vec![Platform::new("linux", "amd64")],
            // Archil pulls a public image by its reference, digest included.
            // A private image goes through its images API with registry
            // credentials, which drydock does not send.
            image_routes: vec![ImageRoute::RegistryPull {
                auth: RegistryAuthKind::Anonymous,
                registration: CredentialRegistration::NotRequired,
                digest_references: true,
                tools_layer: ToolsLayer::Upload,
            }],
            // Create, pause and resume answer once Archil accepts them; a
            // repeat is Archil's to answer; Archil resumes by id alone.
            semantics: Semantics { token_is_id: true, ..Semantics::default() },
            // Archil deletes only a stopped sandbox: see `destroy`.
            destroys_stopped_only: true,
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
    /// Nothing is made at Archil: a sandbox starts from the image by digest.
    async fn prepare(&self, r: PrepareRequest, _: &Credentials) -> Result<Prepared> {
        let (_, platform) = check_prepare(ARCHIL, &r, &[ImageRouteKind::RegistryPull], &Platform::new("linux", "amd64"))?;
        if r.image_pull.is_some() {
            return Err(refused("Archil takes a private image's registry login through its images API, and drydock sends it none"));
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
    /// One create. The idle timeout goes off (`idle_ttl_seconds: 0`), so
    /// Archil pauses a sandbox only at its session limit or on request, and
    /// drydock decides the rest.
    async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        check_prepared(ARCHIL, &self.name, &r.prepared, &r.prepared.image_digest)?;
        let mut body = shape(&r.size)?;
        let network = policy(&r.egress)?;
        // An instance's fingerprint is longer than the 63 characters a label
        // value holds.
        kit::unrecorded(ARCHIL, &r)?;
        let mut labels = BTreeMap::from([(LABEL_TAG, label_tag(&r.label)?)]);
        labels.extend(r.caller.as_ref().map(|caller| (CALLER_TAG, caller.to_string())));
        if self.ownership == Ownership::SharedAccount {
            labels.insert(OWNER_TAG, self.name.clone());
        }
        let image_user = r.prepared.image_user.clone();
        labels.extend(image_user::tag(image_user.as_deref(), LABEL_CHARS).map(|user| (image_user::TAG, user)));
        body["base_image"] = json!(r.prepared.image_digest);
        body["labels"] = json!(labels);
        body["idle_ttl_seconds"] = json!(0);
        if let Some(network) = network {
            body["network"] = network;
        }
        let url = self.api.url(&["api", "sandboxes"])?;
        let created: Envelope<Sandbox> =
            self.api.call(Method::POST, url, Body::json(&body)?, c).await.map_err(ProvisionFailure::creating)?;
        let mut environment = self.environment(created.data);
        environment.image_user = image_user;
        // The create's answer states no policy, so the answer is Archil's
        // read of the one it holds, as inspect's is. Archil made the sandbox
        // either way: a failed read leaves its egress unstated, not the
        // provision failed.
        if let Ok(network) = self.api.get::<Envelope<Network>>(self.sandbox_url(&environment.id, &["network"])?, c).await {
            stated(&mut environment, network.data);
        }
        Ok(Provisioned::Created(environment))
    }
    /// Every sandbox, in one unpaged list, filtered on a shared account to the
    /// instance's owner label by Archil: drydockd applies ownership to the tags.
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        let mut url = self.api.url(&["api", "sandboxes"])?;
        if self.ownership == Ownership::SharedAccount {
            url.query_pairs_mut().append_pair("label", &format!("{OWNER_TAG}={}", self.name));
        }
        let page: ListEnvelope = self.api.get(url, c).await?;
        // Without a limit Archil answers every sandbox at once; a cursor
        // would mean the list is short.
        if page.next_cursor.is_some_and(|c| !c.is_empty()) {
            return Err(ARCHIL.bad_response());
        }
        Ok(page.data.sandboxes.into_iter().map(|v| self.environment(v)).collect())
    }
    /// The sandbox and the policy Archil states it runs under. Egress is
    /// enforced when that policy denies by default and is not Archil's managed
    /// free-plan allowlist; its identity is a digest of the policy as stated.
    ///
    /// Archil documents that read in every state; should it refuse one for a
    /// sandbox that isn't running, egress there is not stated (`Advisory`,
    /// no identity), so suspend, destroy and cleanup still inspect.
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        let sandbox = self.sandbox(id, c).await?;
        let running = &*sandbox.status == "running";
        let mut environment = self.environment(sandbox);
        let network = match self.api.get::<Envelope<Network>>(self.sandbox_url(id, &["network"])?, c).await {
            Ok(network) => network.data,
            Err(ProtocolError::Refused { .. }) if !running => return Ok(environment),
            Err(error) => return Err(error),
        };
        stated(&mut environment, network);
        Ok(environment)
    }
    /// Archil deletes only a stopped, exited or failed sandbox. Another one is
    /// asked to stop, unless it is already stopping or pausing, and the
    /// answer is unavailable until Archil can delete it: drydockd's settle
    /// destroys again (see [`Capabilities::destroys_stopped_only`]).
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        let sandbox = self.sandbox(id, c).await?;
        let not_yet = |doing: &str| {
            ProtocolError::unavailable(
                format!("Archil deletes only a stopped sandbox, and sandbox {id} is {doing}; destroy it again once it has stopped"),
                Some(2),
            )
        };
        match &*sandbox.status {
            // Archil is deleting it already.
            "deleting" => Ok(()),
            "deleted" => Err(ProtocolError::not_found(format!("Archil has deleted sandbox {id}"))),
            "stopped" | "exited" | "failed" => {
                // 204 with no body.
                self.api.call::<Value>(Method::DELETE, self.sandbox_url(id, &[])?, Body::None, c).await.map(drop)
            }
            "stopping" => Err(not_yet("stopping")),
            // Archil refuses a stop while a pause is in progress.
            "pausing" => Err(not_yet("pausing")),
            // pending, running or paused: Archil stops a paused sandbox too,
            // reusing its disk checkpoint.
            status => {
                self.change(id, "stop", c).await?;
                Err(not_yet(&format!("{status}, now asked to stop")))
            }
        }
    }
    async fn reach(&self, id: &str, _: &Credentials) -> Result<Reach> {
        Ok(Reach::relay(&self.name, id))
    }
    /// A process running the agent's bridge, its stdin and stdout carried over
    /// Archil's process WebSocket. Archil answers a sandbox that isn't running 409.
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
        let start = wire::Start::as_root(format!("exec {AGENT} --bridge"));
        let process = self.start(id, start, c).await?;
        Ok(process.bridge())
    }
}

/// Pause and resume. Archil resumes by id alone, so the token is the id.
#[async_trait]
impl SuspendResume for Archil {
    async fn suspend(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        self.change(id, "pause", c).await?;
        Ok(ResumeToken { token: Secret::new(id) })
    }
    async fn resume(&self, id: &str, _: ResumeToken, c: &Credentials) -> Result<()> {
        self.change(id, "resume", c).await.map(drop)
    }
}

impl Archil {
    /// A process connection to the sandbox, `start` sent on it, and Archil's
    /// `started` answer read.
    /// Archil must answer `started`, or refuse, within [`START_SECONDS`].
    async fn start(&self, id: &str, start: wire::Start, c: &Credentials) -> Result<wire::Process> {
        match tokio::time::timeout(Duration::from_secs(START_SECONDS), self.connect_and_start(id, start, c)).await {
            Ok(process) => process,
            Err(_) => Err(ProtocolError::unavailable(format!("Archil did not start the process within {START_SECONDS}s"), None)),
        }
    }
    async fn connect_and_start(&self, id: &str, start: wire::Start, c: &Credentials) -> Result<wire::Process> {
        let url = self.sandbox_url(id, &["connections"])?;
        let connection: Envelope<Connection> = self.api.call(Method::POST, url, Body::None, c).await?;
        let protocols = format!("{}, {}{}", wire::PROTOCOL, wire::TOKEN_PREFIX, connection.data.token);
        let protocols = sensitive(&protocols).map_err(|_| ARCHIL.bad_response())?;
        let headers = HeaderMap::from_iter([(header::SEC_WEBSOCKET_PROTOCOL, protocols)]);
        let socket = self.dialer.dial(&connection.data.endpoint, headers).await.map_err(|error| match error {
            DialError::Refused { status, body } => {
                classify(&Failure { vendor: ARCHIL, operation: "process connection", status, body: body.as_bytes(), retry_after: None })
            }
            DialError::Io(error) => ProtocolError::Unavailable {
                reason: "Archil process connection transport failed".into(),
                retry_after: None,
                provider_error: Some(error.to_string()),
            },
        })?;
        wire::Process::start(socket, start).await
    }
    /// `script` through `sh -c`, as root, to its end, `stdin` written to it
    /// first and then closed.
    async fn command(
        &self,
        id: &str,
        script: &str,
        env: BTreeMap<String, String>,
        stdin: Option<Content>,
        within: Duration,
        c: &Credentials,
    ) -> Result<GuestOutput> {
        let start = wire::Start { env, timeout_seconds: Some(within.as_secs()), ..wire::Start::as_root(script.to_owned()) };
        let process = self.start(id, start, c).await?;
        // The request outlives Archil's own timeout, to hear the exit.
        match tokio::time::timeout(within + Duration::from_secs(30), process.run(stdin)).await {
            Ok(output) => output,
            Err(_) => Err(ProtocolError::unavailable(format!("Archil sent no exit within {}s", within.as_secs() + 30), None)),
        }
    }
}

/// Archil's command is a shell string, run as root: without a user named it
/// runs as the image's own.
#[async_trait]
impl Guest for Archil {
    fn vendor(&self) -> Vendor {
        ARCHIL
    }
    async fn run(&self, id: &str, script: &str, env: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        let env = env.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        self.command(id, script, env, None, Duration::from_secs(self.settings.exec_seconds), c).await
    }
}
/// A user's command, as root: a command naming another user is refused.
/// The agent drops to a user itself.
#[async_trait]
impl Exec for Archil {
    async fn exec(&self, id: &str, r: ExecRequest, c: &Credentials) -> Result<ByteStream> {
        Guest::exec(self, id, r, c).await
    }
}

/// Archil's SDKs upload a file as a command fed through stdin: written beside
/// the target, its mode set, then moved into place, parents made first. One
/// that was cut off is not moved: its length is checked, which the SDKs do not. The
/// temporary file is each upload's own (`mktemp`), so uploads of one path at
/// once (two provisions of one label each putting the agent) never write one
/// file: each moves a whole file into place, and the target is never a file
/// still open for writing, which `exec` refuses ("Text file busy").
const UPLOAD: &str = r#"set -eu
mkdir -p "$ARCHIL_FILE_PARENT"
temp=$(mktemp "$ARCHIL_FILE_TEMPLATE")
trap 'rm -f "$temp"' EXIT HUP INT TERM
cat > "$temp"
[ "$(wc -c < "$temp")" -eq "$ARCHIL_FILE_LENGTH" ] || { echo "$ARCHIL_FILE_TARGET did not arrive whole" >&2; exit 1; }
chmod "$ARCHIL_FILE_MODE" "$temp"
mv -f "$temp" "$ARCHIL_FILE_TARGET"
trap - EXIT HUP INT TERM"#;

#[async_trait]
impl GuestFiles for Archil {
    async fn put(&self, id: &str, file: GuestFile, content: Content, c: &Credentials) -> Result<()> {
        let path = std::path::Path::new(&file.path);
        if !path.is_absolute() {
            return Err(refused(format!("{} is not an absolute path", file.path)));
        }
        let (Some(parent), Some(name)) = (path.parent().and_then(|p| p.to_str()), path.file_name().and_then(|n| n.to_str())) else {
            return Err(refused(format!("{} names no file", file.path)));
        };
        let env = BTreeMap::from([
            ("ARCHIL_FILE_PARENT".to_owned(), parent.to_owned()),
            ("ARCHIL_FILE_TARGET".to_owned(), file.path.clone()),
            ("ARCHIL_FILE_TEMPLATE".to_owned(), format!("{}/.{name}.drydock-upload.XXXXXX", parent.trim_end_matches('/'))),
            ("ARCHIL_FILE_MODE".to_owned(), format!("{:o}", file.mode)),
            ("ARCHIL_FILE_LENGTH".to_owned(), content.length().to_string()),
        ]);
        let within = Duration::from_secs(self.settings.upload_seconds);
        self.command(id, UPLOAD, env, Some(content), within, c).await?.success(ARCHIL).map(drop)
    }
}

/// Archil's process protocol, `archil.connect.v2`: protobuf frames, one per
/// binary WebSocket message, multiplexed by channel, each way under a credit
/// window. Archil does not publish it. The messages are the parts of
/// `archil.process.v2` the module sends and reads, with Archil's field
/// numbers, read from the descriptor in `archil-api-types` 0.0.111
/// (`process_pb2.py`); the rules are its SDKs' (`archil` 0.27.0 on PyPI,
/// `_process_core.py` and `_process_connection.py`; `disk` on npm is the same
/// line for line). One process per connection, on channel 1.
mod wire {
    use super::{ARCHIL, ByteStream, Content, EXPLANATION_CHARS, GuestOutput, ProtocolError, Result, cut};
    use crate::kit::relay::until_dropped;
    use drydock_transport::websocket::{WebSocket, tungstenite::Message};
    use futures::{SinkExt, StreamExt};
    use prost::Message as _;
    use std::collections::BTreeMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    pub const PROTOCOL: &str = "archil.connect.v2";
    /// The connection's token travels as a second subprotocol, so.
    pub const TOKEN_PREFIX: &str = "archil.token.";
    /// The largest data a stdin or output frame carries.
    pub const MAX_DATA: usize = 65536;
    /// Each side's credit for the other's data when a channel opens.
    pub const INITIAL_WINDOW: u64 = 262_144;
    /// The least credit a data frame costs, however small.
    pub const MIN_DATA_COST: u64 = 256;
    /// The output credit drydock grants, as the SDKs do at once: the initial
    /// window alone holds a distant reader to a few MB/s.
    const RECEIVE_WINDOW: u64 = 8 << 20;
    const CHANNEL: u32 = 1;

    pub fn cost(len: usize) -> u64 {
        (len as u64).max(MIN_DATA_COST)
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ClientFrame {
        #[prost(uint32, tag = "1")]
        pub channel_id: u32,
        #[prost(oneof = "Client", tags = "2, 6, 7, 9")]
        pub body: Option<Client>,
    }
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Client {
        #[prost(message, tag = "2")]
        Start(Start),
        #[prost(bytes = "vec", tag = "6")]
        Stdin(Vec<u8>),
        #[prost(message, tag = "7")]
        CloseStdin(Empty),
        #[prost(message, tag = "9")]
        WindowUpdate(WindowUpdate),
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ServerFrame {
        #[prost(uint32, tag = "1")]
        pub channel_id: u32,
        #[prost(oneof = "Server", tags = "2, 4, 5, 6, 7, 8, 12")]
        pub body: Option<Server>,
    }
    /// What the module reads; Archil's other messages (attached, killed,
    /// resized, detached), and any a newer runtime adds, are skipped.
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Server {
        #[prost(message, tag = "2")]
        Started(ProcessIdentity),
        #[prost(message, tag = "4")]
        Stdout(Output),
        #[prost(message, tag = "5")]
        Stderr(Output),
        #[prost(message, tag = "6")]
        WindowUpdate(WindowUpdate),
        #[prost(message, tag = "7")]
        Exit(Exit),
        #[prost(message, tag = "8")]
        Error(Error),
        /// On channel 0: take no new channels; those open run to their end.
        #[prost(message, tag = "12")]
        Drain(Empty),
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Empty {}
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct WindowUpdate {
        #[prost(uint32, tag = "1")]
        pub bytes: u32,
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Output {
        #[prost(uint64, tag = "1")]
        pub offset: u64,
        #[prost(bytes = "vec", tag = "2")]
        pub data: Vec<u8>,
    }
    /// A command: a shell string, with its environment and Archil's own limit
    /// on how long it runs. Without `user` it runs as the image's `USER`:
    /// https://docs.archil.com/compute/sandboxes/introduction.md; the field is
    /// in `@archildata/api-types` from 0.0.115.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Start {
        #[prost(string, tag = "1")]
        pub command: String,
        #[prost(string, optional, tag = "2")]
        pub cwd: Option<String>,
        #[prost(btree_map = "string, string", tag = "4")]
        pub env: BTreeMap<String, String>,
        #[prost(uint64, optional, tag = "5")]
        pub timeout_seconds: Option<u64>,
        #[prost(string, optional, tag = "6")]
        pub user: Option<String>,
    }
    impl Start {
        pub fn as_root(command: String) -> Self {
            Self { command, user: Some("root".into()), ..Self::default() }
        }
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ProcessIdentity {
        #[prost(string, tag = "1")]
        pub process_id: String,
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Exit {
        #[prost(int32, tag = "1")]
        pub status: i32,
        #[prost(int32, optional, tag = "2")]
        pub exit_code: Option<i32>,
        #[prost(string, optional, tag = "3")]
        pub exit_reason: Option<String>,
        #[prost(uint64, tag = "4")]
        pub cursor: u64,
        #[prost(bool, tag = "5")]
        pub oom_killed: bool,
    }
    /// `Exit.Status`.
    pub const COMPLETED: i32 = 1;
    pub const FAILED: i32 = 2;
    pub const CANCELLED: i32 = 3;
    pub const TIMED_OUT: i32 = 4;
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Error {
        #[prost(string, tag = "1")]
        pub code: String,
        #[prost(string, tag = "2")]
        pub message: String,
    }

    fn frame(body: Client) -> Message {
        Message::binary(ClientFrame { channel_id: CHANNEL, body: Some(body) }.encode_to_vec())
    }
    fn transport(error: impl std::fmt::Display) -> ProtocolError {
        ProtocolError::Unavailable {
            reason: "Archil process connection failed".into(),
            retry_after: None,
            provider_error: Some(error.to_string()),
        }
    }
    /// Archil's error frame: a refusal of the start when the runtime refuses
    /// it, else the process's failure.
    fn refusal(error: Error) -> ProtocolError {
        let reason = format!("Archil process {}: {}", error.code, cut(&error.message, EXPLANATION_CHARS));
        // The sandbox moved hosts since the connection was made (a pause and
        // resume): no process started, and a new connection may.
        if error.code == "session_rejected" { ProtocolError::unavailable(reason, Some(1)) } else { ProtocolError::Refused { reason } }
    }

    /// What one frame from Archil means for the process on channel 1.
    pub enum Event {
        Output {
            stderr: bool,
            data: Vec<u8>,
        },
        Exit(Exit),
        /// Credit for more stdin.
        Credit(u64),
        Other,
    }
    /// `message` as an event; a frame drydock cannot read ends the process.
    pub fn event(message: Message) -> Result<Event> {
        let bytes = match message {
            Message::Binary(bytes) => bytes,
            Message::Close(_) => return Err(transport("Archil closed the connection before the process exited")),
            _ => return Ok(Event::Other),
        };
        let frame = ServerFrame::decode(bytes).map_err(|_| ARCHIL.incomplete("process connection"))?;
        if frame.channel_id != CHANNEL {
            return Ok(Event::Other);
        }
        Ok(match frame.body {
            Some(Server::Stdout(o)) | Some(Server::Stderr(o)) if o.data.len() > MAX_DATA => {
                return Err(ARCHIL.incomplete("process connection"));
            }
            Some(Server::Stdout(o)) => Event::Output { stderr: false, data: o.data },
            Some(Server::Stderr(o)) => Event::Output { stderr: true, data: o.data },
            Some(Server::WindowUpdate(w)) => Event::Credit(w.bytes.into()),
            Some(Server::Exit(exit)) => Event::Exit(exit),
            Some(Server::Error(error)) => return Err(refusal(error)),
            _ => Event::Other,
        })
    }

    /// Counts `len` bytes of output, stdout or stderr alike, against the credit
    /// drydock granted, and gives the window update returning it once half
    /// the window is used. What is returned is at most half the window plus
    /// one frame, well inside the update's `u32`.
    fn returned(unreturned: &mut u64, len: usize) -> Option<Message> {
        *unreturned += cost(len);
        if *unreturned < RECEIVE_WINDOW / 2 {
            return None;
        }
        let bytes = u32::try_from(std::mem::take(unreturned)).expect("returned credit is under half the window plus one frame");
        Some(frame(Client::WindowUpdate(WindowUpdate { bytes })))
    }

    // Output credit is kept per frame at no less than the minimum cost, and
    // returned in one window update once half the receive window is used.
    #[test]
    fn output_credit_returns_in_half_window_batches() {
        let mut unreturned = 0;
        assert!(returned(&mut unreturned, 1).is_none());
        assert_eq!(unreturned, MIN_DATA_COST);
        let mut sent = None;
        while sent.is_none() {
            sent = returned(&mut unreturned, 65_536);
        }
        let Some(Message::Binary(bytes)) = sent else { panic!("not a binary frame") };
        let Some(Client::WindowUpdate(update)) = ClientFrame::decode(bytes).unwrap().body else { panic!("not a window update") };
        assert_eq!(u64::from(update.bytes), RECEIVE_WINDOW / 2 + MIN_DATA_COST);
        assert_eq!(unreturned, 0);
    }

    /// One started process: its connection, the stdin credit Archil has
    /// granted, and the output credit drydock has used and not yet returned.
    pub struct Process {
        socket: WebSocket,
        credit: u64,
        unreturned: u64,
    }
    impl Process {
        /// Sends `start` and the larger output window, then waits for
        /// Archil's `started` or its refusal.
        pub async fn start(mut socket: WebSocket, start: Start) -> Result<Self> {
            socket.send(frame(Client::Start(start))).await.map_err(transport)?;
            const GRANT: u32 = (RECEIVE_WINDOW - INITIAL_WINDOW) as u32;
            const _: () = assert!(RECEIVE_WINDOW - INITIAL_WINDOW <= u32::MAX as u64);
            let grant = WindowUpdate { bytes: GRANT };
            socket.send(frame(Client::WindowUpdate(grant))).await.map_err(transport)?;
            let mut process = Self { socket, credit: INITIAL_WINDOW, unreturned: 0 };
            loop {
                let message = process.socket.next().await.ok_or_else(|| transport("closed before the process started"))?;
                let bytes = match message.map_err(transport)? {
                    Message::Binary(bytes) => bytes,
                    Message::Close(_) => return Err(transport("closed before the process started")),
                    _ => continue,
                };
                let frame = ServerFrame::decode(bytes).map_err(|_| ARCHIL.incomplete("process connection"))?;
                match (frame.channel_id, frame.body) {
                    (CHANNEL, Some(Server::Started(_))) => return Ok(process),
                    (CHANNEL, Some(Server::Error(error))) => return Err(refusal(error)),
                    (CHANNEL, Some(Server::WindowUpdate(w))) => process.credit += u64::from(w.bytes),
                    _ => {}
                }
            }
        }
        /// Returns output credit once half the window is used, as the SDKs do.
        async fn used(&mut self, len: usize) -> Result<()> {
            if let Some(update) = returned(&mut self.unreturned, len) {
                self.socket.send(update).await.map_err(transport)?;
            }
            Ok(())
        }
        /// Reads one event, keeping its output in `output` and its credit.
        async fn read(&mut self, output: &mut GuestOutput) -> Result<Option<Exit>> {
            let message = self.socket.next().await.ok_or_else(|| transport("closed before the process exited"))?;
            match event(message.map_err(transport)?)? {
                Event::Output { stderr, data } => {
                    self.used(data.len()).await?;
                    output.chunks.push((stderr, data));
                }
                Event::Credit(bytes) => self.credit += bytes,
                Event::Exit(exit) => return Ok(Some(exit)),
                Event::Other => {}
            }
            Ok(None)
        }
        /// The process to its exit, `stdin`, if any, written and then closed,
        /// each chunk once Archil has granted credit for it.
        pub async fn run(mut self, stdin: Option<Content>) -> Result<GuestOutput> {
            let mut output = GuestOutput::default();
            // A command given no input still sees its end, not a stdin open forever.
            {
                let mut stdin = stdin.unwrap_or_default().reader();
                loop {
                    let mut chunk = Vec::with_capacity(MAX_DATA);
                    let read = (&mut stdin).take(MAX_DATA as u64).read_to_end(&mut chunk).await;
                    read.map_err(|error| ProtocolError::unavailable(format!("the command's input could not be read: {error}"), None))?;
                    if chunk.is_empty() {
                        break;
                    }
                    while self.credit < cost(chunk.len()) {
                        if let Some(exit) = self.read(&mut output).await? {
                            // It exited without reading all its input.
                            return Ok(ended(output, exit));
                        }
                    }
                    self.credit -= cost(chunk.len());
                    self.socket.send(frame(Client::Stdin(chunk))).await.map_err(transport)?;
                }
                self.socket.send(frame(Client::CloseStdin(Empty {}))).await.map_err(transport)?;
            }
            loop {
                if let Some(exit) = self.read(&mut output).await? {
                    let _ = self.socket.close(None).await;
                    return Ok(ended(output, exit));
                }
            }
        }
        /// The process's stdin and stdout as a byte stream, until it exits,
        /// Archil ends the connection, either side fails, or the stream is
        /// dropped. Stderr is left out. Stdin closes when the stream's
        /// writing is shut down.
        pub fn bridge(self) -> ByteStream {
            let (near, far) = tokio::io::duplex(1 << 16);
            let Self { socket, mut credit, mut unreturned } = self;
            let (mut frames_out, mut frames_in) = socket.split();
            let (mut reader, mut writer) = tokio::io::split(far);
            until_dropped(near, async move {
                let mut buffer = vec![0; MAX_DATA];
                let mut stdin_open = true;
                loop {
                    // Stdin is read only while Archil has credit for a full frame.
                    let readable = stdin_open && credit >= cost(MAX_DATA);
                    tokio::select! {
                        read = reader.read(&mut buffer), if readable => {
                            let read = read.unwrap_or(0);
                            let sent = if read == 0 {
                                stdin_open = false;
                                frames_out.send(frame(Client::CloseStdin(Empty {}))).await
                            } else {
                                credit -= cost(read);
                                frames_out.send(frame(Client::Stdin(buffer[..read].to_vec()))).await
                            };
                            if sent.is_err() {
                                break;
                            }
                        }
                        message = frames_in.next() => {
                            let Some(Ok(message)) = message else { break };
                            match event(message) {
                                Ok(Event::Output { stderr, data }) => {
                                    // Stderr is dropped, but its credit is returned too.
                                    if !stderr && writer.write_all(&data).await.is_err() {
                                        break;
                                    }
                                    if let Some(update) = returned(&mut unreturned, data.len())
                                        && frames_out.send(update).await.is_err()
                                    {
                                        break;
                                    }
                                }
                                Ok(Event::Credit(bytes)) => credit += bytes,
                                Ok(Event::Other) => {}
                                Ok(Event::Exit(_)) => break,
                                Err(error) => {
                                    tracing::debug!(error = error.class(), "the Archil relay ends");
                                    break;
                                }
                            }
                        }
                    }
                }
                let _ = writer.shutdown().await;
                let _ = frames_out.close().await;
            })
        }
    }

    /// The output and how the process ended, in Archil's words.
    fn ended(mut output: GuestOutput, exit: Exit) -> GuestOutput {
        output.exit = exit.exit_code;
        output.timed_out = exit.status == TIMED_OUT;
        let reason = exit.exit_reason.filter(|r| !r.is_empty());
        output.note = match (exit.status, exit.oom_killed) {
            (_, true) => Some("Archil killed the command: the sandbox ran out of memory".into()),
            (COMPLETED | TIMED_OUT, false) => None,
            (FAILED, false) => Some(format!("Archil says the command failed: {}", reason.as_deref().unwrap_or("no reason given"))),
            (CANCELLED, false) => Some("Archil cancelled the command".into()),
            (status, false) => Some(format!("Archil ended the command with status {status}, which its protocol does not name")),
        };
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(cpus: f64, memory_mib: u64) -> Size {
        Size { cpus, memory_bytes: memory_mib * MIB, disk_bytes: None }
    }
    fn host(h: &str) -> Destination {
        Destination::Host { host: HostAddress::try_from(h.to_owned()).unwrap() }
    }
    fn cidr(c: &str) -> Destination {
        Destination::Cidr { cidr: Cidr::try_from(c.to_owned()).unwrap() }
    }

    // Archil runs a process that names no user as the image's own, so a start names root, in the
    // field Archil's own types give it (6, a string).
    #[test]
    fn a_process_starts_as_root() {
        let sent = prost::Message::encode_to_vec(&wire::Start::as_root("id".into()));
        assert!(sent.ends_with(b"\x32\x04root"), "{sent:?}");
    }

    // A connection that is lost ends the upload's input as its end does.
    #[cfg(unix)]
    #[test]
    fn an_upload_cut_off_is_not_put_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("bin/tool");
        let upload = |length: &str| {
            let input = dir.path().join("input");
            std::fs::write(&input, "whole").unwrap();
            std::process::Command::new("sh")
                .args(["-c", UPLOAD])
                .env("ARCHIL_FILE_PARENT", target.parent().unwrap())
                .env("ARCHIL_FILE_TARGET", &target)
                .env("ARCHIL_FILE_TEMPLATE", dir.path().join("bin/.tool.XXXXXX"))
                .env("ARCHIL_FILE_MODE", "750")
                .env("ARCHIL_FILE_LENGTH", length)
                .stdin(std::fs::File::open(input).unwrap())
                .output()
                .unwrap()
        };
        let cut = upload("6");
        assert!(!cut.status.success() && String::from_utf8_lossy(&cut.stderr).contains("did not arrive whole"), "{cut:?}");
        assert_eq!(std::fs::read_dir(dir.path().join("bin")).unwrap().count(), 0);
        assert!(upload("5").status.success());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "whole");
    }

    // Archil sizes in whole vCPUs and MiB in its ranges, and takes no disk size.
    #[test]
    fn sizes() {
        assert_eq!(shape(&size(1.0, 256)).unwrap(), json!({"vcpu_count": 1, "mem_size_mib": 256}));
        assert_eq!(shape(&size(32.0, 65536)).unwrap(), json!({"vcpu_count": 32, "mem_size_mib": 65536}));
        for bad in [
            size(0.5, 1024),
            size(33.0, 1024),
            size(0.0, 1024),
            size(2.0, 255),
            size(2.0, 65537),
            Size { cpus: 2.0, memory_bytes: 1024 * MIB + 1, disk_bytes: None },
            Size { cpus: 2.0, memory_bytes: 1024 * MIB, disk_bytes: Some(10 << 30) },
        ] {
            assert!(shape(&bad).is_err(), "{bad:?}");
        }
    }

    // Deny-all is Archil's deny default with an allow entry per destination;
    // a port or IPv6 is refused, not widened.
    #[test]
    fn egress_policy() {
        assert_eq!(policy(&EgressRequest::Open).unwrap(), None);
        let direct = vec![host("pypi.org"), cidr("140.82.112.4/32"), cidr("10.0.0.0/8"), host("pypi.org")];
        let expected = json!({"egress": {"default": "deny", "allow": ["10.0.0.0/8", "140.82.112.4", "pypi.org"]}});
        assert_eq!(policy(&EgressRequest::DenyAll { direct }).unwrap(), Some(expected));
        let port = Destination::HostPort { host: HostAddress::try_from("pypi.org".to_owned()).unwrap(), port: Port::new(443).unwrap() };
        for bad in [port, cidr("2001:db8::/32")] {
            assert!(matches!(policy(&EgressRequest::DenyAll { direct: vec![bad] }), Err(ProtocolError::Refused { .. })));
        }
    }

    // The label goes on encoded; Archil's 63 characters count the encoded
    // form, and a label over them, or an empty one, is refused, not cut.
    #[test]
    fn labels_fit_archils_label_values() {
        assert_eq!(label_tag("check/archil #1").unwrap(), "check_2farchil_20_231");
        assert_eq!(label_tag(&"a".repeat(63)).unwrap().len(), 63);
        for bad in ["/".repeat(22), String::new()] {
            assert!(matches!(label_tag(&bad), Err(ProtocolError::Refused { .. })), "{bad:?}");
        }
    }

    // Archil's errors read as `code: error`; 503 not_enabled is refused and
    // other 503s unavailable, 429 rate limited, 401 a rejected credential.
    #[test]
    fn errors() {
        let failure =
            |status, body: &'static [u8]| Failure { vendor: ARCHIL, operation: "POST /api/sandboxes", status, body, retry_after: None };
        match classify(&failure(409, br#"{"success":false,"error":"Image is not ready","code":"image_not_ready"}"#)) {
            ProtocolError::Refused { reason } => assert!(reason.contains("image_not_ready: Image is not ready"), "{reason}"),
            other => panic!("{other:?}"),
        }
        let code = |status, code: &str| {
            let body = format!(r#"{{"success":false,"error":"no","code":"{code}"}}"#).into_bytes().leak();
            classify(&failure(status, body))
        };
        assert!(matches!(code(503, "not_enabled"), ProtocolError::Refused { .. }));
        assert!(matches!(code(503, "no_capacity"), ProtocolError::Unavailable { .. }));
        assert!(matches!(code(429, "rate_limited"), ProtocolError::RateLimited { .. }));
        assert!(matches!(code(404, "sandbox_not_found"), ProtocolError::NotFound { .. }));
        assert!(matches!(classify(&failure(401, b"Unauthorized")), ProtocolError::CredentialRejected { .. }));
    }
}
