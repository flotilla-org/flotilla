//! Fly Sprites 2 translator: each verb is Sprites' own operation, and each
//! answer is what Sprites said. Waiting, idempotence and ownership are
//! drydockd's. Commands and files go through Sprites' API; drydock reaches the
//! agent through `drydock-agent --bridge` on Sprites' exec WebSocket.
//! API contract: https://api.sprites.dev/openapi.json?version=beta-2026-12-01
//! (Sprites 2, public beta); the full reference is `ssh docs@sprites.dev`.
//! The operator's trial of 2026-12-11 (drydock#421) settles what those leave
//! open, and corrects them where it saw otherwise.
//!
//! Sprites are keyed by name alone: a get by id is 404. So the name the
//! module gives a Sprite is its environment id, made from the instance and
//! the label (see [`sprite_name`]). Sprites refuses a create of a name it
//! already holds (409, with no idempotency key), so a later provision of a
//! label finds the first Sprite. Two creates of one name sent together both
//! answer 201 (measured live on 2026-12-12), so a create's answer does not
//! say which call made the Sprite, and the module declares no exclusive
//! label: drydockd holds one provision of a label at a time.
//! Sprites' labels take only a few characters (see [`label`]), so the
//! module keeps `flotilla.label:<label>`, and on a shared account
//! `drydock.provider:<instance>`, each value encoded, among them, and reads
//! them back as tags. Sprites' list ignores a label filter, so drydockd
//! filters by tag; its changefeed honours one.
use async_trait::async_trait;
use drydock_kit::{
    self as kit, GIB, LABEL_TAG, StateTable, Vendor,
    api::{Api, Auth, Body, EXPLANATION_CHARS, Failure, Next, Paging, Text, cut, operation},
    guest::{Guest, GuestOutput},
    image::{check_prepare, check_prepared},
    image_user::{self, ImageUsers},
    relay::{BinaryFraming, Frame, binary},
};
use drydock_protocol::*;
use drydock_provider::*;
use futures::{StreamExt, TryStreamExt};
use http::{
    Method,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::io::AsyncReadExt;

const SPRITES: Vendor = Vendor("Sprites");
const AGENT: &str = "/opt/drydock/drydock-agent";
/// The Sprites 2 beta every request names.
const BETA: &str = "sprites-api-beta";
/// A list page: Sprites takes at most 500.
const PAGE: usize = 500;
/// How many Sprites' network rules a list reads at once. Each list, made at
/// every opening of the feed, reads one per Sprite of the instance's own
/// (see [`Sprites::list`]).
const POLICY_READS: usize = 8;
/// Sprites writes a heartbeat to a changefeed every 15 seconds.
const HEARTBEAT_MS: u64 = 15_000;
/// Sprites ends a changefeed after an hour at most.
const FEED: Duration = Duration::from_secs(3600 + 60);
/// The most an exec's output holds: Sprites keeps at most 10 MiB.
const OUTPUT_BYTES: u64 = 10 << 20;
/// The largest file Sprites writes.
const FILE_BYTES: u64 = 16 << 20;
/// The tag holding the instance's name, as a Sprite label.
const OWNER: &str = OWNER_TAG;

/// Sprites' statuses, in both its vocabularies: a list or a get says
/// `warm` and `cold`, its streams and changefeed `warm_stopped` and
/// `stopped`. Who stopped a Sprite is read where Sprites states it (see
/// [`cause`]); `paused` is a Fly operator's pause, as Sprites says. What a
/// stopped Sprite keeps is its documentation's (`ssh docs@sprites.dev`,
/// START, STOP, AND SUSPEND: "Every status keeps the Sprite's files"):
/// warm-stopped, "its processes are stopped", and stopped, "only its files
/// are kept", keep the disk; suspended, "its processes are saved with their
/// memory", and paused, "held in memory", keep memory.
const STATES: StateTable = &[
    ("running", Observation::Running),
    ("warm", Observation::Stopped { cause: None, kept: Some(Kept::Disk) }),
    ("warm_stopped", Observation::Stopped { cause: None, kept: Some(Kept::Disk) }),
    ("cold", Observation::Stopped { cause: None, kept: Some(Kept::Disk) }),
    ("stopped", Observation::Stopped { cause: None, kept: Some(Kept::Disk) }),
    ("suspended", Observation::Stopped { cause: None, kept: Some(Kept::Memory) }),
    ("paused", Observation::Stopped { cause: Some(StopCause::PausedByProvider), kept: Some(Kept::Memory) }),
    ("booting", kit::starting()),
    ("resuming", kit::starting()),
    ("repairing", kit::starting()),
    ("waiting_for_image", kit::starting()),
    ("suspending", kit::stopping()),
    ("stopping", kit::stopping()),
    ("deleting", Observation::Transitioning { phase: TransitionPhase::Destroying }),
    ("error", Observation::Unknown { reason: UnknownReason::ProviderApiError }),
];

// Sprites' wire types, only the fields read.
#[derive(Deserialize)]
struct Sprite {
    name: Text,
    #[serde(default)]
    labels: Vec<String>,
    status: Text,
    config: Option<Config>,
    updated_at_ms: Option<i64>,
    last_error_message: Option<String>,
    stop_reason: Option<Reason>,
    last_start: Option<LastStart>,
    last_stop: Option<Reason>,
}
#[derive(Deserialize)]
struct Config {
    max_cpus: Option<f64>,
    max_ram_gb: Option<f64>,
    max_disk_gb: Option<f64>,
}
/// `stop_reason`, and `last_stop` as the trial saw it: a reason, null when
/// Sprites states none.
#[derive(Deserialize)]
struct Reason {
    reason: Option<String>,
}
#[derive(Deserialize)]
struct LastStart {
    from: Option<String>,
    resumed: Option<bool>,
    reason: Option<String>,
}
#[derive(Deserialize, Default)]
struct Policy {
    #[serde(default)]
    rules: Vec<Value>,
}
/// One line of a stream Sprites answers with: a lifecycle change, an exec,
/// a changefeed.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Line {
    SpriteStopped {
        status: Option<String>,
        reason: Option<String>,
    },
    SpriteResumed {},
    Vm {},
    Stdout {
        #[serde(default)]
        data: String,
    },
    Stderr {
        #[serde(default)]
        data: String,
    },
    Exec {
        exit_status: Option<i64>,
        #[serde(default)]
        truncated: bool,
    },
    Sprite {
        sprite: Box<Sprite>,
        /// The record's fields that changed since the feed last sent it.
        #[serde(default)]
        changed: Vec<String>,
    },
    SpriteDeleted {
        name: Text,
    },
    /// Inside a 200: `{"error": {...}}`, or `code` and `error` at the top level.
    Error {
        error: Option<Value>,
        code: Option<String>,
    },
    /// `sprite_status`, `image_status`, `exec_status`, `heartbeat`,
    /// `changefeed_status`, `automations`.
    #[serde(other)]
    Other,
}

pub struct SpritesModule;

/// Every key has a default.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    api_url: String,
    /// The Sprites 2 beta the module is written to.
    beta: String,
    /// How long a Sprite runs with nothing keeping it awake before Sprites
    /// suspends it, 10 to 86400; Sprites' own default (30) when unset.
    idle_seconds: Option<u64>,
    /// Whether the image's systemd runs as init: `auto`, `systemd` or
    /// `none`; Sprites' own default (`auto`) when unset.
    init: Option<String>,
    /// How long a create may take: pulling a new image "can take minutes".
    create_seconds: u64,
    /// How long a start or a suspend may take.
    lifecycle_seconds: u64,
    /// How long one command may run.
    exec_seconds: u64,
    /// How long one file upload may take.
    upload_seconds: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            api_url: "https://api.sprites.dev/v1".into(),
            beta: "2026-12-01".into(),
            idle_seconds: None,
            init: None,
            create_seconds: 600,
            lifecycle_seconds: 300,
            exec_seconds: 60,
            upload_seconds: 300,
        }
    }
}

#[async_trait]
impl Module for SpritesModule {
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn smallest_size(&self) -> Size {
        Size { cpus: 1.0, memory_bytes: GIB, disk_bytes: Some(GIB) }
    }
    async fn configure(&self, name: &str, config: &ProviderConfiguration, network: Arc<dyn Network>) -> Result<Arc<dyn Provider>> {
        let settings: Settings =
            serde_json::from_value(json!(config.settings)).map_err(|e| refused(format!("invalid Sprites settings: {e}")))?;
        if [settings.create_seconds, settings.lifecycle_seconds, settings.exec_seconds, settings.upload_seconds].contains(&0) {
            return Err(refused("Sprites' create, lifecycle, exec and upload settings must be positive"));
        }
        if settings.idle_seconds.is_some_and(|s| !(10..=86_400).contains(&s)) {
            return Err(refused("Sprites' idle timeout is 10 to 86400 seconds: write idle_seconds = 60, or leave it out"));
        }
        if settings.init.as_deref().is_some_and(|i| !["auto", "systemd", "none"].contains(&i)) {
            return Err(refused("Sprites' init is auto, systemd or none: write init = \"systemd\", or leave it out"));
        }
        let beta = HeaderValue::from_str(&settings.beta).map_err(|_| refused("Sprites' beta setting is not a header value"))?;
        let api =
            Api::new(SPRITES, &settings.api_url, Auth::Bearer, network)?.classify(classify).header(HeaderName::from_static(BETA), beta);
        let owner = match config.ownership {
            Ownership::SharedAccount => Some(label(OWNER, name)?),
            Ownership::OwnedAccount => None,
        };
        let image_users = ImageUsers::new(api.network().clone());
        Ok(Arc::new(Sprites { name: name.to_owned(), owner, settings, api, image_users }))
    }
}

pub struct Sprites {
    name: String,
    /// The owner tag as a Sprite label, on a shared account.
    owner: Option<String>,
    settings: Settings,
    api: Api,
    image_users: ImageUsers,
}

/// Sprites' errors: `{"error": {"code", "message"}}` or `{"error": "message"}`
/// before a stream starts, or a problem document (`detail`).
fn classify(f: &Failure) -> ProtocolError {
    let body: Value = serde_json::from_slice(f.body).unwrap_or_default();
    let explanation = error_text(&body).unwrap_or_else(|| f.message());
    let reason = f.reason(&explanation);
    match f.status {
        // A name is taken, or another operation on the Sprite is under way.
        409 => ProtocolError::Conflict { reason },
        _ => f.standard(reason),
    }
}
/// `code: message`, from any of Sprites' error shapes.
fn error_text(body: &Value) -> Option<String> {
    let error = body.get("error");
    let nested = |key| error.and_then(|e| e.get(key)).and_then(Value::as_str);
    let top = |key| body.get(key).and_then(Value::as_str);
    let code = nested("code").or(top("code"));
    let message = nested("message").or(error.and_then(Value::as_str)).or(top("message")).or(top("detail"));
    let text = match (code, message) {
        (Some(code), Some(message)) if code != message => format!("{code}: {message}"),
        (Some(text), _) | (None, Some(text)) => text.to_owned(),
        (None, None) => return None,
    };
    Some(cut(&text, EXPLANATION_CHARS))
}
/// An `error` line inside a 200. Sprites marks some retryable, and a Sprite
/// still `repairing` can be started again.
fn stream_error(operation: &str, error: Option<&Value>, code: Option<&str>) -> ProtocolError {
    let body = json!({"error": error, "code": code});
    let text = error_text(&body).unwrap_or_else(|| "no reason given".into());
    let reason = format!("{SPRITES} {operation}: {text}");
    let code = error.and_then(|e| e.get("code")).and_then(Value::as_str).or(code);
    let retryable = error.and_then(|e| e.get("retryable")).and_then(Value::as_bool) == Some(true);
    if retryable || matches!(code, Some("sprite_repairing" | "image_builders_busy" | "control_plane_unavailable" | "storage_busy")) {
        ProtocolError::unavailable(reason, None)
    } else {
        ProtocolError::Refused { reason }
    }
}

/// The name a Sprite gets for a label: the label's letters and digits, then
/// a digest of the instance and the label, so two labels (or two instances'
/// labels) never meet. Sprites takes letters, digits, `_`, `.` and `-`, at
/// most 64 bytes, never `--`, and stores the name lowercase.
fn sprite_name(instance: &str, label: &str) -> String {
    let mut readable = String::new();
    for c in label.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            readable.push(c);
        } else if !readable.is_empty() && !readable.ends_with('-') {
            readable.push('-');
        }
        if readable.len() >= 40 {
            break;
        }
    }
    let readable = readable.trim_end_matches('-');
    let digest = &kit::digest(&format!("{instance}\0{label}"))[..12];
    if readable.is_empty() { format!("dd-{digest}") } else { format!("{readable}-{digest}") }
}

/// The egress request as Sprites' network rules; none for open egress. With
/// rules, everything they do not allow is denied, so deny-all is a rule that
/// allows nothing. A host is a domain rule, which Sprites applies to DNS,
/// HTTP and HTTPS; a host with a port is an address rule. Sprites' address
/// rules name a port, so an address range is refused; it takes no IPv6.
fn rules(request: &EgressRequest) -> Result<Option<Vec<Value>>> {
    let EgressRequest::DenyAll { direct } = request else { return Ok(None) };
    if direct.is_empty() {
        return Ok(Some(vec![json!({"domain": "*", "action": "deny"})]));
    }
    let mut rules = Vec::new();
    for destination in direct {
        rules.push(match destination {
            Destination::Host { host } => json!({"domain": host.as_str(), "action": "allow"}),
            Destination::HostPort { port, .. } if port.get() == 53 => {
                return Err(refused("Sprites' address rules cannot name port 53: Sprites answers DNS itself"));
            }
            Destination::HostPort { host, port } if !egress::ipv6(host.as_str()) => {
                json!({"address": host.as_str(), "protocol": "tcp", "port": port.get()})
            }
            Destination::HostPort { .. } => return Err(refused("Sprites does not support IPv6 egress")),
            Destination::Cidr { .. } => {
                return Err(refused("Sprites' address rules name a protocol and a port: an address range on every port cannot be allowed"));
            }
        });
    }
    Ok(Some(rules))
}

fn egress_model() -> EgressModel {
    const REFERENCE: &str = "https://api.sprites.dev/openapi.json?version=beta-2026-12-01";
    use EgressShape::*;
    EgressModel {
        shapes: vec![Open, DenyAll, AllowDomains],
        // Sprites resolves and connects for the guest itself; root in the
        // guest cannot bypass the rules (the trial of 2026-12-11).
        enforced: EnforcementSite::OutsideGuest,
        side_effects: vec![
            EgressSideEffect {
                shapes: vec![DenyAll, AllowDomains],
                opens: vec![],
                note: "Sprites answers DNS itself under any rules, and terminates HTTPS to an allowed domain with a CA of the \
                       Sprite's own, which its environment (SSL_CERT_FILE) names."
                    .into(),
            },
            EgressSideEffect {
                shapes: vec![AllowDomains],
                opens: vec![],
                note: "A domain rule allows DNS, HTTP and HTTPS to the domain, and no other port; a host with a port is an \
                       address rule, which allows that TCP port to it directly."
                    .into(),
            },
        ],
        // Changing one set of rules for another applies in place; the first
        // rules, or removing the last, cold-restart the Sprite.
        mutable_while_running: true,
        sources: vec![REFERENCE.into(), format!("{REFERENCE}#/components/schemas/NetworkRule")],
    }
}

/// The size as Sprites' config: whole vCPUs from 1 to 16, memory up to 32
/// GiB, disk up to 1024 GiB or Sprites' default (100 GiB). Each is the
/// Sprite's maximum.
fn limits(size: &Size) -> Result<Value> {
    let gib = |bytes: u64| bytes as f64 / GIB as f64;
    let cpus = size.cpus.is_finite() && size.cpus.fract() == 0.0 && (1.0..=16.0).contains(&size.cpus);
    let memory = size.memory_bytes > 0 && size.memory_bytes <= 32 * GIB;
    let disk = size.disk_bytes.is_none_or(|d| d > 0 && d <= 1024 * GIB);
    if !(cpus && memory && disk) {
        return Err(refused(
            "Sprites sizes: 1 to 16 whole vCPUs, at most 32 GiB of memory, and at most 1024 GiB of disk or none (Sprites' default)",
        ));
    }
    let mut config = json!({"max_cpus": size.cpus as u64, "max_ram_gb": gib(size.memory_bytes)});
    if let Some(disk) = size.disk_bytes {
        config["max_disk_gb"] = json!(gib(disk));
    }
    Ok(config)
}

/// The longest label Sprites takes.
const LABEL_BYTES: usize = 128;

/// A tag as a Sprite label: `key:value`, the value in the shared label form
/// ([`kit::labels`]). Sprites refuses a label unless it starts with a letter
/// or digit, then has only letters, digits, `_`, `.`, `:` and `-`, at most
/// 128 bytes ("labels.0 has invalid format"). That rule was observed live on
/// 2026-12-12; Sprites' reference does not give it. The encoded value and
/// `:` keep to its characters; the first character and the length are
/// checked here. One that does not fit is refused, not cut or split: a tag
/// must read back as it was written, and one label is one tag.
fn label(key: &str, value: &str) -> Result<String> {
    let label = format!("{key}:{}", kit::labels::encode(value));
    if !label.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return Err(refused(format!("Sprites' labels start with a letter or digit, and {key} does not")));
    }
    if label.len() > LABEL_BYTES {
        return Err(refused(format!(
            "Sprites' labels are at most {LABEL_BYTES} bytes, and {key} {value:?} takes {} as one: letters, digits, `.` and `-` take a byte each, any other byte three",
            label.len()
        )));
    }
    Ok(label)
}

impl Sprites {
    fn sprite_url(&self, name: &str, rest: &[&str]) -> Result<url::Url> {
        if name.is_empty() || name == "." || name == ".." {
            return Err(ProtocolError::not_found("not a Sprite name"));
        }
        self.api.url(&[&["sprites", name][..], rest].concat())
    }
    /// The owner tag, as a Sprite label, on a shared account.
    fn owner_label(&self) -> Option<String> {
        self.owner.clone()
    }
    /// One call that answers with a stream of lines, read to its end: an
    /// `error` line is the call's error, whatever the status said.
    async fn stream(&self, method: Method, url: url::Url, body: Body, c: &Credentials, seconds: u64) -> Result<Vec<Line>> {
        let operation = operation(&method, &url);
        let response = self.api.send_within(method, url, body, c, true, &[], Some(Duration::from_secs(seconds))).await?;
        if !response.status().is_success() {
            return Err(self.api.failure(&operation, &response));
        }
        lines(&operation, response.body())
    }
    /// A row as Sprites gives it; `policy` is the Sprite's network rules,
    /// when read.
    fn environment(&self, v: Sprite, policy: Option<Policy>) -> Result<Environment> {
        let mut state = kit::observe(STATES, &v.status);
        cause(&mut state, v.stop_reason.as_ref());
        // A label tag that does not decode, or more than one, is not one
        // this module wrote: the Sprite is not ours, whatever else it holds.
        let prefix = format!("{LABEL_TAG}:");
        let found: Vec<&str> = v.labels.iter().filter_map(|l| l.strip_prefix(&prefix)).collect();
        let (label, ours) = match found[..] {
            [] => (None, true),
            [one] => kit::labels::decode(one).map_or((None, false), |label| (Some(label), true)),
            _ => (None, false),
        };
        let caller = format!("{CALLER_TAG}:");
        let caller = v.labels.iter().find_map(|l| l.strip_prefix(&caller)).and_then(|c| kit::labels::decode(c)?.parse().ok());
        let image_user = format!("{}:", image_user::TAG);
        let image_user = v.labels.iter().find_map(|l| l.strip_prefix(&image_user)).and_then(image_user::untag);
        let owner = self.owner_label();
        let tags = owner.filter(|owner| ours && v.labels.contains(owner)).map(|_| {
            let label = label.iter().map(|label| (LABEL_TAG.to_owned(), label.clone()));
            [(OWNER.to_owned(), self.name.clone())].into_iter().chain(label).collect()
        });
        let granted = v.config.as_ref().and_then(|c| match (c.max_cpus, c.max_ram_gb, c.max_disk_gb) {
            (Some(cpus), Some(ram), Some(disk)) if cpus > 0.0 && ram > 0.0 && disk > 0.0 => {
                Some(Size { cpus, memory_bytes: (ram * GIB as f64) as u64, disk_bytes: Some((disk * GIB as f64) as u64) })
            }
            _ => None,
        });
        let rules = policy.map(|p| p.rules).filter(|rules| !rules.is_empty());
        let words = reason(&v);
        Ok(Environment {
            resources: None,
            id: v.name.into(),
            label,
            caller,
            provider: self.name.clone(),
            state,
            granted_size: granted,
            // Sprites states the rules it holds for the Sprite, and enforces
            // them outside the guest.
            egress: if rules.is_some() { Enforcement::Enforced } else { Enforcement::Advisory },
            platform: Some(Platform::new("linux", "amd64")),
            egress_measured: false,
            egress_policy: rules.map(|r| kit::digest(&Value::Array(r).to_string())),
            timestamp: v.updated_at_ms.and_then(chrono::DateTime::from_timestamp_millis).map(Into::into),
            vendor: Some(VendorState { state: v.status.into(), reason: words, tags }),
            mounts: None,
            image_user,
            devices: vec![],
            disk: None,
        })
    }
    /// The Sprite and its network rules, as Sprites states them.
    async fn fetch(&self, name: &str, c: &Credentials) -> Result<(Sprite, Policy)> {
        let sprite: Sprite = self.api.get(self.sprite_url(name, &[])?, c).await?;
        let policy: Policy = self.api.get(self.sprite_url(name, &["policy", "network"])?, c).await?;
        Ok((sprite, policy))
    }
    async fn read(&self, name: &str, c: &Credentials) -> Result<Environment> {
        let (sprite, policy) = self.fetch(name, c).await?;
        self.environment(sprite, Some(policy))
    }
    /// A launch's steps after its create: the rules, when asked for, then
    /// the start.
    async fn launch(&self, name: &str, rules: Option<&[Value]>, c: &Credentials) -> Result<Environment> {
        if let Some(rules) = rules {
            let url = self.sprite_url(name, &["policy", "network"])?;
            self.api.call::<Value>(Method::POST, url, Body::json(&json!({"rules": rules}))?, c).await?;
        }
        self.start(name, c).await?;
        self.read(name, c).await
    }
    /// Start a Sprite, to the stream's last line.
    async fn start(&self, name: &str, c: &Credentials) -> Result<()> {
        let lines = self.stream(Method::POST, self.sprite_url(name, &["start"])?, Body::None, c, self.settings.lifecycle_seconds).await?;
        // The line saying it runs; Sprites may send status lines after it.
        match lines.iter().rev().find(|l| matches!(l, Line::SpriteResumed {} | Line::Vm {})) {
            Some(_) => Ok(()),
            None => Err(SPRITES.incomplete("start")),
        }
    }
}

/// A create's success answer, read by its content type: `application/json`
/// is the Sprite itself (which carries `"type": "sprite"` among its own
/// fields, seen live on 2026-12-12), and an NDJSON stream is lines, an
/// `error` line among them the create's failure. The outer error is that
/// failure; the inner, an answer that cannot be read: Sprites said it made
/// the Sprite, and its name is the module's, so it is reported made.
fn created(operation: &str, response: &http::Response<Bytes>) -> std::result::Result<Result<()>, ProvisionFailure> {
    let content_type = response.headers().get(http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let media = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let body = response.body();
    Ok(match media.as_str() {
        "application/json" => serde_json::from_slice::<Sprite>(body).map(|_| ()).map_err(|_| SPRITES.incomplete(operation)),
        "application/x-ndjson" | "application/jsonl" => {
            for line in body.split(|b| *b == b'\n').filter(|l| !l.trim_ascii().is_empty()) {
                let Ok(value) = serde_json::from_slice::<Value>(line) else { return Ok(Err(SPRITES.incomplete(operation))) };
                if value.get("type").and_then(Value::as_str) == Some("error") {
                    let Ok(Line::Error { error, code }) = serde_json::from_value::<Line>(value) else {
                        return Ok(Err(SPRITES.incomplete(operation)));
                    };
                    return Err(ProvisionFailure::creating(stream_error(operation, error.as_ref(), code.as_deref())));
                }
            }
            Ok(())
        }
        _ => Err(refused(format!("{SPRITES} answered {operation} with {content_type:?}, which the module does not read"))),
    })
}

/// The lines of a stream answer; an `error` line is the call's error.
fn lines(operation: &str, body: &[u8]) -> Result<Vec<Line>> {
    let mut lines = Vec::new();
    for line in body.split(|b| *b == b'\n').filter(|l| !l.trim_ascii().is_empty()) {
        let value: Value = serde_json::from_slice(line).map_err(|_| SPRITES.incomplete(operation))?;
        match serde_json::from_value::<Line>(value).map_err(|_| SPRITES.incomplete(operation))? {
            Line::Error { error, code } => return Err(stream_error(operation, error.as_ref(), code.as_deref())),
            line => lines.push(line),
        }
    }
    Ok(lines)
}

/// Who stopped a Sprite, where Sprites states it: `stop_reason` names a spend
/// limit. The trial saw every stop and restart cause null: null is no cause.
fn cause(state: &mut Observation, stop_reason: Option<&Reason>) {
    if let Observation::Stopped { cause: cause @ None, .. } = state
        && stop_reason.and_then(|r| r.reason.as_deref()) == Some("spend_limit")
    {
        *cause = Some(StopCause::PausedByProvider);
    }
}
/// Whether Sprites says it is deleting this Sprite.
fn deleting(sprite: &Sprite) -> bool {
    matches!(kit::observe(STATES, &sprite.status), Observation::Transitioning { phase: TransitionPhase::Destroying })
}
/// Sprites' own words on a row: its last error, why it is stopped, and how
/// it last started or stopped, when it says.
fn reason(v: &Sprite) -> Option<String> {
    let mut words = Vec::new();
    if let Some(error) = &v.last_error_message {
        words.push(error.clone());
    }
    if let Some(reason) = v.stop_reason.as_ref().and_then(|r| r.reason.as_ref()) {
        words.push(format!("stopped: {reason}"));
    }
    if let Some(reason) = v.last_stop.as_ref().and_then(|r| r.reason.as_ref()) {
        words.push(format!("last stop: {reason}"));
    }
    if let Some(start) = &v.last_start
        && start.resumed == Some(false)
    {
        let from = start.from.as_deref().unwrap_or("an unstated status");
        let why = start.reason.as_deref().map(|r| format!(" ({r})")).unwrap_or_default();
        words.push(format!("last start booted from {from}{why}"));
    }
    (!words.is_empty()).then(|| cut(&words.join("; "), EXPLANATION_CHARS))
}

#[async_trait]
impl Provider for Sprites {
    fn capabilities(&self) -> Capabilities {
        let remote = kit::remote_sandbox(egress_model());
        Capabilities {
            suspend_resume: true,
            // Suspend keeps processes and memory: the trial saw the same PID,
            // memory and boot id after resume, with a network policy too,
            // though Sprites' documentation says a Sprite with one cannot
            // suspend. `suspend` checks what Sprites says each time.
            suspend_preserves_memory: Some(true),
            // A stopped row says what it kept (see [`STATES`]).
            stop_keeps: vec![Kept::Memory, Kept::Disk],
            bootstrap: BootstrapRoute::Upload,
            // Sprites pulls linux/amd64 only.
            platforms: vec![Platform::new("linux", "amd64")],
            // A public image by digest; private registry login is untested.
            image_routes: vec![ImageRoute::RegistryPull {
                auth: RegistryAuthKind::Anonymous,
                registration: CredentialRegistration::NotRequired,
                digest_references: true,
                tools_layer: ToolsLayer::Upload,
            }],
            // Sprites resumes by name alone. Nothing else is guaranteed: a
            // create answers before the Sprite runs, two creates of a name
            // sent together both answer 201, and list reaches the whole
            // organization.
            semantics: Semantics { token_is_id: true, ..Semantics::default() },
            // No transparent_proxy route: the agent captures egress with
            // nftables `redirect`, which the Sprites kernel lacks (`dnat to
            // 127.0.0.1:PORT` works).
            ..remote
        }
    }
    fn time_limits(&self) -> Vec<TimeLimit> {
        vec![
            TimeLimit::new(Operation::Provision, self.settings.create_seconds),
            TimeLimit::new(Operation::Suspend, self.settings.lifecycle_seconds),
            TimeLimit::new(Operation::Resume, self.settings.lifecycle_seconds),
            TimeLimit::new(Operation::Files, self.settings.upload_seconds),
        ]
    }
    /// Sprites' changefeed: drydockd opens it, lists, and opens it again.
    fn ways_in(&self) -> Vec<WayIn> {
        vec![WayIn::Feed { heartbeat_ms: Some(HEARTBEAT_MS) }]
    }
    fn operations(&self) -> Operations<'_> {
        Operations {
            exec: Some(self),
            files: Some(self),
            suspend_resume: Some(self),
            events: Some(self),
            feed: Some(self),
            ..Operations::default()
        }
    }
    /// Sprites pulls the image by digest at create.
    async fn prepare(&self, r: PrepareRequest, _: &Credentials) -> Result<Prepared> {
        let (_, platform) = check_prepare(SPRITES, &r, &[ImageRouteKind::RegistryPull], &Platform::new("linux", "amd64"))?;
        if r.image_pull.is_some() {
            return Err(refused("Sprites' private registry login is untested, so drydock sends it none"));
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
    /// Create stopped, then the network rules, then start: a Sprite with
    /// rules never runs a moment without them. Rules set on a running Sprite
    /// that had none cold-restart it, losing its memory, and removing a
    /// running Sprite's last rules opens its egress, so the module never
    /// changes a running Sprite's rules from none or to none.
    async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        check_prepared(SPRITES, &self.name, &r.prepared, &r.prepared.image_digest)?;
        let mut config = limits(&r.size)?;
        let rules = rules(&r.egress)?;
        let name = sprite_name(&self.name, &r.holder());
        config["image_url"] = json!(r.prepared.image_digest);
        // Idle, a Sprite suspends with its processes rather than warm-stopping
        // without them.
        config["auto_idle"] = json!("suspend");
        if let Some(seconds) = self.settings.idle_seconds {
            config["idle_timeout_ms"] = json!(seconds * 1000);
        }
        if let Some(init) = &self.settings.init {
            config["init"] = json!(init);
        }
        let caller = r.caller.as_ref().map(|caller| label(CALLER_TAG, &caller.to_string())).transpose()?;
        let image_user = r.prepared.image_user.clone();
        let image_user = image_user::tag(image_user.as_deref(), LABEL_BYTES - image_user::TAG.len() - 1);
        let image_user = image_user.map(|user| format!("{}:{user}", image_user::TAG));
        let labels: Vec<String> =
            [label(LABEL_TAG, &r.label)?].into_iter().chain(caller).chain(image_user).chain(self.owner_label()).collect();
        let body = json!({"name": name, "labels": labels, "start": false, "config": config});
        let url = self.api.url(&["sprites"])?;
        let operation = operation(&Method::POST, &url);
        let timeout = Some(Duration::from_secs(self.settings.create_seconds));
        let response = self.api.send_within(Method::POST, url, Body::json(&body)?, c, true, &[], timeout).await;
        let response = response.map_err(ProvisionFailure::creating)?;
        if !response.status().is_success() {
            return match self.api.failure(&operation, &response) {
                ProtocolError::Conflict { .. } => self.existing(&name, rules.as_deref(), c).await,
                error => Err(ProvisionFailure::creating(error)),
            };
        }
        let left = |error| ProvisionFailure { error, left: Left::Made { provider: self.name.clone(), id: name.clone() } };
        created(&operation, &response)?.map_err(left)?;
        Ok(Provisioned::Created(self.launch(&name, rules.as_deref(), c).await.map_err(left)?))
    }
    /// Every Sprite in the organization, every page; Sprites' list takes no
    /// label filter, so drydockd filters by tag. A listed Sprite does not
    /// state its network rules, so each of the instance's own is read with
    /// them, as inspect reads it: a row's egress is then the same whichever
    /// call reported it. Another instance's Sprites (on a shared account)
    /// are dropped by drydockd, so their rules are not read. A list costs
    /// one request a page and one a Sprite of the instance's own. A failed
    /// read fails the list, which drydockd answers by keeping what it holds:
    /// a row's egress is enforced or advisory, with no unknown, so a row
    /// without its rules would report a change that did not happen.
    ///
    /// A Sprite being deleted is the exception: Sprites stops answering for
    /// its rules (503 `sprite_unavailable`, 503 `cordoned`, then 404) while
    /// it still lists it as `deleting` (recorded live on 2027-01-01). Its
    /// row states no rules, and drydockd keeps those it holds.
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        let mut url = self.api.url(&["sprites"])?;
        url.query_pairs_mut().append_pair("max_results", &PAGE.to_string());
        let paging = Paging { rows: Some("sprites"), cursor: "continuation_token", next: Next::Body(&["next_continuation_token"]) };
        let sprites: Vec<Sprite> = self.api.paged(url, &paging, c).await?;
        let owner = self.owner_label();
        let rows = futures::stream::iter(sprites).map(|sprite| async {
            if owner.as_ref().is_some_and(|owner| !sprite.labels.contains(owner)) {
                return self.environment(sprite, None).map(Some);
            }
            if deleting(&sprite) {
                return self.environment(sprite, None).map(Some);
            }
            let error = match self.api.get::<Policy>(self.sprite_url(&sprite.name, &["policy", "network"])?, c).await {
                Ok(policy) => return self.environment(sprite, Some(policy)).map(Some),
                Err(error) => error,
            };
            // Perhaps its deletion began after it was listed. Only the Sprite
            // itself says so: its rules are 404 before it is.
            match self.api.get::<Sprite>(self.sprite_url(&sprite.name, &[])?, c).await {
                Ok(now) if deleting(&now) => self.environment(now, None).map(Some),
                Err(ProtocolError::NotFound { .. }) => Ok(None),
                _ => Err(error),
            }
        });
        let rows: Vec<Option<Environment>> = rows.buffered(POLICY_READS).try_collect().await?;
        Ok(rows.into_iter().flatten().collect())
    }
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        self.read(id, c).await
    }
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        self.api.call::<Value>(Method::DELETE, self.sprite_url(id, &[])?, Body::None, c).await.map(drop)
    }
    async fn reach(&self, id: &str, _: &Credentials) -> Result<Reach> {
        Ok(Reach::relay(&self.name, id))
    }
    /// The agent's bridge, run on Sprites' exec WebSocket: its stdin and
    /// stdout are the relay. Sprites 2 has no TCP proxy. Exec starts a
    /// stopped Sprite.
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
        let mut url = self.sprite_url(id, &["exec"])?;
        url.query_pairs_mut().append_pair("cmd", AGENT).append_pair("cmd", "--bridge").append_pair("user", "root");
        url.set_scheme("wss").map_err(|_| SPRITES.bad_response())?;
        let mut headers = HeaderMap::from_iter([(http::header::AUTHORIZATION, self.api.key(c)?)]);
        headers.extend(self.api.headers().iter().cloned());
        let socket = self.api.network().websocket(&url, headers).await.map_err(|error| match error {
            DialError::Refused { status, body } => {
                classify(&Failure { vendor: SPRITES, operation: "exec WebSocket", status, body: body.as_bytes(), retry_after: None })
            }
            DialError::Io(error) => ProtocolError::Unavailable {
                reason: "Sprites exec WebSocket transport failed".into(),
                retry_after: None,
                provider_error: Some(error),
            },
        })?;
        Ok(binary(socket, FRAMING))
    }
}

/// Sprites' exec WebSocket without a TTY: each binary message starts with
/// its stream, 0 stdin and 4 stdin's end (sent), 1 stdout and 2 stderr, and
/// 3 the exit, with its status.
const FRAMING: BinaryFraming = BinaryFraming {
    vendor: SPRITES,
    stdin: |bytes| if bytes.is_empty() { vec![4] } else { [&[0][..], bytes].concat() },
    output: |frame| match frame.split_first() {
        Some((1, bytes)) => Some(Frame::Stdout(bytes.to_vec())),
        Some((2, bytes)) => {
            // The bridge's stderr carries none of the stream, but says why it failed.
            tracing::debug!(stderr = %String::from_utf8_lossy(bytes), "Sprites relay");
            Some(Frame::Other)
        }
        Some((3, _)) => Some(Frame::End),
        // A stream Sprites does not document, or an empty frame: the relay
        // cannot read it, and ends, saying so.
        _ => None,
    },
};

/// Suspend, and start to resume: Sprites has no resume call, and starts a
/// suspended Sprite where it was. Sprites keys by name, so the token is it.
#[async_trait]
impl SuspendResume for Sprites {
    /// A suspend that could not keep the Sprite's memory warm-stops it
    /// instead and says why; that is not a suspend, and is refused in
    /// Sprites' words.
    async fn suspend(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        let lines = self.stream(Method::POST, self.sprite_url(id, &["suspend"])?, Body::None, c, self.settings.lifecycle_seconds).await?;
        // The line saying how it stopped; Sprites may send status lines after it.
        match lines.iter().rev().find(|l| matches!(l, Line::SpriteStopped { .. })) {
            Some(Line::SpriteStopped { status: Some(status), .. }) if status == "suspended" => Ok(ResumeToken { token: Secret::new(id) }),
            Some(Line::SpriteStopped { status, reason }) => Err(ProtocolError::Refused {
                reason: format!(
                    "{SPRITES} did not suspend Sprite {id}: it is {} ({}), without its processes",
                    status.as_deref().unwrap_or("stopped"),
                    reason.as_deref().unwrap_or("no reason given"),
                ),
            }),
            _ => Err(SPRITES.incomplete("suspend")),
        }
    }
    /// A start that booted rather than carried on says so on the Sprite
    /// (`last_start`), which rows report.
    async fn resume(&self, id: &str, _: ResumeToken, c: &Credentials) -> Result<()> {
        self.start(id, c).await
    }
}

impl Sprites {
    /// The Sprite already named for a label, as Sprites holds it.
    ///
    /// One that has never started (Sprites leaves `last_start` on every
    /// start) is a provision cut short after its create, by a crash for one.
    /// This provision does its remaining steps, as [`Sprites::launch`] does
    /// them: the rules, when asked for and not yet on, then the start. So
    /// one cut short before its rules is never started without them.
    ///
    /// A Sprite with rules where none were asked for is not the one asked
    /// for. Nor is one that has started without the rules asked for: exec
    /// would start it with open egress.
    async fn existing(&self, name: &str, rules: Option<&[Value]>, c: &Credentials) -> ProvisionResult {
        let left = |error| ProvisionFailure { error, left: Left::Made { provider: self.name.clone(), id: name.to_owned() } };
        let (sprite, policy) = self.fetch(name, c).await.map_err(left)?;
        let held = !policy.rules.is_empty();
        let unlike = |held: &str| {
            Err(left(ProtocolError::Conflict { reason: format!("Sprite {name} holds this label with {held}, unlike this request") }))
        };
        if held && rules.is_none() {
            return unlike("network rules");
        }
        if sprite.last_start.is_none() {
            let rules = rules.filter(|_| !held);
            return Ok(Provisioned::Existing(self.launch(name, rules, c).await.map_err(left)?));
        }
        if !held && rules.is_some() {
            return unlike("no network rules");
        }
        Ok(Provisioned::Existing(self.environment(sprite, Some(policy)).map_err(left)?))
    }
    /// One exec to its end, as root: Sprites streams the output as text
    /// lines and ends with the exit, or an error.
    async fn command(&self, id: &str, argv: &[String], env: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        let timeout_ms = self.settings.exec_seconds.saturating_mul(1000).min(600_000);
        let mut body = json!({"argv": argv, "user": "root", "timeout_ms": timeout_ms, "max_output_bytes": OUTPUT_BYTES});
        if !env.is_empty() {
            body["env"] = json!(env);
        }
        let url = self.sprite_url(id, &["exec"])?;
        let operation = operation(&Method::POST, &url);
        // The command's timeout is Sprites'; the request outlives it to hear the end.
        let response = self
            .api
            .send_within(Method::POST, url, Body::json(&body)?, c, true, &[], Some(Duration::from_millis(timeout_ms + 30_000)))
            .await?;
        if !response.status().is_success() {
            return Err(self.api.failure(&operation, &response));
        }
        let mut output = GuestOutput::default();
        for line in response.body().split(|b| *b == b'\n').filter(|l| !l.trim_ascii().is_empty()) {
            match serde_json::from_slice::<Line>(line).map_err(|_| SPRITES.incomplete(&operation))? {
                Line::Stdout { data } => output.chunks.push((false, data.into_bytes())),
                Line::Stderr { data } => output.chunks.push((true, data.into_bytes())),
                Line::Exec { exit_status, truncated } => {
                    output.exit = exit_status.map(|c| i32::try_from(c).unwrap_or(-1));
                    if truncated {
                        output.note = Some("Sprites kept only part of the command's output".into());
                    }
                    return Ok(output);
                }
                Line::Error { error, code } => {
                    let text = error.as_ref().and_then(|e| e.get("code")).and_then(Value::as_str).or(code.as_deref());
                    if text == Some("exec_timeout") {
                        output.timed_out = true;
                        return Ok(output);
                    }
                    return Err(stream_error(&operation, error.as_ref(), code.as_deref()));
                }
                _ => {}
            }
        }
        output.note = Some("Sprites' exec stream ended before the command's exit".into());
        Ok(output)
    }
}

/// Sprites' exec takes an argv; the guest's commands run as root, and a
/// user's command as root only (the user field's form is undocumented).
#[async_trait]
impl Guest for Sprites {
    fn vendor(&self) -> Vendor {
        SPRITES
    }
    async fn run(&self, id: &str, script: &str, env: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        self.run_argv(id, &["sh".into(), "-c".into(), script.into()], env, c).await
    }
    async fn run_argv(&self, id: &str, argv: &[String], env: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        self.command(id, argv, env, c).await
    }
}
#[async_trait]
impl Exec for Sprites {
    async fn exec(&self, id: &str, r: ExecRequest, c: &Credentials) -> Result<ByteStream> {
        Guest::exec(self, id, r, c).await
    }
}

/// One write; Sprites makes the parents, and the owner is always root.
#[async_trait]
impl GuestFiles for Sprites {
    async fn put(&self, id: &str, file: GuestFile, content: Content, c: &Credentials) -> Result<()> {
        if content.length() > FILE_BYTES {
            return Err(refused("Sprites writes files of at most 16 MiB"));
        }
        let mut url = self.sprite_url(id, &["fs", "write"])?;
        url.query_pairs_mut()
            .append_pair("path", &file.path)
            .append_pair("mode", &format!("{:04o}", file.mode))
            .append_pair("mkdirParents", "true");
        let deadline = Duration::from_secs(self.settings.upload_seconds);
        self.api.call_within::<Value>(Method::PUT, url, Body::file(content), c, deadline).await.map(drop)
    }
}

/// The changefeed, narrowed to the instance's Sprites on a shared account.
#[async_trait]
impl VendorFeed for Sprites {
    async fn open(&self, c: &Credentials) -> Result<ByteStream> {
        let mut url = self.api.url(&["changefeed"])?;
        if let Some(owner) = self.owner_label() {
            url.query_pairs_mut().append_pair("label", &owner);
        }
        let operation = operation(&Method::GET, &url);
        let mut request = Request::new(Method::GET, url);
        // The client's own deadline would end the stream: Sprites ends it within the hour.
        *request.timeout_mut() = Some(FEED);
        request.headers_mut().insert(http::header::AUTHORIZATION, self.api.key(c)?);
        request.headers_mut().extend(self.api.headers().iter().cloned());
        let response = self.api.network().open(request).await.map_err(|error| ProtocolError::Unavailable {
            reason: format!("{SPRITES} {operation} transport failed"),
            retry_after: None,
            provider_error: Some(error),
        })?;
        let (head, mut body) = response.into_parts();
        if !head.status.is_success() {
            let mut text = Vec::new();
            // What arrived before a failure still explains the refusal.
            let _ = (&mut body).take(64 << 10).read_to_end(&mut text).await;
            let failure = Failure { vendor: SPRITES, operation: &operation, status: head.status.as_u16(), body: &text, retry_after: None };
            return Err(classify(&failure));
        }
        Ok(body)
    }
}

/// What one changefeed line says: a Sprite's whole record, or its deletion.
#[async_trait]
impl VendorEvents for Sprites {
    async fn event(&self, delivery: VendorDelivery) -> Result<Vec<VendorObservation>> {
        let line: Line = serde_json::from_value(delivery.body).map_err(|_| SPRITES.incomplete("changefeed"))?;
        Ok(match line {
            // The record's time is the change's only when the line says it
            // changed with it: the live run of 2026-12-12 saw `stopping` and
            // `warm_stopped` lines whose `updated_at_ms` was still the time
            // of the record before. A line that does not say states no time.
            Line::Sprite { sprite, changed } => {
                let row = self.environment(*sprite, None)?;
                let timed = changed.iter().any(|field| field == "updated_at_ms" || field == "updated_at");
                vec![VendorObservation {
                    id: row.id,
                    state: Some(row.state),
                    vendor: row.vendor.ok_or_else(|| SPRITES.bad_response())?,
                    timestamp: row.timestamp.filter(|_| timed),
                }]
            }
            // A deletion states no time; Sprites says nothing of who deleted it.
            Line::SpriteDeleted { name } => vec![VendorObservation {
                id: name.into(),
                state: Some(Observation::Gone { cause: None }),
                vendor: VendorState { state: "sprite_deleted".into(), reason: None, tags: None },
                timestamp: None,
            }],
            // The feed's own failure: drydockd opens it again, and lists.
            Line::Error { error, code } => {
                return Err(ProtocolError::unavailable(stream_error("changefeed", error.as_ref(), code.as_deref()).to_string(), None));
            }
            _ => vec![],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(h: &str) -> HostAddress {
        HostAddress::try_from(h.to_owned()).unwrap()
    }
    fn deny(direct: Vec<Destination>) -> EgressRequest {
        EgressRequest::DenyAll { direct }
    }
    fn refusal<T: std::fmt::Debug>(result: Result<T>) -> bool {
        matches!(result, Err(ProtocolError::Refused { .. }))
    }

    // A Sprite's name is the label's letters and digits, lowercase, then a
    // digest of instance and label: within Sprites' 64 bytes, never `--`,
    // and two instances' Sprites for one label never meet.
    #[test]
    fn a_sprite_name_is_the_label_readable_then_a_digest() {
        let name = sprite_name("fly", "Crew/Vessel  1");
        assert!(name.starts_with("crew-vessel-1-"), "{name}");
        assert_ne!(name, sprite_name("other", "Crew/Vessel  1"));
        assert!(sprite_name("fly", "ü/!").starts_with("dd-"));
        for name in [name, sprite_name("fly", &"a-".repeat(100))] {
            assert!(name.len() <= 64 && !name.contains("--"), "{name}");
        }
    }

    // A label is arbitrary text, kept within the characters Sprites' labels
    // take and read back as it was.
    #[test]
    fn a_label_is_encoded_and_decodes_verbatim() {
        let value = "Crew/vessel 1 ü_x:y";
        let label = label(LABEL_TAG, value).unwrap();
        assert_eq!(label, "flotilla.label:Crew_2fvessel_201_20_c3_bc_5fx_3ay");
        assert_eq!(kit::labels::decode(label.strip_prefix("flotilla.label:").unwrap()).as_deref(), Some(value));
    }

    // A label that does not fit Sprites' 128 bytes is refused, not cut.
    #[test]
    fn a_label_past_sprites_length_is_refused() {
        // `flotilla.label:` and 113 bytes is 128; one more is past it.
        assert!(label(LABEL_TAG, &"x".repeat(113)).is_ok());
        assert!(refusal(label(LABEL_TAG, &"x".repeat(114))));
    }

    // A file over Sprites' limit is refused with nothing sent or read.
    #[tokio::test]
    async fn a_file_over_sprites_limit_is_refused_before_any_call() {
        struct Nothing;
        #[async_trait]
        impl Network for Nothing {
            async fn fetch(&self, request: Request) -> std::result::Result<http::Response<Bytes>, String> {
                panic!("sent {} {}", request.method(), request.url())
            }
        }
        #[async_trait]
        impl drydock_provider::Source for Nothing {
            async fn read(&self, _: u64, _: u64) -> std::io::Result<drydock_provider::Pieces> {
                panic!("read")
            }
        }
        let config = ProviderConfiguration { module: "sprites".into(), ..Default::default() };
        let sprites = SpritesModule.configure("fly", &config, Arc::new(Nothing)).await.unwrap();
        let file = GuestFile { path: "/opt/tool".into(), mode: 0o755 };
        let content = Content::read_from(Arc::new(Nothing), FILE_BYTES + 1);
        assert!(refusal(sprites.operations().files.unwrap().put("id", file, content, &Credentials::new(None)).await));
    }

    // A size is Sprites' config in whole vCPUs and GiB; what Sprites cannot
    // grant is refused.
    #[test]
    fn a_size_is_sprites_config_within_its_limits() {
        let size = Size { cpus: 2.0, memory_bytes: 4 * GIB, disk_bytes: Some(20 * GIB) };
        assert_eq!(limits(&size).unwrap(), json!({"max_cpus": 2, "max_ram_gb": 4.0, "max_disk_gb": 20.0}));
        let no_disk = Size { disk_bytes: None, ..size.clone() };
        assert_eq!(limits(&no_disk).unwrap(), json!({"max_cpus": 2, "max_ram_gb": 4.0}));
        for bad in [
            Size { cpus: 17.0, ..size.clone() },
            Size { cpus: 1.5, ..size.clone() },
            Size { memory_bytes: 33 * GIB, ..size.clone() },
            Size { disk_bytes: Some(1025 * GIB), ..size.clone() },
            Size { disk_bytes: Some(0), ..size.clone() },
        ] {
            assert!(refusal(limits(&bad)), "{bad:?}");
        }
    }

    // Open egress is no rules; deny-all is a rule allowing nothing; a host
    // is a domain rule and a host with a port an address rule.
    #[test]
    fn egress_is_sprites_network_rules() {
        assert_eq!(rules(&EgressRequest::Open).unwrap(), None);
        assert_eq!(rules(&deny(vec![])).unwrap(), Some(vec![json!({"domain": "*", "action": "deny"})]));
        let allowed = deny(vec![
            Destination::Host { host: host("example.com") },
            Destination::HostPort { host: host("1.1.1.1"), port: Port::new(443).unwrap() },
        ]);
        assert_eq!(
            rules(&allowed).unwrap(),
            Some(vec![json!({"domain": "example.com", "action": "allow"}), json!({"address": "1.1.1.1", "protocol": "tcp", "port": 443})])
        );
    }

    // What Sprites' rules cannot express is refused: an address range, port
    // 53 (Sprites answers DNS itself) and IPv6.
    #[test]
    fn egress_sprites_cannot_express_is_refused() {
        for destination in [
            Destination::Cidr { cidr: Cidr::try_from("10.0.0.0/8".to_owned()).unwrap() },
            Destination::HostPort { host: host("1.1.1.1"), port: Port::new(53).unwrap() },
            Destination::HostPort { host: host("2001:db8::1"), port: Port::new(443).unwrap() },
        ] {
            assert!(refusal(rules(&deny(vec![destination.clone()]))), "{destination:?}");
        }
    }

    // Both of Sprites' vocabularies map, each stop saying what its status
    // keeps; a status the table lacks is unknown, and a spend limit is a
    // stop by the provider.
    #[test]
    fn statuses_map_to_observations() {
        let stopped = |kept| Observation::Stopped { cause: None, kept: Some(kept) };
        for (status, expected) in [
            ("running", Observation::Running),
            ("warm", stopped(Kept::Disk)),
            ("warm_stopped", stopped(Kept::Disk)),
            ("cold", stopped(Kept::Disk)),
            ("suspended", stopped(Kept::Memory)),
            ("paused", Observation::Stopped { cause: Some(StopCause::PausedByProvider), kept: Some(Kept::Memory) }),
            ("stopping", kit::stopping()),
            ("booting", kit::starting()),
            ("novel", Observation::Unknown { reason: UnknownReason::ProviderStateUnknown }),
        ] {
            assert_eq!(kit::observe(STATES, status), expected, "{status}");
        }
        let mut state = kit::observe(STATES, "cold");
        cause(&mut state, Some(&Reason { reason: Some("spend_limit".into()) }));
        assert_eq!(state, Observation::Stopped { cause: Some(StopCause::PausedByProvider), kept: Some(Kept::Disk) });
        let mut state = kit::observe(STATES, "cold");
        cause(&mut state, Some(&Reason { reason: None }));
        assert_eq!(state, stopped(Kept::Disk));
    }

    // A stream answer is read line by line: blank lines skipped, a line of
    // a type the module does not read kept as other, a changefeed record
    // with the fields it changed, and an `error` line the call's error.
    #[test]
    fn stream_lines_are_parsed() {
        let body = br#"{"type":"heartbeat"}

{"type":"sprite","sprite":{"name":"a","status":"stopping","updated_at_ms":1},"changed":["status"]}
{"type":"sprite","sprite":{"name":"b","status":"running"}}
{"type":"sprite_deleted","name":"c"}
"#;
        let parsed = lines("changefeed", body).unwrap();
        assert!(matches!(parsed[0], Line::Other));
        let Line::Sprite { sprite, changed } = &parsed[1] else { panic!() };
        assert_eq!((&*sprite.status, changed.as_slice()), ("stopping", ["status".to_owned()].as_slice()));
        assert!(matches!(&parsed[2], Line::Sprite { changed, .. } if changed.is_empty()));
        assert!(matches!(parsed[3], Line::SpriteDeleted { .. }));
        assert_eq!(parsed.len(), 4);
        assert!(lines("exec", br#"{"type":"error","error":{"message":"no"}}"#).is_err());
        assert!(lines("exec", b"not json").is_err());
    }
}
