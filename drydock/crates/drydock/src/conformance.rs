//! Endpoint-driven ADR 0070 scenarios. No reference-host implementation is used.
//! The caller configures/authenticates the client and owns the host's lifetime.
use drydock_client::{
    Client, Error, Method, ProvisionError, Records,
    api::{ConfigUpdate, ProviderApi, Provisioned},
};
use drydock_protocol::*;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn default_sample_millis() -> u64 {
    25
}

type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Deserialize, Serialize)]
pub struct Options {
    pub request: ProvisionRequest,
    /// Empty means the provider suite. Fixture scenarios must be explicitly selected.
    #[serde(default)]
    pub scenarios: Vec<Scenario>,
    /// Full non-secret fixture configuration, only used by the host-contract suite.
    pub fixture_configuration: Option<Configuration>,
    pub auth_audit: Option<Vec<String>>,
    #[serde(default = "default_sample_millis")]
    pub billing_sample_millis: u64,
    /// Wait 0..=86400000 ms after recording the sample before reading vendor usage.
    #[serde(default)]
    pub billing_settle_millis: u64,
    #[serde(default)]
    pub timeouts: Timeouts,
    /// Only hermetic echo fixtures may enable this. Real agents speak their own protocol.
    #[serde(default)]
    pub echo_relay: bool,
    /// Command must exercise the returned reach recipe and exit only after a byte round trip.
    /// Receives the full recipe verbatim on stdin, including any credentials, never argv or logs.
    /// For SSH it owns the matching key.
    pub reach_probe: Option<Vec<String>>,
    /// Root guest probe: emit exactly the documented JSON and close the stream.
    /// The exec byte-stream protocol has no process exit-status channel.
    pub egress_probe: Option<ExecRequest>,
    /// Existing storage the run may mount, at most one of each kind. A
    /// declared kind with none here is reported as not checked.
    #[serde(default)]
    pub storage: Vec<Storage>,
    /// The owner the guest sees on the `host_path` storage named, checked
    /// where the engine remaps users.
    pub storage_owner: Option<Owner>,
    /// What the instance sets of its machine's resources, and how to use
    /// them up.
    #[serde(default)]
    pub resources: ResourceOptions,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scenario {
    Capabilities,
    Authentication,
    Prepare,
    Lifecycle,
    Observation,
    Semantics,
    Reach,
    Refusal,
    Egress,
    Destroy,
    Metering,
    Storage,
    Resources,
    ImageUser,
    HostFixtures,
}
impl Scenario {
    pub const ALL: &'static [Self] = &[
        Self::Capabilities,
        Self::Authentication,
        Self::Prepare,
        Self::Lifecycle,
        Self::Observation,
        Self::Semantics,
        Self::Reach,
        Self::Refusal,
        Self::Egress,
        Self::Destroy,
        Self::Metering,
        Self::Storage,
        Self::Resources,
        Self::ImageUser,
        Self::HostFixtures,
    ];
}
impl Options {
    fn selected(&self, scenario: Scenario) -> bool {
        if self.scenarios.is_empty() { scenario != Scenario::HostFixtures } else { self.scenarios.contains(&scenario) }
    }
}
/// Independently tunable deadlines for cold provider starts and guest probes.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Timeouts {
    pub startup_seconds: u64,
    pub request_seconds: u64,
    pub headers_seconds: u64,
    pub record_seconds: u64,
    pub transition_seconds: u64,
    pub probe_seconds: u64,
    /// How long prepare may answer unavailable while the form is built.
    pub prepare_seconds: u64,
}
impl Default for Timeouts {
    fn default() -> Self {
        Self {
            startup_seconds: 15,
            request_seconds: 30,
            headers_seconds: 20,
            record_seconds: 20,
            transition_seconds: 30,
            probe_seconds: 30,
            prepare_seconds: 300,
        }
    }
}
impl Timeouts {
    pub fn validate(&self) -> Result<()> {
        require(
            [
                self.startup_seconds,
                self.request_seconds,
                self.headers_seconds,
                self.record_seconds,
                self.transition_seconds,
                self.probe_seconds,
                self.prepare_seconds,
            ]
            .into_iter()
            .all(|seconds| (1..=86400).contains(&seconds)),
            "timeouts must be between 1 and 86400 seconds",
        )
    }
}
#[derive(Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}
/// A check this provider's declaration rules out, reported instead of run so
/// that it is neither failed nor silently dropped.
#[derive(Debug, Serialize)]
pub struct NotApplicable {
    pub name: String,
    pub reason: String,
}
#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub checks: Vec<Check>,
    pub not_applicable: Vec<NotApplicable>,
    pub usage: Option<Usage>,
    pub quota_before: Option<Quota>,
    pub quota_after: Option<Quota>,
    /// Wall-clock exposure, not a guessed monetary amount.
    pub elapsed_seconds: f64,
    /// Account credit delta; None means unavailable, never zero spend.
    pub credits_spent: Option<f64>,
}
impl Report {
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|c| c.passed)
    }
    fn capture<T>(&mut self, name: &str, result: Result<T>) -> Option<T> {
        match result {
            Ok(value) => {
                self.record(name, Ok(()));
                Some(value)
            }
            Err(error) => {
                self.record(name, Err(error));
                None
            }
        }
    }
    fn not_applicable(&mut self, name: &str, reason: &str) {
        self.not_applicable.push(NotApplicable { name: name.into(), reason: reason.into() });
    }
    fn record(&mut self, name: &str, result: Result<()>) {
        let (passed, detail) = match result {
            Ok(()) => (true, "ok".into()),
            Err(message) => (false, message),
        };
        self.checks.push(Check { name: name.into(), passed, detail });
    }
}
fn require(value: bool, message: &str) -> Result<()> {
    if value { Ok(()) } else { Err(message.into()) }
}
trait SafeError {
    fn category(self) -> String;
}
impl SafeError for Error {
    fn category(self) -> String {
        match self {
            Error::Protocol(error) => format!("http {} {}", error.status(), error),
            Error::InvalidResponse(_) => "decode".into(),
            Error::Transport(_) => "transport".into(),
            Error::Timeout(_) => "timeout".into(),
            Error::InvalidRequest(_) => "invalid request".into(),
            Error::VersionMismatch => "version mismatch".into(),
            Error::RateLimited => "rate limited".into(),
            Error::NotReady(readiness) => format!("not ready: {readiness}"),
            Error::ReadinessTimeout(readiness) => format!("startup timeout: {readiness}"),
        }
    }
}
impl SafeError for ProvisionError {
    fn category(self) -> String {
        self.error.category()
    }
}
impl SafeError for std::io::Error {
    fn category(self) -> String {
        if self.kind() == std::io::ErrorKind::TimedOut { "timeout" } else { "io" }.into()
    }
}
impl SafeError for serde_json::Error {
    fn category(self) -> String {
        "decode".into()
    }
}
impl SafeError for tokio::time::error::Elapsed {
    fn category(self) -> String {
        "timeout".into()
    }
}
pub async fn authentication(client: &Client, timeout: Duration) -> Result<()> {
    let token = client.bearer().ok_or("bearer authentication requires a TCP target; Unix peer admission is a separate scenario")?;
    let mut candidates = vec![None];
    for index in 0..token.expose().len() {
        let mut bytes = token.expose().as_bytes().to_vec();
        bytes[index] = if bytes[index] == b'a' { b'b' } else { b'a' };
        if let Ok(value) = String::from_utf8(bytes) {
            candidates.push(Some(Secret::new(value)));
        }
    }
    for candidate in candidates {
        let probe = client.clone().with_request_timeout(timeout).with_bearer(candidate);
        let (status, _) = tokio::time::timeout(timeout, probe.wire(Method::GET, &["v1", "hello"], &[], None))
            .await
            .map_err(SafeError::category)?
            .map_err(SafeError::category)?;
        require(status == 401, "authentication bypass: absent or invalid token accepted")?;
    }
    Ok(())
}
/// The caller supplies an endpoint whose allowed peer UID differs from its process.
pub async fn unix_peer_admission(unauthorized: &Client) -> Result<()> {
    let (status, _) = unauthorized.wire(Method::GET, &["v1", "hello"], &[], None).await.map_err(SafeError::category)?;
    require(status == 403, "Unix peer authentication bypass")
}
async fn auth_audit(options: &Options) -> Result<()> {
    let command = options.auth_audit.as_ref().ok_or("constant-time authentication requires executable comparator evidence")?;
    let (program, args) = command.split_first().ok_or("empty authentication audit")?;
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(SafeError::category)?;
    let status = tokio::time::timeout(Duration::from_secs(options.timeouts.probe_seconds), child.wait())
        .await
        .map_err(SafeError::category)?
        .map_err(SafeError::category)?;
    require(status.success(), "constant-time comparator audit failed")
}
async fn observe(client: &Client, since: Option<&str>, timeouts: &Timeouts) -> Result<Records> {
    tokio::time::timeout(Duration::from_secs(timeouts.headers_seconds), client.observe(since))
        .await
        .map_err(SafeError::category)?
        .map_err(SafeError::category)
}
async fn next(records: &mut Records, timeouts: &Timeouts) -> Result<ObserveRecord> {
    tokio::time::timeout(Duration::from_secs(timeouts.record_seconds), records.next())
        .await
        .map_err(SafeError::category)?
        .map_err(SafeError::category)?
        .ok_or_else(|| "event stream ended".into())
}
async fn transition(
    records: &mut Records,
    provider: &str,
    id: &str,
    predicate: impl Fn(&EventKind) -> bool,
    timeouts: &Timeouts,
) -> Result<Event> {
    noting_transition(records, provider, id, predicate, timeouts, &mut None).await
}
/// [`transition`], keeping the first record it reads in `first`.
async fn noting_transition(
    records: &mut Records,
    provider: &str,
    id: &str,
    predicate: impl Fn(&EventKind) -> bool,
    timeouts: &Timeouts,
    first: &mut Option<ObserveRecord>,
) -> Result<Event> {
    tokio::time::timeout(Duration::from_secs(timeouts.transition_seconds), async {
        loop {
            let record = next(records, timeouts).await?;
            if first.is_none() {
                *first = Some(record.clone());
            }
            if let ObserveRecord::Event { event } = record
                && event.provider == provider
                && event.id == id
                && predicate(&event.event)
            {
                require(!event.cursor.is_empty(), "empty event cursor")?;
                return Ok(event);
            }
        }
    })
    .await
    .map_err(SafeError::category)?
}
fn valid_usage(usage: &Usage, period: &Period) -> Result<()> {
    require(&usage.period == period, "usage period differs from request")?;
    require(
        usage.environment_hours.iter().all(|row| row.hours.is_finite() && row.hours >= 0.0 && valid_size(&row.size))
            && usage.measurements.as_ref().is_none_or(|m| {
                m.resources.iter().all(|(kind, q)| q.amount.is_finite() && q.amount >= 0.0 && kind.accepts_unit(&q.unit))
                    && m.cost.as_ref().is_none_or(|c| valid_decimal(&c.amount) && !c.currency.is_empty())
            }),
        "invalid usage size or hours",
    )
}
fn valid_size(size: &Size) -> bool {
    size.cpus.is_finite() && size.cpus > 0.0
}
fn valid_quota(quota: &Quota) -> Result<()> {
    require(quota.credits_remaining.is_none_or(f64::is_finite), "nonfinite credits")?;
    require(
        quota.resources.iter().all(|r| {
            r.key.resource.accepts_unit(&r.unit)
                && r.in_use.is_none_or(|in_use| in_use.is_finite() && in_use >= 0.0)
                && r.limit.is_none_or(|limit| limit.is_finite() && limit >= 0.0)
        }),
        "invalid resource quota",
    )
}
/// Each scenario records its own verdict. Cleanup is attempted even after failures.
/// Use a unique label and an otherwise idle provider to avoid metering interference.
pub async fn run(client: &Client, provider: &str, options: &Options) -> Report {
    run_reaching(client, provider, options, &crate::agent::AgentReach::new()).await
}
/// [`run`], reaching vessels' agents through `agents`: tests stand in an SSH gateway.
pub async fn run_reaching(client: &Client, provider: &str, options: &Options, agents: &crate::agent::AgentReach) -> Report {
    let start = std::time::Instant::now();
    let period_start = chrono::Utc::now();
    let mut report = Report::default();
    if let Err(error) = options.timeouts.validate() {
        report.record("timeouts", Err(error));
        return report;
    }
    if let Err(error) = validate_billing_settle(options.billing_settle_millis) {
        report.record("billing_settle", Err(error));
        return report;
    }
    let client = &client.clone().with_request_timeout(Duration::from_secs(options.timeouts.request_seconds));
    let hello = match client.hello().await {
        Ok(hello) => hello,
        Err(error) => {
            report.record("hello", Err(error.category()));
            return report;
        }
    };
    report.record("hello", Ok(()));
    let declaration = match client.provider(provider).await {
        Ok(declaration) => declaration,
        Err(error) => {
            report.record("provider", Err(error.category()));
            return report;
        }
    };
    let caps = &declaration.capabilities;
    if options.selected(Scenario::Capabilities) {
        report.record("capabilities", capabilities(&hello, &declaration));
    }
    if options.selected(Scenario::Authentication) {
        report.record("authentication", authentication(client, Duration::from_secs(options.timeouts.request_seconds)).await);
        report.record("authentication_constant_time", auth_audit(options).await);
    }
    if options.selected(Scenario::Metering) && !caps.quota {
        report.not_applicable("quota", "the provider declares no quota");
    }
    if options.selected(Scenario::Metering) && caps.quota {
        match client.quota(provider).await {
            Ok(quota) => {
                report.record("quota_before", valid_quota(&quota));
                report.quota_before = Some(quota);
            }
            Err(error) => report.record("quota_before", Err(error.category())),
        }
    }
    let needs_environment = [
        Scenario::Lifecycle,
        Scenario::Resources,
        Scenario::Observation,
        Scenario::Reach,
        Scenario::Refusal,
        Scenario::Egress,
        Scenario::Destroy,
        Scenario::ImageUser,
        Scenario::HostFixtures,
    ]
    .into_iter()
    .any(|scenario| options.selected(scenario));
    let mut options = options.clone();
    if options.selected(Scenario::Prepare)
        || needs_environment
        || options.selected(Scenario::Semantics)
        || options.selected(Scenario::Storage)
    {
        let within = Duration::from_secs(options.timeouts.prepare_seconds);
        if let Some(prepared) = report.capture("prepare", prepare(client, provider, &options.request, within).await) {
            options.request.prepared = prepared;
        } else {
            return report;
        }
    }
    let target = Target { client, provider, options: &options, caps };
    let mut owned_ids = Owned::new(&options.request.label);
    if options.selected(Scenario::Storage) {
        storage::storage(&target, &mut report, &mut owned_ids).await;
    }
    let mut records = if needs_environment && (options.selected(Scenario::Observation) || options.selected(Scenario::Destroy)) {
        target.initial_observation(&mut report).await
    } else {
        None
    };
    let environment = if needs_environment { target.create(&mut report, &mut owned_ids).await } else { None };
    if let Some(environment) = &environment {
        if options.selected(Scenario::Lifecycle) {
            target.lifecycle(environment, &mut report, &mut owned_ids).await;
        }
        let mut resumed =
            if options.selected(Scenario::Observation) { target.observation(environment, &mut report, &mut records).await } else { None };
        if options.selected(Scenario::Resources) {
            resources::resources(&target, &mut report, environment, &mut owned_ids).await;
        }
        if options.selected(Scenario::Reach) && caps.bootstrap == BootstrapRoute::Upload && !caps.semantics.settles {
            report.not_applicable("reach_byte_stream", "provision answers before the environment runs, so drydockd uploads no agent");
        } else if options.selected(Scenario::Reach) {
            report.record("reach_byte_stream", reach(client, provider, &environment.id, &options, caps.agent).await);
        }
        if options.selected(Scenario::ImageUser) {
            image_user::image_user(&target, environment, agents, &mut report).await;
        }
        if options.selected(Scenario::Refusal) {
            target.refusal(&mut report, &mut owned_ids).await;
        }
        if options.selected(Scenario::Egress) {
            // A module may state enforcement only where it reads the
            // environment's network, which inspect does and provision need not.
            // A deny-all request ends enforced or refused, never advisory.
            match client.inspect(provider, &environment.id).await {
                Ok(inspected) if environment.egress == Enforcement::Enforced || inspected.egress == Enforcement::Enforced => {
                    report.record("enforced_egress", egress(client, provider, &inspected, &options).await)
                }
                Ok(_) if matches!(options.request.egress, EgressRequest::DenyAll { .. }) => {
                    report.record("enforced_egress", Err("deny-all accepted, but the environment is advisory".into()))
                }
                Ok(_) => report.not_applicable("enforced_egress", "the environment is not enforced"),
                Err(error) => report.record("enforced_egress", Err(SafeError::category(error))),
            }
        }
        if options.selected(Scenario::HostFixtures) {
            host_fixtures(client, provider, &options, environment, &mut report, &mut owned_ids).await;
        }
        if options.selected(Scenario::Semantics) {
            semantic_requests(client, provider, &options, &mut owned_ids, &mut report).await;
        }
        if options.selected(Scenario::Destroy) {
            target.destruction(environment, &mut report, &mut records, &mut resumed, &owned_ids).await;
        }
    } else if options.selected(Scenario::Semantics) {
        semantic_requests(client, provider, &options, &mut owned_ids, &mut report).await;
    }
    if (!options.selected(Scenario::Destroy) || environment.is_none()) && (needs_environment || !owned_ids.is_empty()) {
        report.record("cleanup", cleanup(client, provider, &owned_ids).await);
    }
    if options.selected(Scenario::Metering) {
        finish_report(client, provider, caps, &mut report, start, period_start).await;
    }
    report.elapsed_seconds = start.elapsed().as_secs_f64();
    report
}
fn validate_billing_settle(millis: u64) -> Result<()> {
    require(millis <= 86_400_000, "billing settle delay must be 0..86400000 milliseconds")
}
async fn billing_window(
    client: &Client,
    provider: &str,
    size: &Size,
    id: &str,
    millis: u64,
    settle_millis: u64,
    running: bool,
) -> Result<()> {
    validate_billing_settle(settle_millis)?;
    require((1..=60000).contains(&millis), "billing sample must be 1..60000 milliseconds")?;
    let start = chrono::Utc::now();
    tokio::time::sleep(Duration::from_millis(millis)).await;
    let period = Period::new(start.into(), chrono::Utc::now().into()).map_err(str::to_owned)?;
    tokio::time::sleep(Duration::from_millis(settle_millis)).await;
    let usage = client.usage(provider, &period).await.map_err(SafeError::category)?;
    valid_usage(&usage, &period)?;
    if let Some(m) = &usage.measurements
        && matches!(&m.scope, UsageScope::Environment { .. })
    {
        // Aggregate organization usage cannot establish one sandbox's billing.
        require(
            matches!(&m.scope, UsageScope::Environment { id: measured } if measured == id),
            "billing sample is organization/provider scoped or for another environment; isolated usage unavailable",
        )?;
        let cpu = m.resources.get(&ResourceKind::Cpu).filter(|q| q.unit == "{vCPU}.s").ok_or("isolated CPU seconds unavailable")?;
        return require(if running { cpu.amount > 0.0 } else { cpu.amount == 0.0 }, "isolated CPU usage disagrees with billing transition");
    }
    let hours: f64 = usage.environment_hours.iter().filter(|row| &row.size == size).map(|row| row.hours).sum();
    require(if running { hours > 0.0 } else { hours == 0.0 }, "vendor usage disagrees with billing transition")
}
/// Prepare, asked again while it answers unavailable: a module may answer
/// before the form is built.
async fn prepare_once_built(client: &Client, provider: &str, request: &PrepareRequest, within: Duration) -> Result<Prepared> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        match client.prepare(provider, request).await {
            Err(Error::Protocol(ProtocolError::Unavailable { retry_after, .. })) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_secs(retry_after.unwrap_or(5).clamp(1, 30))).await
            }
            result => return result.map_err(SafeError::category),
        }
    }
}
async fn prepare(client: &Client, provider: &str, provision: &ProvisionRequest, within: Duration) -> Result<Prepared> {
    let prepared = &provision.prepared;
    let request = PrepareRequest {
        size: provision.size.clone(),
        platform: Some(prepared.platform.clone()),
        route: None,
        image_pull: None,
        image_digest: prepared.image_digest.clone(),
        tools_digest: prepared.tools_digest.clone(),
    };
    let first = prepare_once_built(client, provider, &request, within).await?;
    let second = prepare_once_built(client, provider, &request, within).await?;
    // The image_digest comparison is removed until prepare reports the copy
    // and the build it caused (drydock#259): drydockd's staged copy is
    // truthfully not the requested digest.
    require(
        first == second
            && first.provider == provider
            && !first.id.is_empty()
            && first.tools_digest == request.tools_digest
            && request.platform.as_ref() == Some(&first.platform),
        "prepare must be idempotent and preserve provider/digest/platform identity",
    )?;
    Ok(first)
}
fn capabilities(hello: &Hello, declaration: &ProviderDeclaration) -> Result<()> {
    let c = &declaration.capabilities;
    require(
        matches!(declaration.readiness, Readiness::Ready)
            && hello.loadable_modules.iter().any(|m| m.name == declaration.module && !m.version.is_empty()),
        "provider readiness or loadable module declaration invalid",
    )?;
    require(
        c.workspace_root.starts_with('/') && !c.egress.routes.is_empty() && !c.platforms.is_empty(),
        "incomplete capability declaration",
    )?;
    require(
        declaration.rate_limits.iter().all(|limit| limit.requests > 0 && limit.period_seconds > 0 && !limit.operation.is_empty()),
        "invalid rate-limit declaration",
    )?;
    reach_ways_declaration(c)
}
/// The declared ways are distinct, and an outward exposure is declared exactly
/// when the module runs the agent, which carries it. That coupling is
/// intended: the agent is what carries an exposure, so a module that runs it
/// supports exposures, and one that does not cannot.
fn reach_ways_declaration(c: &Capabilities) -> Result<()> {
    let distinct = c.reach_ways.iter().enumerate().all(|(i, way)| !c.reach_ways[..i].contains(way));
    require(distinct, "reach ways must be distinct")?;
    require(
        c.reach_ways.contains(&ReachWay::OutwardExposure) == c.agent,
        "outward_exposure is a way exactly when the module runs the agent",
    )
}

/// An address inside a vessel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestAddress {
    /// `host:port`.
    Tcp(String),
    /// An absolute Unix socket path.
    Unix(String),
}
/// Makes a connection from inside a vessel; the conformance run has no
/// standing in the guest, so the caller supplies how (an exec, an agent
/// process, or the host itself where the vessel is a process of the host).
#[async_trait::async_trait]
pub trait GuestConnect: Sync {
    /// Connect to `address` from the vessel, send `payload`, and return what
    /// comes back before the peer closes.
    async fn echo(&self, address: &GuestAddress, payload: &[u8]) -> std::result::Result<Vec<u8>, String>;
}
const WAY_PAYLOAD: &[u8] = b"drydock-reach-way\0\xff\n";
/// An echo server on this machine, which is drydockd's side and answers the
/// connections a way carries. It binds loopback only, so only a vessel that
/// shares this machine's network or has a connection carried here reaches it.
async fn echo_listener() -> Result<(std::net::SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(SafeError::category)?;
    let address = listener.local_addr().map_err(SafeError::category)?;
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = stream.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    Ok((address, task))
}
/// Check that one declared way works for `environment`, which must run on a
/// machine that shares this process's view of drydockd's side:
/// - `outward_exposure`: an outward exposure to a listener here becomes ready,
///   and a connection made inside the vessel reaches that listener.
/// - `host_network`: a connection made inside the vessel reaches a listener
///   bound to loopback here, which nothing outside this host can reach.
///
/// `guest_directory` is a directory in the vessel that its agent's user owns
/// and that is not sticky, where the exposure puts its socket (a module's
/// `workspace_root` is the usual choice). A way the provider does not declare
/// is an error.
pub async fn reach_way<A: ProviderApi + ?Sized>(
    api: &A,
    provider: &str,
    environment: &Environment,
    way: ReachWay,
    guest: &dyn GuestConnect,
    guest_directory: &str,
    timeout: Duration,
) -> Result<()> {
    let declared = api
        .providers()
        .await
        .map_err(SafeError::category)?
        .into_iter()
        .find(|d| d.provider == provider)
        .ok_or("provider is not declared")?;
    require(declared.capabilities.reach_ways.contains(&way), "the provider does not declare this way")?;
    let (address, listener) = echo_listener().await?;
    static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = format!("drydock-conformance-reach-{}-{}", std::process::id(), RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let socket = format!("{}/{name}.sock", guest_directory.trim_end_matches('/'));
    let result = tokio::time::timeout(timeout, async {
        match way {
            ReachWay::HostNetwork => {
                let reply = guest.echo(&GuestAddress::Tcp(address.to_string()), WAY_PAYLOAD).await?;
                require(reply == WAY_PAYLOAD, "the vessel did not reach a host-only listener")
            }
            ReachWay::OutwardExposure => {
                let request = OutwardRequest {
                    guest: Guest::Unix { unix: socket.clone(), user: None },
                    destination: OutwardDestination::Tcp(address.to_string()),
                };
                api.put_outward(provider, &environment.id, &name, &request).await.map_err(SafeError::category)?;
                loop {
                    let exposure = api.outward(provider, &environment.id, &name).await.map_err(SafeError::category)?;
                    if exposure.ready {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let reply = guest.echo(&GuestAddress::Unix(socket.clone()), WAY_PAYLOAD).await?;
                require(reply == WAY_PAYLOAD, "the exposure did not carry the vessel's connection to the destination")
            }
        }
    })
    .await
    .unwrap_or_else(|_| Err("timed out waiting for the way to work".into()));
    listener.abort();
    if way == ReachWay::OutwardExposure {
        // Outside the timeout, so a timed-out or failed check still leaves no exposure behind.
        let removed = tokio::time::timeout(Duration::from_secs(10), api.remove_outward(provider, &environment.id, &name))
            .await
            .map_err(SafeError::category)
            .and_then(|r| r.map_err(SafeError::category))
            .map_err(|e| format!("could not remove the conformance exposure: {e}"));
        return result.and(removed);
    }
    result
}
struct Target<'a> {
    client: &'a Client,
    provider: &'a str,
    options: &'a Options,
    caps: &'a Capabilities,
}
impl Target<'_> {
    async fn initial_observation(&self, report: &mut Report) -> Option<Records> {
        let client = self.client;
        let provider = self.provider;
        let options = self.options;

        let timeouts = &options.timeouts;
        let mut records = match observe(client, None, timeouts).await {
            Ok(records) => Some(records),
            Err(error) => {
                report.record("initial_snapshot", Err(error));
                None
            }
        };
        if let Some(records) = records.as_mut() {
            // A server merging several hosts sends each host's snapshot, which
            // marks the other hosts' providers unavailable; the provider's own
            // host's snapshot must follow before any event.
            let initial = async {
                loop {
                    match next(records, timeouts).await? {
                        ObserveRecord::Snapshot { unavailable_providers, .. } if unavailable_providers.contains_key(provider) => {}
                        ObserveRecord::Snapshot { .. } => return Ok(()),
                        ObserveRecord::Event { .. } => return Err("initial observation must mark a snapshot".into()),
                    }
                }
            };
            report.record(
                "initial_snapshot",
                tokio::time::timeout(Duration::from_secs(timeouts.record_seconds), initial)
                    .await
                    .unwrap_or_else(|_| Err("provider inventory unavailable".into())),
            );
        }
        records
    }
}

impl Target<'_> {
    async fn create(&self, report: &mut Report, owned_ids: &mut Owned) -> Option<Environment> {
        let client = self.client;
        let provider = self.provider;
        let options = self.options;

        owned_ids.register(&options.request);
        let (first, second) = if self.caps.exclusive_label {
            let (first, second) = tokio::join!(client.provision(provider, &options.request), client.provision(provider, &options.request));
            (first, Some(second))
        } else {
            report.not_applicable("concurrent_label", "the provider declares no exclusive label");
            (client.provision(provider, &options.request).await, None)
        };
        let first_created = first.as_ref().ok().map(|row| matches!(row, Provisioned::Created(_)));
        let environment = match first {
            Ok(row) => row.into_inner(),
            Err(error) => {
                if let Left::Made { id, .. } = &error.left {
                    owned_ids.insert(id.clone());
                }
                report.record("provision", Err(error.category()));
                report.record("cleanup_after_failed_provision", cleanup(client, provider, owned_ids).await);
                return None;
            }
        };
        owned_ids.insert(environment.id.clone());
        if let Some(second) = second {
            report.record(
                "concurrent_label",
                async {
                    let second = second.map_err(SafeError::category)?;
                    let created = matches!(second, Provisioned::Created(_));
                    let other = second.into_inner();
                    let same = other.id == environment.id;
                    owned_ids.insert(other.id.clone());
                    require(
                        first_created == Some(!created) && same,
                        "concurrent retries must return one creation and one existing resource",
                    )
                }
                .await,
            );
        }
        report.record(
            "provision",
            require(
                environment.label.as_deref() == Some(options.request.label.as_str())
                    && environment.provider == provider
                    && !environment.id.is_empty(),
                "wrong environment identity",
            ),
        );
        Some(environment)
    }
}

impl Target<'_> {
    async fn lifecycle(&self, environment: &Environment, report: &mut Report, owned_ids: &mut Owned) -> () {
        let client = self.client;
        let provider = self.provider;
        let options = self.options;

        if self.caps.exclusive_label {
            report.record(
                "idempotent_label",
                async {
                    let again =
                        client.provision(provider, &options.request).await.map(Provisioned::into_inner).map_err(SafeError::category)?;
                    let same = again.id == environment.id && again.label == environment.label;
                    owned_ids.insert(again.id.clone());
                    require(same, "duplicate label created another environment")
                }
                .await,
            );
        } else {
            report.not_applicable("idempotent_label", "the provider declares no exclusive label");
        }
        report.record(
            "list_readoption",
            async {
                // A vendor's list may lag a creation: wait until it shows the label.
                let deadline = tokio::time::Instant::now() + Duration::from_secs(options.timeouts.transition_seconds);
                loop {
                    let rows = client.list(provider).await.map_err(SafeError::category)?;
                    let matches: Vec<_> = rows.iter().filter(|e| e.label == environment.label).collect();
                    if !matches.is_empty() || tokio::time::Instant::now() >= deadline {
                        break require(matches.len() == 1 && matches[0].id == environment.id, "list did not uniquely re-adopt label");
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
            .await,
        );
    }
}

impl Target<'_> {
    async fn observation(&self, environment: &Environment, report: &mut Report, records: &mut Option<Records>) -> Option<Records> {
        let client = self.client;
        let provider = self.provider;
        let options = self.options;
        let caps = self.caps;

        let timeouts = &options.timeouts;
        let created = report.capture(
            "created_event",
            async {
                transition(
                    records.as_mut().ok_or("cannot observe")?,
                    provider,
                    &environment.id,
                    |e| matches!(e, EventKind::Created),
                    timeouts,
                )
                .await
            }
            .await,
        );
        // The record after creation, whatever it is: a resume from creation's
        // cursor must return it first.
        let mut following = None;
        let running = report.capture(
            "running_event",
            async {
                noting_transition(
                    records.as_mut().ok_or("cannot observe")?,
                    provider,
                    &environment.id,
                    |e| matches!(e, EventKind::Running { .. }),
                    timeouts,
                    &mut following,
                )
                .await
            }
            .await,
        );
        if let Some(event) = &running {
            report.record(
                "running_state",
                async {
                    let EventKind::Running { granted_size } = &event.event else { unreachable!() };
                    let current = client.inspect(provider, &environment.id).await.map_err(SafeError::category)?;
                    // The event and the row are separate reports: a webhook may state
                    // no size where a read states one, so the two are not compared.
                    require(
                        granted_size.as_ref().is_none_or(valid_size)
                            && current.granted_size.as_ref().is_none_or(valid_size)
                            && matches!(current.state, Observation::Running),
                        "running event or row states an invalid size, or the row is not running",
                    )
                }
                .await,
            );
        }
        // Replay a known predecessor to check exclusive resume without depending on
        // optional suspend support. Snapshot fallback explicitly marks a metering gap.
        if let (Some(created), Some(following)) = (&created, &following) {
            report.record(
                "cursor_resume",
                async {
                    let mut replay = observe(client, Some(&created.cursor), timeouts).await?;
                    match next(&mut replay, timeouts).await? {
                        record @ ObserveRecord::Event { .. } => {
                            require(record == *following, "resume did not return the next event exclusively")
                        }
                        ObserveRecord::Snapshot { unavailable_providers, .. } => {
                            require(!unavailable_providers.contains_key(provider), "resume inventory unavailable")
                        }
                    }
                }
                .await,
            );
        }
        report.record(
            "gap_snapshot",
            async {
                let mut gap = observe(client, Some("conformance-unknown-cursor"), timeouts).await?;
                require(matches!(next(&mut gap, timeouts).await?, ObserveRecord::Snapshot { .. }), "unknown cursor did not mark snapshot")
            }
            .await,
        );
        // Keep the resumed stream as soon as it opens, even if a later scenario fails.
        let mut resumed_records = if let Some(event) = &running {
            report.capture("resume_stream", observe(client, Some(&event.cursor), timeouts).await)
        } else {
            None
        };
        if !caps.usage {
            report.not_applicable("billing", "the provider declares no usage");
        }
        if !caps.suspend_resume {
            report.not_applicable("suspend_resume", "the provider declares no suspend and resume");
        }
        if caps.usage
            && let Some(size) = &environment.granted_size
        {
            report.record(
                "billing_running",
                billing_window(client, provider, size, &environment.id, options.billing_sample_millis, options.billing_settle_millis, true)
                    .await,
            );
        }
        if caps.suspend_resume
            && let Some(token) = report.capture(
                "suspend",
                async {
                    let token = client.suspend(provider, &environment.id).await.map_err(SafeError::category)?;
                    require(!token.token.expose().is_empty(), "suspend returned an empty token")?;
                    // A second suspend is the module's own call unless it declares idempotence.
                    if caps.semantics.idempotent {
                        require(
                            client.suspend(provider, &environment.id).await.map_err(SafeError::category)? == token,
                            "suspend returned an unstable token",
                        )?;
                    }
                    Ok(token)
                }
                .await,
            )
        {
            report.record(
                "stopped_event",
                async {
                    let stream = resumed_records.as_mut().or(records.as_mut()).ok_or("cannot observe")?;
                    let stopped = transition(
                        stream,
                        provider,
                        &environment.id,
                        |e| matches!(e, EventKind::Stopped { .. } | EventKind::Paused { .. }),
                        timeouts,
                    )
                    .await?;
                    require(
                        running.as_ref().is_none_or(|event| stopped.cursor != event.cursor)
                            && matches!(stopped.event, EventKind::Stopped { cause: Some(StopCause::SuspendedByRequest), .. }),
                        "stopped event has wrong cursor or cause",
                    )
                }
                .await,
            );
            report.record(
                "stopped_billing",
                async {
                    require(
                        matches!(
                            client.inspect(provider, &environment.id).await.map_err(SafeError::category)?.state,
                            // A vendor may give no cause; a stated one must be the request.
                            Observation::Stopped { cause: None | Some(StopCause::SuspendedByRequest), .. }
                        ),
                        "suspended environment has wrong state or cause",
                    )
                }
                .await,
            );
            if caps.usage
                && let Some(size) = &environment.granted_size
            {
                report.record(
                    "billing_suspended",
                    billing_window(
                        client,
                        provider,
                        size,
                        &environment.id,
                        options.billing_sample_millis,
                        options.billing_settle_millis,
                        false,
                    )
                    .await,
                );
            }
            if report
                .capture(
                    "resume",
                    async {
                        client.resume(provider, &environment.id, &token).await.map_err(SafeError::category)?;
                        // A module that does not settle answers before the environment runs.
                        if caps.semantics.settles { running_state(client, provider, &environment.id).await } else { Ok(()) }
                    }
                    .await,
                )
                .is_some()
            {
                report.record(
                    "resumed_event",
                    async {
                        transition(
                            resumed_records.as_mut().or(records.as_mut()).ok_or("cannot observe")?,
                            provider,
                            &environment.id,
                            |e| matches!(e, EventKind::Resumed | EventKind::Running { .. }),
                            timeouts,
                        )
                        .await?;
                        if caps.semantics.settles { Ok(()) } else { running_state(client, provider, &environment.id).await }
                    }
                    .await,
                );
            }
        }
        resumed_records
    }
}

impl Target<'_> {
    async fn refusal(&self, report: &mut Report, owned_ids: &mut Owned) -> () {
        let client = self.client;
        let provider = self.provider;
        let options = self.options;

        report.record(
            "typed_refusal",
            async {
                let mut invalid = options.request.clone();
                invalid.prepared.provider = format!("{provider}-other");
                invalid.label = owned_ids.label(ProbeLabel::Refused);
                match client.provision(provider, &invalid).await.map(Provisioned::into_inner).map_err(|e| e.error) {
                    Err(Error::Protocol(ProtocolError::Refused { .. })) => Ok(()),
                    Ok(unexpected) => {
                        owned_ids.insert(unexpected.id);
                        Err("cross-provider prepared form accepted".into())
                    }
                    _ => Err("refusal was not typed Refused".into()),
                }
            }
            .await,
        );
    }
}

impl Target<'_> {
    async fn destruction(
        &self,
        environment: &Environment,
        report: &mut Report,
        records: &mut Option<Records>,
        resumed_records: &mut Option<Records>,
        owned_ids: &Owned,
    ) -> () {
        let client = self.client;
        let provider = self.provider;
        let options = self.options;

        let timeouts = &options.timeouts;
        report.record(
            "destroy_absent",
            async {
                if !options.selected(Scenario::Observation) {
                    transition(
                        records.as_mut().ok_or("missing observation dependency")?,
                        provider,
                        &environment.id,
                        |kind| matches!(kind, EventKind::Running { .. }),
                        timeouts,
                    )
                    .await?;
                }
                client.destroy(provider, &environment.id).await.map_err(SafeError::category)?;
                // Without declared idempotence, the second destroy answers as the vendor does.
                match client.destroy(provider, &environment.id).await {
                    Ok(()) => {}
                    Err(Error::Protocol(ProtocolError::NotFound { .. } | ProtocolError::Unavailable { .. }))
                        if !self.caps.semantics.idempotent => {}
                    Err(error) => return Err(error.category()),
                }
                let within = Duration::from_secs(timeouts.transition_seconds);
                require(
                    unlisted(client, provider, |row| row.id == environment.id, within).await?,
                    "destroyed environment still listed as live",
                )
            }
            .await,
        );
        report.record("cleanup", cleanup(client, provider, owned_ids).await);
        report.record(
            "typed_loss",
            async {
                let event = transition(
                    resumed_records.as_mut().or(records.as_mut()).ok_or("cannot observe")?,
                    provider,
                    &environment.id,
                    |e| matches!(e, EventKind::Gone { .. }),
                    timeouts,
                )
                .await?;
                require(
                    matches!(event.event, EventKind::Gone { cause: Some(GoneCause::DestroyedByRequest) }),
                    "confirmed destroy has wrong loss cause",
                )
            }
            .await,
        );
    }
}

fn probe_label(base: &str, probe: ProbeLabel) -> String {
    match probe {
        ProbeLabel::Refused => format!("{base}-refused"),
        ProbeLabel::Invalid(field) => format!("{base}-invalid-{field}"),
        ProbeLabel::Auxiliary(suffix) => format!("{base}-{suffix}"),
    }
}
#[derive(Clone)]
enum ProbeLabel {
    Refused,
    Invalid(&'static str),
    Auxiliary(String),
}
#[derive(Default)]
struct Owned {
    base: String,
    ids: std::collections::BTreeSet<String>,
    labels: std::collections::BTreeSet<String>,
}
impl Owned {
    fn new(base: &str) -> Self {
        Self { base: base.into(), ..Default::default() }
    }
    fn label(&mut self, probe: ProbeLabel) -> String {
        let label = probe_label(&self.base, probe);
        self.labels.insert(label.clone());
        label
    }
    fn register(&mut self, request: &ProvisionRequest) {
        self.labels.insert(request.label.clone());
    }
    fn insert(&mut self, id: String) {
        self.ids.insert(id);
    }
    fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }
    fn is_empty(&self) -> bool {
        self.ids.is_empty() && self.labels.is_empty()
    }
}
async fn cleanup(client: &Client, provider: &str, known: &Owned) -> Result<()> {
    let labels = &known.labels;
    let owns = |row: &Environment| known.contains(&row.id) || row.label.as_ref().is_some_and(|label| labels.contains(label));
    let mut ids = known.ids.clone();
    let inventory = match client.list(provider).await {
        Ok(rows) => Ok(rows),
        Err(_) => client.list(provider).await,
    };
    if let Ok(rows) = &inventory {
        ids = rows.iter().filter(|row| owns(row)).map(|row| row.id.clone()).collect();
    }
    // An environment already gone is cleaned up, whatever the module declares.
    let destroy = |id: String| async move {
        match client.destroy(provider, &id).await {
            Err(Error::Protocol(ProtocolError::NotFound { .. })) => Ok(()),
            result => result,
        }
    };
    let mut failure = None;
    for id in ids {
        if destroy(id.clone()).await.is_err() {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Err(error) = destroy(id).await {
                failure = Some(error.category());
            }
        }
    }
    if let Some(error) = failure {
        return Err(format!("cleanup: {error}"));
    }
    require(unlisted(client, provider, owns, LIST_SETTLE).await?, "cleanup left test resources running")
}
async fn running_state(client: &Client, provider: &str, id: &str) -> Result<()> {
    require(
        matches!(client.inspect(provider, id).await.map_err(SafeError::category)?.state, Observation::Running),
        "resume did not restore running state",
    )
}
/// How long cleanup lets a vendor's list catch up with its deletions.
const LIST_SETTLE: Duration = Duration::from_secs(30);
/// Whether the list stops showing a live row that `matches` within `within`.
/// A vendor's list may lag its deletions, and may keep listing what it is
/// destroying as such; a failed list is read again once.
async fn unlisted(client: &Client, provider: &str, matches: impl Fn(&Environment) -> bool, within: Duration) -> Result<bool> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let rows = match client.list(provider).await {
            Ok(rows) => rows,
            Err(_) => client.list(provider).await.map_err(SafeError::category)?,
        };
        if !rows.iter().any(|row| row.live() && matches(row)) {
            return Ok(true);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
async fn finish_report(
    client: &Client,
    provider: &str,
    caps: &Capabilities,
    report: &mut Report,
    start: std::time::Instant,
    period_start: chrono::DateTime<chrono::Utc>,
) {
    if caps.quota {
        match client.quota(provider).await {
            Ok(quota) => {
                report.record("quota_after", valid_quota(&quota));
                report.quota_after = Some(quota);
            }
            Err(e) => report.record("quota_after", Err(e.category())),
        }
    }
    if !caps.usage {
        report.not_applicable("usage", "the provider declares no usage");
    }
    if caps.usage {
        let usage = async {
            let period = Period::new(period_start.into(), chrono::Utc::now().max(period_start).into()).map_err(str::to_owned)?;
            let usage = client.usage(provider, &period).await.map_err(SafeError::category)?;
            valid_usage(&usage, &period)?;
            Ok(usage)
        }
        .await;
        match usage {
            Ok(usage) => {
                report.record("usage", Ok(()));
                report.usage = Some(usage);
            }
            Err(e) => report.record("usage", Err(e)),
        }
    }
    report.credits_spent = report
        .quota_before
        .as_ref()
        .zip(report.quota_after.as_ref())
        .filter(|(before, after)| before.credit_unit == after.credit_unit)
        .and_then(|(before, after)| Some(before.credits_remaining? - after.credits_remaining?))
        .filter(|value| value.is_finite());
    report.elapsed_seconds = start.elapsed().as_secs_f64();
}

async fn reach(client: &Client, provider: &str, id: &str, options: &Options, agent: bool) -> Result<()> {
    let recipe = client.reach(provider, id).await.map_err(SafeError::category)?;
    if let Some(command) = &options.reach_probe {
        let (program, args) = command.split_first().ok_or("empty reach probe")?;
        let mut child = tokio::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(SafeError::category)?;
        let status = tokio::time::timeout(Duration::from_secs(options.timeouts.probe_seconds), async {
            let mut input = child.stdin.take().ok_or("probe stdin unavailable")?;
            input.write_all(&serde_json::to_vec(&recipe).map_err(SafeError::category)?).await.map_err(SafeError::category)?;
            drop(input);
            child.wait().await.map_err(SafeError::category)
        })
        .await
        .map_err(SafeError::category)??;
        return require(status.success(), "reach round trip probe failed");
    }
    if options.echo_relay && matches!(recipe, Reach::Relay { .. }) {
        let mut stream = client.relay(provider, id).await.map_err(SafeError::category)?;
        let bytes = b"drydock-conformance\0\xff\n";
        return tokio::time::timeout(Duration::from_secs(options.timeouts.probe_seconds), async {
            stream.write_all(bytes).await.map_err(SafeError::category)?;
            let mut actual = vec![0; bytes.len()];
            stream.read_exact(&mut actual).await.map_err(SafeError::category)?;
            require(actual == bytes, "reach corrupted bytes")
        })
        .await
        .map_err(SafeError::category)?;
    }
    if agent && matches!(recipe, Reach::Relay { .. }) {
        let stream = client.relay(provider, id).await.map_err(SafeError::category)?;
        return tokio::time::timeout(Duration::from_secs(options.timeouts.probe_seconds), agent_hello(stream))
            .await
            .map_err(SafeError::category)?
            .map(drop);
    }
    Err("reach requires a recipe round-trip probe (or hermetic echo relay)".into())
}
/// A relayed connection to a vessel's agent carries its hello over plain HTTP/1.1.
/// (The local module's readiness probe speaks the same request; the crates share no code.)
async fn agent_hello(mut stream: impl AsyncReadExt + AsyncWriteExt + Unpin) -> Result<serde_json::Value> {
    stream.write_all(b"GET /hello HTTP/1.1\r\nhost: agent\r\nconnection: close\r\n\r\n").await.map_err(SafeError::category)?;
    let mut reply = Vec::new();
    (&mut stream).take(65536).read_to_end(&mut reply).await.map_err(SafeError::category)?;
    let reply = String::from_utf8_lossy(&reply);
    // The body is the hello JSON; taking the outermost braces is deliberately lenient about chunk framing.
    let body =
        reply.find('{').zip(reply.rfind('}')).and_then(|(start, end)| serde_json::from_str::<serde_json::Value>(&reply[start..=end]).ok());
    body.filter(|hello| reply.starts_with("HTTP/1.1 200") && hello["fingerprint"].is_string())
        .ok_or_else(|| "the connection did not carry the agent's hello".into())
}
async fn egress(client: &Client, provider: &str, environment: &Environment, options: &Options) -> Result<()> {
    require(environment.egress == Enforcement::Enforced, "Enforced declaration downgraded")?;
    let EgressRequest::DenyAll { direct } = &options.request.egress else { return Err("Enforced check requires DenyAll".into()) };
    let deny_all = direct.is_empty();
    let mut command = options.egress_probe.clone().ok_or("Enforced check requires root guest probe")?;
    if deny_all {
        command.command.splice(0..0, ["env".into(), "DRYDOCK_PROBE_DENY_ALL=1".into()]);
    }
    let mut stream = client.exec(provider, &environment.id, &command).await.map_err(SafeError::category)?;
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(options.timeouts.probe_seconds), (&mut stream).take(4097).read_to_end(&mut bytes))
        .await
        .map_err(SafeError::category)?
        .map_err(SafeError::category)?;
    require(bytes.len() <= 4096, "oversized guest probe output")?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(SafeError::category)?;
    require(
        value["uid"] == 0 && value["unlisted_canary"] == false && value["raw_dns"] == false && (deny_all || value["listed_direct"] == true),
        "root egress probe violated isolation",
    )
}

async fn semantic_requests(client: &Client, provider: &str, options: &Options, owned_ids: &mut Owned, report: &mut Report) {
    let original = match serde_json::to_value(&options.request) {
        Ok(value) => value,
        Err(error) => {
            report.record("semantic_requests", Err(error.category()));
            return;
        }
    };
    // Boundary generator: negative, zero, overflow and wrong-type values cross
    // the CPU and unsigned byte-size domains, including JSON exponent overflow.
    for (field, values) in [
        ("cpus", vec![serde_json::json!(-1), serde_json::json!(0), serde_json::Value::Null, serde_json::json!("NaN")]),
        ("memory_bytes", vec![serde_json::json!(-1), serde_json::json!(1.5), serde_json::json!(1e20)]),
        ("disk_bytes", vec![serde_json::json!(-1), serde_json::json!(1.5)]),
    ] {
        for (index, value) in values.into_iter().enumerate() {
            report.record(
                &format!("semantic_{field}_{index}"),
                async {
                    let mut invalid = original.clone();
                    invalid["size"][field] = value;
                    invalid["label"] = serde_json::json!(owned_ids.label(ProbeLabel::Invalid(field)));
                    let (status, body) = client
                        .wire(drydock_client::Method::POST, &["v1", "providers", provider, "environments"], &[], Some(&invalid))
                        .await
                        .map_err(SafeError::category)?;
                    if status < 300
                        && let Some(id) = body["id"].as_str()
                    {
                        owned_ids.insert(id.to_owned());
                    }
                    require(
                        status == 422 && matches!(serde_json::from_value::<ProtocolError>(body), Ok(ProtocolError::Refused { .. })),
                        "invalid size was not refused before provisioning",
                    )
                }
                .await,
            );
        }
    }
    for (index, destination) in [
        serde_json::json!({"kind":"cidr","cidr":"1.2.3.4/33"}),
        serde_json::json!({"kind":"host_port","host":"bad host","port":1}),
        serde_json::json!({"kind":"host_port","host":"valid.example","port":0}),
    ]
    .into_iter()
    .enumerate()
    {
        report.record(
            &format!("semantic_destination_{index}"),
            async {
                let mut invalid = original.clone();
                invalid["label"] = serde_json::json!(owned_ids.label(ProbeLabel::Auxiliary(format!("invalid-destination-{index}"))));
                invalid["egress"] = serde_json::json!({"mode":"deny_all","direct":[destination]});
                let (status, value) = client
                    .wire(Method::POST, &["v1", "providers", provider, "environments"], &[], Some(&invalid))
                    .await
                    .map_err(SafeError::category)?;
                if status < 300
                    && let Some(id) = value["id"].as_str()
                {
                    owned_ids.insert(id.into());
                }
                require(
                    status == 422 && matches!(serde_json::from_value::<ProtocolError>(value), Ok(ProtocolError::Refused { .. })),
                    "invalid destination was accepted",
                )
            }
            .await,
        );
    }
    for (index, (start, end)) in [("bad", "2026-01-01T00:00:00Z"), ("2026-01-02T00:00:00Z", "2026-01-01T00:00:00Z")].into_iter().enumerate()
    {
        report.record(
            &format!("semantic_period_{index}"),
            async {
                let (status, body) = client
                    .wire(drydock_client::Method::GET, &["v1", "providers", provider, "usage"], &[("start", start), ("end", end)], None)
                    .await
                    .map_err(SafeError::category)?;
                require(
                    status == 422 && matches!(serde_json::from_value::<ProtocolError>(body), Ok(ProtocolError::Refused { .. })),
                    "invalid period or timestamp accepted",
                )
            }
            .await,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reach_ways_declaration_rules() {
        let mut c = crate::conformance::tests::capabilities_fixture();
        c.agent = false;
        c.reach_ways = vec![];
        assert!(reach_ways_declaration(&c).is_ok());
        c.reach_ways = vec![ReachWay::HostNetwork];
        assert!(reach_ways_declaration(&c).is_ok());
        c.reach_ways = vec![ReachWay::OutwardExposure];
        assert!(reach_ways_declaration(&c).is_err(), "exposure without an agent");
        c.agent = true;
        assert!(reach_ways_declaration(&c).is_ok());
        c.reach_ways = vec![ReachWay::HostNetwork];
        assert!(reach_ways_declaration(&c).is_err(), "agent without an exposure");
        c.reach_ways = vec![ReachWay::OutwardExposure, ReachWay::OutwardExposure];
        assert!(reach_ways_declaration(&c).is_err(), "duplicates");
    }
    #[test]
    fn reach_way_serialization_and_default() {
        assert_eq!(
            serde_json::to_string(&[ReachWay::OutwardExposure, ReachWay::HostNetwork]).unwrap(),
            r#"["outward_exposure","host_network"]"#
        );
        let mut value = serde_json::to_value(capabilities_fixture()).unwrap();
        value.as_object_mut().unwrap().remove("reach_ways");
        assert!(serde_json::from_value::<Capabilities>(value).unwrap().reach_ways.is_empty(), "an older host omits the field");
    }
    pub(crate) fn capabilities_fixture() -> Capabilities {
        serde_json::from_value(serde_json::json!({
            "workspace_root": "/w", "suspend_resume": false, "export": false,
            "egress": {"routes": ["open"], "model": {"shapes": ["open"], "enforced": "none", "mutable_while_running": false}},
            "fallback_runner": false, "bootstrap": "bake", "usage": false, "quota": false
        }))
        .unwrap()
    }
    // Conformance reports preserve the host-masked provider reasons and details;
    // low-level decode/IO failures retain their stable categories.
    #[test]
    fn diagnostic_categories_and_provider_messages() {
        let secret = "vendor explanation";
        let errors = [
            (Error::InvalidResponse("expected value".into()), "decode"),
            (Error::Transport("connection refused".into()), "transport"),
            (Error::Protocol(ProtocolError::Refused { reason: secret.into() }), "http 422 refused: vendor explanation"),
            (
                Error::Protocol(ProtocolError::Internal { reason: secret.into(), provider_error: secret.into() }),
                "http 500 internal: vendor explanation; vendor explanation",
            ),
            (Error::NotReady(Readiness::Unknown { reason: secret.into() }), "not ready: unknown: vendor explanation"),
        ];
        for (error, expected) in errors {
            assert_eq!(error.category(), expected);
        }
        assert_eq!(std::io::Error::new(std::io::ErrorKind::TimedOut, secret).category(), "timeout");
    }
    // Conformance retains the host's readiness reason for both initial refusal
    // and readiness timeout, rather than collapsing either to a bare category.
    #[test]
    fn readiness_diagnostics_retain_reasons() {
        for readiness in [
            Readiness::Unknown { reason: "provider validation".into() },
            Readiness::MissingCredential { reason: "provider validation".into() },
            Readiness::MissingTool { reason: "provider validation".into() },
        ] {
            assert!(Error::NotReady(readiness.clone()).category().contains("provider validation"));
            assert!(Error::ReadinessTimeout(readiness).category().contains("provider validation"));
        }
    }
    // Billing settle accepts zero through one day and refuses typos/overflow
    // before any endpoint calls; it is independent of request/event timeouts.
    #[test]
    fn billing_settle_boundaries() {
        for (millis, valid) in [(0, true), (1, true), (86_400_000, true), (86_400_001, false), (u64::MAX, false)] {
            assert_eq!(validate_billing_settle(millis).is_ok(), valid);
        }
    }
    // Deserializing partial options keeps the established defaults, rejects
    // zero/overflowing timer values, and permits bounded live-provider deadlines.
    #[test]
    fn timeout_options_defaults_and_boundaries() {
        let timeouts: Timeouts = serde_json::from_str(r#"{"startup_seconds":120,"transition_seconds":600}"#).unwrap();
        assert_eq!(timeouts.startup_seconds, 120);
        assert_eq!(timeouts.transition_seconds, 600);
        assert_eq!(timeouts.record_seconds, 20);
        assert_eq!(timeouts.request_seconds, 30);
        assert!(timeouts.validate().is_ok());
        for value in [0, 1, 86400, 86401, u64::MAX] {
            let timeouts = Timeouts { request_seconds: value, ..Default::default() };
            assert_eq!(timeouts.validate().is_ok(), (1..=86400).contains(&value));
        }
    }
    // Exhaust the interesting floating-point classes: infinities, NaN, negative,
    // both signed zeroes, smallest positive and largest finite representable values.
    // Hours are finite/nonnegative, CPUs finite/positive, credits finite (debt is legal).
    #[test]
    fn numeric_output_boundaries() {
        let period = Period::new("2026-01-01T00:00:00Z".parse().unwrap(), "2026-01-01T00:00:00Z".parse().unwrap()).unwrap();
        for value in [f64::NEG_INFINITY, -1., -0., 0., f64::MIN_POSITIVE, 1., f64::MAX, f64::INFINITY, f64::NAN] {
            let size = Size { cpus: 1., memory_bytes: 0, disk_bytes: None };
            let usage = Usage { measurements: None, period: period.clone(), environment_hours: vec![SizeUsage { size, hours: value }] };
            assert_eq!(valid_usage(&usage, &period).is_ok(), value.is_finite() && value >= 0.);
            let quota = Quota {
                machine_memory: None,
                resources: vec![],
                credits_remaining: Some(value),
                credit_unit: None,
                concurrency_in_use: None,
                concurrency_limit: None,
            };
            assert_eq!(valid_quota(&quota).is_ok(), value.is_finite());
            // Aggregated cost and resource quota figures must be finite and
            // nonnegative; unknown credit balances may still be negative.
            let aggregate = Usage {
                period: period.clone(),
                environment_hours: vec![],
                measurements: Some(UsageMeasurements {
                    scope: UsageScope::Provider,
                    resources: [(ResourceKind::Cpu, Quantity { amount: value, unit: "{vCPU}.s".into() })].into(),
                    cost: None,
                }),
            };
            assert_eq!(valid_usage(&aggregate, &period).is_ok(), value.is_finite() && value >= 0.0);
            let resources = Quota {
                resources: vec![ResourceQuota {
                    key: QuotaKey { region: None, class: None, resource: ResourceKind::Cpu },
                    unit: "{vCPU}".into(),
                    in_use: Some(value),
                    limit: Some(10.0),
                }],
                credits_remaining: None,
                ..quota
            };
            assert_eq!(valid_quota(&resources).is_ok(), value.is_finite() && value >= 0.0);
            assert_eq!(valid_size(&Size { cpus: value, memory_bytes: 0, disk_bytes: None }), value.is_finite() && value > 0.);
        }
        assert!(valid_usage(&Usage { measurements: None, period: period.clone(), environment_hours: vec![] }, &period).is_ok());
        let other = Period::new("2025-01-01T00:00:00Z".parse().unwrap(), "2026-01-01T00:00:00Z".parse().unwrap()).unwrap();
        assert!(valid_usage(&Usage { measurements: None, period: other, environment_hours: vec![] }, &period).is_err());
    }
}

mod host;
mod image_user;
use host::host_fixtures;
pub use host::{configuration_contract, error_contract, lifecycle_sequence, optional_contract, poll_contract, stream_contract};

mod resources;
pub use resources::ResourceOptions;
mod storage;
mod tools;
pub use tools::{ToolsEvidence, vessel_tools};
