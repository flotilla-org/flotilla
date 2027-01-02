//! Sail (Sailboxes) translator: each verb is Sail's own operation, and each
//! answer is what Sail said. Waiting, idempotence and ownership are
//! drydockd's, as the declared [`Semantics`] leave them (see `capabilities`).
//! Commands and files go through Sail's management API; drydock reaches the
//! agent's token-gated TCP listener through Sail's port tunnel.
//! API contract: https://docs.sailresearch.com/sailbox-openapi.json (version
//! 2026-10-04); conventions: https://docs.sailresearch.com/sailboxes-http-api.md.
//!
//! Sailboxes carry no labels. Each belongs to an app, and may hold one
//! `external_id` of the caller's, unique among an app's live Sailboxes. The
//! module creates every Sailbox in one app (`app`, by default
//! `drydock-<instance>`) with the label as its `external_id`: the label is read
//! back from it, and a second create of a label returns the first Sailbox. On
//! a shared account the app is the instance's mark: rows in it carry the owner
//! tag, and drydockd filters on it.
use crate::{
    kit::{
        self, GIB, LABEL_TAG, MIB, StateTable, Vendor,
        api::{Api, Auth, Body, EXPLANATION_CHARS, Failure, Text, cut, operation},
        egress::ipv6,
        guest::{Guest, GuestOutput},
        image::{check_prepare, check_prepared},
        image_user::{self, ImageUsers},
    },
    module::*,
};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::DateTime;
use drydock_protocol::*;
use drydock_transport::{
    tcp::{self, Token},
    websocket::{self, DialError, TlsDialer, WebSocketDialer, tungstenite::http::HeaderMap},
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, num::NonZeroU16, sync::Arc, time::Duration};

const SAIL: Vendor = Vendor("Sail");
/// Where drydockd starts the agent's TCP listener in a Sailbox.
const AGENT_PORT: u16 = 7811;
/// Sail ends a tunnel on a message over 1 MiB.
const TUNNEL_FRAME: usize = 1 << 20;
/// A list page: Sail takes at most 100.
const PAGE: usize = 100;
/// Root, in the `uid:gid` form Sail's exec and file `user` take ("0:0"
/// forces root; "root" is resolved through the guest's /etc/passwd).
const ROOT: &str = "0:0";
/// Sail's own API host, which every allowlist leaves reachable.
const API_HOST: &str = "sailbox-api.sailresearch.com";
/// The most entries an allowlist holds.
const ALLOWLIST_ENTRIES: usize = 128;
/// The most characters an `external_id` holds, and a name.
const EXTERNAL_ID_CHARS: usize = 256;
const NAME_CHARS: usize = 128;
/// A Sailbox has no labels, so its environment, which Sail's get and list
/// state, keeps the image's declared user. Every process in it sees it.
const IMAGE_USER_ENV: &str = "DRYDOCK_IMAGE_USER";
const ENV_VALUE_CHARS: usize = 4096;

/// Sail's statuses. `pausing` is a pause or a sleep in progress; `resuming`
/// is a wake, or Sail moving the Sailbox to another machine. Who stopped or
/// ended a Sailbox is read from `initiated_by` (see [`cause`]). `failed` could
/// not start or cannot come back, and holds until terminated.
const STATES: StateTable = &[
    ("creating", kit::starting()),
    ("running", Observation::Running),
    ("pausing", kit::stopping()),
    ("paused", Observation::Stopped { cause: None, kept: None }),
    ("sleeping", Observation::Stopped { cause: None, kept: None }),
    ("resuming", kit::starting()),
    ("terminating", Observation::Transitioning { phase: TransitionPhase::Destroying }),
    ("terminated", Observation::Gone { cause: None }),
    ("failed", Observation::Unknown { reason: UnknownReason::ProviderApiError }),
];

// Sail's wire types (see the API contract above), only the fields read. A
// create's answer is a Sailbox row without its sizes or policy.
#[derive(Deserialize)]
struct Sailbox {
    sailbox_id: Text,
    /// False only when a live Sailbox in the app already held the
    /// `external_id`: the create returned that one.
    created: Option<bool>,
    external_id: Option<String>,
    app_name: Option<String>,
    status: Text,
    reason: Option<String>,
    initiated_by: Option<String>,
    status_changed_at: Option<String>,
    architecture: Option<String>,
    vcpu_count: Option<u64>,
    memory_mib: Option<u64>,
    state_disk_size_gib: Option<u64>,
    error_message: Option<String>,
    egress_policy: Option<Policy>,
    /// The Sailbox's environment, on a get and a list.
    env: Option<BTreeMap<String, String>>,
}
#[derive(Deserialize)]
struct Policy {
    document: Value,
}
#[derive(Deserialize)]
struct Page {
    data: Vec<Sailbox>,
    has_more: bool,
}
#[derive(Deserialize)]
struct App {
    id: Text,
}
#[derive(Deserialize)]
struct Resumed {
    resume_state: Text,
    error_message: Option<String>,
}
/// One line of an exec's event stream.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    Stdout {
        data: String,
    },
    Stderr {
        data: String,
    },
    Exit {
        #[serde(default)]
        status: String,
        return_code: Option<i64>,
        #[serde(default)]
        timed_out: bool,
        #[serde(default)]
        stdout_truncated: bool,
        #[serde(default)]
        stderr_truncated: bool,
    },
    Error {
        #[serde(default)]
        error: String,
        #[serde(default)]
        error_code: String,
    },
    /// `started`, `heartbeat`, and what a PTY or the interactive shell sends.
    #[serde(other)]
    Other,
}
#[derive(Deserialize, Default)]
struct ErrorBody {
    error: Option<ErrorObject>,
}
#[derive(Deserialize)]
struct ErrorObject {
    message: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
}

pub struct SailModule {
    dialer: Arc<dyn WebSocketDialer>,
}
impl SailModule {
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
    /// Where Sail finds an app by name: its apps endpoints are on another host.
    apps_url: String,
    /// The app the instance's Sailboxes belong to; `drydock-<instance>` when unset.
    app: Option<String>,
    /// Leave Sail's automatic sleep on. A sleeping Sailbox is reported stopped,
    /// and wakes on a command or a tunnel.
    auto_sleep: bool,
    /// How often drydockd lists Sailboxes.
    poll_seconds: u64,
    /// How long one create may take: Sail answers once the Sailbox is up, which
    /// "can take a few minutes".
    create_seconds: u64,
    /// How long one command may run: Sail answers an exec once it ends.
    exec_seconds: u64,
    /// How long one file upload may take.
    upload_seconds: u64,
    /// Sail's image builder, which its SDKs call over gRPC.
    builder_url: String,
    /// How long prepare waits for Sail to build an image it has not built:
    /// queueing included.
    build_seconds: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            api_url: "https://sailbox-api.sailresearch.com/v1".into(),
            apps_url: "https://api.sailresearch.com/v1".into(),
            app: None,
            auto_sleep: false,
            poll_seconds: 30,
            create_seconds: 600,
            exec_seconds: 60,
            upload_seconds: 300,
            builder_url: "https://sailbox-imagebuilder-dispatcher.sailresearch.com".into(),
            build_seconds: 540,
        }
    }
}

#[async_trait]
impl Module for SailModule {
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn smallest_size(&self) -> Size {
        Size { cpus: 1.0, memory_bytes: MEMORY_GIB.0 * GIB, disk_bytes: Some(DISK_GIB.0 * GIB) }
    }
    async fn configure(&self, name: &str, config: &ProviderConfiguration, http: Arc<dyn Network>) -> Result<Arc<dyn Provider>> {
        let settings: Settings =
            serde_json::from_value(json!(config.settings)).map_err(|e| refused(format!("invalid Sail settings: {e}")))?;
        if [settings.poll_seconds, settings.create_seconds, settings.exec_seconds, settings.upload_seconds, settings.build_seconds]
            .contains(&0)
        {
            return Err(refused("Sail's poll, create, exec, upload and build settings must be positive"));
        }
        let app = settings.app.clone().unwrap_or_else(|| format!("drydock-{name}"));
        if app.trim().is_empty() {
            return Err(refused("Sail's app setting names an app: write app = \"…\", or leave it out"));
        }
        let api = Api::new(SAIL, &settings.api_url, Auth::Bearer, http.clone())?.classify(classify);
        let apps = Api::new(SAIL, &settings.apps_url, Auth::Bearer, http)?.classify(classify);
        let invalid = |e: tonic::transport::Error| refused(format!("invalid Sail builder_url: {e}"));
        let builder = tonic::transport::Endpoint::from_shared(settings.builder_url.clone())
            .map_err(invalid)?
            .tls_config(tonic::transport::ClientTlsConfig::new().with_native_roots())
            .map_err(invalid)?
            // Each call is bounded, so a hung one cannot outlast build_seconds
            // by more than this and the withdraw still runs.
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .connect_lazy();
        Ok(Arc::new(Sail {
            image_users: ImageUsers::new(api.network().clone()),
            name: name.to_owned(),
            ownership: config.ownership,
            app,
            settings,
            api,
            apps,
            builder,
            refusals: Refusals::default(),
            dialer: self.dialer.clone(),
        }))
    }
}

pub struct Sail {
    name: String,
    ownership: Ownership,
    /// The app every Sailbox this instance makes belongs to.
    app: String,
    settings: Settings,
    api: Api,
    apps: Api,
    image_users: ImageUsers,
    /// Sail's image builder, connected on first use.
    builder: tonic::transport::Channel,
    refusals: Refusals,
    dialer: Arc<dyn WebSocketDialer>,
}

/// Sail's errors carry a category beside the status:
/// https://docs.sailresearch.com/sailboxes-http-api.md#troubleshooting
fn classify(f: &Failure) -> ProtocolError {
    let error = serde_json::from_slice::<ErrorBody>(f.body).unwrap_or_default().error;
    let message = error.as_ref().and_then(|e| e.message.as_deref()).map_or_else(|| f.message(), |m| cut(m, EXPLANATION_CHARS));
    let explanation = match error.and_then(|e| e.kind) {
        Some(kind) => format!("{kind}: {message}"),
        None => message,
    };
    let reason = f.reason(&explanation);
    match f.status {
        // A create's conflict is the image: the module sends none of Sail's
        // other causes (a private Sailbox, a TCP port, an idempotency key, a
        // saved policy), and Sail boots only an image it has built.
        409 if f.operation.ends_with("/sailboxes") => ProtocolError::Refused {
            reason: format!("{reason} (Sail boots only an image it has built; preparing the image again builds it)"),
        },
        // The Sailbox cannot do this at all.
        501 => ProtocolError::Refused { reason },
        _ => f.standard(reason),
    }
}

/// The two architectures Sail builds and runs; a multi-arch image runs as
/// amd64 unless the create names one.
fn platforms() -> Vec<Platform> {
    vec![Platform::new("linux", "amd64"), Platform::new("linux", "arm64")]
}
/// Sail's word for a platform's architecture in an image block.
fn architecture(platform: &Platform) -> Result<&'static str> {
    match platform.architecture.as_str() {
        "amd64" => Ok("IMAGE_ARCHITECTURE_AMD64"),
        "arm64" => Ok("IMAGE_ARCHITECTURE_ARM64"),
        _ => Err(ProtocolError::ImageRefused {
            reason: "Sail runs only linux/amd64 and linux/arm64 Sailboxes".into(),
            refusal: ImageRefusal::UnsupportedPlatform { platform: platform.clone() },
        }),
    }
}

/// Sail takes limits, each rounded up to a power of two: whole vCPUs, and
/// memory and disk in GiB. A limit is not a reservation: Sail bills what the
/// Sailbox uses. https://docs.sailresearch.com/api-reference/lifecycle/create-a-sailbox.md
const CPUS: (u64, u64) = (1, 64);
const MEMORY_GIB: (u64, u64) = (16, 256);
const DISK_GIB: (u64, u64) = (8, 1024);

/// The size as Sail's create fields, when Sail takes it without rounding. A
/// size without disk leaves Sail's own default (256 GiB) in place.
fn limits(size: &Size) -> Result<Value> {
    let power = |n: u64, (lo, hi): (u64, u64)| (lo..=hi).contains(&n) && n.is_power_of_two();
    let gib = |bytes: u64| bytes.is_multiple_of(GIB).then_some(bytes / GIB);
    let cpus = (size.cpus.is_finite() && size.cpus.fract() == 0.0 && size.cpus >= 0.0).then_some(size.cpus as u64);
    let memory = gib(size.memory_bytes);
    let disk = size.disk_bytes.map(gib);
    match (cpus, memory, disk) {
        (Some(cpus), Some(memory), disk)
            if power(cpus, CPUS) && power(memory, MEMORY_GIB) && disk.is_none_or(|d| d.is_some_and(|d| power(d, DISK_GIB))) =>
        {
            let mut fields = json!({"vcpu_count": cpus, "memory_limit_gib": memory});
            if let Some(Some(disk)) = disk {
                fields["state_disk_limit_gib"] = json!(disk);
            }
            Ok(fields)
        }
        _ => Err(refused(format!(
            "Sail rounds each limit up to a power of two, so it takes only powers of two: {}..{} vCPUs, {}..{} GiB of memory, \
             and {}..{} GiB of disk or none (Sail's default)",
            CPUS.0, CPUS.1, MEMORY_GIB.0, MEMORY_GIB.1, DISK_GIB.0, DISK_GIB.1
        ))),
    }
}

/// The egress request as Sail's policy document; none for open egress. An
/// empty allowlist is Sail's no egress. Sail's entries name no port, and it
/// takes no IPv6: https://docs.sailresearch.com/reference/egress-policy.md#entries
fn policy(request: &EgressRequest) -> Result<Option<Value>> {
    let EgressRequest::DenyAll { direct } = request else { return Ok(None) };
    if direct.len() > ALLOWLIST_ENTRIES {
        return Err(refused(format!("a Sail allowlist holds at most {ALLOWLIST_ENTRIES} entries")));
    }
    let mut allowlist = Vec::new();
    for destination in direct {
        let entry = match destination {
            Destination::HostPort { .. } => {
                return Err(refused("Sail's egress entries name no port: an allowed destination is reachable on every port"));
            }
            Destination::Host { host } => host.as_str(),
            Destination::Cidr { cidr } => cidr.as_str(),
        };
        if ipv6(entry) {
            return Err(refused("Sail's egress takes no IPv6 entries: a Sailbox does not reach the internet over IPv6"));
        }
        allowlist.push(entry);
    }
    allowlist.sort_unstable();
    allowlist.dedup();
    Ok(Some(json!({"allowlist": allowlist})))
}
/// Whether the document Sail states a Sailbox runs under limits its egress:
/// no network, or an allowlist (empty is no egress).
fn limited(document: &Value) -> bool {
    document.get("no_network") == Some(&Value::Bool(true)) || document.get("allowlist").is_some_and(Value::is_array)
}

fn egress_model() -> EgressModel {
    const REFERENCE: &str = "https://docs.sailresearch.com/reference/egress-policy.md";
    use EgressShape::*;
    let api_host = HostAddress::try_from(API_HOST.to_owned()).expect("Sail's API host is a host name");
    EgressModel {
        shapes: vec![Open, DenyAll, AllowAddresses, AllowDomains],
        // Sail resolves an allowed name itself and closes a connection the
        // policy does not allow; the guest's /etc/hosts cannot redirect one.
        enforced: EnforcementSite::OutsideGuest,
        side_effects: vec![
            EgressSideEffect {
                shapes: vec![DenyAll, AllowAddresses, AllowDomains],
                opens: vec![Destination::Host { host: api_host }],
                note: "Sail's own API host stays reachable under every allowlist, the empty one included.".into(),
            },
            EgressSideEffect {
                shapes: vec![AllowDomains],
                opens: vec![],
                note: "A host name entry also allows connections that name no host to an address the Sailbox recently resolved \
                       it to, and other sites an allowed server serves, as a shared CDN does."
                    .into(),
            },
        ],
        mutable_while_running: true,
        sources: vec![
            format!("{REFERENCE}#entries"),
            format!("{REFERENCE}#what-an-entry-allows"),
            format!("{REFERENCE}#no-egress-and-no-network"),
            "https://docs.sailresearch.com/api-reference/egress-policies/set-a-sailboxs-egress-policy.md".into(),
        ],
    }
}

impl Sail {
    fn sailbox_url(&self, id: &str, rest: &[&str]) -> Result<reqwest::Url> {
        if id.is_empty() || id == "." || id == ".." {
            return Err(ProtocolError::not_found("not a Sail Sailbox id"));
        }
        self.api.url(&[&["sailboxes", id][..], rest].concat())
    }
    /// Sail's build of an image block, as its SDKs make it before a create
    /// (`Image.build`): submit, then poll the build until it is ready, every
    /// second, queued or running (see [`wait_to_check`]). Sail answers at
    /// once for an image it has built: builds are cached by content for the
    /// organization. A spec Sail has refused is not submitted again (see
    /// [`Refusals`]). A retryable failure is submitted again; a wait that runs
    /// out withdraws the submission, which cancels a build no one else awaits.
    /// An error while polling withdraws the submission too, and ends the
    /// prepare as that error; preparing again joins a build still running or
    /// finds it ready, since Sail keys builds by content.
    async fn build(&self, reference: String, architecture: &str, c: &Credentials) -> Result<()> {
        let key = c.token().ok_or_else(|| ProtocolError::CredentialRejected { reason: format!("{SAIL} API key not delivered") })?;
        let key = key.expose();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(self.settings.build_seconds);
        let spec =
            builder::ImageSpec { oci: Some(builder::OciImage { r#ref: reference }), architecture: builder::architecture(architecture) };
        self.refusals.check(&spec)?;
        // Sail's last word on the build.
        let late = |last: String| ProtocolError::Unavailable {
            reason: format!(
                "{SAIL} had not built the image within build_seconds ({}s); its last answer was {last}",
                self.settings.build_seconds
            ),
            retry_after: None,
            provider_error: None,
        };
        // Zero before the first submission; then the pause before submitting
        // a retryable failure again, doubled each time up to 30 s.
        let mut pause = Duration::ZERO;
        loop {
            if !pause.is_zero() {
                if tokio::time::Instant::now() + pause >= deadline {
                    return Err(late("a retryable failure".into()));
                }
                tokio::time::sleep(pause).await;
            }
            pause = (pause * 2).clamp(Duration::from_secs(1), Duration::from_secs(30));
            let left = deadline.saturating_duration_since(tokio::time::Instant::now()).as_secs_f64().max(1.0);
            let request = builder::BuildImageRequest { image: Some(spec.clone()), timeout_seconds: Some(left) };
            let submitted: builder::Build = builder::call(&self.builder, "BuildImage", key, request).await?;
            let mut build = submitted.clone();
            loop {
                match build.status {
                    builder::READY => return Ok(()),
                    // An ended build has nothing to withdraw; submit it again.
                    builder::FAILED if build.retryable => break,
                    builder::FAILED => return Err(self.refusals.keep(&spec, &build.error_message)),
                    _ => {}
                }
                // Leaving the wait withdraws the submission, as Sail's SDKs do;
                // sent once, since a repeat would count as a second one leaving.
                let withdraw = || async {
                    let request = builder::WithdrawRequest { build_id: submitted.build_id.clone(), submissions: 1 };
                    let sent = builder::call::<_, builder::Withdrawn>(&self.builder, "WithdrawImageBuild", key, request);
                    let _ = tokio::time::timeout(Duration::from_secs(5), sent).await;
                };
                if !wait_to_check(deadline).await {
                    withdraw().await;
                    return Err(late(builder::status(build.status)));
                }
                let status = builder::StatusRequest { image_id: build.image_id.clone(), build_id: submitted.build_id.clone() };
                build = match builder::call(&self.builder, "GetImageBuildStatus", key, status).await {
                    Ok(build) => build,
                    Err(error) => {
                        withdraw().await;
                        return Err(error);
                    }
                };
            }
        }
    }
    /// A lifecycle call that answers once Sail has recorded the change.
    fn change_url(&self, id: &str, change: &str) -> Result<reqwest::Url> {
        let mut url = self.sailbox_url(id, &[change])?;
        url.query_pairs_mut().append_pair("wait", "false");
        Ok(url)
    }
    /// A row as Sail gives it. The label is the row's `external_id`; the owner
    /// tag goes on, on a shared account, for a row in the instance's app.
    fn environment(&self, v: Sailbox) -> Result<Environment> {
        let mut state = kit::observe(STATES, &v.status);
        cause(&mut state, v.reason.as_deref(), v.initiated_by.as_deref());
        let ours = self.ownership == Ownership::SharedAccount && v.app_name.as_deref() == Some(self.app.as_str());
        let tags = ours.then(|| {
            let label = v.external_id.iter().map(|label| (LABEL_TAG.to_owned(), label.clone()));
            [(OWNER_TAG.to_owned(), self.name.clone())].into_iter().chain(label).collect()
        });
        let document = v.egress_policy.map(|p| p.document);
        Ok(Environment {
            resources: None,
            id: v.sailbox_id.into(),
            label: v.external_id,
            // The external_id is all a Sailbox keeps of drydock's.
            caller: None,
            provider: self.name.clone(),
            state,
            granted_size: kit::granted(SAIL, v.vcpu_count, v.memory_mib, MIB, v.state_disk_size_gib, GIB)?,
            // Sail's row states the policy the Sailbox runs under.
            egress: if document.as_ref().is_some_and(limited) { Enforcement::Enforced } else { Enforcement::Advisory },
            platform: v.architecture.filter(|a| ["amd64", "arm64"].contains(&a.as_str())).map(|a| Platform::new("linux", a)),
            egress_measured: false,
            egress_policy: document.map(|d| kit::digest(&d.to_string())),
            timestamp: v
                .status_changed_at
                .and_then(|t| DateTime::parse_from_rfc3339(&t).ok())
                .map(|t| t.with_timezone(&chrono::Utc).into()),
            vendor: Some(VendorState { state: v.status.into(), reason: v.error_message.or(v.reason), tags }),
            mounts: None,
            image_user: v.env.as_ref().and_then(|env| image_user::untag(env.get(IMAGE_USER_ENV)?)),
            devices: vec![],
            disk: None,
        })
    }
}

/// Who stopped or ended a Sailbox, as Sail's `initiated_by` and `reason` say:
/// `user` is a call or a schedule of the key's organization, `system` is Sail
/// on its own (automatic sleep, a pause when credits run out, maintenance).
fn cause(state: &mut Observation, reason: Option<&str>, initiated_by: Option<&str>) {
    match state {
        Observation::Stopped { cause, .. } => {
            *cause = match initiated_by {
                Some("user") => Some(StopCause::SuspendedByRequest),
                Some("system") => Some(StopCause::PausedByProvider),
                _ => None,
            }
        }
        Observation::Gone { cause } => {
            *cause = match (reason, initiated_by) {
                (Some("lifetime_expired"), _) => Some(GoneCause::LifetimeCapReached),
                (_, Some("user")) => Some(GoneCause::DestroyedByRequest),
                (_, Some("system")) => Some(GoneCause::DestroyedAtProvider),
                _ => None,
            }
        }
        _ => {}
    }
}

/// A reference as Sail's HTTP API takes it, registry and all. Sail expands a
/// short one as its SDKs do (`docker_normalized_ref` in sail-rs 0.24.0), the
/// way `docker pull` does: Docker Hub is `docker.io`, its legacy
/// `index.docker.io` folds into it, and a name with no namespace is under
/// `library`. Spelt the same, a create's image block and the SDK's build of
/// that image are the same image.
fn oci_ref(reference: &str) -> String {
    let reference = reference.trim();
    let (first, rest) = match reference.split_once('/') {
        Some((first, rest)) => (first, Some(rest)),
        None => (reference, None),
    };
    // Repository components are lowercase only, so a first segment with an
    // uppercase letter can only be a registry host; the SDK reads it so too.
    let host = first.contains(['.', ':']) || first == "localhost" || first.chars().any(|c| c.is_ascii_uppercase());
    let (registry, repository) = match rest {
        Some(rest) if host => (first, rest),
        _ => ("docker.io", reference),
    };
    let registry = if registry == "index.docker.io" { "docker.io" } else { registry };
    if registry == "docker.io" && !repository.contains('/') {
        format!("{registry}/library/{repository}")
    } else {
        format!("{registry}/{repository}")
    }
}

/// The label as Sail's `external_id`: at most 256 printable characters.
fn external_id(label: &str) -> Result<&str> {
    if label.chars().count() <= EXTERNAL_ID_CHARS && label.chars().all(|c| !c.is_control()) {
        return Ok(label);
    }
    Err(refused(format!("Sail keeps a label as a Sailbox's external_id, which holds at most {EXTERNAL_ID_CHARS} printable characters")))
}

#[async_trait]
impl Provider for Sail {
    fn capabilities(&self) -> Capabilities {
        let remote = kit::remote_sandbox(egress_model());
        Capabilities {
            suspend_resume: true,
            // Pause saves memory and comes back with processes intact, though
            // Sail says any Sailbox "can come back cold".
            suspend_preserves_memory: Some(true),
            bootstrap: BootstrapRoute::Upload,
            agent_tcp_port: NonZeroU16::new(AGENT_PORT),
            // A create with a label a live Sailbox in the app holds returns it.
            exclusive_label: true,
            platforms: platforms(),
            // Sail pulls a registry image by digest when prepare has it built
            // (see `build`), and boots it. A private image's login goes with
            // that build, and drydock sends none.
            image_routes: vec![ImageRoute::RegistryPull {
                auth: RegistryAuthKind::Anonymous,
                registration: CredentialRegistration::NotRequired,
                digest_references: true,
                tools_layer: ToolsLayer::Upload,
            }],
            // Pause, resume and terminate are sent to answer at once, and a
            // create of a held label returns the Sailbox as it is; a pause of
            // a paused Sailbox is Sail's to answer; list and terminate reach
            // the whole organization; and Sail resumes by id alone.
            semantics: Semantics { token_is_id: true, ..Semantics::default() },
            ..remote
        }
    }
    fn time_limits(&self) -> Vec<TimeLimit> {
        vec![
            TimeLimit::new(Operation::Prepare, self.settings.build_seconds),
            TimeLimit::new(Operation::Provision, self.settings.create_seconds),
            TimeLimit::new(Operation::Files, self.settings.upload_seconds),
        ]
    }
    fn ways_in(&self) -> Vec<WayIn> {
        vec![WayIn::Poll { interval_ms: self.settings.poll_seconds.saturating_mul(1000) }]
    }
    fn operations(&self) -> Operations<'_> {
        Operations { exec: Some(self), files: Some(self), suspend_resume: Some(self), ..Operations::default() }
    }
    /// Sail builds the image, as its SDKs have it build one ahead of a
    /// create: a create boots only an image Sail has built. The build stays on
    /// the account (Sail has no call that deletes one), and a later prepare of
    /// the image finds it built.
    async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
        let requested = prepare_platform(&r)?;
        let platform = platforms().into_iter().find(|p| *p == requested).unwrap_or_else(|| platforms().remove(0));
        let (_, platform) = check_prepare(SAIL, &r, &[ImageRouteKind::RegistryPull], &platform)?;
        if r.image_pull.is_some() {
            return Err(refused("Sail takes a private image's login with each build, and drydock sends it none"));
        }
        self.build(oci_ref(&r.image_digest), architecture(&platform)?, c).await?;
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
    /// The instance's app, found or made, then one create in it, the label as
    /// the `external_id`. Sail answers once the Sailbox is up, or with the
    /// live Sailbox already holding the label, as it is.
    async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        check_prepared(SAIL, &self.name, &r.prepared, &r.prepared.image_digest)?;
        let limits = limits(&r.size)?;
        let egress = policy(&r.egress)?;
        kit::unrecorded(SAIL, &r)?;
        let label = external_id(&r.label)?;
        let find = Body::json(&json!({"name": self.app, "mint_if_missing": true}))?;
        let app: App = self.apps.call(Method::POST, self.apps.url(&["apps", "find"])?, find, c).await?;
        let mut body = json!({
            "name": label.chars().take(NAME_CHARS).collect::<String>(),
            "app_id": &*app.id,
            "external_id": label,
            "image": {"oci": {"ref": oci_ref(&r.prepared.image_digest)}, "architecture": architecture(&r.prepared.platform)?},
            "auto_sleep": {"automatic": self.settings.auto_sleep},
        });
        body.as_object_mut().expect("an object").extend(limits.as_object().expect("an object").clone());
        let image_user = r.prepared.image_user.clone();
        if let Some(user) = image_user::tag(image_user.as_deref(), ENV_VALUE_CHARS) {
            body["env"] = json!({IMAGE_USER_ENV: user});
        }
        if let Some(egress) = egress {
            body["egress_policy"] = egress;
        }
        let deadline = Duration::from_secs(self.settings.create_seconds);
        let url = self.api.url(&["sailboxes"])?;
        let row: Sailbox =
            self.api.call_within(Method::POST, url, Body::json(&body)?, c, deadline).await.map_err(ProvisionFailure::creating)?;
        if row.created == Some(false) {
            // The Sailbox that holds the label, as Sail answers its create: a
            // row without its sizes, platform or policy. Its own row has them.
            let row = self.inspect(&row.sailbox_id, c).await.map_err(|error| ProvisionFailure {
                error,
                left: Left::Made { provider: self.name.clone(), id: row.sailbox_id.to_string() },
            })?;
            return Ok(Provisioned::new(false, row));
        }
        // The answer names neither the app nor the label: they are what was asked.
        let row = Sailbox { app_name: Some(self.app.clone()), external_id: Some(label.to_owned()), ..row };
        Ok(Provisioned::new(true, Environment { image_user, ..self.environment(row)? }))
    }
    /// Every Sailbox in the organization that is not yet terminated, every
    /// page: drydockd applies ownership to the tags.
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        let mut rows = Vec::new();
        for page in 0..kit::api::MAX_PAGES {
            let mut url = self.api.url(&["sailboxes"])?;
            url.query_pairs_mut()
                .append_pair("limit", &PAGE.to_string())
                .append_pair("offset", &(page * PAGE).to_string())
                .append_pair("exclude_status", "terminated");
            let page: Page = self.api.get(url, c).await?;
            let more = page.has_more && !page.data.is_empty();
            for row in page.data {
                rows.push(self.environment(row)?);
            }
            if !more {
                return Ok(rows);
            }
        }
        Err(SAIL.bad_response())
    }
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        self.environment(self.api.get(self.sailbox_url(id, &[])?, c).await?)
    }
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        self.api.call::<Value>(Method::POST, self.change_url(id, "terminate")?, Body::None, c).await.map(drop)
    }
    async fn reach(&self, id: &str, _: &Credentials) -> Result<Reach> {
        Ok(Reach::relay(&self.name, id))
    }
    /// Sail's tunnel to the agent's TCP listener. Sail wakes a sleeping
    /// Sailbox for it, and answers a paused one 409.
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
        let mut url = self.sailbox_url(id, &["tunnel"])?;
        url.query_pairs_mut().append_pair("port", &AGENT_PORT.to_string());
        url.set_scheme("wss").map_err(|_| SAIL.bad_response())?;
        let token = Token::parse(self.agent_token(id, c).await?.expose()).map_err(|_| SAIL.bad_response())?;
        let headers = HeaderMap::from_iter([(http::header::AUTHORIZATION, self.api.key(c)?)]);
        let socket = self.dialer.dial(url.as_str(), headers).await.map_err(|error| match error {
            DialError::Refused { status, body } => {
                classify(&Failure { vendor: SAIL, operation: "tunnel", status, body: body.as_bytes(), retry_after: None })
            }
            DialError::Io(error) => ProtocolError::Unavailable {
                reason: "Sail tunnel transport failed".into(),
                retry_after: None,
                provider_error: Some(error.to_string()),
            },
        })?;
        let connected = tcp::connect(websocket::stream(socket, TUNNEL_FRAME), &token).await;
        connected.map(|stream| Box::new(stream) as ByteStream).map_err(|error| ProtocolError::Unavailable {
            reason: "the agent's TCP listener did not accept the tunnel".into(),
            retry_after: None,
            provider_error: Some(error.to_string()),
        })
    }
}

/// Pause and resume. Pause holds until resumed (a sleep would wake on any
/// command or tunnel), and Sail resumes by id alone, so the token is the id.
#[async_trait]
impl SuspendResume for Sail {
    async fn suspend(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        self.api.call::<Value>(Method::POST, self.change_url(id, "pause")?, Body::None, c).await?;
        Ok(ResumeToken { token: Secret::new(id) })
    }
    /// Sail answers 200 whether or not the Sailbox can come back.
    async fn resume(&self, id: &str, _: ResumeToken, c: &Credentials) -> Result<()> {
        let resumed: Resumed = self.api.call(Method::POST, self.change_url(id, "resume")?, Body::None, c).await?;
        match &*resumed.resume_state {
            "terminal_unavailable" => Err(ProtocolError::Refused {
                reason: format!(
                    "Sail cannot resume Sailbox {id}: {}",
                    resumed.error_message.as_deref().map_or("it states no reason".into(), |m| cut(m, EXPLANATION_CHARS))
                ),
            }),
            _ => Ok(()),
        }
    }
}

impl Sail {
    /// One exec to its end: Sail streams newline-delimited events and ends
    /// with the exit.
    async fn command(&self, id: &str, argv: &[String], env: BTreeMap<&str, String>, user: &str, c: &Credentials) -> Result<GuestOutput> {
        let mut body = json!({"command": argv, "user": user, "timeout": self.settings.exec_seconds});
        if !env.is_empty() {
            body["env"] = json!(env);
        }
        let url = self.sailbox_url(id, &["exec"])?;
        let operation = operation(&Method::POST, &url);
        // The command's own timeout is Sail's; the request outlives it to hear the exit.
        let deadline = Duration::from_secs(self.settings.exec_seconds.saturating_add(30));
        let response = self.api.send_within(Method::POST, url, Body::json(&body)?, c, true, &[], Some(deadline)).await?;
        if !response.status().is_success() {
            return Err(self.api.failure(&operation, &response));
        }
        let mut output = GuestOutput::default();
        for line in response.body().split(|b| *b == b'\n').filter(|l| !l.trim_ascii().is_empty()) {
            let decode = |data: &str| STANDARD.decode(data).map_err(|_| SAIL.incomplete(&operation));
            match serde_json::from_slice::<Event>(line).map_err(|_| SAIL.incomplete(&operation))? {
                Event::Stdout { data } => output.chunks.push((false, decode(&data)?)),
                Event::Stderr { data } => output.chunks.push((true, decode(&data)?)),
                Event::Exit { status, return_code, timed_out, stdout_truncated, stderr_truncated } => {
                    output.timed_out = timed_out || status == "timed_out";
                    output.exit = return_code.map(|c| i32::try_from(c).unwrap_or(-1));
                    if stdout_truncated || stderr_truncated {
                        output.note = Some("Sail kept only part of the command's output".into());
                    }
                    return Ok(output);
                }
                Event::Error { error, error_code } => {
                    let reason = format!("Sail exec failed: {error_code}: {}", cut(&error, EXPLANATION_CHARS));
                    return Err(match error_code.as_str() {
                        "permission_denied" | "invalid_argument" | "failed_precondition" => ProtocolError::Refused { reason },
                        "not_found" => ProtocolError::not_found(reason),
                        _ => ProtocolError::unavailable(reason, None),
                    });
                }
                Event::Other => {}
            }
        }
        output.note = Some("Sail's exec stream ended before the command's exit".into());
        Ok(output)
    }
}

/// Sail's exec takes an argv, and a user in `uid:gid` form; the guest's
/// commands run as root.
#[async_trait]
impl Guest for Sail {
    fn vendor(&self) -> Vendor {
        SAIL
    }
    async fn run(&self, id: &str, script: &str, env: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        self.run_argv(id, &["sh".into(), "-c".into(), script.into()], env, c).await
    }
    async fn run_argv(&self, id: &str, argv: &[String], env: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        self.command(id, argv, env, ROOT, c).await
    }
}
/// A user's command, as the user it names or as root.
#[async_trait]
impl Exec for Sail {
    async fn exec(&self, id: &str, r: ExecRequest, c: &Credentials) -> Result<ByteStream> {
        let user = r.user.map_or_else(|| ROOT.to_owned(), String::from);
        Ok(self.command(id, &r.command, BTreeMap::new(), &user, c).await?.success(SAIL)?.into_stream())
    }
}

/// One write, as root; Sail makes the parents.
#[async_trait]
impl GuestFiles for Sail {
    async fn put(&self, id: &str, file: GuestFile, bytes: Bytes, c: &Credentials) -> Result<()> {
        let mut url = self.sailbox_url(id, &["files"])?;
        url.query_pairs_mut()
            .append_pair("path", &file.path)
            // Decimal permission bits: 0o755 goes as 493.
            .append_pair("mode", &file.mode.to_string())
            .append_pair("create_parents", "true")
            .append_pair("user", ROOT);
        let deadline = Duration::from_secs(self.settings.upload_seconds);
        let content = Body::Bytes(bytes, "application/octet-stream");
        self.api.call_within::<Value>(Method::PUT, url, content, c, deadline).await.map(drop)
    }
}

/// How often prepare asks Sail about a build: queued or running, since Sail
/// can take a build off its queue and refuse it within a second or two. Sail's
/// builder offers no call that waits on a build or streams its progress.
const CHECK: Duration = Duration::from_secs(1);

/// Pauses for [`CHECK`] before prepare asks about a build again, and answers
/// true; answers false at once when the pause would reach the deadline.
async fn wait_to_check(deadline: tokio::time::Instant) -> bool {
    if tokio::time::Instant::now() + CHECK >= deadline {
        return false;
    }
    tokio::time::sleep(CHECK).await;
    true
}

/// How long a kept refusal stands: after it, a prepare of the spec submits it
/// again, so a spec Sail has since learnt to build is not refused until
/// drydockd restarts. Each spec costs at most one failed build an hour.
const REFUSAL_LIFETIME: Duration = Duration::from_secs(3600);

/// The image specs Sail has refused to build, with its reasons, each for
/// [`REFUSAL_LIFETIME`]. Each submission of a spec Sail refuses leaves one
/// more failed build on the account, which Sail cannot delete, and Sail has no
/// call that finds a spec's build without submitting it; so a later prepare of
/// a refused spec gets the kept refusal and submits nothing. A retryable
/// failure is not a refusal. Configuring the instance again starts with none.
/// Two prepares of a spec at once both submit it, as neither has Sail's answer
/// yet: Sail joins a submission to a build in flight, so they mostly leave one
/// failed build, and at worst two.
#[derive(Default)]
struct Refusals(std::sync::Mutex<BTreeMap<(String, i32), (String, tokio::time::Instant)>>);
impl Refusals {
    fn key(spec: &builder::ImageSpec) -> (String, i32) {
        (spec.oci.as_ref().map(|o| o.r#ref.clone()).unwrap_or_default(), spec.architecture)
    }
    fn refusal(message: &str) -> ProtocolError {
        refused(format!("{SAIL} could not build the image: {message}"))
    }
    /// The kept refusal of the spec, if Sail has refused it.
    fn check(&self, spec: &builder::ImageSpec) -> Result<()> {
        match self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&Self::key(spec)) {
            Some((message, kept)) if kept.elapsed() < REFUSAL_LIFETIME => Err(Self::refusal(message)),
            _ => Ok(()),
        }
    }
    /// Keeps Sail's refusal of the spec, drops refusals that no longer
    /// stand, and answers it.
    fn keep(&self, spec: &builder::ImageSpec, message: &str) -> ProtocolError {
        let message = if message.is_empty() { "the build failed".to_owned() } else { cut(message, EXPLANATION_CHARS) };
        let refusal = Self::refusal(&message);
        let mut kept = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        kept.retain(|_, (_, at)| at.elapsed() < REFUSAL_LIFETIME);
        kept.insert(Self::key(spec), (message, tokio::time::Instant::now()));
        refusal
    }
}

/// Sail's image builder, which its SDKs and CLI call: gRPC on its own host,
/// under the same key. Sail's HTTP API has no build call. The messages are
/// the parts of Sail's published proto the module sends and reads, with
/// Sail's field numbers: sail-rs 0.24.0 (Apache-2.0),
/// `proto/imagebuilder/v1/imagebuilder.proto` and `proto/image/v1/image.proto`.
mod builder {
    use super::{EXPLANATION_CHARS, SAIL, cut, refused};
    use drydock_protocol::ProtocolError;
    use tonic::{Code, Status, codegen::http::uri::PathAndQuery, metadata::MetadataValue, transport::Channel};

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct OciImage {
        #[prost(string, tag = "1")]
        pub r#ref: String,
    }
    /// `image.v1.ImageSpec`: an OCI source (one arm of the `source` oneof) and
    /// an architecture, the same block a create sends.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ImageSpec {
        #[prost(message, optional, tag = "8")]
        pub oci: Option<OciImage>,
        #[prost(int32, tag = "4")]
        pub architecture: i32,
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct BuildImageRequest {
        #[prost(message, optional, tag = "1")]
        pub image: Option<ImageSpec>,
        /// How long the build may run once it starts; queueing does not count.
        #[prost(double, optional, tag = "4")]
        pub timeout_seconds: Option<f64>,
    }
    /// `BuildImageResponse` and `GetImageBuildStatusResponse` share these fields.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Build {
        #[prost(string, tag = "1")]
        pub image_id: String,
        #[prost(int32, tag = "2")]
        pub status: i32,
        #[prost(string, tag = "3")]
        pub error_message: String,
        #[prost(bool, tag = "5")]
        pub retryable: bool,
        /// Set by `BuildImage` only.
        #[prost(string, tag = "9")]
        pub build_id: String,
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct StatusRequest {
        #[prost(string, tag = "1")]
        pub image_id: String,
        #[prost(string, tag = "2")]
        pub build_id: String,
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct WithdrawRequest {
        #[prost(string, tag = "1")]
        pub build_id: String,
        #[prost(uint32, tag = "2")]
        pub submissions: u32,
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Withdrawn {}

    /// `image.v1.ImageBuildStatus`.
    pub const QUEUED: i32 = 1;
    pub const READY: i32 = 3;
    pub const FAILED: i32 = 4;
    /// A status as Sail's proto names it.
    pub fn status(status: i32) -> String {
        match status {
            QUEUED => "queued".into(),
            2 => "building".into(),
            READY => "ready".into(),
            FAILED => "failed".into(),
            other => format!("status {other}, which Sail's proto does not name"),
        }
    }
    /// `image.v1.ImageArchitecture`.
    pub fn architecture(name: &str) -> i32 {
        match name {
            "IMAGE_ARCHITECTURE_AMD64" => 1,
            "IMAGE_ARCHITECTURE_ARM64" => 2,
            _ => 0,
        }
    }

    const SERVICE: &str = "/imagebuilder.v1.ImageBuilderService/";

    /// One unary call, authorized with the key.
    pub async fn call<Q, A>(channel: &Channel, method: &'static str, key: &str, message: Q) -> Result<A, ProtocolError>
    where
        Q: prost::Message + Send + Sync + 'static,
        A: prost::Message + Default + Send + Sync + 'static,
    {
        let operation = format!("imagebuilder {method}");
        let bearer: MetadataValue<_> =
            format!("Bearer {key}").parse().map_err(|_| refused("the Sail API key is not a valid gRPC header value"))?;
        let mut request = tonic::Request::new(message);
        request.metadata_mut().insert("authorization", bearer);
        let mut grpc = tonic::client::Grpc::new(channel.clone());
        grpc.ready().await.map_err(|e| ProtocolError::Unavailable {
            reason: format!("{SAIL} {operation} transport failed"),
            retry_after: None,
            provider_error: Some(e.to_string()),
        })?;
        let path = PathAndQuery::try_from(format!("{SERVICE}{method}")).expect("a static path");
        let codec = tonic_prost::ProstCodec::<Q, A>::default();
        match grpc.unary(request, path, codec).await {
            Ok(answer) => Ok(answer.into_inner()),
            Err(status) => Err(failure(&operation, &status)),
        }
    }

    /// A gRPC status by drydock's table, as HTTP statuses are read.
    pub fn failure(operation: &str, status: &Status) -> ProtocolError {
        let reason = format!("{SAIL} {operation} gRPC {:?}: {}", status.code(), cut(status.message(), EXPLANATION_CHARS));
        match status.code() {
            Code::Unauthenticated => ProtocolError::CredentialRejected { reason },
            Code::PermissionDenied => refused(format!("permission denied; {reason}")),
            Code::NotFound => ProtocolError::not_found(reason),
            Code::ResourceExhausted => ProtocolError::RateLimited { reason, retry_after: None },
            Code::InvalidArgument | Code::FailedPrecondition | Code::OutOfRange | Code::AlreadyExists | Code::Unimplemented => {
                refused(reason)
            }
            _ => ProtocolError::Unavailable { reason, retry_after: None, provider_error: None },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(cpus: f64, memory_gib: u64, disk_gib: Option<u64>) -> Size {
        Size { cpus, memory_bytes: memory_gib * GIB, disk_bytes: disk_gib.map(|d| d * GIB) }
    }

    // Sail rounds limits up to powers of two, so only sizes it takes as they
    // are pass; no disk leaves Sail's default.
    #[test]
    fn sizes_are_sails_powers_of_two() {
        assert_eq!(limits(&size(4.0, 16, None)).unwrap(), json!({"vcpu_count": 4, "memory_limit_gib": 16}));
        assert_eq!(limits(&size(1.0, 256, Some(1024))).unwrap()["state_disk_limit_gib"], json!(1024));
        for bad in [
            size(3.0, 16, None),
            size(4.0, 8, None),
            size(4.0, 24, None),
            size(128.0, 16, None),
            size(0.5, 16, None),
            size(4.0, 16, Some(4)),
            size(4.0, 16, Some(100)),
            Size { cpus: 4.0, memory_bytes: 16 * GIB + 1, disk_bytes: None },
        ] {
            assert!(limits(&bad).is_err(), "{bad:?}");
        }
    }

    // Deny-all is an allowlist; Sail cannot express ports or IPv6, so those
    // are refused rather than widened.
    #[test]
    fn egress_requests() {
        let host = |h: &str| Destination::Host { host: HostAddress::try_from(h.to_owned()).unwrap() };
        assert_eq!(policy(&EgressRequest::Open).unwrap(), None);
        assert_eq!(policy(&EgressRequest::DenyAll { direct: vec![] }).unwrap(), Some(json!({"allowlist": []})));
        let direct = vec![host("pypi.org"), host("github.com")];
        assert_eq!(policy(&EgressRequest::DenyAll { direct }).unwrap(), Some(json!({"allowlist": ["github.com", "pypi.org"]})));
        let port = Destination::HostPort { host: HostAddress::try_from("github.com".to_owned()).unwrap(), port: Port::new(443).unwrap() };
        assert!(policy(&EgressRequest::DenyAll { direct: vec![port] }).is_err());
        let v6 = Destination::Cidr { cidr: Cidr::try_from("2001:db8::/32".to_owned()).unwrap() };
        assert!(policy(&EgressRequest::DenyAll { direct: vec![v6] }).is_err());
        assert!(limited(&json!({"allowlist": []})) && limited(&json!({"no_network": true})));
        assert!(!limited(&json!({})) && !limited(&json!({"blocked": ["x.com"]})));
    }

    // References reach Sail spelt as its SDKs spell them before a build.
    #[test]
    fn references_are_qualified_as_sails_sdks_qualify_them() {
        let digest = format!("sha256:{}", "e".repeat(64));
        for (given, sent) in [
            (format!("debian@{digest}"), format!("docker.io/library/debian@{digest}")),
            (format!("acme/tool@{digest}"), format!("docker.io/acme/tool@{digest}")),
            (format!("index.docker.io/library/debian@{digest}"), format!("docker.io/library/debian@{digest}")),
            (format!("public.ecr.aws/docker/library/debian@{digest}"), format!("public.ecr.aws/docker/library/debian@{digest}")),
            (format!("localhost:5000/tool@{digest}"), format!("localhost:5000/tool@{digest}")),
            (format!("debian:12@{digest}"), format!("docker.io/library/debian:12@{digest}")),
            (format!("host:5000/a/b@{digest}"), format!("host:5000/a/b@{digest}")),
            ("debian:12".to_owned(), "docker.io/library/debian:12".to_owned()),
            (format!("Registry/tool@{digest}"), format!("Registry/tool@{digest}")),
        ] {
            assert_eq!(oci_ref(&given), sent);
        }
    }

    // Sail's error object and statuses read as drydock's errors: a create's
    // 409 is the unbuilt image.
    #[test]
    fn sails_errors() {
        let body = br#"{"error":{"message":"image sha256:1 has not been built","type":"conflict_error"}}"#;
        let failure = |operation, status| Failure { vendor: SAIL, operation, status, body, retry_after: None };
        match classify(&failure("POST /v1/sailboxes", 409)) {
            ProtocolError::Refused { reason } => {
                assert!(reason.contains("HTTP 409: conflict_error: image sha256:1 has not been built"), "{reason}");
                assert!(reason.contains("Sail boots only an image it has built"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
        match classify(&failure("POST /v1/sailboxes/sb_1/exec", 409)) {
            ProtocolError::Refused { reason } => assert!(!reason.contains("Sail boots"), "{reason}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(classify(&failure("GET /v1/sailboxes/sb_1", 501)), ProtocolError::Refused { .. }));
        let grpc = |code| builder::failure("imagebuilder BuildImage", &tonic::Status::new(code, "no"));
        assert!(matches!(grpc(tonic::Code::Unauthenticated), ProtocolError::CredentialRejected { .. }));
        assert!(matches!(grpc(tonic::Code::InvalidArgument), ProtocolError::Refused { .. }));
        assert!(matches!(grpc(tonic::Code::ResourceExhausted), ProtocolError::RateLimited { .. }));
        assert!(matches!(grpc(tonic::Code::Unavailable), ProtocolError::Unavailable { .. }));
    }

    // Who stopped or ended a Sailbox, as Sail's initiated_by and reason say.
    #[test]
    fn causes() {
        let stopped = |by| {
            let mut state = kit::observe(STATES, "paused");
            cause(&mut state, None, by);
            state
        };
        assert_eq!(stopped(Some("user")), Observation::Stopped { cause: Some(StopCause::SuspendedByRequest), kept: None });
        assert_eq!(stopped(Some("system")), Observation::Stopped { cause: Some(StopCause::PausedByProvider), kept: None });
        let gone = |reason, by| {
            let mut state = kit::observe(STATES, "terminated");
            cause(&mut state, reason, by);
            state
        };
        assert_eq!(gone(Some("lifetime_expired"), Some("system")), Observation::Gone { cause: Some(GoneCause::LifetimeCapReached) });
        assert_eq!(gone(None, Some("user")), Observation::Gone { cause: Some(GoneCause::DestroyedByRequest) });
        assert_eq!(gone(None, Some("system")), Observation::Gone { cause: Some(GoneCause::DestroyedAtProvider) });
    }

    // A queued build is checked as often as a running one: every second, up
    // to the deadline.
    #[tokio::test(start_paused = true)]
    async fn builds_are_checked_every_second() {
        let start = tokio::time::Instant::now();
        let deadline = start + Duration::from_millis(2500);
        assert!(wait_to_check(deadline).await);
        assert_eq!(start.elapsed(), Duration::from_secs(1));
        assert!(wait_to_check(deadline).await);
        assert_eq!(start.elapsed(), Duration::from_secs(2));
        assert!(!wait_to_check(deadline).await);
        assert_eq!(start.elapsed(), Duration::from_secs(2));
    }

    // A spec Sail refused is refused again from the kept answer, so prepare
    // submits nothing, for an hour; the same reference for another
    // architecture is not.
    #[tokio::test(start_paused = true)]
    async fn refusals_are_kept_per_spec() {
        let spec = |architecture| builder::ImageSpec {
            oci: Some(builder::OciImage { r#ref: "docker.io/library/busybox@sha256:00".into() }),
            architecture: builder::architecture(architecture),
        };
        let amd64 = spec("IMAGE_ARCHITECTURE_AMD64");
        let refusals = Refusals::default();
        assert!(refusals.check(&amd64).is_ok());
        let first = refusals.keep(&amd64, "unsupported base image: missing /etc/os-release");
        let again = refusals.check(&amd64).unwrap_err();
        assert!(matches!(&again, ProtocolError::Refused { .. }));
        assert_eq!(again.to_string(), first.to_string());
        assert!(again.to_string().contains("missing /etc/os-release"));
        assert!(refusals.check(&spec("IMAGE_ARCHITECTURE_ARM64")).is_ok());
        tokio::time::advance(REFUSAL_LIFETIME - Duration::from_secs(1)).await;
        assert!(refusals.check(&amd64).is_err());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(refusals.check(&amd64).is_ok());
    }

    // A label Sail's external_id cannot hold is refused, never cut.
    #[test]
    fn labels_are_external_ids() {
        assert_eq!(external_id("crew/vessel 1").unwrap(), "crew/vessel 1");
        assert!(external_id(&"x".repeat(EXTERNAL_ID_CHARS + 1)).is_err());
        assert!(external_id("a\nb").is_err());
    }
}
