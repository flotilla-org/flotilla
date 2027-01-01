//! The Codex logins this host's `codex-oauth` credentials name: each `auth.json` kept fresh here,
//! and the copy of it a crew gets.
//!
//! Codex refreshes an `auth.json` only on use, and only near its access token's expiry
//! (`proactive_refresh_reason` in codex-rs). A crew's copy carries no refresh token
//! ([`crew_copy`]), so it can never refresh. This module makes the exchange Codex would, halfway
//! through the access token's remaining life, as `scripts/codex-token-refresh` does by hand.
//!
//! A Codex refresh token is used once: of two refreshers holding one, the slower loses the login.
//! So each file has one refresher ([`CodexLoginRefreshers`]), its only writer, and one that is
//! stopped ends between refreshes, never inside one.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Utc};
use flotilla_provider_runtime::atomic_write::{write_atomic_async, Durability};
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::EnvVars;
use flotilla_provider_runtime::HttpClient;
use flotilla_provider_runtime::ReqwestHttpClient;
use flotilla_resources::{Clock, SystemClock};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use tracing::{info, warn};

/// Same token endpoint codex-rs itself refreshes against for a login that records no issuer
/// (`REFRESH_TOKEN_URL` in `codex-rs/login/src/auth/manager.rs`).
const DEFAULT_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
/// Same OAuth client id codex-rs's login manager uses for a login that records none.
const DEFAULT_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

/// The first retry after a transient refresh failure or a failed read, doubling to the cap.
const RETRY_INITIAL: std::time::Duration = std::time::Duration::from_secs(30);
const RETRY_MAXIMUM: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// Mirrors `codex-rs`'s `classify_refresh_token_failure` dead-token codes,
/// also encoded in `scripts/codex-token-refresh`'s `DEAD_REFRESH_TOKEN_REASONS`.
const DEAD_REFRESH_TOKEN_REASONS: &[&str] = &["refresh_token_expired", "refresh_token_reused", "refresh_token_invalidated"];

#[derive(Debug, Default, Clone)]
struct CodexRefreshResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    id_token: Option<String>,
}

/// A refresh attempt failed. Mirrors the three-way classification
/// `scripts/codex-token-refresh` uses (`EXIT_LOCAL`/`EXIT_PERMANENT`/`EXIT_TRANSIENT`)
/// so a WARN log line tells an operator whether a retry may mend it or whether
/// the file needs a fresh login.
#[derive(Debug)]
enum CodexRefreshFailure {
    /// Local problem with the `auth.json` itself (invalid, no refresh
    /// token, or a write failure) — not the token endpoint's fault.
    Local(String),
    /// The refresh token is dead (expired, already rotated by another
    /// refresher, or revoked); an operator must log in again.
    DeadRefreshToken(String),
    /// A network or server hiccup; safe to retry.
    Transient(String),
    /// The file could not be read, or no longer held the login that fell due, so nothing was
    /// exchanged.
    Changed,
    /// A new login was written while this one was being refreshed: the new one is kept.
    Superseded,
}

impl std::fmt::Display for CodexRefreshFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local(message) => write!(formatter, "local: {message}"),
            Self::DeadRefreshToken(message) => write!(formatter, "dead refresh token: {message}"),
            Self::Transient(message) => write!(formatter, "transient: {message}"),
            Self::Changed => write!(formatter, "the file changed or could not be read before its login was refreshed"),
            Self::Superseded => write!(formatter, "a new login replaced the one being refreshed"),
        }
    }
}

/// Where one refresh is sent, and as which OAuth client.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TokenEndpoint {
    url: String,
    client_id: String,
}

/// The authority a login recorded when its refresh token was issued (`tokens.oauth_provenance`,
/// `AccountOAuthProvenance` in `codex-rs/login/src/token_data.rs`). Older logins record none.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OAuthProvenance {
    issuer: String,
    client_id: String,
}

impl OAuthProvenance {
    fn of(auth: &Value) -> Option<Self> {
        let provenance = auth.get("tokens")?.get("oauth_provenance")?;
        let field = |name: &str| provenance.get(name).and_then(Value::as_str).map(str::to_string);
        Some(Self { issuer: field("issuer")?, client_id: field("client_id")? })
    }

    fn token_url(&self) -> String {
        format!("{}/oauth/token", self.issuer.trim_end_matches('/'))
    }
}

/// The overrides codex-rs honours when choosing a refresh's endpoint, read once from the
/// environment (`refresh_token_endpoint` and `oauth_client_id` in
/// `codex-rs/login/src/auth/manager.rs`).
#[derive(Clone, Debug)]
struct TokenEndpoints {
    url_override: Option<String>,
    client_id: String,
}

impl TokenEndpoints {
    fn from_env(env: &dyn EnvVars) -> Self {
        let url_override = env.get("CODEX_REFRESH_TOKEN_URL_OVERRIDE").filter(|value| !value.is_empty());
        let client_id = env
            .get("CODEX_APP_SERVER_LOGIN_CLIENT_ID")
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_CLIENT_ID.to_string());
        Self { url_override, client_id }
    }

    /// The URL override, else the login's recorded issuer, else the default; the login's
    /// recorded client, else the configured one.
    fn for_login(&self, provenance: Option<&OAuthProvenance>) -> TokenEndpoint {
        let url = self
            .url_override
            .clone()
            .or_else(|| provenance.map(OAuthProvenance::token_url))
            .unwrap_or_else(|| DEFAULT_TOKEN_URL.to_string());
        let client_id = provenance.map_or_else(|| self.client_id.clone(), |provenance| provenance.client_id.clone());
        TokenEndpoint { url, client_id }
    }
}

#[async_trait]
trait CodexTokenRefresher: Send + Sync {
    async fn refresh(&self, endpoint: &TokenEndpoint, refresh_token: &str) -> Result<CodexRefreshResponse, CodexRefreshFailure>;
}

struct RealCodexTokenRefresher {
    http: Arc<dyn HttpClient>,
}

#[async_trait]
impl CodexTokenRefresher for RealCodexTokenRefresher {
    async fn refresh(&self, endpoint: &TokenEndpoint, refresh_token: &str) -> Result<CodexRefreshResponse, CodexRefreshFailure> {
        let body = serde_json::json!({
            "grant_type": "refresh_token",
            "client_id": endpoint.client_id,
            "refresh_token": refresh_token,
        });
        let request = rigging_tls::client()
            .post(&endpoint.url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .json(&body)
            .build()
            .map_err(|error| CodexRefreshFailure::Transient(format!("build refresh request: {error}")))?;
        let label = ChannelLabel::http_from_url(&endpoint.url);
        let response = self
            .http
            .execute(request, &label)
            .await
            .map_err(|error| CodexRefreshFailure::Transient(format!("refresh request: {error}")))?;
        let status = response.status();
        let body_bytes = response.body().clone();
        if status.is_success() {
            let parsed: Value = serde_json::from_slice(&body_bytes)
                .map_err(|error| CodexRefreshFailure::Transient(format!("token endpoint returned an unparseable response: {error}")))?;
            let Some(parsed) = parsed.as_object() else {
                return Err(CodexRefreshFailure::Transient("token endpoint returned an unexpected response shape".to_string()));
            };
            let field = |name: &str| parsed.get(name).and_then(Value::as_str).filter(|value| !value.is_empty()).map(str::to_string);
            let response = CodexRefreshResponse {
                access_token: field("access_token"),
                refresh_token: field("refresh_token"),
                id_token: field("id_token"),
            };
            if response.access_token.is_none() && response.refresh_token.is_none() && response.id_token.is_none() {
                return Err(CodexRefreshFailure::Transient("token endpoint returned no tokens to update".to_string()));
            }
            return Ok(response);
        }
        let detail: Option<Value> = serde_json::from_slice(&body_bytes).ok();
        let code = detail.as_ref().and_then(|detail| detail.get("error")).and_then(Value::as_str).map(str::to_lowercase);
        if let Some(code) = code.as_deref() {
            if DEAD_REFRESH_TOKEN_REASONS.contains(&code) {
                return Err(CodexRefreshFailure::DeadRefreshToken(code.to_string()));
            }
            if status.as_u16() == 400 && code == "invalid_grant" {
                return Err(CodexRefreshFailure::DeadRefreshToken("refresh token was rejected (invalid_grant)".to_string()));
            }
        }
        if status.as_u16() == 401 {
            return Err(CodexRefreshFailure::DeadRefreshToken("token endpoint rejected the refresh token (401)".to_string()));
        }
        Err(CodexRefreshFailure::Transient(format!("token endpoint returned HTTP {status}")))
    }
}

/// The refreshers of the files this host's Codex logins are in: one for each file.
pub struct CodexLoginRefreshers {
    endpoints: TokenEndpoints,
    refresher: Arc<dyn CodexTokenRefresher>,
    clock: Arc<dyn Clock>,
    rotated: mpsc::UnboundedSender<PathBuf>,
    running: BTreeMap<PathBuf, Running>,
    _client_held: Option<rigging_alloc::held::Claim>,
}

/// A refresher at work. Dropped, it ends at its next wait.
struct Running {
    _stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl CodexLoginRefreshers {
    /// Refreshers that say on `rotated` which file holds a new live login, whether a refresh or
    /// an operator wrote it. Each refresh's endpoint is chosen as codex-rs chooses it, from the
    /// login and the same `CODEX_REFRESH_TOKEN_URL_OVERRIDE` and `CODEX_APP_SERVER_LOGIN_CLIENT_ID`.
    pub fn new(env: &dyn EnvVars, rotated: mpsc::UnboundedSender<PathBuf>) -> Self {
        let (http, held) = rigging_alloc::held::made("Codex token client", || Arc::new(ReqwestHttpClient::new()));
        let refresher = Arc::new(RealCodexTokenRefresher { http });
        Self { _client_held: Some(held), ..Self::new_with_refresher(env, refresher, Arc::new(SystemClock), rotated) }
    }

    fn new_with_refresher(
        env: &dyn EnvVars,
        refresher: Arc<dyn CodexTokenRefresher>,
        clock: Arc<dyn Clock>,
        rotated: mpsc::UnboundedSender<PathBuf>,
    ) -> Self {
        Self { endpoints: TokenEndpoints::from_env(env), refresher, clock, rotated, running: BTreeMap::new(), _client_held: None }
    }

    /// Refreshes `files` and no other from here on. A refresher whose file is not among them has
    /// ended when this returns, a refresh under way finished; one whose file still is runs on.
    pub async fn follow(&mut self, files: &BTreeSet<PathBuf>) {
        let ended: Vec<PathBuf> = self.running.keys().filter(|path| !files.contains(*path)).cloned().collect();
        for path in ended {
            let Some(Running { _stop, task }) = self.running.remove(&path) else { continue };
            drop(_stop);
            if let Err(error) = task.await {
                warn!(path = %path.display(), %error, "a Codex login's refresher failed");
            }
        }
        for path in files {
            if self.running.contains_key(path) {
                continue;
            }
            let (stop, stopped) = oneshot::channel();
            let login = CodexLoginRefresher {
                auth_path: path.clone(),
                endpoints: self.endpoints.clone(),
                refresher: Arc::clone(&self.refresher),
                clock: Arc::clone(&self.clock),
            };
            let (rotated, file) = (self.rotated.clone(), path.clone());
            let task = tokio::spawn(login.run(stopped, move || drop(rotated.send(file.clone()))));
            self.running.insert(path.clone(), Running { _stop: stop, task });
        }
    }
}

/// Keeps one `auth.json` fresh by direct OAuth `grant_type=refresh_token`.
struct CodexLoginRefresher {
    auth_path: PathBuf,
    endpoints: TokenEndpoints,
    refresher: Arc<dyn CodexTokenRefresher>,
    clock: Arc<dyn Clock>,
}

impl CodexLoginRefresher {
    /// Exchanges the refresh token of `due`, the login that fell due, once and writes what came
    /// back, giving what it wrote and naming what it rotated. A file that holds anything else by
    /// now is left alone: `due` may have been read half written, and when the login that followed
    /// is due is not known yet.
    async fn refresh_once(&self, due: Option<&Held>) -> Result<(Held, Vec<&'static str>), CodexRefreshFailure> {
        let raw = match tokio::fs::read(&self.auth_path).await {
            Ok(raw) if due.map(|due| due.digest) == Some(Held::of(&raw).digest) => raw,
            _ => return Err(CodexRefreshFailure::Changed),
        };
        let mut auth: Value = serde_json::from_slice(&raw)
            .map_err(|error| CodexRefreshFailure::Local(format!("auth.json at {} is not valid JSON: {error}", self.auth_path.display())))?;
        let refresh_token = extract_refresh_token(&auth)?;
        let provenance = OAuthProvenance::of(&auth);
        let endpoint = self.endpoints.for_login(provenance.as_ref());
        let response = self.refresher.refresh(&endpoint, &refresh_token).await?;
        let rotated_fields = apply_refresh(&mut auth, &response, self.clock.now())?;
        // codex-rs keeps the recorded authority only while the refresh went to it.
        if provenance.is_some_and(|provenance| provenance.token_url() != endpoint.url) {
            if let Some(tokens) = auth.get_mut("tokens").and_then(Value::as_object_mut) {
                tokens.remove("oauth_provenance");
            }
        }
        // An operator's login written meanwhile is newer than what this refresh made of the old one.
        if tokio::fs::read(&self.auth_path).await.is_ok_and(|now| now != raw) {
            return Err(CodexRefreshFailure::Superseded);
        }
        let written = write_auth_atomic(&self.auth_path, &auth).await?;
        Ok((written, rotated_fields))
    }

    /// Keeps the file fresh as its sole writer until `stopped` resolves, which it looks at only
    /// between refreshes.
    ///
    /// A refresh falls due halfway through the access token's remaining life, so a failed one
    /// has the other half to be retried in before crews' copies expire. A transient failure is
    /// retried at a backoff until the token expires. A dead refresh token, a local fault or an
    /// expired token waits for the file to hold another login, as an operator's new one. `rotated`
    /// is called whenever the file has a new live login, or a live one after it could not be read.
    ///
    /// A failed read says nothing of the login: the one held, and when it is due, are kept until
    /// the file is read again, so a good login stays due. One whose refresh token is spent is never
    /// due again, whatever the file held meanwhile.
    async fn run(self, mut stopped: oneshot::Receiver<()>, rotated: impl Fn() + Send) {
        let (changes, mut changed) = mpsc::unbounded_channel();
        // The first read is made as a change would bring it.
        let _ = changes.send(());
        let mut _watcher = None;
        let mut held: Option<Held> = None;
        let mut next = None;
        // The digest of the last login whose refresh token was used, or cannot be.
        let mut spent = None;
        let mut failures = 0u32;
        let mut reading = Reading::First;
        loop {
            let wake = match reading {
                Reading::First => None,
                Reading::Done => next,
                Reading::Failed { retry_at, .. } => retry_at,
            };
            let due = tokio::select! {
                biased;
                _ = &mut stopped => return,
                Some(()) = changed.recv() => {
                    while changed.try_recv().is_ok() {}
                    false
                }
                () = sleep_until(wake, &*self.clock) => matches!(reading, Reading::Done),
            };
            if !due {
                // Watched before it is read, so no change after the read is missed.
                _watcher = self.watch(&changes);
                let seen = match read_held(&self.auth_path).await {
                    Ok(seen) => seen,
                    Err(error) => {
                        let attempts = match reading {
                            Reading::Failed { attempts, .. } => attempts.saturating_add(1),
                            Reading::First | Reading::Done => 1,
                        };
                        // A watched file that is missing raises an event as it comes back. Nothing
                        // is sure to follow any other failure, such as too many open files.
                        let awaited = error.kind() == std::io::ErrorKind::NotFound && _watcher.is_some();
                        let retry_at = (!awaited).then(|| self.clock.now() + backoff(attempts));
                        reading = Reading::Failed { attempts, retry_at };
                        warn!(path = %self.auth_path.display(), %error, attempts, ?retry_at, "cannot read a Codex login");
                        continue;
                    }
                };
                let before = std::mem::replace(&mut reading, Reading::Done);
                // The same bytes are this refresher's own write, or a change that left them as they were.
                let new = held.as_ref().map(|held| held.digest) != Some(seen.digest);
                if new {
                    next = (spent != Some(seen.digest)).then(|| due_at(&seen, self.clock.now()));
                    failures = 0;
                }
                let announced = match before {
                    Reading::First => false,
                    Reading::Done => new,
                    Reading::Failed { .. } => true,
                };
                if announced {
                    info!(path = %self.auth_path.display(), new, "read a Codex login from disk");
                    if seen.live(self.clock.now()) {
                        rotated();
                    }
                }
                held = Some(seen);
                continue;
            }
            let expired_at = held.as_ref().and_then(|held| held.expires_at);
            let refreshed = self.refresh_once(held.as_ref()).await;
            if !matches!(refreshed, Err(CodexRefreshFailure::Changed | CodexRefreshFailure::Transient(_))) {
                spent = held.as_ref().map(|held| held.digest);
            }
            match refreshed {
                Ok((written, rotated_fields)) => {
                    let (expires_at, live) = (written.expires_at, written.live(self.clock.now()));
                    info!(path = %self.auth_path.display(), rotated = ?rotated_fields, access_token_expires_at = ?expires_at, "refreshed a Codex login");
                    if expires_at > expired_at && live {
                        failures = 0;
                        next = Some(due_at(&written, self.clock.now()));
                    } else {
                        // The login lives no longer for it: asking again at once would ask without end.
                        failures = failures.saturating_add(1);
                        next = retry_at(failures, expires_at, self.clock.now());
                    }
                    held = Some(written);
                    if live {
                        rotated();
                    }
                }
                Err(CodexRefreshFailure::Changed) => {
                    // Read again before anything else. Still due if the file holds the same login.
                    let _ = changes.send(());
                }
                Err(CodexRefreshFailure::Superseded) => {
                    // The held login's refresh token is spent: never due again.
                    next = None;
                    let _ = changes.send(());
                }
                Err(error) => {
                    failures = failures.saturating_add(1);
                    next = match error {
                        CodexRefreshFailure::Transient(_) => retry_at(failures, expired_at, self.clock.now()),
                        _ => None,
                    };
                    warn!(path = %self.auth_path.display(), %error, attempts = failures, retry_at = ?next, "failed to refresh a Codex login");
                }
            }
        }
    }

    /// Watches the file and its directory: a refresh replaces the file, while a login may write
    /// it in place, which kqueue sees only through a watch on the file itself. While the
    /// directory is missing, its nearest ancestor is watched for it. Each change ends what the
    /// old watch can see, so each is followed by a new one.
    fn watch(&self, changes: &mpsc::UnboundedSender<()>) -> Option<RecommendedWatcher> {
        let nearest = || self.auth_path.ancestors().skip(1).find(|directory| directory.is_dir());
        let directory = nearest()?;
        let (file, changed) = (self.auth_path.clone(), changes.clone());
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            // An error may hide a change: read the file again. An access cannot change it, and
            // inotify reports this refresher's own reads as opens, so acting on one would spin.
            if event.map_or(true, |event| {
                !matches!(event.kind, EventKind::Access(_))
                    && event.paths.iter().filter_map(|path| path.file_name()).any(|name| file.iter().any(|part| part == name))
            }) {
                let _ = changed.send(());
            }
        });
        let watched = watcher.and_then(|mut watcher| {
            watcher.watch(directory, RecursiveMode::NonRecursive)?;
            if self.auth_path.is_file() {
                watcher.watch(&self.auth_path, RecursiveMode::NonRecursive)?;
            }
            Ok(watcher)
        });
        // A directory made before the watch began would not be seen.
        if watched.is_ok() && nearest() != Some(directory) {
            return self.watch(changes);
        }
        watched
            .inspect_err(|error| {
                warn!(directory = %directory.display(), %error, "not watching a Codex login; only a restart notices a new one");
            })
            .ok()
    }
}

/// How the last read of the file went.
#[derive(Clone, Copy)]
enum Reading {
    /// Not read yet.
    First,
    Done,
    /// It failed, `attempts` times in a row. Read again at `retry_at`; with none, an event follows.
    Failed {
        attempts: u32,
        retry_at: Option<DateTime<Utc>>,
    },
}

/// What the refresher last saw in the file: a digest of its bytes, never the tokens, and when
/// its access token expires, if that can be read.
#[derive(Clone, Debug, PartialEq)]
struct Held {
    digest: [u8; 32],
    expires_at: Option<DateTime<Utc>>,
}

impl Held {
    fn of(raw: &[u8]) -> Self {
        let expires_at = serde_json::from_slice::<Value>(raw)
            .ok()
            .and_then(|auth| auth.get("tokens")?.get("access_token")?.as_str().and_then(decode_jwt_exp));
        Self { digest: Sha256::digest(raw).into(), expires_at }
    }

    /// Whether the access token can still be used at `now`: an expiry that cannot be read says not.
    fn live(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|expires_at| now < expires_at)
    }
}

/// The file as it is now.
async fn read_held(path: &Path) -> std::io::Result<Held> {
    Ok(Held::of(&tokio::fs::read(path).await?))
}

/// Whether the file at `path` has a login a crew could use at `now`.
pub(crate) async fn is_live(path: &Path, now: DateTime<Utc>) -> bool {
    read_held(path).await.is_ok_and(|held| held.live(now))
}

/// A crew's copy of the login at `path`: its `auth.json` with the refresh token blanked, so this
/// host's refresher alone ever holds it. Refused once the access token has expired.
///
/// codex-rs requires the field but accepts it empty (`TokenData::refresh_token` in
/// `codex-rs/login/src/token_data.rs`, read at the release flotilla-agent's `CODEX_VERIFIED`
/// names), loading the copy as ChatGPT auth that runs on its access token. A refresh it then
/// attempts sends the empty token, which the endpoint rejects. A crew's `logout` revokes the
/// shared access token in place of the absent refresh token (`revocable_token` in
/// `codex-rs/login/src/auth/revoke.rs`), which every crew on the account holds until the next
/// rotation. However long deliveries fail, a copy fails closed at its access token's expiry.
pub(crate) async fn crew_copy(path: &Path, now: DateTime<Utc>) -> Result<String, String> {
    let raw = tokio::fs::read(path).await.map_err(|error| format!("read the Codex login at {}: {error}", path.display()))?;
    if !Held::of(&raw).live(now) {
        return Err(format!("the Codex login at {} has expired and could not be refreshed: log in again", path.display()));
    }
    copy_without_refresh_token(&raw).map_err(|error| format!("the Codex login at {} {error}", path.display()))
}

fn copy_without_refresh_token(login: &[u8]) -> Result<String, String> {
    let mut auth: Value = serde_json::from_slice(login).map_err(|_| "is not valid JSON".to_string())?;
    if let Some(tokens) = auth.get_mut("tokens").and_then(Value::as_object_mut) {
        tokens.insert("refresh_token".to_string(), Value::String(String::new()));
    }
    serde_json::to_string_pretty(&auth).map_err(|error| format!("cannot be copied: {error}"))
}

/// The `auth.json` that logs Codex in with an API key: codex-rs takes one with no recorded mode
/// and a key to be an API-key login (`AuthDotJson::resolved_mode` in
/// `codex-rs/login/src/auth/manager.rs`).
pub(crate) fn api_key_login(key: &str) -> String {
    serde_json::json!({ "OPENAI_API_KEY": key }).to_string()
}

/// Halfway through the access token's remaining life; now once it has expired, or when its expiry
/// cannot be read.
fn due_at(held: &Held, now: DateTime<Utc>) -> DateTime<Utc> {
    let left = held.expires_at.map_or(chrono::TimeDelta::zero(), |expires_at| expires_at - now);
    now + left.max(chrono::TimeDelta::zero()) / 2
}

/// How long to wait after `failures` failures in a row.
fn backoff(failures: u32) -> chrono::TimeDelta {
    let delay = RETRY_INITIAL.saturating_mul(1 << failures.saturating_sub(1).min(8)).min(RETRY_MAXIMUM);
    chrono::TimeDelta::from_std(delay).unwrap_or_default()
}

/// When to retry after `failures` transient failures in a row: at the backoff, while that is
/// before the access token expires.
fn retry_at(failures: u32, expires_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let at = now + backoff(failures);
    expires_at.is_some_and(|expires_at| at < expires_at).then_some(at)
}

async fn sleep_until(at: Option<DateTime<Utc>>, clock: &dyn Clock) {
    match at {
        Some(at) => tokio::time::sleep((at - clock.now()).to_std().unwrap_or_default()).await,
        None => std::future::pending().await,
    }
}

fn extract_refresh_token(auth: &Value) -> Result<String, CodexRefreshFailure> {
    auth.get("tokens")
        .and_then(|tokens| tokens.get("refresh_token"))
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .ok_or_else(|| CodexRefreshFailure::Local("auth.json has no tokens.refresh_token".to_string()))
}

fn apply_refresh(auth: &mut Value, response: &CodexRefreshResponse, now: DateTime<Utc>) -> Result<Vec<&'static str>, CodexRefreshFailure> {
    let Some(tokens) = auth.get_mut("tokens").and_then(Value::as_object_mut) else {
        return Err(CodexRefreshFailure::Local("auth.json 'tokens' field is not an object".to_string()));
    };
    let mut rotated = Vec::new();
    for (name, value) in
        [("access_token", &response.access_token), ("refresh_token", &response.refresh_token), ("id_token", &response.id_token)]
    {
        if let Some(value) = value {
            tokens.insert(name.to_string(), Value::String(value.clone()));
            rotated.push(name);
        }
    }
    if rotated.is_empty() {
        return Err(CodexRefreshFailure::Transient("token endpoint returned no tokens to update".to_string()));
    }
    let Some(root) = auth.as_object_mut() else {
        return Err(CodexRefreshFailure::Local("auth.json root is not an object".to_string()));
    };
    root.insert("last_refresh".to_string(), Value::String(now.to_rfc3339_opts(chrono::SecondsFormat::Micros, true)));
    Ok(rotated)
}

/// Writes `auth`, giving the login the file then holds.
async fn write_auth_atomic(path: &Path, auth: &Value) -> Result<Held, CodexRefreshFailure> {
    let mut contents = serde_json::to_vec_pretty(auth).map_err(|error| CodexRefreshFailure::Local(format!("encode auth.json: {error}")))?;
    contents.push(b'\n');
    let written = Held::of(&contents);
    // Never group or other readable, even briefly: the file holds the freshly rotated OAuth tokens.
    write_atomic_async(path, contents, Some(0o600), Durability::File)
        .await
        .map_err(|error| CodexRefreshFailure::Local(format!("write auth.json at {}: {error}", path.display())))?;
    Ok(written)
}

/// The token's `exp` claim, if it can be read.
fn decode_jwt_exp(token: &str) -> Option<DateTime<Utc>> {
    let payload = token.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: Value = serde_json::from_slice(&decoded).ok()?;
    let exp = claims.get("exp")?.as_i64()?;
    DateTime::from_timestamp(exp, 0)
}

#[cfg(test)]
mod tests {
    // HTTP audit (#1512): the ChatGPT OAuth refresh endpoint is a first-party
    // Codex consumer endpoint, without a published service request contract for
    // this adapter. A fabricated enforcing server would claim rules we cannot
    // substantiate, and recording refreshes would capture live rotating tokens.
    // Neither applies here; fixed responses below cover decoding/classification,
    // not compatibility with the remote OAuth service.
    use std::{collections::VecDeque, os::unix::fs::PermissionsExt, sync::Mutex as StdMutex};

    use chrono::Duration;
    use flotilla_provider_runtime::busy::busy;
    use flotilla_store_testkit::PausedClock;
    use tempfile::TempDir;

    use super::*;

    struct FakeCodexTokenRefresher {
        responses: StdMutex<VecDeque<Result<CodexRefreshResponse, CodexRefreshFailure>>>,
        requests: StdMutex<Vec<(TokenEndpoint, String)>>,
    }

    #[async_trait]
    impl CodexTokenRefresher for FakeCodexTokenRefresher {
        async fn refresh(&self, endpoint: &TokenEndpoint, refresh_token: &str) -> Result<CodexRefreshResponse, CodexRefreshFailure> {
            self.requests.lock().expect("requests lock").push((endpoint.clone(), refresh_token.to_string()));
            self.responses.lock().expect("responses lock").pop_front().expect("unexpected refresh call")
        }
    }

    struct TestEnv(&'static [(&'static str, &'static str)]);

    impl EnvVars for TestEnv {
        fn get(&self, key: &str) -> Option<String> {
            self.0.iter().find(|(name, _)| *name == key).map(|(_, value)| value.to_string())
        }
    }

    const NO_ENV: TestEnv = TestEnv(&[]);

    fn refresher_of(
        auth_path: PathBuf,
        env: &dyn EnvVars,
        refresher: Arc<dyn CodexTokenRefresher>,
        clock: Arc<dyn Clock>,
    ) -> CodexLoginRefresher {
        CodexLoginRefresher { auth_path, endpoints: TokenEndpoints::from_env(env), refresher, clock }
    }

    fn jwt_with_exp(exp: DateTime<Utc>) -> String {
        let header = URL_SAFE_NO_PAD.encode(b"{}");
        let payload = URL_SAFE_NO_PAD.encode(serde_json::json!({ "exp": exp.timestamp() }).to_string());
        format!("{header}.{payload}.signature")
    }

    fn write_auth_file(dir: &TempDir, refresh_token: &str, access_token: &str) -> PathBuf {
        let path = dir.path().join("auth.json");
        let contents = serde_json::json!({
            "tokens": {
                "access_token": access_token,
                "refresh_token": refresh_token,
                "id_token": "id-token-original",
            },
            "last_refresh": null,
        });
        std::fs::write(&path, serde_json::to_string_pretty(&contents).expect("serialize auth fixture")).expect("write auth fixture");
        path
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_once_rotates_tokens_and_reports_the_new_expiry() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_auth_file(&dir, "refresh-token-one", &jwt_with_exp(flotilla_resources::clock::now()));
        let new_expiry = flotilla_resources::clock::now() + Duration::hours(1);
        let refresher = Arc::new(FakeCodexTokenRefresher {
            responses: StdMutex::new(VecDeque::from([Ok(CodexRefreshResponse {
                access_token: Some(jwt_with_exp(new_expiry)),
                refresh_token: Some("refresh-token-two".to_string()),
                id_token: None,
            })])),
            requests: StdMutex::new(Vec::new()),
        });
        let login = refresher_of(path.clone(), &NO_ENV, refresher.clone(), Arc::new(PausedClock::start()));

        let (_, rotated_fields) = login.refresh_once(read_held(&path).await.ok().as_ref()).await.expect("refresh succeeds");

        let default = TokenEndpoint { url: DEFAULT_TOKEN_URL.to_string(), client_id: DEFAULT_CLIENT_ID.to_string() };
        assert_eq!(refresher.requests.lock().expect("requests lock").as_slice(), [(default, "refresh-token-one".to_string())]);
        assert_eq!(rotated_fields, vec!["access_token", "refresh_token"]);
        assert_eq!(read_held(&path).await.expect("login").expires_at.expect("expiry").timestamp(), new_expiry.timestamp());

        let rotated: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read rotated auth")).expect("parse rotated auth");
        assert_eq!(rotated["tokens"]["refresh_token"], "refresh-token-two");
        assert_eq!(rotated["tokens"]["id_token"], "id-token-original", "fields absent from the response are left untouched");
        assert!(rotated["last_refresh"].is_string());
        let mode = std::fs::metadata(&path).expect("rotated auth metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the rotated file must never be group/other readable, even briefly");
    }

    /// A login as `codex login` writes it, recording the authority that issued its refresh token.
    fn write_login_with_provenance(dir: &TempDir) -> PathBuf {
        let path = write_auth_file(dir, "refresh-token-one", &jwt_with_exp(flotilla_resources::clock::now()));
        let mut auth: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read auth")).expect("parse auth");
        auth["tokens"]["oauth_provenance"] = serde_json::json!({ "issuer": "https://issuer.example/", "client_id": "app_recorded" });
        auth["tokens"]["login_owner_id"] = serde_json::json!("login-one");
        std::fs::write(&path, serde_json::to_string_pretty(&auth).expect("serialize auth")).expect("write auth");
        path
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_refreshes_against_the_authority_it_records() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_login_with_provenance(&dir);
        let refresher = fake(vec![rotated_to(flotilla_resources::clock::now() + Duration::hours(1))]);
        let env = TestEnv(&[("CODEX_APP_SERVER_LOGIN_CLIENT_ID", "app_configured")]);
        let login = refresher_of(path.clone(), &env, refresher.clone(), Arc::new(PausedClock::start()));

        login.refresh_once(read_held(&path).await.ok().as_ref()).await.expect("refresh succeeds");

        let recorded = TokenEndpoint { url: "https://issuer.example/oauth/token".to_string(), client_id: "app_recorded".to_string() };
        assert_eq!(refresher.requests.lock().expect("requests lock")[0].0, recorded);
        let rotated: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read rotated auth")).expect("parse rotated auth");
        assert_eq!(rotated["tokens"]["oauth_provenance"]["issuer"], "https://issuer.example/");
        assert_eq!(rotated["tokens"]["login_owner_id"], "login-one", "rotation preserves the login's identity");
    }

    #[tokio::test(start_paused = true)]
    async fn a_url_override_takes_a_refresh_elsewhere_and_forgets_the_recorded_authority() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_login_with_provenance(&dir);
        let refresher = fake(vec![rotated_to(flotilla_resources::clock::now() + Duration::hours(1))]);
        let env = TestEnv(&[("CODEX_REFRESH_TOKEN_URL_OVERRIDE", "https://override.example/token")]);
        let login = refresher_of(path.clone(), &env, refresher.clone(), Arc::new(PausedClock::start()));

        login.refresh_once(read_held(&path).await.ok().as_ref()).await.expect("refresh succeeds");

        let overridden = TokenEndpoint { url: "https://override.example/token".to_string(), client_id: "app_recorded".to_string() };
        assert_eq!(refresher.requests.lock().expect("requests lock")[0].0, overridden);
        let rotated: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read rotated auth")).expect("parse rotated auth");
        assert!(rotated["tokens"].get("oauth_provenance").is_none(), "the new token was not issued by the recorded authority");
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_once_reports_a_dead_refresh_token_without_writing() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_auth_file(&dir, "refresh-token-one", &jwt_with_exp(flotilla_resources::clock::now()));
        let refresher = Arc::new(FakeCodexTokenRefresher {
            responses: StdMutex::new(VecDeque::from([Err(CodexRefreshFailure::DeadRefreshToken("refresh_token_expired".to_string()))])),
            requests: StdMutex::new(Vec::new()),
        });
        let login = refresher_of(path.clone(), &NO_ENV, refresher, Arc::new(PausedClock::start()));

        let failure = login.refresh_once(read_held(&path).await.ok().as_ref()).await.expect_err("refresh fails");

        assert!(matches!(failure, CodexRefreshFailure::DeadRefreshToken(_)));
        let untouched: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read auth")).expect("parse auth");
        assert_eq!(untouched["tokens"]["refresh_token"], "refresh-token-one", "a rejected refresh must not touch the file on disk");
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_once_exchanges_nothing_for_a_missing_auth_file() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("missing").join("auth.json");
        let refresher =
            Arc::new(FakeCodexTokenRefresher { responses: StdMutex::new(VecDeque::new()), requests: StdMutex::new(Vec::new()) });
        let login = refresher_of(path.clone(), &NO_ENV, refresher.clone(), Arc::new(PausedClock::start()));

        let failure = login.refresh_once(read_held(&path).await.ok().as_ref()).await.expect_err("refresh fails");

        assert!(matches!(failure, CodexRefreshFailure::Changed));
        assert!(refresher.requests.lock().expect("requests lock").is_empty(), "a missing local file must never reach the token endpoint");
    }

    fn fake(responses: Vec<Result<CodexRefreshResponse, CodexRefreshFailure>>) -> Arc<FakeCodexTokenRefresher> {
        Arc::new(FakeCodexTokenRefresher { responses: StdMutex::new(responses.into()), requests: StdMutex::new(Vec::new()) })
    }

    fn rotated_to(expires_at: DateTime<Utc>) -> Result<CodexRefreshResponse, CodexRefreshFailure> {
        Ok(CodexRefreshResponse {
            access_token: Some(jwt_with_exp(expires_at)),
            refresh_token: Some("refresh-token-two".into()),
            id_token: None,
        })
    }

    /// Runs the refresher over `path` on a clock that moves with tokio's, reporting each rotation
    /// on the returned channel.
    fn run(path: PathBuf, refresher: Arc<FakeCodexTokenRefresher>) -> (tokio::task::JoinHandle<()>, mpsc::UnboundedReceiver<()>) {
        run_on(path, refresher, Arc::new(PausedClock::start()))
    }

    /// [`run`] on `clock`, for a test that writes a login's expiry after time has moved.
    fn run_on(
        path: PathBuf,
        refresher: Arc<dyn CodexTokenRefresher>,
        clock: Arc<dyn Clock>,
    ) -> (tokio::task::JoinHandle<()>, mpsc::UnboundedReceiver<()>) {
        let (rotations, rotated) = mpsc::unbounded_channel();
        let login = refresher_of(path, &NO_ENV, refresher, clock);
        let task = tokio::spawn(async move {
            // Held for as long as the refresher runs.
            let (_stop, stopped) = oneshot::channel();
            login
                .run(stopped, move || {
                    let _ = rotations.send(());
                })
                .await;
        });
        (task, rotated)
    }

    fn requests(refresher: &FakeCodexTokenRefresher) -> usize {
        refresher.requests.lock().expect("requests lock").len()
    }

    #[tokio::test(start_paused = true)]
    async fn run_refreshes_halfway_through_the_access_tokens_remaining_life() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_auth_file(&dir, "refresh-token-one", &jwt_with_exp(flotilla_resources::clock::now() + Duration::hours(2)));
        let refresher = fake(vec![rotated_to(flotilla_resources::clock::now() + Duration::hours(2))]);
        let started = tokio::time::Instant::now();
        let (task, mut rotated) = run(path, refresher.clone());

        rotated.recv().await.expect("the refresh is announced");

        let waited = started.elapsed();
        assert!((59 * 60..=61 * 60).contains(&waited.as_secs()), "refreshed after {waited:?}, not halfway through two hours");
        assert_eq!(requests(&refresher), 1);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_written_in_place_after_a_refresh_replaced_the_file_is_seen() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_auth_file(&dir, "refresh-token-one", &jwt_with_exp(flotilla_resources::clock::now() + Duration::seconds(2)));
        let refresher = fake(vec![rotated_to(flotilla_resources::clock::now() + Duration::hours(8))]);
        let (task, mut rotated) = run(path, refresher.clone());
        rotated.recv().await.expect("the refresh is announced");

        // The watch's thread is work the runtime cannot see: time must not jump to the next refresh.
        let _watching = busy();
        write_auth_file(&dir, "refresh-token-new", &jwt_with_exp(flotilla_resources::clock::now() + Duration::hours(8)));

        rotated.recv().await.expect("a login written in place is announced");
        assert_eq!(requests(&refresher), 1, "the refresher's own replacement is not a new login");
        task.abort();
    }

    /// A clock that runs `then` as it is next asked the time. The refresher asks once it has read
    /// the file, and as it puts off a read that failed.
    struct AsksOnce {
        clock: PausedClock,
        then: StdMutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl AsksOnce {
        fn start() -> Arc<Self> {
            Arc::new(Self { clock: PausedClock::start(), then: StdMutex::new(None) })
        }

        fn arm(&self, then: impl FnOnce() + Send + 'static) {
            *self.then.lock().expect("then lock") = Some(Box::new(then));
        }
    }

    impl Clock for AsksOnce {
        fn now(&self) -> DateTime<Utc> {
            let then = self.then.lock().expect("then lock").take();
            if let Some(then) = then {
                then();
            }
            self.clock.now()
        }
    }

    // Behaviour: a login is written in place by emptying the file and then filling it. Read between
    // the two it has no expiry, which is no reason to refresh the login that follows.
    //
    // The login falls due before the watch reports the rest of it: its directory is a link, and the
    // rest arrives by pointing that elsewhere, which a watch on what it pointed to never sees.
    #[tokio::test(start_paused = true)]
    async fn a_login_read_half_written_is_not_refreshed_once_whole() {
        let (dir, half, whole) = (TempDir::new().expect("tempdir"), TempDir::new().expect("tempdir"), TempDir::new().expect("tempdir"));
        let written = write_auth_file(&whole, "refresh-operator", &jwt_with_exp(flotilla_resources::clock::now() + Duration::hours(8)));
        let login = std::fs::read(&written).expect("login");
        std::fs::write(half.path().join("auth.json"), &login[..login.len() / 2]).expect("half a login");
        let home = dir.path().join("codex");
        std::os::unix::fs::symlink(half.path(), &home).expect("link");
        let path = home.join("auth.json");
        let rest = {
            let whole = whole.path().to_path_buf();
            move || {
                std::fs::remove_file(&home).expect("unlink");
                std::os::unix::fs::symlink(whole, &home).expect("link");
            }
        };
        let clock = AsksOnce::start();
        clock.arm(rest);
        let refresher = fake(vec![]);
        let (task, mut rotated) = run_on(path.clone(), refresher.clone(), clock);

        rotated.recv().await.expect("the whole login is announced");
        tokio::time::sleep(std::time::Duration::from_secs(60 * 60)).await;

        assert_eq!(requests(&refresher), 0, "a login with eight hours to live is not due");
        assert_eq!(std::fs::read(&path).expect("login"), login, "the operator's login is kept");
        task.abort();
    }

    /// A login reached through a link, so that it comes and goes by pointing the link elsewhere. A
    /// watch on the directory it pointed to sees nothing of that.
    struct LinkedLogin {
        dir: TempDir,
        link: PathBuf,
    }

    impl LinkedLogin {
        fn new(expires_at: DateTime<Utc>) -> Self {
            let dir = TempDir::new().expect("tempdir");
            write_auth_file(&dir, "refresh-token-one", &jwt_with_exp(expires_at));
            // Reading a directory fails, though it is there.
            std::fs::create_dir_all(dir.path().join("unreadable/auth.json")).expect("directory");
            std::fs::create_dir(dir.path().join("links")).expect("directory");
            let link = dir.path().join("links/codex");
            let linked = Self { dir, link };
            linked.restore();
            linked
        }

        fn path(&self) -> PathBuf {
            self.link.join("auth.json")
        }

        fn restore(&self) {
            let _ = std::fs::remove_file(&self.link);
            std::os::unix::fs::symlink(self.dir.path(), &self.link).expect("link");
        }

        /// What makes the login missing.
        fn remove(&self) -> impl FnOnce() + Send + 'static {
            let link = self.link.clone();
            move || std::fs::remove_file(link).expect("unlink")
        }

        /// What makes reading the login fail, with no event as it can be read again.
        fn make_unreadable(&self) -> impl FnOnce() + Send + 'static {
            let (remove, link, unreadable) = (self.remove(), self.link.clone(), self.dir.path().join("unreadable"));
            move || {
                remove();
                std::os::unix::fs::symlink(unreadable, link).expect("link");
            }
        }
    }

    // Behaviour: a login that is missing as it falls due is still due, and is refreshed once as it
    // comes back.
    #[tokio::test(start_paused = true)]
    async fn a_login_missing_as_it_falls_due_is_refreshed_once_back() {
        let now = flotilla_resources::clock::now();
        let login = LinkedLogin::new(now + Duration::hours(1));
        let clock = AsksOnce::start();
        clock.arm(login.remove());
        let refresher = fake(vec![rotated_to(now + Duration::hours(8))]);
        let (task, mut rotated) = run_on(login.path(), refresher.clone(), clock);
        tokio::time::sleep(std::time::Duration::from_secs(45 * 60)).await;
        assert!(rotated.try_recv().is_err());

        login.restore();

        rotated.recv().await.expect("the login's return is announced");
        rotated.recv().await.expect("the refresh is announced");
        tokio::time::sleep(std::time::Duration::from_secs(60 * 60)).await;
        assert_eq!(requests(&refresher), 1);
        assert!(std::fs::read_to_string(login.path()).expect("login").contains("refresh-token-two"));
        task.abort();
    }

    // Behaviour: a login that cannot be read as it falls due is still due, and is read again at the
    // backoff, as no event says when it can be.
    #[tokio::test(start_paused = true)]
    async fn a_login_unreadable_as_it_falls_due_is_refreshed_once_readable() {
        let now = flotilla_resources::clock::now();
        let login = LinkedLogin::new(now + Duration::hours(1));
        let clock = AsksOnce::start();
        clock.arm(login.make_unreadable());
        let refresher = fake(vec![rotated_to(now + Duration::hours(8))]);
        let (task, mut rotated) = run_on(login.path(), refresher.clone(), clock);
        // Past its expiry, which ends the access token and not the refresh token.
        tokio::time::sleep(std::time::Duration::from_secs(2 * 60 * 60)).await;
        assert!(rotated.try_recv().is_err());

        login.restore();
        let readable = tokio::time::Instant::now();

        rotated.recv().await.expect("the refresh is announced");
        assert!(readable.elapsed() <= RETRY_MAXIMUM, "read again after {:?}", readable.elapsed());
        tokio::time::sleep(std::time::Duration::from_secs(60 * 60)).await;
        assert_eq!(requests(&refresher), 1);
        task.abort();
    }

    // Behaviour: a login that cannot be read as its refresher starts is found once it can be.
    #[tokio::test(start_paused = true)]
    async fn a_login_unreadable_at_the_start_is_found_once_readable() {
        let login = LinkedLogin::new(flotilla_resources::clock::now() + Duration::hours(8));
        login.make_unreadable()();
        let refresher = fake(vec![]);
        let (task, mut rotated) = run(login.path(), refresher.clone());
        tokio::time::sleep(std::time::Duration::from_secs(60 * 60)).await;
        assert!(rotated.try_recv().is_err());

        login.restore();

        rotated.recv().await.expect("the login is announced");
        assert_eq!(requests(&refresher), 0);
        task.abort();
    }

    // Behaviour: a refused refresh token is not sent again because its file could not be read for a
    // while. The file is put back as the refresher puts off the read that failed.
    #[tokio::test(start_paused = true)]
    async fn a_refused_login_is_not_sent_again_after_a_failed_read() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_auth_file(&dir, "refresh-token-one", &jwt_with_exp(flotilla_resources::clock::now() + Duration::hours(8)));
        let refresher = fake(vec![Err(CodexRefreshFailure::DeadRefreshToken("refresh_token_reused".into()))]);
        let clock = AsksOnce::start();
        let (task, mut rotated) = run_on(path.clone(), refresher.clone(), clock.clone());
        tokio::time::sleep(std::time::Duration::from_secs(5 * 60 * 60)).await;
        assert_eq!(requests(&refresher), 1);

        let aside = dir.path().join("aside");
        clock.arm({
            let (path, aside) = (path.clone(), aside.clone());
            move || {
                std::fs::remove_dir(&path).expect("remove directory");
                std::fs::rename(aside, path).expect("put back");
            }
        });
        std::fs::rename(&path, &aside).expect("move away");
        std::fs::create_dir(&path).expect("directory");

        rotated.recv().await.expect("the login's return is announced");
        tokio::time::sleep(std::time::Duration::from_secs(24 * 60 * 60)).await;
        assert_eq!(requests(&refresher), 1);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn run_retries_a_transient_failure_at_a_backoff() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_auth_file(&dir, "refresh-token-one", &jwt_with_exp(flotilla_resources::clock::now() + Duration::hours(1)));
        let transient = || Err(CodexRefreshFailure::Transient("token endpoint returned HTTP 503".into()));
        let refresher = fake(vec![transient(), transient(), rotated_to(flotilla_resources::clock::now() + Duration::hours(1))]);
        let started = tokio::time::Instant::now();
        let (task, mut rotated) = run(path, refresher.clone());

        rotated.recv().await.expect("the third attempt is announced");

        // Due at 30 minutes, then 30 s and 60 s of backoff.
        let waited = started.elapsed().as_secs();
        assert!((30 * 60 + 85..=30 * 60 + 95).contains(&waited), "retried after {waited}s");
        assert_eq!(requests(&refresher), 3);
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn an_expired_token_waits_for_a_new_login_on_disk() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_auth_file(&dir, "refresh-token-one", &jwt_with_exp(flotilla_resources::clock::now() - Duration::seconds(1)));
        let refresher = fake(vec![Err(CodexRefreshFailure::Transient("connection reset".into()))]);
        let clock = Arc::new(PausedClock::start());
        let (task, mut rotated) = run_on(path, refresher.clone(), clock.clone());

        tokio::time::sleep(std::time::Duration::from_secs(24 * 60 * 60)).await;
        assert_eq!(requests(&refresher), 1, "a failure after expiry is not retried on a timer");
        assert!(!task.is_finished());

        // An operator logs in again: the crews' copies follow it.
        write_auth_file(&dir, "refresh-token-new", &jwt_with_exp(clock.now() + Duration::hours(8)));
        rotated.recv().await.expect("the new login is announced");
        assert_eq!(requests(&refresher), 1, "a fresh login is not refreshed until halfway through its life");
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_login_never_reaches_the_token_endpoint_until_one_appears() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("auth.json");
        let refresher = fake(vec![]);
        let clock = Arc::new(PausedClock::start());
        let (task, mut rotated) = run_on(path, refresher.clone(), clock.clone());

        tokio::time::sleep(std::time::Duration::from_secs(24 * 60 * 60)).await;
        assert_eq!(requests(&refresher), 0);
        assert!(!task.is_finished(), "a missing login waits, never panics the daemon");

        write_auth_file(&dir, "refresh-token-one", &jwt_with_exp(clock.now() + Duration::hours(8)));
        rotated.recv().await.expect("the first login is announced");
        task.abort();
    }

    /// Refreshers that share `refresher`, and the files whose login they say changed.
    fn refreshers(refresher: Arc<FakeCodexTokenRefresher>) -> (CodexLoginRefreshers, mpsc::UnboundedReceiver<PathBuf>) {
        let (rotations, rotated) = mpsc::unbounded_channel();
        (CodexLoginRefreshers::new_with_refresher(&NO_ENV, refresher, Arc::new(PausedClock::start()), rotations), rotated)
    }

    // Behaviour: every file declared is refreshed, one no longer declared is not, and one that
    // stays is not started again.
    #[tokio::test(start_paused = true)]
    async fn the_declared_files_alone_are_refreshed() {
        let now = flotilla_resources::clock::now();
        let (first, second) = (TempDir::new().expect("tempdir"), TempDir::new().expect("tempdir"));
        let one = write_auth_file(&first, "refresh-one", &jwt_with_exp(now + Duration::hours(2)));
        let two = write_auth_file(&second, "refresh-two", &jwt_with_exp(now + Duration::hours(4)));
        let refresher = fake((0..2).map(|_| rotated_to(now + Duration::hours(48))).collect());
        let (mut logins, mut rotated) = refreshers(refresher.clone());

        logins.follow(&BTreeSet::from([one.clone()])).await;
        logins.follow(&BTreeSet::from([one.clone(), two.clone()])).await;
        assert_eq!(rotated.recv().await, Some(one));
        logins.follow(&BTreeSet::from([two.clone()])).await;
        assert_eq!(rotated.recv().await, Some(two));
        logins.follow(&BTreeSet::new()).await;

        tokio::time::sleep(std::time::Duration::from_secs(72 * 60 * 60)).await;
        assert_eq!(requests(&refresher), 2, "no file is refreshed once it is not declared");
    }

    /// A token endpoint that answers when it is let to.
    struct HeldRefresher {
        asked: tokio::sync::Notify,
        answer: tokio::sync::Notify,
        response: StdMutex<Option<CodexRefreshResponse>>,
    }

    #[async_trait]
    impl CodexTokenRefresher for HeldRefresher {
        async fn refresh(&self, _: &TokenEndpoint, _: &str) -> Result<CodexRefreshResponse, CodexRefreshFailure> {
            self.asked.notify_one();
            self.answer.notified().await;
            Ok(self.response.lock().expect("response lock").take().expect("one refresh"))
        }
    }

    // Behaviour: a refresh token is spent as it is used, so a refresher told to stop during an
    // exchange writes what came back first.
    #[tokio::test(start_paused = true)]
    async fn a_refresh_under_way_is_written_before_its_refresher_ends() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_auth_file(&dir, "refresh-one", &jwt_with_exp(flotilla_resources::clock::now()));
        let response = rotated_to(flotilla_resources::clock::now() + Duration::hours(2)).ok();
        let endpoint = Arc::new(HeldRefresher { asked: Default::default(), answer: Default::default(), response: StdMutex::new(response) });
        let (rotations, _rotated) = mpsc::unbounded_channel();
        let mut logins = CodexLoginRefreshers::new_with_refresher(&NO_ENV, endpoint.clone(), Arc::new(PausedClock::start()), rotations);
        logins.follow(&BTreeSet::from([path.clone()])).await;
        endpoint.asked.notified().await;

        let release = async {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            endpoint.answer.notify_one();
        };
        let none = BTreeSet::new();
        tokio::join!(logins.follow(&none), release);

        assert!(std::fs::read_to_string(&path).expect("login").contains("refresh-token-two"));
    }

    // Behaviour: a login an operator writes while the old one is being refreshed is kept.
    #[tokio::test(start_paused = true)]
    async fn a_login_written_during_a_refresh_is_kept() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_auth_file(&dir, "refresh-one", &jwt_with_exp(flotilla_resources::clock::now()));
        let response = rotated_to(flotilla_resources::clock::now() + Duration::hours(2)).ok();
        let endpoint = Arc::new(HeldRefresher { asked: Default::default(), answer: Default::default(), response: StdMutex::new(response) });
        let login = refresher_of(path.clone(), &NO_ENV, endpoint.clone(), Arc::new(PausedClock::start()));
        let operator = async {
            endpoint.asked.notified().await;
            write_auth_file(&dir, "refresh-operator", &jwt_with_exp(flotilla_resources::clock::now() + Duration::hours(8)));
            endpoint.answer.notify_one();
        };

        let due = read_held(&path).await.ok();
        let (refreshed, ()) = tokio::join!(login.refresh_once(due.as_ref()), operator);

        assert!(matches!(refreshed, Err(CodexRefreshFailure::Superseded)));
        assert!(std::fs::read_to_string(&path).expect("login").contains("refresh-operator"));
    }

    // Behaviour: a login moved away while it is refreshed, and then back over what the refresh wrote,
    // is not sent again: its refresh token is spent.
    #[tokio::test(start_paused = true)]
    async fn a_spent_login_moved_back_is_not_sent_again() {
        let dir = TempDir::new().expect("tempdir");
        let now = flotilla_resources::clock::now();
        let path = write_auth_file(&dir, "refresh-one", &jwt_with_exp(now + Duration::hours(8)));
        let aside = dir.path().join("aside");
        let response = rotated_to(now + Duration::hours(48)).ok();
        let endpoint = Arc::new(HeldRefresher { asked: Default::default(), answer: Default::default(), response: StdMutex::new(response) });
        let (task, mut rotated) = run_on(path.clone(), endpoint.clone(), Arc::new(PausedClock::start()));
        endpoint.asked.notified().await;
        std::fs::rename(&path, &aside).expect("move away");
        endpoint.answer.notify_one();
        rotated.recv().await.expect("the refresh is announced");

        // Time must not jump to the next refresh while the watch's thread reports.
        let watching = busy();
        std::fs::rename(&aside, &path).expect("move back");
        rotated.recv().await.expect("the spent login, still live, is announced");
        drop(watching);

        let asked = tokio::time::timeout(std::time::Duration::from_secs(24 * 60 * 60), endpoint.asked.notified()).await;
        assert!(asked.is_err(), "the endpoint was asked again");
        task.abort();
    }

    // Behaviour: a refresh that brings no longer-lived token is retried at the backoff, not at once.
    #[tokio::test(start_paused = true)]
    async fn a_refresh_that_brings_no_new_access_token_is_not_asked_for_without_end() {
        let dir = TempDir::new().expect("tempdir");
        let now = flotilla_resources::clock::now();
        let path = write_auth_file(&dir, "refresh-one", &jwt_with_exp(now));
        let without = CodexRefreshResponse { refresh_token: Some("refresh-two".into()), ..Default::default() };
        let refresher = fake(vec![Ok(without)]);
        let (task, _rotated) = run(path, refresher.clone());

        tokio::time::sleep(std::time::Duration::from_secs(24 * 60 * 60)).await;

        assert_eq!(requests(&refresher), 1);
        task.abort();
    }

    // Behaviour: a crew's copy never carries the refresh token, and there is none of a login whose
    // access token has expired or cannot be read.
    #[tokio::test]
    async fn a_crew_gets_a_live_login_without_its_refresh_token() {
        let dir = TempDir::new().expect("tempdir");
        let now = flotilla_resources::clock::now();
        let path = write_auth_file(&dir, "refresh-one", &jwt_with_exp(now + Duration::hours(1)));
        let copy: Value = serde_json::from_str(&crew_copy(&path, now).await.expect("copy")).expect("JSON copy");
        assert_eq!(copy["tokens"]["refresh_token"], "");
        assert_eq!(copy["tokens"]["id_token"], "id-token-original");
        assert!(crew_copy(&path, now + Duration::hours(2)).await.is_err(), "an expired login");
        for unreadable in ["not json", r#"{"tokens":{"access_token":"opaque"}}"#, r#"{"OPENAI_API_KEY":"key"}"#] {
            std::fs::write(&path, unreadable).expect("login");
            assert!(crew_copy(&path, now).await.is_err() && !is_live(&path, now).await, "{unreadable}");
        }
    }

    // Real time and the real watcher. `run` watches again after each change, so each directory made
    // on the way to the file, and then the file, is to be seen by the watch begun before it.
    #[tokio::test]
    async fn a_login_in_a_directory_made_later_is_seen() {
        let dir = TempDir::new().expect("tempdir");
        let logins = dir.path().join("logins");
        let home = logins.join("codex");
        let path = home.join("auth.json");
        let login = refresher_of(path.clone(), &NO_ENV, fake(vec![]), Arc::new(PausedClock::start()));
        for made in [&logins, &home, &path] {
            let (changes, mut changed) = mpsc::unbounded_channel();
            let _watcher = login.watch(&changes).expect("the nearest directory is watched");
            if made == &path {
                std::fs::write(made, "{}").expect("login");
            } else {
                std::fs::create_dir(made).expect("directory");
            }
            let seen = tokio::time::timeout(std::time::Duration::from_secs(10), changed.recv()).await;
            assert_eq!(seen, Ok(Some(())), "{} is seen", made.display());
        }
    }

    struct FixedHttpClient {
        status: u16,
        body: String,
    }

    #[async_trait]
    impl HttpClient for FixedHttpClient {
        async fn execute(&self, _request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
            Ok(http::Response::builder().status(self.status).body(bytes::Bytes::from(self.body.clone())).expect("build fixed response"))
        }
    }

    fn real_refresher(status: u16, body: &str) -> RealCodexTokenRefresher {
        RealCodexTokenRefresher { http: Arc::new(FixedHttpClient { status, body: body.to_string() }) }
    }

    fn default_endpoint() -> TokenEndpoint {
        TokenEndpoints::from_env(&NO_ENV).for_login(None)
    }

    #[tokio::test]
    async fn real_refresher_parses_a_successful_token_response() {
        let refresher = real_refresher(200, r#"{"access_token":"new-access","refresh_token":"new-refresh","id_token":"new-id"}"#);

        let response = refresher.refresh(&default_endpoint(), "refresh-token").await.expect("refresh succeeds");

        assert_eq!(response.access_token, Some("new-access".to_string()));
        assert_eq!(response.refresh_token, Some("new-refresh".to_string()));
        assert_eq!(response.id_token, Some("new-id".to_string()));
    }

    #[tokio::test]
    async fn real_refresher_classifies_named_dead_token_reasons() {
        for reason in DEAD_REFRESH_TOKEN_REASONS {
            let refresher = real_refresher(400, &serde_json::json!({ "error": reason }).to_string());

            let failure = refresher.refresh(&default_endpoint(), "refresh-token").await.expect_err("refresh fails");

            assert!(matches!(failure, CodexRefreshFailure::DeadRefreshToken(_)), "{reason} must classify as a dead refresh token");
        }
    }

    #[tokio::test]
    async fn real_refresher_classifies_400_invalid_grant_as_dead() {
        let refresher = real_refresher(400, r#"{"error":"invalid_grant"}"#);

        let failure = refresher.refresh(&default_endpoint(), "refresh-token").await.expect_err("refresh fails");

        assert!(matches!(failure, CodexRefreshFailure::DeadRefreshToken(_)));
    }

    #[tokio::test]
    async fn real_refresher_classifies_a_bare_401_as_dead() {
        let refresher = real_refresher(401, "");

        let failure = refresher.refresh(&default_endpoint(), "refresh-token").await.expect_err("refresh fails");

        assert!(matches!(failure, CodexRefreshFailure::DeadRefreshToken(_)));
    }

    #[tokio::test]
    async fn real_refresher_classifies_a_server_error_as_transient() {
        let refresher = real_refresher(500, r#"{"error":"internal_error"}"#);

        let failure = refresher.refresh(&default_endpoint(), "refresh-token").await.expect_err("refresh fails");

        assert!(matches!(failure, CodexRefreshFailure::Transient(_)));
    }

    #[tokio::test]
    async fn real_refresher_treats_an_empty_success_body_as_transient() {
        let refresher = real_refresher(200, "{}");

        let failure = refresher.refresh(&default_endpoint(), "refresh-token").await.expect_err("refresh fails");

        assert!(matches!(failure, CodexRefreshFailure::Transient(_)));
    }

    // Real time and the real watcher: inotify reports opens, and `run` rereads the file on each
    // wake, so a read that woke the refresher would wake it again without end.
    #[tokio::test]
    async fn reading_the_login_does_not_wake_the_refresher() {
        let dir = TempDir::new().expect("tempdir");
        let path = write_auth_file(&dir, "refresh-token-one", &jwt_with_exp(flotilla_resources::clock::now() + Duration::hours(8)));
        let login = refresher_of(path.clone(), &NO_ENV, fake(vec![]), Arc::new(PausedClock::start()));
        let (changes, mut changed) = mpsc::unbounded_channel();
        let _watcher = login.watch(&changes).expect("the directory is watched");

        for _ in 0..3 {
            read_held(&path).await.expect("the login is readable");
        }

        let woken = tokio::time::timeout(std::time::Duration::from_secs(1), changed.recv()).await;
        assert!(woken.is_err(), "a read woke the refresher");
    }
}
