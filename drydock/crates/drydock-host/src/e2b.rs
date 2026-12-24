//! E2B translator: each verb is E2B's own operation, and each answer is what
//! E2B said. Waiting, idempotence and ownership are drydockd's, as the
//! declared [`Semantics`] leave them (see `capabilities`).
//! API contract: https://github.com/e2b-dev/infra (spec/openapi.yml; packages/envd/spec).
use crate::{
    kit::{
        self, LABEL_TAG, MIB, PROVIDER_TAG, SizeLimits, Vendor,
        api::{Api, Auth, Body, EXPLANATION_CHARS, Failure, Next, Paging, Text, absent_on_not_found, cut, sensitive},
        egress::{Resolver, SystemResolver, ipv6, normal_cidr, normal_host, private_registry},
        guest::{Guest, GuestOutput},
        image::{check_prepare, content_name},
        image_user::{self, ImageUsers},
    },
    module::*,
    oci::{ImageRef, Registry},
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use drydock_protocol::*;
use drydock_transport::tcp::CONNECT_PATH;
use reqwest::{
    Method, Url,
    header::{AUTHORIZATION, HeaderName, HeaderValue},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned, de::IgnoredAny};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

const E2B: Vendor = Vendor("E2B");
const ENVD_PORT: u16 = 49983;
const AGENT_PORT: u16 = 7811;
const TRAFFIC_HEADER: &str = "e2b-traffic-access-token";
/// E2B's largest page of sandboxes.
const SANDBOX_PAGE_LIMIT: &str = "100";
/// How many pause detail reads one list makes at once.
const DETAIL_READS_AT_ONCE: usize = 8;
const SANDBOX_PAGES: Paging = Paging { rows: None, cursor: "nextToken", next: Next::Header("x-next-token") };

#[derive(Serialize)]
struct NewTemplate<'a> {
    name: &'a str,
    #[serde(rename = "cpuCount")]
    cpus: u64,
    #[serde(rename = "memoryMB")]
    memory_mb: u64,
}
#[derive(Deserialize)]
struct TemplateCreated {
    #[serde(rename = "templateID")]
    template: Text,
    #[serde(rename = "buildID")]
    build: Text,
}
#[derive(Deserialize)]
struct Alias {
    #[serde(rename = "templateID")]
    template: Text,
}
#[derive(Deserialize)]
struct Template {
    #[serde(rename = "templateID")]
    id: Text,
    #[serde(default)]
    builds: Vec<TemplateBuild>,
}
#[derive(Deserialize)]
struct TemplateBuild {
    #[serde(rename = "buildID")]
    id: Text,
    status: Text,
}
#[derive(Serialize)]
struct BuildStart<'a> {
    #[serde(rename = "fromImage")]
    from_image: &'a str,
    #[serde(rename = "fromImageRegistry", skip_serializing_if = "Option::is_none")]
    registry: Option<RegistryLogin<'a>>,
    steps: Vec<Step>,
}
#[derive(Serialize)]
struct RegistryLogin<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    username: &'a str,
    password: &'a str,
}
#[derive(Serialize)]
struct Step {
    #[serde(rename = "type")]
    kind: &'static str,
    args: Vec<String>,
}
#[derive(Deserialize)]
struct BuildStatus {
    status: Text,
    reason: Option<BuildMessage>,
    #[serde(rename = "logEntries", default)]
    logs: Vec<BuildMessage>,
}
#[derive(Deserialize)]
struct BuildMessage {
    message: String,
}
#[derive(Deserialize)]
struct ImageConfig {
    config: Option<ImageEnv>,
}
#[derive(Deserialize)]
struct ImageEnv {
    #[serde(rename = "Env", default)]
    env: Vec<String>,
}
#[derive(Serialize)]
struct NewSandbox<'a> {
    #[serde(rename = "templateID")]
    template: &'a str,
    timeout: u32,
    #[serde(rename = "autoPause")]
    auto_pause: bool,
    /// Asks E2B's timeout pause to keep memory. E2B may still keep the disk
    /// only (see [`PauseRead::kept`]); the API has no strict form of it.
    #[serde(rename = "autoPauseMemory")]
    auto_pause_memory: bool,
    metadata: &'a BTreeMap<String, String>,
    network: Network,
}
#[derive(Serialize, Deserialize)]
struct Network {
    #[serde(rename = "allowPublicTraffic", skip_serializing_if = "Option::is_none")]
    public_traffic: Option<bool>,
    #[serde(rename = "denyOut", skip_serializing_if = "Option::is_none")]
    deny_out: Option<Vec<String>>,
    #[serde(rename = "allowOut", skip_serializing_if = "Option::is_none")]
    allow_out: Option<Vec<String>>,
}
/// A sandbox as E2B answers it: its detail, a listed row, or a create or
/// connect answer, which carries the tokens and no state.
#[derive(Deserialize)]
struct Sandbox {
    #[serde(rename = "sandboxID")]
    id: Text,
    state: Option<Text>,
    #[serde(rename = "endAt")]
    end_at: Option<DateTime<Utc>>,
    #[serde(rename = "cpuCount")]
    cpus: Option<u64>,
    #[serde(rename = "memoryMB")]
    memory_mb: Option<u64>,
    #[serde(rename = "diskSizeMB")]
    disk_mb: Option<u64>,
    metadata: Option<BTreeMap<String, String>>,
    network: Option<Network>,
    #[serde(rename = "envdAccessToken")]
    envd_token: Option<String>,
    #[serde(rename = "trafficAccessToken")]
    traffic_token: Option<String>,
    /// What a paused sandbox's last pause saved; only a detail read carries
    /// it, once the pause has finished.
    #[serde(rename = "pauseMode")]
    pause_mode: Option<Text>,
    #[serde(rename = "envdUnresponsiveAtPause", default)]
    envd_unresponsive: bool,
}
/// The pause E2B is asked for: memory kept, refused rather than taken over an
/// unresponsive guest agent, whose memory E2B would refuse to resume.
#[derive(Serialize)]
struct Pause {
    memory: bool,
    #[serde(rename = "requireHealthyGuest")]
    require_healthy_guest: bool,
}
const STRICT_MEMORY_PAUSE: Pause = Pause { memory: true, require_healthy_guest: true };
#[derive(Serialize)]
struct Connect {
    timeout: u32,
}
#[derive(Deserialize)]
struct Metric {
    #[serde(rename = "timestampUnix")]
    at: i64,
    #[serde(rename = "concurrentSandboxes")]
    concurrent: u64,
}
#[derive(Serialize)]
struct ProcessStart<'a> {
    process: Process<'a>,
    stdin: bool,
}
#[derive(Serialize)]
struct Process<'a> {
    cmd: &'static str,
    args: [&'a str; 2],
    envs: BTreeMap<&'a str, String>,
}
#[derive(Deserialize)]
struct StreamMessage {
    event: Option<ProcessEvent>,
    error: Option<ConnectError>,
}
#[derive(Deserialize)]
struct ProcessEvent {
    data: Option<ProcessData>,
    end: Option<ProcessEnd>,
}
#[derive(Deserialize)]
struct ProcessData {
    stdout: Option<String>,
    stderr: Option<String>,
    pty: Option<String>,
}
#[derive(Deserialize)]
struct ProcessEnd {
    /// Proto3 JSON leaves a zero field out, so an absent exit code is 0.
    #[serde(rename = "exitCode", default)]
    exit_code: i64,
    error: Option<String>,
}
#[derive(Deserialize)]
struct ConnectError {
    code: Option<String>,
    message: Option<String>,
}

pub struct E2bModule {
    resolver: Arc<dyn Resolver>,
}
impl E2bModule {
    pub fn new() -> Self {
        Self::with_resolver(Arc::new(SystemResolver))
    }
    pub fn with_resolver(resolver: Arc<dyn Resolver>) -> Self {
        Self { resolver }
    }
}
impl Default for E2bModule {
    fn default() -> Self {
        Self::new()
    }
}

/// Every key but `team_id` has a default.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    team_id: String,
    api_url: String,
    sandbox_url: String,
    lifetime_seconds: u32,
    disk_mb: u64,
    concurrency_limit: Option<u64>,
    rate_limits: Option<Vec<RateLimit>>,
    /// How often drydockd lists sandboxes.
    poll_interval_ms: u64,
    /// How often prepare reads a template build's status, and how many times
    /// before it answers unavailable.
    build_poll_seconds: u64,
    build_polls: u32,
    /// envd's limit on one command (`connect-timeout-ms`).
    exec_timeout_ms: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            team_id: String::new(),
            api_url: "https://api.e2b.app/".into(),
            sandbox_url: "https://{port}-{id}.e2b.app".into(),
            lifetime_seconds: 3600,
            disk_mb: 10_240,
            concurrency_limit: None,
            rate_limits: None,
            poll_interval_ms: 30_000,
            build_poll_seconds: 3,
            build_polls: 150,
            exec_timeout_ms: 25_000,
        }
    }
}
fn sandbox_url_valid(template: &str) -> bool {
    if !template.contains("{port}") || !template.contains("{id}") {
        return false;
    }
    let Ok(url) = Url::parse(&template.replace("{port}", "1").replace("{id}", "a")) else { return false };
    let loopback = url
        .host_str()
        .and_then(|h| h.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback());
    (url.scheme() == "https" && url.host_str().is_some() || url.scheme() == "http" && loopback)
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

#[async_trait]
impl Module for E2bModule {
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn smallest_size(&self) -> Size {
        Size { cpus: 1.0, memory_bytes: 512 * MIB, disk_bytes: Some(1 << 30) }
    }
    async fn configure(&self, name: &str, config: &ProviderConfiguration, http: Arc<dyn HttpClient>) -> Result<Arc<dyn Provider>> {
        let settings: Settings =
            serde_json::from_value(serde_json::json!(config.settings)).map_err(|e| refused(format!("invalid E2B settings: {e}")))?;
        let positive = [settings.disk_mb, settings.poll_interval_ms, settings.build_poll_seconds, settings.exec_timeout_ms];
        if settings.team_id.is_empty()
            || !(1..=86_400).contains(&settings.lifetime_seconds)
            || positive.contains(&0)
            || settings.build_polls == 0
            || !sandbox_url_valid(&settings.sandbox_url)
        {
            return Err(refused(
                "E2B requires team_id, a sandbox_url holding {port} and {id} (HTTPS, or HTTP to a loopback address), \
                 lifetime_seconds 1..86400, and positive disk_mb, poll_interval_ms, build_poll_seconds, build_polls \
                 and exec_timeout_ms",
            ));
        }
        let api = Api::new(E2B, &settings.api_url, Auth::Header(HeaderName::from_static("x-api-key")), http)?.classify(classify);
        Ok(Arc::new(E2b {
            name: name.to_owned(),
            image_users: ImageUsers::new(api.http().clone()),
            ownership: config.ownership,
            settings,
            api,
            resolver: self.resolver.clone(),
            access: Mutex::default(),
            pauses: Mutex::default(),
        }))
    }
}

fn classify(f: &Failure) -> ProtocolError {
    let message = f.message();
    if f.status == 429 && message.to_ascii_lowercase().contains("concurrent") {
        return ProtocolError::QuotaExhausted { reason: f.reason(&message) };
    }
    f.standard(f.reason(&message))
}

#[derive(Clone, Default)]
struct Access {
    envd: Option<String>,
    traffic: Option<String>,
}

pub struct E2b {
    name: String,
    ownership: Ownership,
    settings: Settings,
    api: Api,
    image_users: ImageUsers,
    resolver: Arc<dyn Resolver>,
    /// The tokens E2B hands out at create and connect. A detail read gives
    /// the envd token again; only connect gives the traffic token again.
    access: Mutex<HashMap<String, Access>>,
    /// What each paused sandbox's pause kept, as its detail read said, by
    /// the `endAt` its list row gave: E2B's list does not carry the pause
    /// mode, so a list reads each pause's detail once.
    pauses: Mutex<HashMap<String, ListedPause>>,
}
/// A pause's detail as read, by its list row's `endAt`.
type ListedPause = (Option<DateTime<Utc>>, PauseRead);
/// A paused sandbox's pause mode, and whether E2B marked its snapshot as
/// taken over an unresponsive guest agent.
#[derive(Clone)]
struct PauseRead {
    mode: Option<Text>,
    envd_unresponsive: bool,
}
impl PauseRead {
    const UNKNOWN: Self = Self { mode: None, envd_unresponsive: false };
    fn of(v: &Sandbox) -> Self {
        Self { mode: v.pause_mode.clone(), envd_unresponsive: v.envd_unresponsive }
    }
    /// What the pause kept, from E2B's pause mode. `full` kept memory, unless
    /// the snapshot was taken over an unresponsive guest agent: E2B then
    /// refuses to resume that memory, and only a boot from the disk resumes
    /// it. Any other mode, or none (still pausing), says nothing.
    fn kept(&self) -> Option<Kept> {
        match self.mode.as_deref()? {
            "full" if self.envd_unresponsive => Some(Kept::Disk),
            "full" => Some(Kept::Memory),
            "filesystem" => Some(Kept::Disk),
            _ => None,
        }
    }
    /// E2B's words for the pause, beside its state name.
    fn reason(&self) -> Option<String> {
        let mode = self.mode.as_deref().map(|m| format!("pauseMode {m}"));
        let unresponsive = self.envd_unresponsive.then(|| "envdUnresponsiveAtPause".to_owned());
        let words: Vec<String> = mode.into_iter().chain(unresponsive).collect();
        (!words.is_empty()).then(|| words.join("; "))
    }
}
/// What a paused delivery's `pause_mode` says the pause kept. Only
/// `filesystem` says: the event does not carry `envdUnresponsiveAtPause`, so a
/// `full` pause may hold memory E2B refuses to resume, and the detail read
/// (a list or an inspect) says which.
fn event_kept(mode: Option<&str>) -> Option<Kept> {
    (mode == Some("filesystem")).then_some(Kept::Disk)
}

trait Recover<T> {
    fn recover(&self) -> std::sync::MutexGuard<'_, T>;
}
impl<T> Recover<T> for Mutex<T> {
    fn recover(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn platform() -> Platform {
    Platform::new("linux", "amd64")
}
fn sandbox_id_valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}
fn template_name(image: &str, platform: &Platform, size: &Size) -> String {
    let (platform, cpus, memory) = (platform.to_string(), (size.cpus as u64).to_string(), (size.memory_bytes / MIB).to_string());
    content_name("drydock-", 40, &["e2b-template", image, &platform, &cpus, &memory])
}

/// `id`, refused as not found unless it has the shape of E2B's sandbox ids.
fn checked(id: &str) -> Result<&str> {
    if !sandbox_id_valid(id) {
        return Err(ProtocolError::not_found("not an E2B sandbox id"));
    }
    Ok(id)
}

impl E2b {
    fn port_url(&self, id: &str, port: u16, path: &str) -> Result<Url> {
        let id = checked(id)?;
        let base = self.settings.sandbox_url.replace("{port}", &port.to_string()).replace("{id}", id);
        Url::parse(&format!("{}{path}", base.trim_end_matches('/'))).map_err(|_| E2B.bad_response())
    }
    async fn get<T: DeserializeOwned>(&self, segments: &[&str], c: &Credentials) -> Result<T> {
        self.api.get(self.api.url(segments)?, c).await
    }
    async fn post<T: DeserializeOwned>(&self, segments: &[&str], body: &impl Serialize, c: &Credentials) -> Result<T> {
        self.api.call(Method::POST, self.api.url(segments)?, Body::json(body)?, c).await
    }
    fn keep_tokens(&self, v: &Sandbox) {
        let mut access = self.access.recover();
        let access = access.entry(v.id.to_string()).or_default();
        access.envd = v.envd_token.clone().or(access.envd.take());
        access.traffic = v.traffic_token.clone().or(access.traffic.take());
    }
    fn cached(&self, id: &str) -> Access {
        self.access.recover().get(id).cloned().unwrap_or_default()
    }
    async fn sandbox(&self, id: &str, c: &Credentials) -> Result<Sandbox> {
        let v: Sandbox = self.get(&["sandboxes", checked(id)?], c).await?;
        self.keep_tokens(&v);
        Ok(v)
    }
    /// E2B's connect: resumes a paused sandbox, and answers with its tokens.
    async fn connect(&self, id: &str, c: &Credentials) -> Result<Sandbox> {
        self.pauses.recover().remove(id);
        let body = Connect { timeout: self.settings.lifetime_seconds };
        let v: Sandbox = self.post(&["v2", "sandboxes", checked(id)?, "connect"], &body, c).await?;
        self.keep_tokens(&v);
        Ok(v)
    }
    /// A sandbox as E2B gave it; a paused one with what its pause kept, as
    /// `pause` read it.
    fn environment(&self, v: Sandbox, pause: Option<PauseRead>) -> Result<Environment> {
        let pause = pause.unwrap_or_else(|| PauseRead::of(&v));
        let mut reason = None;
        let state = match v.state.as_deref() {
            Some("running") => Observation::Running,
            // E2B does not say whether its timeout or a client paused it.
            Some("paused") => {
                reason = pause.reason();
                Observation::Stopped { cause: None, kept: pause.kept() }
            }
            // A create answer carries no state, and no vendor row is reported.
            _ => Observation::Unknown { reason: UnknownReason::ProviderStateUnknown },
        };
        Ok(Environment {
            resources: None,
            label: v.metadata.as_ref().and_then(|m| m.get(LABEL_TAG).cloned()),
            caller: Caller::tagged(v.metadata.as_ref()),
            image_user: image_user::tagged(v.metadata.as_ref()),
            id: v.id.to_string(),
            provider: self.name.clone(),
            state,
            granted_size: kit::granted(E2B, v.cpus, v.memory_mb, MIB, v.disk_mb, MIB)?,
            egress: Enforcement::Advisory,
            platform: Some(platform()),
            egress_measured: false,
            // Only a detail read carries the network.
            egress_policy: v.network.as_ref().map(fingerprint),
            timestamp: None,
            vendor: v.state.map(|state| VendorState { state: state.into(), reason, tags: v.metadata }),
            mounts: None,
        })
    }
    /// What a listed paused row's pause kept: held from an earlier detail
    /// read of the same pause (the same `endAt`), else read now. A read that
    /// fails, or that finds the pause still under way, says nothing, and the
    /// next list reads it again.
    async fn listed_pause(&self, row: &Sandbox, c: &Credentials) -> PauseRead {
        let unknown = PauseRead::UNKNOWN;
        if row.state.as_deref() != Some("paused") {
            self.pauses.recover().remove(&*row.id);
            return unknown;
        }
        if let Some((end_at, pause)) = self.pauses.recover().get(&*row.id)
            && end_at.is_some()
            && *end_at == row.end_at
        {
            return pause.clone();
        }
        let detail = match self.sandbox(&row.id, c).await {
            Ok(detail) => detail,
            Err(error) => {
                tracing::debug!(provider = %self.name, environment_id = %&*row.id, error = %error, "E2B pause detail read failed; its row says nothing kept");
                return unknown;
            }
        };
        if detail.state.as_deref() != Some("paused") || detail.pause_mode.is_none() {
            return unknown;
        }
        let pause = PauseRead::of(&detail);
        // Without an `endAt` a later pause could not be told from this one.
        if row.end_at.is_some() {
            self.pauses.recover().insert(row.id.to_string(), (row.end_at, pause.clone()));
        }
        pause
    }
    async fn template(&self, name: &str, c: &Credentials) -> Result<Option<Template>> {
        let Some(alias) = absent_on_not_found(self.get::<Alias>(&["templates", "aliases", name], c).await)? else { return Ok(None) };
        self.get(&["templates", &alias.template], c).await.map(Some)
    }
    async fn build(&self, r: &PrepareRequest, base: &ImageRef, name: &str, existing: Option<&Template>, c: &Credentials) -> Result<()> {
        if let Some(t) = existing
            && let Some(b) = t.builds.iter().find(|b| &*b.status == "building")
        {
            return self.await_build(&t.id, &b.id, c).await;
        }
        let registry = Registry::new(self.api.http().clone(), &base.registry, r.image_pull.clone(), None)?;
        let manifest = registry.platform_manifest(base, &platform()).await?;
        let config: ImageConfig =
            serde_json::from_slice(&registry.config(&base.repository, &manifest).await?).map_err(|_| E2B.bad_response())?;
        let body = NewTemplate { name, cpus: r.size.cpus as u64, memory_mb: r.size.memory_bytes / MIB };
        let created: TemplateCreated = self.post(&["v3", "templates"], &body, c).await?;
        let env: Vec<String> = config
            .config
            .map(|c| c.env)
            .unwrap_or_default()
            .iter()
            .filter_map(|pair| pair.split_once('='))
            .flat_map(|(k, v)| [k.to_owned(), v.to_owned()])
            .collect();
        let steps = if env.is_empty() { vec![] } else { vec![Step { kind: "ENV", args: env }] };
        let registry =
            r.image_pull.as_ref().map(|p| RegistryLogin { kind: "registry", username: &p.username, password: p.secret.expose() });
        let start = BuildStart { from_image: &r.image_digest, registry, steps };
        self.post::<IgnoredAny>(&["v2", "templates", &created.template, "builds", &created.build], &start, c).await?;
        self.await_build(&created.template, &created.build, c).await
    }
    /// The one wait this module keeps: E2B offers no other way to learn that
    /// a template build finished than reading its status, and nothing of
    /// drydockd's observes prepared forms.
    async fn await_build(&self, template: &str, build: &str, c: &Credentials) -> Result<()> {
        let interval = Duration::from_secs(self.settings.build_poll_seconds);
        kit::poll(self.settings.build_polls, interval, async || {
            let status: BuildStatus = self.get(&["templates", template, "builds", build, "status"], c).await?;
            match &*status.status {
                "ready" => Ok(Some(())),
                "error" => {
                    let reason = status.reason.map_or_else(|| "no reason recorded".into(), |r| r.message);
                    let tail: Vec<&str> = status.logs.iter().rev().take(5).rev().map(|e| e.message.as_str()).collect();
                    let text = format!("E2B template build {build} failed: {reason}\n{}", tail.join("\n"));
                    Err(refused(cut(text.trim_end(), EXPLANATION_CHARS)))
                }
                _ => Ok(None),
            }
        })
        .await?
        .ok_or_else(|| ProtocolError::unavailable(format!("E2B template build {build} is still running"), Some(30)))
    }
    fn sizes(&self) -> SizeLimits {
        SizeLimits {
            cpus: (1, 64),
            memory: (512 * MIB, u64::MAX),
            memory_step: 2 * MIB,
            disk: (1, self.settings.disk_mb * MIB),
            disk_step: 1,
        }
    }
    /// One envd request with the cached envd token, sent again with a token
    /// read back from E2B when envd answers 401.
    async fn envd(&self, id: &str, url: &Url, body: impl Fn() -> Body, c: &Credentials) -> Result<http::Response<bytes::Bytes>> {
        let send = async |envd: Option<String>| {
            let mut headers = vec![
                (AUTHORIZATION, HeaderValue::from_static("Basic cm9vdDo=")),
                (HeaderName::from_static("connect-timeout-ms"), HeaderValue::from(self.settings.exec_timeout_ms)),
            ];
            if let Some(token) = envd {
                headers.push((HeaderName::from_static("x-access-token"), sensitive(&token).map_err(|_| E2B.bad_response())?));
            }
            self.api.send(Method::POST, url.clone(), body(), c, false, &headers).await
        };
        let mut response = send(self.cached(id).envd).await?;
        if response.status() == 401 {
            response = send(self.sandbox(id, c).await?.envd_token).await?;
        }
        if !response.status().is_success() {
            return Err(self.api.failure(&kit::api::operation(&Method::POST, url), &response));
        }
        Ok(response)
    }
}

#[async_trait]
impl Guest for E2b {
    fn vendor(&self) -> Vendor {
        E2B
    }
    async fn run(&self, id: &str, script: &str, envs: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        let message = serde_json::to_vec(&ProcessStart { process: Process { cmd: "/bin/sh", args: ["-c", script], envs }, stdin: false })
            .map_err(|_| E2B.bad_response())?;
        let url = self.port_url(id, ENVD_PORT, "/process.Process/Start")?;
        let framed = bytes::Bytes::from(envelope(0, &message));
        let response = self.envd(id, &url, || Body::Bytes(framed.clone(), "application/connect+json"), c).await?;
        parse_run(response.body())
    }
}

fn envelope(flags: u8, message: &[u8]) -> Vec<u8> {
    let mut framed = Vec::with_capacity(message.len() + 5);
    framed.push(flags);
    framed.extend_from_slice(&(message.len() as u32).to_be_bytes());
    framed.extend_from_slice(message);
    framed
}
// Connect server streaming with the JSON codec: https://connectrpc.com/docs/protocol/#streaming-response
fn parse_run(mut body: &[u8]) -> Result<GuestOutput> {
    use base64::Engine;
    let decode = |chunk: &str| base64::engine::general_purpose::STANDARD.decode(chunk).map_err(|_| E2B.bad_response());
    let mut run = GuestOutput::default();
    let mut error = None;
    let mut ended = false;
    while !body.is_empty() {
        let [flags, a, b, c, d, rest @ ..] = body else { return Err(E2B.bad_response()) };
        let length = u32::from_be_bytes([*a, *b, *c, *d]) as usize;
        if flags & 1 != 0 || rest.len() < length {
            return Err(E2B.bad_response());
        }
        let message: StreamMessage = serde_json::from_slice(&rest[..length]).map_err(|_| E2B.bad_response())?;
        body = &rest[length..];
        ended |= flags & 2 != 0;
        if let Some(e) = message.error {
            let text = [e.code, e.message].into_iter().flatten().collect::<Vec<_>>().join(": ");
            error = Some(if text.is_empty() { "an error with no code or message".into() } else { text });
        }
        let Some(event) = message.event else { continue };
        if let Some(data) = event.data {
            for (stderr, chunk) in [(false, data.stdout), (true, data.stderr), (false, data.pty)] {
                if let Some(chunk) = chunk {
                    run.chunks.push((stderr, decode(&chunk)?));
                }
            }
        }
        if let Some(end) = event.end {
            run.exit = Some(i32::try_from(end.exit_code).map_err(|_| E2B.bad_response())?);
            error = error.or(end.error.filter(|e| !e.is_empty()));
        }
    }
    if !ended && run.exit.is_none() {
        return Err(ProtocolError::unavailable("E2B process stream ended early", None));
    }
    run.note = error.map(|e| format!("[envd: {e}]"));
    Ok(run)
}

/// The network a request asks E2B for. Every sandbox is closed to public
/// traffic, so its URLs need the traffic token.
fn network(request: &EgressRequest) -> Result<Network> {
    let mut network = Network { public_traffic: Some(false), deny_out: None, allow_out: None };
    let EgressRequest::DenyAll { direct } = request else { return Ok(network) };
    let mut allow = BTreeSet::new();
    for destination in direct {
        match destination {
            Destination::HostPort { .. } => return Err(refused("E2B egress rules cannot restrict ports")),
            Destination::Cidr { cidr } if ipv6(cidr.as_str()) => return Err(refused("E2B egress takes IPv4 CIDRs only")),
            Destination::Host { host } if ipv6(host.as_str()) => return Err(refused("E2B egress takes no IPv6 destinations")),
            Destination::Cidr { cidr } => {
                allow.insert(cidr.as_str().to_owned());
            }
            Destination::Host { host } => {
                allow.insert(host.as_str().to_owned());
            }
        }
    }
    network.deny_out = Some(vec!["0.0.0.0/0".into()]);
    network.allow_out = (!allow.is_empty()).then(|| allow.into_iter().collect());
    Ok(network)
}
/// A digest of the network as E2B reported it. A field E2B leaves out stays
/// absent: an omitted `allowPublicTraffic` is the project's default, which
/// E2B does not say.
fn fingerprint(network: &Network) -> String {
    let normal = |entries: &Option<Vec<String>>| -> Option<BTreeSet<String>> {
        entries.as_ref().map(|entries| {
            entries
                .iter()
                .map(|e| {
                    let e = normal_host(e);
                    normal_cidr(&e).unwrap_or(e)
                })
                .collect()
        })
    };
    kit::digest(&format!("{:?}", (normal(&network.deny_out), normal(&network.allow_out), network.public_traffic)))
}

fn egress_model() -> EgressModel {
    const ACCESS: &str = "https://docs.e2b.dev/network/internet-access";
    use EgressShape::*;
    EgressModel {
        shapes: vec![Open, DenyAll, AllowAddresses, AllowDomains],
        enforced: EnforcementSite::OutsideGuest,
        side_effects: vec![
            EgressSideEffect {
                shapes: vec![AllowDomains],
                opens: vec![Destination::Cidr { cidr: "8.8.8.8/32".parse().expect("a CIDR") }],
                note: "With domains listed, E2B also allows Google's public resolver so the guest can look names up. \
                       Domain entries filter only HTTP on port 80 (Host) and TLS on 443 (SNI)."
                    .into(),
            },
            EgressSideEffect {
                shapes: vec![DenyAll, AllowAddresses, AllowDomains],
                opens: vec![],
                note: "A blocked connection may appear to succeed from inside the guest: the firewall accepts it before it decides.".into(),
            },
        ],
        mutable_while_running: true,
        sources: vec![
            format!("{ACCESS}#allow-and-deny-lists"),
            format!("{ACCESS}#domain-based-filtering"),
            format!("{ACCESS}#dns-when-you-filter-by-domain"),
            format!("{ACCESS}#updating-network-settings-on-a-running-sandbox"),
        ],
    }
}

#[async_trait]
impl Provider for E2b {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            suspend_resume: true,
            // Suspend's strict memory pause keeps memory or is refused.
            suspend_preserves_memory: Some(true),
            // E2B's own timeout pause can keep the disk only, and E2B can
            // refuse to resume a memory snapshot it marked: each paused
            // sandbox's observation says which it kept.
            stop_keeps: vec![Kept::Memory, Kept::Disk],
            bootstrap: BootstrapRoute::Upload,
            platforms: vec![platform()],
            image_routes: vec![ImageRoute::RegistryPull {
                auth: RegistryAuthKind::Basic,
                registration: CredentialRegistration::PerRequest,
                digest_references: true,
                tools_layer: ToolsLayer::Upload,
            }],
            // E2B reports execution records and concurrency samples, which
            // Usage cannot carry as given (drydock#257); no figure is derived.
            usage: false,
            quota: true,
            agent_tcp_port: std::num::NonZeroU16::new(AGENT_PORT),
            // Create and pause answer once E2B accepted them, a second pause
            // is E2B's conflict, list and kill reach the whole team, and
            // connect resumes by id alone.
            semantics: Semantics { token_is_id: true, ..Semantics::default() },
            ..kit::remote_sandbox(egress_model())
        }
    }
    /// E2B's webhooks are registered in its dashboard or through its API.
    fn ways_in(&self) -> Vec<WayIn> {
        vec![
            WayIn::Poll { interval_ms: self.settings.poll_interval_ms },
            WayIn::Webhook {
                registration: vec![WebhookRegistration::Dashboard, WebhookRegistration::Api],
                events: LIFECYCLE.iter().map(|&(event, _)| event.into()).collect(),
                delivery: DeliveryGuarantee::AtLeastOnce,
            },
        ]
    }
    fn operations(&self) -> Operations<'_> {
        Operations {
            exec: Some(self),
            suspend_resume: Some(self),
            quota: Some(self),
            files: Some(self),
            events: Some(self),
            ..Operations::default()
        }
    }
    fn rate_limits(&self) -> Vec<RateLimit> {
        self.settings.rate_limits.clone().unwrap_or_default()
    }
    async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
        let (_, platform) = check_prepare(E2B, &r, &[ImageRouteKind::RegistryPull], &self::platform())?;
        self.sizes().check(E2B, &r.size)?;
        let base = ImageRef::parse(&r.image_digest)?;
        if let Some(private) = private_registry(&base.registry, self.resolver.as_ref()).await {
            return Err(refused(format!(
                "E2B pulls images over the public internet and cannot reach the private registry {}{}; stage the image in a registry it can reach",
                base.registry,
                private.detail()
            )));
        }
        let name = template_name(&r.image_digest, &platform, &r.size);
        let template = self.template(&name, c).await?;
        if !template.as_ref().is_some_and(|t| t.builds.iter().any(|b| &*b.status == "ready")) {
            self.build(&r, &base, &name, template.as_ref(), c).await?;
        }
        self.image_users.read(&r.image_digest, &platform, r.image_pull.as_ref()).await;
        Ok(Prepared { provider: self.name.clone(), id: name, platform, image_digest: r.image_digest, tools_digest: r.tools_digest })
    }
    /// One create, answered with the row E2B returns: its id and tokens, and
    /// no state. The label is the client's, as the request gave it.
    async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        let mut metadata = BTreeMap::from([(LABEL_TAG.to_owned(), r.label.clone())]);
        metadata.extend(r.caller.as_ref().map(|caller| (CALLER_TAG.to_owned(), caller.to_string())));
        if self.ownership == Ownership::SharedAccount {
            metadata.insert(PROVIDER_TAG.to_owned(), self.name.clone());
        }
        let image_user = self.image_users.read(&r.prepared.image_digest, &r.prepared.platform, None).await;
        metadata.extend(image_user::tag(image_user.as_deref(), usize::MAX).map(|user| (image_user::TAG.to_owned(), user)));
        let body = NewSandbox {
            template: &r.prepared.id,
            timeout: self.settings.lifetime_seconds,
            auto_pause: true,
            auto_pause_memory: true,
            metadata: &metadata,
            network: network(&r.egress)?,
        };
        let created: Sandbox = self.post(&["v2", "sandboxes"], &body, c).await.map_err(ProvisionFailure::creating)?;
        self.keep_tokens(&created);
        let id = created.id.to_string();
        let mut environment = self.environment(created, None).map_err(|e| ProvisionFailure::made(e, &self.name, &id))?;
        environment.label = Some(r.label);
        environment.caller = r.caller;
        environment.image_user = image_user;
        Ok(Provisioned::Created(environment))
    }
    /// Every sandbox E2B lists for the team, in one paged list, and the
    /// detail of each pause no earlier list read, for its pause mode.
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        let mut url = self.api.url(&["v2", "sandboxes"])?;
        url.query_pairs_mut().append_pair("state", "running,paused").append_pair("limit", SANDBOX_PAGE_LIMIT);
        let rows = self.api.paged::<Sandbox>(url, &SANDBOX_PAGES, c).await?;
        let listed: BTreeSet<&str> = rows.iter().map(|v| &*v.id).collect();
        self.pauses.recover().retain(|id, _| listed.contains(id.as_str()));
        use futures::StreamExt;
        let reads: Vec<_> = rows.iter().map(|v| self.listed_pause(v, c)).collect();
        let pauses: Vec<PauseRead> = futures::stream::iter(reads).buffered(DETAIL_READS_AT_ONCE).collect().await;
        rows.into_iter().zip(pauses).map(|(v, pause)| self.environment(v, Some(pause))).collect()
    }
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        self.environment(self.sandbox(id, c).await?, None)
    }
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        let killed = self.api.call::<IgnoredAny>(Method::DELETE, self.api.url(&["sandboxes", checked(id)?])?, Body::None, c).await;
        if killed.is_ok() {
            self.access.recover().remove(id);
        }
        killed.map(drop)
    }
    /// The dial address of the agent's port at E2B's proxy. The detail read
    /// stays because the proxy needs the traffic token unless E2B says the
    /// sandbox takes public traffic, and only connect gives that token again,
    /// which would resume a paused sandbox: the read says whether the token
    /// may be needed and that the sandbox runs.
    async fn reach(&self, id: &str, c: &Credentials) -> Result<Reach> {
        let v = self.sandbox(id, c).await?;
        if v.state.as_deref() != Some("running") {
            return Err(refused(format!("E2B sandbox {id} is not running; resume it first")));
        }
        let mut headers = BTreeMap::new();
        if v.network.as_ref().and_then(|n| n.public_traffic) != Some(true) {
            let traffic = match self.cached(id).traffic {
                Some(token) => token,
                None => self.connect(id, c).await?.traffic_token.ok_or_else(|| E2B.bad_response())?,
            };
            headers.insert(TRAFFIC_HEADER.to_owned(), Secret::new(traffic));
        }
        let token = self.agent_token(id, c).await?;
        let expires_at = v.end_at.ok_or_else(|| E2B.bad_response())?;
        Ok(Reach::Dial {
            url: self.port_url(id, AGENT_PORT, CONNECT_PATH)?.to_string(),
            token,
            headers,
            expires_at: Some(expires_at.into()),
        })
    }
    async fn relay(&self, _: &str, _: &Credentials) -> Result<ByteStream> {
        Err(refused("drydockd dials E2B's proxy from the reach"))
    }
}

/// E2B's lifecycle events, each with the drydock state its type names, if any.
/// A pause or a kill states no cause; an update or a checkpoint states no state.
/// A pause states what it kept in its body's `pause_mode`.
/// The 2026-11-06 recording has no update or checkpoint, so neither is tested.
const LIFECYCLE: &[(&str, Option<Observation>)] = &[
    ("sandbox.lifecycle.created", Some(Observation::Running)),
    ("sandbox.lifecycle.updated", None),
    ("sandbox.lifecycle.paused", Some(Observation::Stopped { cause: None, kept: None })),
    ("sandbox.lifecycle.resumed", Some(Observation::Running)),
    ("sandbox.lifecycle.checkpointed", None),
    ("sandbox.lifecycle.killed", Some(Observation::Gone { cause: None })),
];
/// A lifecycle event's body, as recorded from E2B on 2026-11-06, only the
/// fields read. `event_data.execution` is usage, left for drydock#257.
#[derive(Deserialize)]
struct Lifecycle {
    sandbox_id: Text,
    timestamp: Option<DateTime<Utc>>,
    #[serde(default)]
    event_data: LifecycleData,
}
#[derive(Deserialize, Default)]
struct LifecycleData {
    kill_reason: Option<String>,
    sandbox_metadata: Option<BTreeMap<String, String>>,
    /// What a pause saved: the snapshot taken, not the one asked for.
    pause_mode: Option<Text>,
}
/// Each lifecycle event states one sandbox; E2B's event type (the body's
/// `type`, which the relay gives as the event name) as its state; the kill
/// reason and the sandbox's metadata as E2B gives them; and when it happened.
/// Any other event, or one for another team, says nothing drydock follows.
#[async_trait]
impl VendorEvents for E2b {
    async fn event(&self, delivery: VendorDelivery) -> Result<Vec<VendorObservation>> {
        let Some((_, state)) = LIFECYCLE.iter().find(|(event, _)| *event == delivery.event) else { return Ok(vec![]) };
        // Another team's body, or one naming no team, is not read further.
        if delivery.body.get("sandbox_team_id").and_then(serde_json::Value::as_str) != Some(self.settings.team_id.as_str()) {
            return Ok(vec![]);
        }
        let event = delivery.event.as_str();
        let v: Lifecycle = serde_json::from_value(delivery.body).map_err(|e| refused(format!("E2B {event} body: {e}")))?;
        let data = v.event_data;
        let (state, reason) = match state {
            Some(Observation::Stopped { cause, .. }) => {
                let pause = PauseRead { mode: data.pause_mode.clone(), envd_unresponsive: false };
                (Some(Observation::Stopped { cause: cause.clone(), kept: event_kept(data.pause_mode.as_deref()) }), pause.reason())
            }
            state => (state.clone(), data.kill_reason),
        };
        Ok(vec![VendorObservation {
            id: v.sandbox_id.to_string(),
            state,
            vendor: VendorState { state: delivery.event, reason, tags: data.sandbox_metadata },
            timestamp: v.timestamp.map(Into::into),
        }])
    }
}

/// Pause and connect. E2B resumes by id alone, so the token is the id.
/// Suspend asks for the strict memory pause: E2B keeps memory or answers 503
/// with the sandbox still running, both for a refusal over an unresponsive
/// guest agent and while the sandbox or its node is busy, which a retry can
/// get past. Either answers unavailable in E2B's words, never a token.
#[async_trait]
impl SuspendResume for E2b {
    async fn suspend(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        let url = self.api.url(&["sandboxes", checked(id)?, "pause"])?;
        self.api.call::<IgnoredAny>(Method::POST, url, Body::json(&STRICT_MEMORY_PAUSE)?, c).await?;
        self.pauses.recover().remove(id);
        Ok(ResumeToken { token: Secret::new(id) })
    }
    async fn resume(&self, id: &str, _: ResumeToken, c: &Credentials) -> Result<()> {
        self.connect(id, c).await.map(drop)
    }
}

#[async_trait]
impl Exec for E2b {
    async fn exec(&self, id: &str, r: ExecRequest, c: &Credentials) -> Result<ByteStream> {
        Guest::exec(self, id, r, c).await
    }
}

#[async_trait]
impl GuestFiles for E2b {
    // envd's upload sets no mode: https://github.com/e2b-dev/infra/blob/main/packages/envd/spec/envd.yaml
    async fn put(&self, id: &str, file: GuestFile, bytes: Bytes, c: &Credentials) -> Result<()> {
        let mut url = self.port_url(id, ENVD_PORT, "/files")?;
        url.query_pairs_mut().append_pair("path", &file.path).append_pair("username", "root");
        self.envd(id, &url, || Body::Bytes(bytes.clone(), "application/octet-stream"), c).await?;
        let chmod = format!("chmod {:o} {}", file.mode, kit::shell_command(std::slice::from_ref(&file.path)));
        self.run(id, &chmod, BTreeMap::new(), c).await?.success(E2B).map(drop)
    }
}

#[async_trait]
impl QuotaOperation for E2b {
    async fn quota(&self, c: &Credentials) -> Result<Quota> {
        let metrics: Vec<Metric> = self.get(&["teams", &self.settings.team_id, "metrics"], c).await?;
        Ok(Quota {
            resources: vec![],
            credits_remaining: None,
            credit_unit: None,
            // The latest sample; none when E2B gives none.
            concurrency_in_use: metrics.iter().max_by_key(|m| m.at).map(|m| m.concurrent),
            concurrency_limit: self.settings.concurrency_limit,
            machine_memory: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigging_http_client::ChannelLabel;

    /// E2B's documented requirements for the request bodies this module
    /// sends (spec/openapi.yml): `SandboxPauseRequest`, `NewSandboxV2` and
    /// `ConnectSandboxV2`. The fields named, with their types, and no others.
    fn contract_breach(method: &str, path: &str, body: &serde_json::Value) -> Option<String> {
        type Valid = fn(&serde_json::Value) -> bool;
        let boolean: Valid = serde_json::Value::is_boolean;
        let seconds: Valid = |v| v.as_u64().is_some_and(|n| (1..=i32::MAX as u64).contains(&n));
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let (fields, required): (&[(&str, Valid)], &[&str]) = match (method, segments.as_slice()) {
            ("POST", ["sandboxes", _, "pause"]) => (&[("memory", boolean), ("requireHealthyGuest", boolean)], &[]),
            ("POST", ["v2", "sandboxes"]) => (
                &[
                    ("templateID", serde_json::Value::is_string),
                    ("timeout", seconds),
                    ("autoPause", boolean),
                    ("autoPauseMemory", boolean),
                    ("metadata", |v| v.as_object().is_some_and(|m| m.values().all(serde_json::Value::is_string))),
                    ("network", serde_json::Value::is_object),
                ],
                &["templateID"],
            ),
            ("POST", ["v2", "sandboxes", _, "connect"]) => (&[("timeout", seconds)], &[]),
            _ => return None,
        };
        // No body is E2B's defaults, where nothing is required.
        if body.is_null() && required.is_empty() {
            return None;
        }
        let Some(body) = body.as_object() else { return Some(format!("{method} {path}: the body is not a JSON object")) };
        for (key, value) in body {
            match fields.iter().find(|(name, _)| name == key) {
                None => return Some(format!("{method} {path}: unknown field {key}")),
                Some((_, valid)) if !valid(value) => return Some(format!("{method} {path}: invalid {key}: {value}")),
                Some(_) => {}
            }
        }
        required.iter().find(|key| !body.contains_key(**key)).map(|key| format!("{method} {path}: {key} is required"))
    }

    /// Answers each request with the next scripted (status, body), keeping
    /// each request's method, path, body and envd token. A request that
    /// breaks E2B's documented body requirements fails the test.
    #[derive(Default)]
    struct Script {
        answers: Mutex<Vec<(u16, &'static str)>>,
        asked: Mutex<Vec<(String, String, serde_json::Value)>>,
        envd_tokens: Mutex<Vec<Option<String>>>,
        /// The registry images are read from.
        registry: image_user::testing::Content,
    }
    #[async_trait]
    impl HttpClient for Script {
        async fn execute(&self, request: reqwest::Request, label: &ChannelLabel) -> std::result::Result<http::Response<Bytes>, String> {
            if request.url().host_str() == Some("registry.test") {
                return self.registry.execute(request, label).await;
            }
            let body = request.body().and_then(|b| b.as_bytes()).and_then(|b| serde_json::from_slice(b).ok()).unwrap_or_default();
            if let Some(breach) = contract_breach(request.method().as_str(), request.url().path(), &body) {
                panic!("{breach}");
            }
            self.asked.lock().unwrap().push((request.method().to_string(), request.url().path().to_owned(), body));
            let token = request.headers().get("x-access-token").map(|t| t.to_str().unwrap().to_owned());
            self.envd_tokens.lock().unwrap().push(token);
            let (status, body) = {
                let mut answers = self.answers.lock().unwrap();
                assert!(!answers.is_empty(), "unscripted request {} {}", request.method(), request.url());
                answers.remove(0)
            };
            Ok(http::Response::builder().status(status).body(Bytes::from_static(body.as_bytes())).unwrap())
        }
    }
    impl Script {
        fn asked(&self) -> Vec<(String, String)> {
            self.asked.lock().unwrap().iter().map(|(m, p, _)| (m.clone(), p.clone())).collect()
        }
    }
    async fn configure(ownership: Ownership, settings: serde_json::Value, script: Arc<Script>) -> Result<Arc<dyn Provider>> {
        let settings = serde_json::from_value(settings).unwrap();
        let config = ProviderConfiguration { module: "e2b".into(), settings, ownership, ..Default::default() };
        E2bModule::new().configure("e2b-a", &config, script).await
    }
    async fn e2b(ownership: Ownership, answers: Vec<(u16, &'static str)>) -> (Arc<dyn Provider>, Arc<Script>) {
        let script = Arc::new(Script { answers: Mutex::new(answers), ..Script::default() });
        (configure(ownership, serde_json::json!({"team_id": "team"}), script.clone()).await.unwrap(), script)
    }
    fn key() -> Credentials {
        Credentials::new(Some(Secret::new("k")))
    }
    fn asked(method: &str, path: &str) -> (String, String) {
        (method.to_owned(), path.to_owned())
    }
    const CREATED: &str =
        r#"{"templateID":"t","sandboxID":"sbx1","clientID":"c","envdVersion":"0.2","envdAccessToken":"e","trafficAccessToken":"x"}"#;

    // Provision is one create. The owner tag goes on only on a shared
    // account; the answer is E2B's create row, which carries no state. The
    // user the image declares is reported and recorded with the sandbox.
    #[tokio::test]
    async fn provision_is_one_create_tagged_by_ownership() {
        for (ownership, tags) in [(Ownership::SharedAccount, 3), (Ownership::OwnedAccount, 2)] {
            let mut script = Script { answers: Mutex::new(vec![(201, CREATED)]), ..Script::default() };
            let image = script.registry.index(&[("amd64", serde_json::json!({"config": {"User": "crew"}}))]);
            let script = Arc::new(script);
            let e2b = configure(ownership, serde_json::json!({"team_id": "team"}), script.clone()).await.unwrap();
            let prepared = Prepared {
                provider: "e2b-a".into(),
                id: "drydock-tmpl".into(),
                platform: platform(),
                image_digest: image,
                tools_digest: "tools".into(),
            };
            let size = Size { cpus: 1.0, memory_bytes: 1 << 30, disk_bytes: Some(1 << 30) };
            let request = ProvisionRequest {
                caller: None,
                label: "crew-1".into(),
                prepared,
                size,
                egress: EgressRequest::Open,
                ssh_public_key: None,
                mounts: vec![],
            };
            let Provisioned::Created(e) = e2b.provision(request, &key()).await.unwrap() else { panic!("not created") };
            assert_eq!(
                (e.id.as_str(), e.label.as_deref(), &e.state),
                ("sbx1", Some("crew-1"), &Observation::Unknown { reason: UnknownReason::ProviderStateUnknown })
            );
            let asked = script.asked.lock().unwrap();
            assert_eq!(asked.len(), 1);
            let (method, path, body) = &asked[0];
            assert_eq!((method.as_str(), path.as_str()), ("POST", "/v2/sandboxes"));
            let metadata = body["metadata"].as_object().unwrap();
            assert_eq!(metadata.len(), tags);
            assert_eq!(metadata[LABEL_TAG], "crew-1");
            assert_eq!(metadata.get(OWNER_TAG).is_some(), ownership == Ownership::SharedAccount);
            assert_eq!((&body["autoPause"], &body["autoPauseMemory"]), (&serde_json::json!(true), &serde_json::json!(true)));
            assert_eq!((e.image_user.as_deref(), &metadata[image_user::TAG]), (Some("crew"), &serde_json::json!("crew")));
            assert_eq!(e.vendor, None);
        }
    }

    // List is one call, and reports every row E2B lists, another owner's
    // included, with E2B's state name and metadata beside the coarse state.
    // A pause has no cause, and a row without metadata no tags: E2B states
    // neither.
    #[tokio::test]
    async fn list_reports_every_row_as_e2b_gives_it() {
        let rows = r#"[
            {"sandboxID":"sbx1","state":"running","cpuCount":1,"memoryMB":1024,"diskSizeMB":1024,"metadata":{"drydock.provider":"e2b-a","flotilla.label":"l","drydock.image-user":"_"}},
            {"sandboxID":"sbx2","state":"paused","cpuCount":2,"memoryMB":2048,"diskSizeMB":1024,"metadata":{"drydock.provider":"other"}},
            {"sandboxID":"sbx3","state":"running","cpuCount":1,"memoryMB":1024,"diskSizeMB":1024}
        ]"#;
        let pausing = r#"{"sandboxID":"sbx2","state":"paused"}"#;
        let (e2b, script) = e2b(Ownership::SharedAccount, vec![(200, rows), (200, pausing)]).await;
        let listed = e2b.list(&key()).await.unwrap();
        assert_eq!(script.asked(), [asked("GET", "/v2/sandboxes"), asked("GET", "/sandboxes/sbx2")]);
        let seen: Vec<_> = listed.iter().map(|e| (e.id.as_str(), e.label.as_deref(), e.state.clone())).collect();
        assert_eq!(
            seen,
            [
                ("sbx1", Some("l"), Observation::Running),
                ("sbx2", None, Observation::Stopped { cause: None, kept: None }),
                ("sbx3", None, Observation::Running)
            ]
        );
        assert_eq!(listed.iter().map(|e| e.image_user.as_deref()).collect::<Vec<_>>(), [Some(""), None, None]);
        let vendor = listed[1].vendor.as_ref().unwrap();
        assert_eq!((vendor.state.as_str(), vendor.tags.as_ref().unwrap()[OWNER_TAG].as_str()), ("paused", "other"));
        assert_eq!(listed[2].vendor.as_ref().unwrap().tags, None);
    }

    // Suspend is one pause, asking E2B to keep memory and to refuse rather
    // than pause over an unresponsive guest agent, and answers the id as the
    // token. Resume is one connect, whatever the token.
    #[tokio::test]
    async fn suspend_asks_for_the_strict_memory_pause() {
        let (e2b, script) = e2b(Ownership::OwnedAccount, vec![(204, ""), (201, CREATED)]).await;
        let port = e2b.operations().suspend_resume.unwrap();
        assert_eq!(port.suspend("sbx1", &key()).await.unwrap(), ResumeToken { token: Secret::new("sbx1") });
        port.resume("sbx1", ResumeToken { token: Secret::new("anything") }, &key()).await.unwrap();
        assert_eq!(script.asked(), [asked("POST", "/sandboxes/sbx1/pause"), asked("POST", "/v2/sandboxes/sbx1/connect")]);
        let pause = &script.asked.lock().unwrap()[0].2;
        assert_eq!(pause, &serde_json::json!({"memory": true, "requireHealthyGuest": true}));
    }

    // The declaration says suspend keeps memory, and that a stopped sandbox
    // may have kept its memory or its disk only: each observation says which.
    #[tokio::test]
    async fn the_declaration_offers_both_pause_modes() {
        let (e2b, _) = e2b(Ownership::OwnedAccount, vec![]).await;
        let declared = e2b.capabilities();
        assert_eq!((declared.suspend_preserves_memory, declared.stop_keeps), (Some(true), vec![Kept::Memory, Kept::Disk]));
    }

    // E2B's strict refusal, over a guest agent that does not answer, is E2B's
    // answer in its own words: the sandbox runs on, and no token is given.
    #[tokio::test]
    async fn a_refused_strict_pause_is_e2b_refusal() {
        let refusal = r#"{"code":503,"message":"Sandbox 'sbx1' cannot be paused right now because the sandbox guest agent is not responding, please retry"}"#;
        let (e2b, _) = e2b(Ownership::OwnedAccount, vec![(503, refusal)]).await;
        let result = e2b.operations().suspend_resume.unwrap().suspend("sbx1", &key()).await;
        let Err(ProtocolError::Unavailable { reason, .. }) = result else { panic!("{result:?}") };
        assert!(reason.contains("guest agent is not responding"), "{reason}");
    }

    // A pause E2B answers busy, 503, is a transient answer: unavailable, and
    // the retry pauses.
    #[tokio::test]
    async fn a_busy_pause_is_unavailable_and_retried() {
        let busy = r#"{"code":503,"message":"Sandbox 'sbx1' cannot be paused right now because it is being snapshotted, please retry"}"#;
        let (e2b, script) = e2b(Ownership::OwnedAccount, vec![(503, busy), (204, "")]).await;
        let port = e2b.operations().suspend_resume.unwrap();
        let first = port.suspend("sbx1", &key()).await;
        assert!(matches!(&first, Err(ProtocolError::Unavailable { reason, .. }) if reason.contains("being snapshotted")), "{first:?}");
        assert_eq!(port.suspend("sbx1", &key()).await.unwrap(), ResumeToken { token: Secret::new("sbx1") });
        assert_eq!(script.asked(), [asked("POST", "/sandboxes/sbx1/pause"), asked("POST", "/sandboxes/sbx1/pause")]);
    }

    // A paused sandbox's detail says what its pause kept, from E2B's
    // pauseMode: memory for `full`, the disk only for `filesystem` and for a
    // `full` snapshot E2B marked as taken over an unresponsive guest agent,
    // and nothing while the pause is under way. E2B's words stay beside it.
    #[tokio::test]
    async fn a_paused_sandbox_reports_what_its_pause_kept() {
        let (e2b, _) = e2b(
            Ownership::OwnedAccount,
            vec![
                (200, r#"{"sandboxID":"sbx1","state":"paused","pauseMode":"full"}"#),
                (200, r#"{"sandboxID":"sbx1","state":"paused","pauseMode":"filesystem"}"#),
                (200, r#"{"sandboxID":"sbx1","state":"paused","pauseMode":"full","envdUnresponsiveAtPause":true}"#),
                (200, r#"{"sandboxID":"sbx1","state":"paused"}"#),
            ],
        )
        .await;
        let mut seen = vec![];
        for _ in 0..4 {
            let e = e2b.inspect("sbx1", &key()).await.unwrap();
            seen.push((e.state, e.vendor.unwrap().reason));
        }
        let stopped = |kept| Observation::Stopped { cause: None, kept };
        assert_eq!(
            seen,
            [
                (stopped(Some(Kept::Memory)), Some("pauseMode full".into())),
                (stopped(Some(Kept::Disk)), Some("pauseMode filesystem".into())),
                (stopped(Some(Kept::Disk)), Some("pauseMode full; envdUnresponsiveAtPause".into())),
                (stopped(None), None),
            ]
        );
    }

    // E2B's list does not carry the pause mode, so a list reads each pause's
    // detail once: again only when the row's endAt says the sandbox ran and
    // paused since.
    #[tokio::test]
    async fn a_list_reads_each_pause_once() {
        let rows = |end: &str| -> &'static str {
            format!(r#"[{{"sandboxID":"sbx1","state":"paused","endAt":"{end}"}},{{"sandboxID":"sbx2","state":"running","endAt":"{end}"}}]"#)
                .leak()
        };
        let (first, later) = ("2026-12-11T10:00:00Z", "2026-12-11T12:00:00Z");
        let (e2b, script) = e2b(
            Ownership::OwnedAccount,
            vec![
                (200, rows(first)),
                (200, r#"{"sandboxID":"sbx1","state":"paused","pauseMode":"filesystem"}"#),
                (200, rows(first)),
                (200, rows(later)),
                (200, r#"{"sandboxID":"sbx1","state":"paused","pauseMode":"full"}"#),
            ],
        )
        .await;
        let mut kept = vec![];
        for _ in 0..3 {
            let listed = e2b.list(&key()).await.unwrap();
            assert_eq!(listed[1].state, Observation::Running);
            let Observation::Stopped { kept: k, .. } = listed[0].state else { panic!("{:?}", listed[0].state) };
            kept.push(k);
        }
        assert_eq!(kept, [Some(Kept::Disk), Some(Kept::Disk), Some(Kept::Memory)]);
        let (list, detail) = (asked("GET", "/v2/sandboxes"), asked("GET", "/sandboxes/sbx1"));
        assert_eq!(script.asked(), [list.clone(), detail.clone(), list.clone(), list, detail]);
    }

    // A listed pause whose row gives no endAt is read on every list: a later
    // pause of the sandbox could not be told from it.
    #[tokio::test]
    async fn a_pause_without_end_at_is_read_on_every_list() {
        let row = r#"[{"sandboxID":"sbx1","state":"paused"}]"#;
        let detail = r#"{"sandboxID":"sbx1","state":"paused","pauseMode":"full"}"#;
        let (e2b, script) = e2b(Ownership::OwnedAccount, vec![(200, row), (200, detail), (200, row), (200, detail)]).await;
        for _ in 0..2 {
            assert_eq!(e2b.list(&key()).await.unwrap()[0].state, Observation::Stopped { cause: None, kept: Some(Kept::Memory) });
        }
        let (list, read) = (asked("GET", "/v2/sandboxes"), asked("GET", "/sandboxes/sbx1"));
        assert_eq!(script.asked(), [list.clone(), read.clone(), list, read]);
    }

    // A paused event says the pause kept the disk only when its pause_mode
    // is filesystem. A full one says nothing: the event does not carry
    // envdUnresponsiveAtPause, so it cannot tell memory E2B will resume from
    // memory it refuses to, and the detail read says which. One from before
    // E2B stated a mode says nothing either. E2B's words stay beside it.
    #[tokio::test]
    async fn a_paused_event_reports_its_pause_mode() {
        let (e2b, _) = e2b(Ownership::OwnedAccount, vec![]).await;
        let mut seen = vec![];
        for data in [serde_json::json!({"pause_mode": "filesystem"}), serde_json::json!({"pause_mode": "full"}), serde_json::json!({})] {
            let body = serde_json::json!({"sandbox_id": "sbx1", "sandbox_team_id": "team", "event_data": data});
            let delivery = VendorDelivery {
                event: "sandbox.lifecycle.paused".into(),
                delivery_id: "d".into(),
                received_at: "2026-12-11T10:00:00Z".parse().unwrap(),
                body,
            };
            let [observation] = <[_; 1]>::try_from(e2b.operations().events.unwrap().event(delivery).await.unwrap()).unwrap();
            seen.push((observation.state, observation.vendor.reason));
        }
        let stopped = |kept| Some(Observation::Stopped { cause: None, kept });
        assert_eq!(
            seen,
            [
                (stopped(Some(Kept::Disk)), Some("pauseMode filesystem".into())),
                (stopped(None), Some("pauseMode full".into())),
                (stopped(None), None)
            ]
        );
    }

    // A request becomes E2B's network as asked; a read network's digest keeps
    // a field E2B left out apart from one it stated.
    #[test]
    fn egress_translation_and_fingerprint() {
        let host = |h: &str| Destination::Host { host: serde_json::from_value(serde_json::json!(h)).unwrap() };
        let open = network(&EgressRequest::Open).unwrap();
        assert_eq!(serde_json::to_value(&open).unwrap(), serde_json::json!({"allowPublicTraffic": false}));
        let cidr = Destination::Cidr { cidr: "192.0.2.5/32".parse().unwrap() };
        let deny = network(&EgressRequest::DenyAll { direct: vec![host("example.com"), cidr] }).unwrap();
        assert_eq!(
            serde_json::to_value(&deny).unwrap(),
            serde_json::json!({"allowPublicTraffic": false, "denyOut": ["0.0.0.0/0"], "allowOut": ["192.0.2.5/32", "example.com"]})
        );
        assert!(network(&EgressRequest::DenyAll { direct: vec![host("::1")] }).is_err());
        let read = |v: serde_json::Value| fingerprint(&serde_json::from_value(v).unwrap());
        assert_ne!(read(serde_json::json!({})), read(serde_json::json!({"allowPublicTraffic": true})));
        assert_ne!(read(serde_json::json!({})), read(serde_json::json!({"denyOut": []})));
        assert_eq!(read(serde_json::json!({"allowOut": ["EXAMPLE.com"]})), read(serde_json::json!({"allowOut": ["example.com"]})));
    }

    // Concurrency in use is E2B's latest sample, and unknown without one.
    #[tokio::test]
    async fn quota_is_the_latest_sample() {
        let samples = r#"[{"timestampUnix":2,"concurrentSandboxes":3},{"timestampUnix":1,"concurrentSandboxes":9}]"#;
        let (e2b, _) = e2b(Ownership::SharedAccount, vec![(200, samples), (200, "[]")]).await;
        let port = e2b.operations().quota.unwrap();
        assert_eq!(port.quota(&key()).await.unwrap().concurrency_in_use, Some(3));
        assert_eq!(port.quota(&key()).await.unwrap().concurrency_in_use, None);
    }

    // Settings take the old constants as defaults; a zero or an unknown key
    // is refused.
    #[tokio::test]
    async fn settings_refuse_zeroes_and_unknown_keys() {
        let settings = |extra: serde_json::Value| {
            let mut settings = serde_json::json!({"team_id": "team"});
            settings.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            settings
        };
        assert!(configure(Ownership::SharedAccount, settings(serde_json::json!({})), Arc::default()).await.is_ok());
        for refused in [
            serde_json::json!({"team_id": ""}),
            serde_json::json!({"build_polls": 0}),
            serde_json::json!({"build_poll_seconds": 0}),
            serde_json::json!({"exec_timeout_ms": 0}),
            serde_json::json!({"poll_interval_ms": 0}),
            serde_json::json!({"poll_every": 5}),
        ] {
            let result = configure(Ownership::SharedAccount, settings(refused.clone()), Arc::default()).await;
            assert!(matches!(result, Err(ProtocolError::Refused { .. })), "{refused}");
        }
    }

    // An envd request E2B answers 401 is sent once more, with the envd token
    // read back from the sandbox's detail; the next request uses that token.
    #[tokio::test]
    async fn envd_refreshes_its_token_on_401() {
        let ended: &'static str = String::from_utf8(envelope(2, br#"{"event":{"end":{}}}"#)).unwrap().leak();
        let detail = r#"{"sandboxID":"sbx1","state":"running","envdAccessToken":"fresh"}"#;
        let (e2b, script) = e2b(Ownership::OwnedAccount, vec![(401, ""), (200, detail), (200, ""), (200, ended)]).await;
        let file = GuestFile { path: "/opt/tool".into(), mode: 0o755 };
        e2b.operations().files.unwrap().put("sbx1", file, Bytes::from_static(b"x"), &key()).await.unwrap();
        assert_eq!(
            script.asked(),
            [asked("POST", "/files"), asked("GET", "/sandboxes/sbx1"), asked("POST", "/files"), asked("POST", "/process.Process/Start")]
        );
        let tokens = script.envd_tokens.lock().unwrap().clone();
        assert_eq!(tokens, [None, None, Some("fresh".into()), Some("fresh".into())]);
    }

    // Destroy is one kill; E2B's answers pass through, not found included.
    #[tokio::test]
    async fn destroy_is_one_kill() {
        let (e2b, script) = e2b(Ownership::SharedAccount, vec![(204, ""), (404, r#"{"message":"sandbox not found"}"#)]).await;
        e2b.destroy("sbx1", &key()).await.unwrap();
        assert!(matches!(e2b.destroy("sbx1", &key()).await, Err(ProtocolError::NotFound { .. })));
        assert_eq!(script.asked(), [asked("DELETE", "/sandboxes/sbx1"), asked("DELETE", "/sandboxes/sbx1")]);
    }

    #[test]
    fn connect_streams_parse() {
        let event = |e: &str| envelope(0, format!("{{\"event\":{e}}}").as_bytes());
        let body = [
            event(r#"{"start":{"pid":7}}"#),
            event(r#"{"data":{"stdout":"aGVs"}}"#),
            event(r#"{"data":{"stderr":"/w=="}}"#),
            event(r#"{"end":{"exited":true}}"#),
            envelope(2, br#"{"error":{"code":"deadline_exceeded","message":"timed out"}}"#),
        ]
        .concat();
        let run = parse_run(&body).unwrap();
        assert_eq!(
            (run.exit_code(), run.bytes(None), run.note.as_deref()),
            (0, b"hel\xff".to_vec(), Some("[envd: deadline_exceeded: timed out]"))
        );
        assert!(matches!(parse_run(&event(r#"{"start":{"pid":7}}"#)), Err(ProtocolError::Unavailable { .. })));
        assert!(parse_run(&body[..body.len() - 1]).is_err());
    }
}
