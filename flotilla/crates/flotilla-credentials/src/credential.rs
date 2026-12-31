use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use flotilla_config::RelayConfig;
use flotilla_discovery_api::EnvironmentBag;
use flotilla_environment::environment::runner::{CredentialDeliveryPaths, HARNESS_AUTH_FILES};
use flotilla_environment::environment::{
    registry_auth::{RegistryAuthMaterial, RegistryConfig},
    PreparedEnvironmentAuth, RegistryAuth,
};
use flotilla_protocol::arg::shell_quote;
use flotilla_provider_runtime::atomic_write;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::EnvVars;
use flotilla_provider_runtime::HttpClient;
use flotilla_provider_runtime::ReqwestHttpClient;
use flotilla_resources::unreadable;
use flotilla_resources::{
    capped_github_app_permissions, Clock, CredentialConsumer, CredentialExpiry, CredentialGrant, CredentialLifecycle, CredentialSource,
    CredentialSpec, CredentialSpecSpec, Forge, ForgeKind, Host, Project, Repository, RepositoryIdentity, RepositoryKey, ResourceError,
    SystemClock, AMBIENT_CLAUDE_CREDENTIAL_SCOPE,
};
use flotilla_store::kind_ports::{KindKeyed, KindListed};
use futures::future::BoxFuture;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use rigging_alloc::held::{HeapBytes, Holds, Parts};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OnceCell};
use url::Url;

use crate::capture::{self, CapturedCredential, CapturedEgress, HeaderForm, InjectedHeader, PLACEHOLDER};
use crate::crew_identity::{default_gitconfig_fragments, CrewIdentity, BOT_QUERY};
use crate::vessel_config::agent_environment_fragment;
use crate::vessel_config::compose;
use crate::vessel_config::Fragment;
use crate::vessel_config::GitConfigKey;
use crate::vessel_config::Merge;
use crate::vessel_config::Provenance;
use crate::vessel_config::TargetId;
use crate::vessel_config::TargetKey;

mod github_reads;
pub use github_reads::CHARTER_CREDENTIAL;

/// Shared, side-effect-free authority check for skill staging and the candidate
/// pre-roll probe. Returns the repository name used to narrow the App token.
#[async_trait::async_trait]
impl crate::skill_trees::SkillSourceTokens for CredentialStore {
    async fn mint(&self, credential: &str, repository: &str) -> Result<String, String> {
        self.mint_skill_source_token(credential, repository).await
    }
}

pub(crate) fn skill_source_repository(credential_name: &str, spec: &CredentialSpecSpec, repository: &str) -> Result<String, String> {
    let (
        CredentialConsumer::GithubApp { installation_id, installation_repository, .. },
        CredentialSource::GithubApp { .. } | CredentialSource::FlotillaWork,
    ) = (&spec.consumer, &spec.source)
    else {
        return Err(bounded_adapter_error(
            credential_name,
            spec.consumer.adapter_name(),
            "skill-source credentials must use the github-app adapter and source",
        ));
    };
    if spec.lifecycle != CredentialLifecycle::Refreshable {
        return Err(bounded_adapter_error(credential_name, "github-app", "GitHub App credentials must use the refreshable lifecycle"));
    }
    match (installation_id, installation_repository) {
        (Some(_), None) | (None, Some(_)) => {}
        (Some(_), Some(_)) => return Err("declare either `installation_id` or `installation_repository`, not both".into()),
        (None, None) => return Err("declare either `installation_id` or `installation_repository`".into()),
    }
    let parsed = Url::parse(repository)
        .map_err(|error| bounded_adapter_error(credential_name, "github-app", &format!("invalid repository URL: {error}")))?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("github.com") {
        return Err(bounded_adapter_error(credential_name, "github-app", "skill source repository must be an HTTPS github.com URL"));
    }
    let path = parsed.path().trim_matches('/');
    let components = path.strip_suffix(".git").unwrap_or(path).split('/').collect::<Vec<_>>();
    if components.len() != 2 || components.iter().any(|component| component.is_empty()) {
        return Err(bounded_adapter_error(credential_name, "github-app", "skill source repository must identify one owner/repository"));
    }
    Ok(components[1].to_string())
}

#[derive(Serialize)]
struct GithubAppJwtClaims {
    iat: i64,
    exp: i64,
    iss: String,
}

#[derive(Serialize)]
struct GithubAppTokenRequest {
    repositories: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    permissions: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct GithubAppTokenResponse {
    #[serde(default)]
    permissions: Option<BTreeMap<String, String>>,
    token: String,
    expires_at: DateTime<Utc>,
}

#[derive(Deserialize)]
struct GithubAppInstallationResponse {
    id: u64,
}

#[derive(Clone, Debug)]
struct GithubAppToken {
    permissions: Option<BTreeMap<String, String>>,
    value: String,
    expires_at: DateTime<Utc>,
}

/// Who signs for a GitHub App token: this host's App key, or flotilla.work for this host's relay
/// install (`[relay]` in `daemon.toml`), whose consumer token file is read on every request.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, HeapBytes)]
enum GithubAppSigner {
    LocalKey { app_id_path: String, private_key_path: String },
    FlotillaWork(#[heap(with = relay_bytes)] RelayConfig),
}

/// How long a request to flotilla.work may take before it counts as a failed refresh.
const FLOTILLA_WORK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

fn relay_bytes(relay: &RelayConfig) -> usize {
    relay.endpoint.heap_bytes() + relay.install_id.heap_bytes() + relay.consumer_token_file.heap_bytes()
}

fn capability_bytes(capability: &flotilla_capability_contract::CredentialCapability) -> usize {
    capability.name.heap_bytes() + capability.repositories.heap_bytes() + capability.permissions.heap_bytes()
}

#[derive(Clone, Debug, HeapBytes)]
struct GithubAppMintRequest {
    installation_id: u64,
    signer: GithubAppSigner,
    repositories: Vec<String>,
    permissions: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, HeapBytes)]
struct GithubAppInstallationRequest {
    repository: String,
    signer: GithubAppSigner,
}

#[derive(Debug)]
enum GithubAppMintError {
    InstallationNotFound(String),
    /// flotilla.work answered that this token may not be minted.
    Refused(String),
    /// Anything else, an answer that could not be had among them.
    Other(String),
}

impl std::fmt::Display for GithubAppMintError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InstallationNotFound(message) | Self::Refused(message) | Self::Other(message) => formatter.write_str(message),
        }
    }
}

#[async_trait]
trait GithubAppTokenMinter: Send + Sync {
    async fn resolve_installation(&self, request: &GithubAppInstallationRequest) -> Result<u64, GithubAppMintError>;
    async fn mint(&self, request: &GithubAppMintRequest) -> Result<GithubAppToken, GithubAppMintError>;
    /// The bot of the App whose installation `token` was minted for.
    async fn bot(&self, installation_id: u64, token: &str) -> Result<CrewIdentity, String>;
}

struct RealGithubAppTokenMinter {
    env: Arc<dyn EnvVars>,
    http: Arc<dyn HttpClient>,
    clock: Arc<dyn Clock>,
    /// Each installation's bot, which never changes: asked once in the daemon's life.
    bots: Mutex<BTreeMap<u64, CrewIdentity>>,
}

struct GithubAppMinting {
    clock: Arc<dyn Clock>,
    minter: Arc<dyn GithubAppTokenMinter>,
}

#[async_trait]
impl GithubAppTokenMinter for RealGithubAppTokenMinter {
    async fn resolve_installation(&self, request: &GithubAppInstallationRequest) -> Result<u64, GithubAppMintError> {
        match &request.signer {
            GithubAppSigner::LocalKey { app_id_path, private_key_path } => {
                self.local_installation(app_id_path, private_key_path, request).await.map_err(GithubAppMintError::Other)
            }
            GithubAppSigner::FlotillaWork(relay) => self.flotilla_work_installation(relay, &request.repository).await,
        }
    }

    async fn bot(&self, installation_id: u64, token: &str) -> Result<CrewIdentity, String> {
        if let Some(bot) = self.bots.lock().await.get(&installation_id) {
            return Ok(bot.clone());
        }
        let url = "https://api.github.com/graphql";
        let request = rigging_tls::client()
            .post(url)
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
            .json(&serde_json::json!({ "query": BOT_QUERY }))
            .build()
            .map_err(|error| format!("build the request for the App's bot account: {error}"))?;
        let response = self
            .http
            .execute(request, &ChannelLabel::http_from_url(url))
            .await
            .map_err(|error| format!("ask GitHub for the App's bot account: {error}"))?;
        if !response.status().is_success() {
            let detail = String::from_utf8_lossy(response.body());
            return Err(format!("ask GitHub for the App's bot account: GitHub returned HTTP {}: {detail}", response.status()));
        }
        let bot = CrewIdentity::from_answer(response.body())?;
        self.bots.lock().await.insert(installation_id, bot.clone());
        Ok(bot)
    }

    async fn mint(&self, request: &GithubAppMintRequest) -> Result<GithubAppToken, GithubAppMintError> {
        let (app_id_path, private_key_path) = match &request.signer {
            GithubAppSigner::LocalKey { app_id_path, private_key_path } => (app_id_path, private_key_path),
            GithubAppSigner::FlotillaWork(relay) => return self.flotilla_work_mint(relay, request).await,
        };
        let jwt = self.jwt(app_id_path, private_key_path).await.map_err(GithubAppMintError::Other)?;
        let url = format!("https://api.github.com/app/installations/{}/access_tokens", request.installation_id);
        let http_request = rigging_tls::client()
            .post(&url)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {jwt}"))
            .header("X-GitHub-Api-Version", "2022-11-28")
            .json(&GithubAppTokenRequest { repositories: request.repositories.clone(), permissions: request.permissions.clone() })
            .build()
            .map_err(|error| GithubAppMintError::Other(format!("build installation token request: {error}")))?;
        let label = ChannelLabel::http_from_url(&url);
        let response = self
            .http
            .execute(http_request, &label)
            .await
            .map_err(|error| GithubAppMintError::Other(format!("mint installation token: {error}")))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            let detail = String::from_utf8_lossy(response.body());
            return Err(GithubAppMintError::InstallationNotFound(format!(
                "mint installation token: GitHub returned HTTP {}: {detail}",
                response.status()
            )));
        }
        if !response.status().is_success() {
            let detail = String::from_utf8_lossy(response.body());
            return Err(GithubAppMintError::Other(format!(
                "mint installation token: GitHub returned HTTP {}: {detail}",
                response.status()
            )));
        }
        let response: GithubAppTokenResponse = serde_json::from_slice(response.body())
            .map_err(|error| GithubAppMintError::Other(format!("decode installation token response: {error}")))?;
        if response.token.trim().is_empty() {
            return Err(GithubAppMintError::Other("installation token response was empty".to_string()));
        }
        Ok(GithubAppToken { value: response.token, expires_at: response.expires_at, permissions: response.permissions })
    }
}

/// An answer of flotilla.work's that is no token: its refusal, or a failure or limit of its own.
fn flotilla_work_refusal(status: reqwest::StatusCode, message: String) -> GithubAppMintError {
    if status.is_client_error() && !matches!(status, reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::TOO_MANY_REQUESTS) {
        GithubAppMintError::Refused(message)
    } else {
        GithubAppMintError::Other(message)
    }
}

/// The base of this host's install on flotilla.work: `<endpoint>/i/<install>`.
fn flotilla_work_install_url(relay: &RelayConfig) -> String {
    format!("{}/i/{}", relay.endpoint.trim_end_matches('/'), relay.install_id)
}

impl RealGithubAppTokenMinter {
    async fn local_installation(
        &self,
        app_id_path: &str,
        private_key_path: &str,
        request: &GithubAppInstallationRequest,
    ) -> Result<u64, String> {
        let jwt = self.jwt(app_id_path, private_key_path).await?;
        let url = format!("https://api.github.com/repos/{}/installation", request.repository);
        let http_request = rigging_tls::client()
            .get(&url)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {jwt}"))
            .header("X-GitHub-Api-Version", "2022-11-28")
            .build()
            .map_err(|error| format!("build installation resolution request: {error}"))?;
        let label = ChannelLabel::http_from_url(&url);
        let response = self.http.execute(http_request, &label).await.map_err(|error| format!("resolve installation: {error}"))?;
        if !response.status().is_success() {
            let detail = String::from_utf8_lossy(response.body());
            if response.status() == reqwest::StatusCode::NOT_FOUND {
                return Err(format!(
                    "GitHub App is not installed on repository `{}` (HTTP {}): {detail}",
                    request.repository,
                    response.status()
                ));
            }
            return Err(format!(
                "failed to resolve GitHub App installation for repository `{}` (HTTP {}): {detail}",
                request.repository,
                response.status()
            ));
        }
        serde_json::from_slice::<GithubAppInstallationResponse>(response.body())
            .map(|response| response.id)
            .map_err(|error| format!("decode installation resolution response for `{}`: {error}", request.repository))
    }

    /// The install's consumer token, read on every request so a rotation takes effect at once.
    async fn flotilla_work_send(&self, relay: &RelayConfig, request: reqwest::Request) -> Result<(reqwest::StatusCode, Vec<u8>), String> {
        let label = ChannelLabel::http_from_url(request.url().as_str());
        let response = self
            .http
            .execute(request, &label)
            .await
            .map_err(|error| format!("flotilla.work at {} unreachable: {error}", relay.endpoint))?;
        Ok((response.status(), response.body().to_vec()))
    }

    /// The installation the relay install is bound to for `repository`'s owner; the relay answers
    /// from its operator's bindings, without the App key.
    async fn flotilla_work_installation(&self, relay: &RelayConfig, repository: &str) -> Result<u64, GithubAppMintError> {
        let token = relay.consumer_token().await.map_err(GithubAppMintError::Other)?;
        let mut url = Url::parse(&format!("{}/github/installation", flotilla_work_install_url(relay)))
            .map_err(|error| GithubAppMintError::Other(format!("invalid relay endpoint `{}`: {error}", relay.endpoint)))?;
        url.query_pairs_mut().append_pair("repository", repository);
        let request = rigging_tls::client()
            .get(url)
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
            .timeout(FLOTILLA_WORK_TIMEOUT)
            .build()
            .map_err(|error| GithubAppMintError::Other(format!("build installation lookup request: {error}")))?;
        let (status, body) = self.flotilla_work_send(relay, request).await.map_err(GithubAppMintError::Other)?;
        if !status.is_success() {
            let refused = format!(
                "flotilla.work at {} found no installation for repository `{repository}` (HTTP {status}): {}",
                relay.endpoint,
                String::from_utf8_lossy(&body)
            );
            return Err(flotilla_work_refusal(status, refused));
        }
        serde_json::from_slice::<rigging_relay_protocol::github::Installation>(&body)
            .map(|installation| installation.installation_id)
            .map_err(|error| GithubAppMintError::Other(format!("decode flotilla.work installation for `{repository}`: {error}")))
    }

    /// An installation token minted by flotilla.work, narrowed to the request's repositories and
    /// permissions, passed through unchanged.
    async fn flotilla_work_mint(&self, relay: &RelayConfig, request: &GithubAppMintRequest) -> Result<GithubAppToken, GithubAppMintError> {
        let token = relay.consumer_token().await.map_err(GithubAppMintError::Other)?;
        let body = rigging_relay_protocol::github::TokenRequest {
            installation_id: request.installation_id,
            repositories: request.repositories.clone(),
            permissions: request.permissions.clone(),
        };
        let http_request = rigging_tls::client()
            .post(format!("{}/github/tokens", flotilla_work_install_url(relay)))
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
            .timeout(FLOTILLA_WORK_TIMEOUT)
            .json(&body)
            .build()
            .map_err(|error| GithubAppMintError::Other(format!("build flotilla.work token request: {error}")))?;
        let (status, body) = self.flotilla_work_send(relay, http_request).await.map_err(GithubAppMintError::Other)?;
        let refused = || {
            format!(
                "flotilla.work at {} refused a token for installation {} (HTTP {status}): {}",
                relay.endpoint,
                request.installation_id,
                String::from_utf8_lossy(&body)
            )
        };
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(GithubAppMintError::InstallationNotFound(refused()));
        }
        if !status.is_success() {
            return Err(flotilla_work_refusal(status, refused()));
        }
        let minted: rigging_relay_protocol::github::Token = serde_json::from_slice(&body)
            .map_err(|error| GithubAppMintError::Other(format!("decode flotilla.work token response: {error}")))?;
        if minted.token.trim().is_empty() {
            return Err(GithubAppMintError::Other("flotilla.work token response was empty".to_string()));
        }
        let expires_at = DateTime::parse_from_rfc3339(&minted.expires_at)
            .map_err(|error| GithubAppMintError::Other(format!("decode flotilla.work token expiry: {error}")))?
            .with_timezone(&Utc);
        Ok(GithubAppToken { value: minted.token, expires_at, permissions: minted.permissions })
    }

    async fn jwt(&self, app_id_path: &str, private_key_path: &str) -> Result<String, String> {
        let app_id = tokio::fs::read_to_string(expand_path(&*self.env, app_id_path))
            .await
            .map_err(|error| format!("read host-local App id: {error}"))?;
        let private_key = tokio::fs::read(expand_path(&*self.env, private_key_path))
            .await
            .map_err(|error| format!("read host-local private key: {error}"))?;
        let now = self.clock.now().timestamp();
        let claims = GithubAppJwtClaims { iat: now - 60, exp: now + 9 * 60, iss: app_id.trim().to_string() };
        if claims.iss.is_empty() {
            return Err("host-local App id is empty".to_string());
        }
        let key = EncodingKey::from_rsa_pem(&private_key).map_err(|error| format!("decode host-local private key: {error}"))?;
        jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &key).map_err(|error| format!("sign GitHub App JWT: {error}"))
    }
}

/// Metadata-only view of the ambient claude credentials file. Deliberately
/// captures nothing but expiry timestamps — the token fields never
/// deserialize into daemon memory.
#[derive(Deserialize)]
struct AmbientClaudeCredentialsMetadata {
    #[serde(rename = "claudeAiOauth")]
    claude_ai_oauth: Option<AmbientClaudeOauthMetadata>,
}

#[derive(Deserialize)]
struct AmbientClaudeOauthMetadata {
    #[serde(rename = "expiresAt")]
    expires_at: Option<i64>,
    #[serde(rename = "refreshTokenExpiresAt")]
    refresh_token_expires_at: Option<i64>,
}

type LedgerDeliveryRecord = BTreeMap<String, BTreeMap<String, String>>;
type GithubAppDeliveryLocks = BTreeMap<(String, String), Weak<Mutex<()>>>;

/// The records credential delivery reads. Delivery runs at command time, so the declarations and
/// repositories it scans whole are listed.
#[derive(Clone)]
pub struct CredentialReads {
    pub credential_specs: Arc<dyn KindListed<CredentialSpec>>,
    pub credential_grants: Arc<dyn KindListed<CredentialGrant>>,
    pub hosts: Arc<dyn KindKeyed<Host>>,
    pub projects: Arc<dyn KindKeyed<Project>>,
    pub forges: Arc<dyn KindListed<Forge>>,
    pub repositories: Arc<dyn KindListed<Repository>>,
}

pub struct CredentialStore {
    reads: CredentialReads,
    namespace: String,
    env: Arc<dyn EnvVars>,
    host_bag: std::sync::Mutex<EnvironmentBag>,
    host_runner: Arc<dyn CommandRunner>,
    clock: Arc<dyn Clock>,
    github_app_minter: Arc<dyn GithubAppTokenMinter>,
    state_dir: PathBuf,
    prepared: Mutex<BTreeSet<(String, String)>>,
    work_deliveries: Mutex<BTreeMap<String, BTreeSet<String>>>,
    // Only successful delivery and explicit withdrawal change this observation.
    delivered_capabilities: Mutex<BTreeMap<(String, String), Option<DeliveredCapability>>>,
    capability_scopes: Mutex<BTreeMap<(String, String), Vec<String>>>,
    capability_endpoints: Mutex<BTreeMap<(String, String), BTreeMap<String, String>>>,
    ledger_delivery_environment: Mutex<BTreeMap<String, LedgerDeliveryRecord>>,
    materials: Mutex<BTreeMap<(String, String), String>>,
    git_config_fragments: Mutex<BTreeMap<String, BTreeMap<String, Vec<Fragment>>>>,
    github_app_deliveries: Mutex<GithubAppDeliveries>,
    github_app_delivery_locks: Mutex<GithubAppDeliveryLocks>,
    github_app_adoption_failures: Mutex<BTreeMap<String, usize>>,
    github_app_installations: Mutex<BTreeMap<GithubAppInstallationRequest, u64>>,
    cleaned_delivery_environments: Mutex<BTreeMap<String, Arc<OnceCell<()>>>>,
    /// The proxy captured vessels' credentials are put to, once the daemon has one.
    captured_egress: std::sync::OnceLock<Arc<dyn CapturedEgress>>,
    /// This host's relay install, from `[relay]`: where `flotilla-work` sources mint their tokens.
    flotilla_work: std::sync::OnceLock<RelayConfig>,
    /// The tokens this daemon's own GitHub reads are made with, by what each reads.
    read_tokens: github_reads::ReadTokens,
}

/// The maps hold a few entries for each environment delivered to, so they are walked. Nothing is
/// said while one of them is being written.
impl Holds for CredentialStore {
    fn held(&self, parts: &mut Parts) {
        fn bytes<T: HeapBytes>(map: &Mutex<T>) -> Option<usize> {
            map.try_lock().ok().map(|map| map.heap_bytes())
        }
        let read = || {
            let delivered = self.delivered_capabilities.try_lock().ok()?;
            let bytes = delivered.heap_bytes()
                + bytes(&self.prepared)?
                + bytes(&self.work_deliveries)?
                + bytes(&self.capability_scopes)?
                + bytes(&self.capability_endpoints)?
                + bytes(&self.ledger_delivery_environment)?
                + bytes(&self.materials)?
                + bytes(&self.git_config_fragments)?
                + bytes(&self.github_app_deliveries)?
                + bytes(&self.github_app_adoption_failures)?
                + bytes(&self.github_app_installations)?;
            let environments: BTreeSet<&str> = delivered.keys().map(|(environment, _)| environment.as_str()).collect();
            Some((bytes, environments.len()))
        };
        if let Some((bytes, environments)) = read() {
            parts.add("credential delivery", bytes, environments);
        }
    }
}

#[derive(Clone, HeapBytes)]
struct DeliveredCapability {
    #[heap(with = capability_bytes)]
    capability: flotilla_capability_contract::CredentialCapability,
    expires_at: Option<DateTime<Utc>>,
}

const GITHUB_APP_REFRESH_MARGIN: Duration = Duration::minutes(5);
const GITHUB_APP_MIN_REFRESH_LEAD: Duration = Duration::minutes(15);
const GITHUB_APP_INITIAL_REFRESH_BACKOFF: Duration = Duration::seconds(30);
const GITHUB_APP_MAX_REFRESH_BACKOFF: Duration = Duration::minutes(5);

fn github_app_refresh_at(issued_at: DateTime<Utc>, expires_at: DateTime<Utc>) -> DateTime<Utc> {
    let half_life = issued_at + (expires_at - issued_at) / 2;
    half_life.min(expires_at - GITHUB_APP_MIN_REFRESH_LEAD)
}

use flotilla_resources::ISSUE_TRACKER_CREDENTIAL_SUFFIX as ISSUE_TRACKER_SUFFIX;
/// The issues-only token's file and the trackers it reaches, `owner/name` a line, beside the code
/// token: the `gh` wrapper reads both.
const ISSUE_TRACKER_TOKEN_FILE: &str = "issues-token";
const ISSUE_TRACKER_REPOSITORIES_FILE: &str = "issues-repositories";

/// The only permission an issues-only token is minted with, at the level its code token holds it;
/// GitHub adds `metadata: read`. None for a code token that reads no issues.
fn issue_tracker_permissions(code: Option<&BTreeMap<String, String>>) -> Option<BTreeMap<String, String>> {
    let level = match code {
        None => "write",
        Some(permissions) => permissions.get("issues")?,
    };
    Some(BTreeMap::from([("issues".to_string(), level.to_string())]))
}

/// The key of `key`'s issues-only token.
fn issue_tracker_key(key: &GithubAppKey) -> GithubAppKey {
    (key.0.clone(), format!("{}{ISSUE_TRACKER_SUFFIX}", key.1))
}

/// The granted credential a delivery's name stands for: an issues-only token's is its code token's.
fn granted_credential(name: &str) -> &str {
    name.strip_suffix(ISSUE_TRACKER_SUFFIX).unwrap_or(name)
}

/// `name` of `owner/name`, as an installation token request names a repository.
fn bare_repository_name(full: &str) -> &str {
    full.rsplit_once('/').map_or(full, |(_, name)| name)
}

/// Where an issues-only token beside `token_file` lists the trackers it reaches.
fn issue_trackers_file(token_file: &Path) -> PathBuf {
    token_file.with_file_name(ISSUE_TRACKER_REPOSITORIES_FILE)
}

async fn write_issue_trackers(runner: &dyn CommandRunner, token_file: &Path, trackers: &[String]) -> Result<(), String> {
    let contents = trackers.iter().map(|tracker| format!("{tracker}\n")).collect::<String>();
    runner
        .write_file_with_mode(&issue_trackers_file(token_file), &contents, 0o600)
        .await
        .map_err(|error| format!("write issue tracker list: {error}"))
}

/// Removes an issues-only token and its tracker list; the `gh` wrapper then uses the code token.
async fn remove_issue_tracker_files(runner: &dyn CommandRunner, token_file: &Path) -> Result<(), String> {
    let trackers = issue_trackers_file(token_file);
    runner
        .run("rm", &["-f", "--", &trackers.to_string_lossy(), &token_file.to_string_lossy()], Path::new("/"), &ChannelLabel::Default)
        .await
        .map(|_| ())
        .map_err(|error| format!("remove issue tracker token: {error}"))
}

/// The `gh` wrapper a GitHub App delivery puts first on the crew's PATH. It reads the token from
/// `$GITHUB_TOKEN_FILE` at each call, so refreshes reach running crews. When an issues-only token
/// stands beside it (#4931), a call naming one of its trackers uses that token instead; every
/// other call uses the code token. The repository a call names is its `-R`/`--repo`, else its
/// first argument that is a github.com URL or a `repos/OWNER/NAME` API path, else `GH_REPO`. Either token is refused what it does not grant, so a misrouted call widens
/// nothing.
fn gh_wrapper_script(gh_path: &str) -> String {
    format!(
        r#"#!/bin/sh
token_file=$GITHUB_TOKEN_FILE
directory=${{GITHUB_TOKEN_FILE%/*}}
if [ -s "$directory/{ISSUE_TRACKER_REPOSITORIES_FILE}" ] && [ -s "$directory/{ISSUE_TRACKER_TOKEN_FILE}" ]; then
  explicit=
  implied=
  expect=
  for argument in "$@"; do
    if [ -n "$expect" ]; then
      explicit=$argument
      expect=
      continue
    fi
    case $argument in
      -R|--repo) expect=1 ;;
      --repo=*) explicit=${{argument#--repo=}} ;;
      -R?*) explicit=${{argument#-R}} ;;
      https://github.com/*|https://www.github.com/*) implied=${{implied:-$argument}} ;;
      repos/*|/repos/*) implied=${{implied:-${{argument#/}}}}; implied=${{implied#repos/}} ;;
    esac
  done
  target=${{explicit:-${{implied:-${{GH_REPO:-}}}}}}
  target=${{target#*://}}
  target=${{target#www.}}
  target=${{target#github.com/}}
  owner=${{target%%/*}}
  rest=${{target#*/}}
  name=${{rest%%/*}}
  name=${{name%%\?*}}
  name=${{name%%#*}}
  name=${{name%.git}}
  if [ -n "$owner" ] && [ -n "$name" ] && [ "$rest" != "$target" ] && grep -qixF -- "$owner/$name" "$directory/{ISSUE_TRACKER_REPOSITORIES_FILE}"; then
    token_file=$directory/{ISSUE_TRACKER_TOKEN_FILE}
  fi
fi
GH_TOKEN=$(cat "$token_file") || exit $?
export GH_TOKEN
exec {gh} "$@"
"#,
        gh = shell_quote(gh_path)
    )
}

#[derive(Clone, HeapBytes)]
struct GithubAppDelivery {
    #[heap(skip)]
    generation: uuid::Uuid,
    request: GithubAppMintRequest,
    effective_permissions: Option<BTreeMap<String, String>>,
    #[heap(skip)]
    runner: Arc<dyn CommandRunner>,
    token_file: PathBuf,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    refresh_failures: usize,
    next_refresh_attempt_at: Option<DateTime<Utc>>,
    /// When the current run of failed refreshes began, and the latest one's error.
    first_refresh_failure_at: Option<DateTime<Utc>>,
    last_refresh_error: Option<String>,
    installation_repository: Option<String>,
    scope: Option<GithubAppScope>,
    /// The scope was set to something other than the one last minted for: resolve it again.
    scope_dirty: bool,
    /// This is the issues-only token beside a code token, for the issue trackers its crews'
    /// convoys come from that the code token cannot reach (#4931).
    issue_tracker: bool,
}

impl GithubAppDelivery {
    /// Backs off the next attempt, never past expiry while the token lives. An expired token keeps
    /// retrying at the capped backoff: the mint is the provider edge that recovers it.
    fn record_refresh_failure(&mut self, now: DateTime<Utc>, error: String) -> bool {
        // The retry at the backoff resolves the scope again; left dirty, the pass would retry at once.
        self.scope_dirty = false;
        self.refresh_failures += 1;
        self.first_refresh_failure_at.get_or_insert(now);
        self.last_refresh_error = Some(error);
        let mut delay = GITHUB_APP_INITIAL_REFRESH_BACKOFF.min(GITHUB_APP_MAX_REFRESH_BACKOFF);
        for _ in 1..self.refresh_failures {
            if delay >= GITHUB_APP_MAX_REFRESH_BACKOFF {
                break;
            }
            delay = (delay * 2).min(GITHUB_APP_MAX_REFRESH_BACKOFF);
        }
        let next = now + delay;
        self.next_refresh_attempt_at = Some(if now >= self.expires_at { next } else { next.min(self.expires_at) });
        self.should_surface(now)
    }

    fn should_surface(&self, now: DateTime<Utc>) -> bool {
        self.refresh_failures >= GITHUB_APP_REFRESH_FAILURE_THRESHOLD || now + GITHUB_APP_REFRESH_MARGIN >= self.expires_at
    }

    /// When the next timed attempt falls due: the backoff after a failure, otherwise the
    /// refresh point.
    fn due_at(&self) -> Option<DateTime<Utc>> {
        if self.issue_tracker && self.request.repositories.is_empty() && self.refresh_failures == 0 {
            // No tracker to reach, or none yet minted for: it waits for its scope to change.
            return None;
        }
        if self.refresh_failures > 0 {
            self.next_refresh_attempt_at
        } else {
            Some(github_app_refresh_at(self.issued_at, self.expires_at))
        }
    }
}

type GithubAppKey = (String, String);

/// The registered GitHub App deliveries, keyed by environment and credential, with the
/// indexes a refresh pass reads instead of walking every delivery: when each falls due, which
/// scopes changed, which are failing, and which projects scope which.
#[derive(Default, HeapBytes)]
struct GithubAppDeliveries {
    deliveries: BTreeMap<GithubAppKey, GithubAppDelivery>,
    due: BTreeSet<(DateTime<Utc>, GithubAppKey)>,
    dirty: BTreeSet<GithubAppKey>,
    failing: BTreeSet<GithubAppKey>,
    by_project: BTreeMap<String, BTreeSet<GithubAppKey>>,
}

impl GithubAppDeliveries {
    fn get(&self, key: &GithubAppKey) -> Option<&GithubAppDelivery> {
        self.deliveries.get(key)
    }

    fn contains_key(&self, key: &GithubAppKey) -> bool {
        self.deliveries.contains_key(key)
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.deliveries.is_empty()
    }

    fn index(&mut self, key: &GithubAppKey, delivery: &GithubAppDelivery) {
        if let Some(at) = delivery.due_at() {
            self.due.insert((at, key.clone()));
        }
        if delivery.scope_dirty {
            self.dirty.insert(key.clone());
        }
        if delivery.refresh_failures > 0 {
            self.failing.insert(key.clone());
        }
        for project in delivery.scope.iter().flat_map(|scope| &scope.projects) {
            self.by_project.entry(project.clone()).or_default().insert(key.clone());
        }
    }

    fn unindex(&mut self, key: &GithubAppKey, delivery: &GithubAppDelivery) {
        if let Some(at) = delivery.due_at() {
            self.due.remove(&(at, key.clone()));
        }
        self.dirty.remove(key);
        self.failing.remove(key);
        for project in delivery.scope.iter().flat_map(|scope| &scope.projects) {
            if let Some(keys) = self.by_project.get_mut(project) {
                keys.remove(key);
                if keys.is_empty() {
                    self.by_project.remove(project);
                }
            }
        }
    }

    fn insert(&mut self, key: GithubAppKey, delivery: GithubAppDelivery) {
        if let Some(before) = self.deliveries.remove(&key) {
            self.unindex(&key, &before);
        }
        self.index(&key, &delivery);
        self.deliveries.insert(key, delivery);
    }

    fn extend(&mut self, deliveries: impl IntoIterator<Item = (GithubAppKey, GithubAppDelivery)>) {
        for (key, delivery) in deliveries {
            self.insert(key, delivery);
        }
    }

    fn remove(&mut self, key: &GithubAppKey) -> Option<GithubAppDelivery> {
        let removed = self.deliveries.remove(key)?;
        self.unindex(key, &removed);
        Some(removed)
    }

    /// Changes `key`'s delivery, if held and `keep` accepts it, keeping the indexes in step.
    fn update<T>(
        &mut self,
        key: &GithubAppKey,
        keep: impl FnOnce(&GithubAppDelivery) -> bool,
        change: impl FnOnce(&mut GithubAppDelivery) -> T,
    ) -> Option<T> {
        let mut delivery = self.deliveries.remove(key)?;
        if !keep(&delivery) {
            self.deliveries.insert(key.clone(), delivery);
            return None;
        }
        self.unindex(key, &delivery);
        let changed = change(&mut delivery);
        self.index(key, &delivery);
        self.deliveries.insert(key.clone(), delivery);
        Some(changed)
    }

    /// Forgets every delivery to `environment`, found by its key range.
    fn remove_environment(&mut self, environment: &str) {
        let keys = self
            .deliveries
            .range((environment.to_owned(), String::new())..)
            .take_while(|((held, _), _)| held == environment)
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in keys {
            self.remove(&key);
        }
    }

    /// The deliveries a refresh pass at `now` woken by `wake` tries: those due, those whose scope
    /// changed or names a project the wake names.
    fn candidates(&self, now: DateTime<Utc>, wake: &GithubAppRefreshWake) -> Vec<(GithubAppKey, GithubAppDelivery)> {
        let mut keys = self.due.iter().take_while(|(at, _)| *at <= now).map(|(_, key)| key).collect::<BTreeSet<_>>();
        keys.extend(&self.dirty);
        keys.extend(wake.projects.iter().filter_map(|project| self.by_project.get(project)).flatten());
        keys.into_iter().filter_map(|key| self.deliveries.get(key).map(|delivery| (key.clone(), delivery.clone()))).collect()
    }

    /// When the next refresh or retry falls due: now while a scope waits to be resolved again.
    fn next_at(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        if !self.dirty.is_empty() {
            return Some(now);
        }
        self.due.first().map(|(at, _)| *at)
    }

    fn failing(&self) -> impl Iterator<Item = (&GithubAppKey, &GithubAppDelivery)> {
        self.failing.iter().filter_map(|key| self.deliveries.get_key_value(key))
    }
}

/// What wakes a GitHub App refresh pass besides due times.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GithubAppRefreshWake {
    /// Projects whose membership may have changed: deliveries scoped by them are resolved again.
    pub projects: BTreeSet<String>,
}

/// What a GitHub App refresh pass did.
#[derive(Debug, Default)]
pub struct GithubAppRefresh {
    /// Its failures, and late refreshes that succeeded.
    pub errors: Vec<CredentialRefreshError>,
    /// The environments with a delivery it re-minted or failed to: what they report delivered
    /// may have changed, a failure past expiry dropping the credential.
    pub environments: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, HeapBytes)]
pub struct GithubAppScope {
    pub fixed_repositories: BTreeSet<RepositoryKey>,
    pub projects: BTreeSet<String>,
    pub permissions: Option<BTreeMap<String, String>>,
    /// The github.com repositories (`owner/name`) whose issue trackers the crews' convoys come
    /// from. Those the code scope does not reach get an issues-only token of their own (#4931).
    pub issue_repositories: BTreeSet<String>,
}

#[derive(Debug)]
pub struct CredentialRefreshError {
    pub environment_ref: String,
    pub credential_name: Option<String>,
    pub message: String,
    pub should_surface: bool,
    /// When this run of failures began, where the store knows it.
    pub first_failure_at: Option<DateTime<Utc>>,
}

const GITHUB_APP_REFRESH_FAILURE_THRESHOLD: usize = 3;

type ResolvedGithubApp = (GithubAppMintRequest, DateTime<Utc>, Option<BTreeMap<String, String>>);

#[derive(Debug)]
struct ResolvedMaterial {
    value: String,
    github_app: Option<ResolvedGithubApp>,
}

#[derive(Default)]
struct AdapterDelivery {
    env: BTreeMap<String, String>,
    git_credential: Option<GitCredentialContribution>,
}

struct GitCredentialContribution {
    fragment: Fragment,
    preflight: Option<GitCredentialPreflight>,
}

#[derive(bon::Builder)]
struct PendingGitPreflight {
    credential_name: String,
    adapter: String,
    material: String,
    cache_key: (String, String),
    preflight: GitCredentialPreflight,
}

enum GitCredentialPreflight {
    Gh,
    GithubApp { token_file: String },
    Forgejo { host: String, token_file: String, username: String },
    GitHttpToken { host: String },
}

impl GitCredentialPreflight {
    async fn run(&self, runner: &dyn CommandRunner, material: &str, git_config_path: &Path) -> Result<(), String> {
        let git_config_path = git_config_path.to_string_lossy();
        match self {
            Self::Gh => {
                runner
                    .run_with_input(
                        "sh",
                        &[
                            "-c",
                            "IFS= read -r token; export GH_TOKEN=\"$token\" GIT_CONFIG_GLOBAL=\"$1\" GIT_TERMINAL_PROMPT=0; printf 'protocol=https\\nhost=github.com\\n\\n' | git credential fill >/dev/null",
                            "flotilla-gh-git-preflight",
                            &git_config_path,
                        ],
                        Path::new("/"),
                        &ChannelLabel::Default,
                        Cow::Borrowed(material.as_bytes()),
                    )
                    .await
                    .map(|_| ())
                    .map_err(|error| format!("Git credential preflight failed: {error}"))
            }
            Self::GithubApp { token_file } => runner
                .run(
                    "sh",
                    &[
                        "-c",
                        "unset GH_TOKEN GITHUB_TOKEN; export GITHUB_TOKEN_FILE=\"$1\" GIT_CONFIG_GLOBAL=\"$2\" GIT_TERMINAL_PROMPT=0; printf 'protocol=https\\nhost=github.com\\n\\n' | git credential fill >/dev/null",
                        "flotilla-github-app-git-preflight",
                        token_file,
                        &git_config_path,
                    ],
                    Path::new("/"),
                    &ChannelLabel::Default,
                )
                .await
                .map(|_| ())
                .map_err(|error| format!("Git credential preflight failed: {error}")),
            Self::Forgejo { host, token_file, username } => runner
                .run(
                    "sh",
                    &[
                        "-c",
                        "export GIT_CONFIG_GLOBAL=\"$1\" GIT_TERMINAL_PROMPT=0 FORGEJO_TOKEN_FILE=\"$2\" FORGEJO_USERNAME=\"$3\"; printf 'protocol=https\\nhost=%s\\n\\n' \"$4\" | git credential fill >/dev/null",
                        "flotilla-forgejo-git-preflight",
                        &git_config_path,
                        token_file,
                        username,
                        host,
                    ],
                    Path::new("/"),
                    &ChannelLabel::Default,
                )
                .await
                .map(|_| ())
                .map_err(|error| format!("Git credential preflight failed: {error}")),
            Self::GitHttpToken { host } => runner
                .run(
                    "sh",
                    &[
                        "-c",
                        "export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=\"$1\" GIT_TERMINAL_PROMPT=0; printf 'protocol=https\\nhost=%s\\n\\n' \"$2\" | git credential fill >/dev/null",
                        "flotilla-git-http-token-preflight",
                        &git_config_path,
                        host,
                    ],
                    Path::new("/"),
                    &ChannelLabel::Default,
                )
                .await
                .map(|_| ())
                .map_err(|error| format!("Git credential preflight failed: {error}")),
        }
    }
}

impl CredentialStore {
    /// The host's facts as detection has them now, in place of those the store was built with.
    pub fn set_host_bag(&self, host_bag: EnvironmentBag) {
        *self.host_bag.lock().expect("host facts lock poisoned") = host_bag;
    }

    /// Remove staging files left by a previous daemon process. The current
    /// config base can differ from the previous one when XDG_RUNTIME_DIR
    /// becomes available, so inspect the state fallback as well.
    pub fn cleanup_stale_github_app_token_files(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let mut errors = Vec::new();
            if let Err(error) = cleanup_stale_github_app_token_files_in(&self.state_dir).await {
                errors.push(error);
            }
            match self.delivery_paths(&*self.host_runner).await {
                Ok(paths) if paths.base != self.state_dir => {
                    if let Err(error) = cleanup_stale_github_app_token_files_in(&paths.base).await {
                        errors.push(error);
                    }
                }
                Err(error) => errors.push(error),
                Ok(_) => {}
            }
            if !errors.is_empty() {
                return Err(errors.join("; "));
            }
            Ok(())
        })
    }

    pub fn new(
        reads: CredentialReads,
        namespace: &str,
        env: Arc<dyn EnvVars>,
        host_bag: EnvironmentBag,
        host_runner: Arc<dyn CommandRunner>,
        state_dir: PathBuf,
    ) -> Self {
        Self::new_with_http(reads, namespace, env, host_bag, host_runner, Arc::new(ReqwestHttpClient::new()), state_dir)
    }

    pub fn new_with_http(
        reads: CredentialReads,
        namespace: &str,
        env: Arc<dyn EnvVars>,
        host_bag: EnvironmentBag,
        host_runner: Arc<dyn CommandRunner>,
        http: Arc<dyn HttpClient>,
        state_dir: PathBuf,
    ) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let github_app_minter =
            Arc::new(RealGithubAppTokenMinter { env: Arc::clone(&env), http, clock: Arc::clone(&clock), bots: Default::default() });
        Self::new_with_github_app_minter(
            reads,
            namespace,
            env,
            host_bag,
            host_runner,
            GithubAppMinting { clock, minter: github_app_minter },
            state_dir,
        )
    }

    fn new_with_github_app_minter(
        reads: CredentialReads,
        namespace: &str,
        env: Arc<dyn EnvVars>,
        host_bag: EnvironmentBag,
        host_runner: Arc<dyn CommandRunner>,
        github_app: GithubAppMinting,
        state_dir: PathBuf,
    ) -> Self {
        Self {
            reads,
            namespace: namespace.to_string(),
            env,
            host_bag: std::sync::Mutex::new(host_bag),
            host_runner,
            clock: github_app.clock,
            github_app_minter: github_app.minter,
            state_dir,
            prepared: Mutex::new(BTreeSet::new()),
            work_deliveries: Mutex::new(BTreeMap::new()),
            delivered_capabilities: Mutex::new(BTreeMap::new()),
            capability_scopes: Mutex::new(BTreeMap::new()),
            capability_endpoints: Mutex::new(BTreeMap::new()),
            ledger_delivery_environment: Mutex::new(BTreeMap::new()),
            materials: Mutex::new(BTreeMap::new()),
            git_config_fragments: Mutex::new(BTreeMap::new()),
            github_app_deliveries: Mutex::default(),
            github_app_delivery_locks: Mutex::new(BTreeMap::new()),
            github_app_adoption_failures: Mutex::new(BTreeMap::new()),
            github_app_installations: Mutex::new(BTreeMap::new()),
            cleaned_delivery_environments: Mutex::new(BTreeMap::new()),
            captured_egress: std::sync::OnceLock::new(),
            flotilla_work: std::sync::OnceLock::new(),
            read_tokens: Default::default(),
        }
    }

    /// This host's relay install (`[relay]` in `daemon.toml`), where `flotilla-work` sources mint
    /// their tokens. Without it, such a source is not available on this host.
    pub fn set_flotilla_work(&self, relay: RelayConfig) {
        let _ = self.flotilla_work.set(relay);
    }

    /// Deliver captured vessels' forge and API credentials to `egress` instead of into the vessel.
    pub fn set_captured_egress(&self, egress: Arc<dyn CapturedEgress>) {
        let _ = self.captured_egress.set(egress);
    }

    /// The proxy `environment`'s egress is captured to, if it is.
    fn captured(&self, environment: &str) -> Option<&Arc<dyn CapturedEgress>> {
        self.captured_egress.get().filter(|egress| egress.captured(environment))
    }

    pub fn vessel_config_fragments<'a>(
        &'a self,
        credential_refs: &'a BTreeSet<String>,
        environment: &'a BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<Vec<Fragment>, String>> {
        Box::pin(async move {
            let mut fragments = Vec::new();
            for name in credential_refs {
                let spec = self.spec(name).await?;
                match spec.consumer {
                    CredentialConsumer::Codex if !environment.contains_key("CODEX_HOME") => {
                        fragments.push(codex_home_fragment(name, format!("credential-delivery-pending:{name}")))
                    }
                    _ => {}
                }
            }
            Ok(fragments)
        })
    }

    pub fn vessel_config_fragments_for_runner<'a>(
        &'a self,
        credential_refs: &'a BTreeSet<String>,
        environment: &'a BTreeMap<String, String>,
        runner: &'a dyn CommandRunner,
    ) -> BoxFuture<'a, Result<Vec<Fragment>, String>> {
        Box::pin(async move {
            let mut codex_credentials = Vec::new();
            for name in credential_refs {
                let spec = self.spec(name).await?;
                if matches!(spec.consumer, CredentialConsumer::Codex) && !environment.contains_key("CODEX_HOME") {
                    codex_credentials.push(name);
                }
            }
            if codex_credentials.is_empty() {
                return Ok(Vec::new());
            }
            let paths = self.delivery_paths(runner).await?;
            Ok(codex_credentials
                .into_iter()
                .map(|name| codex_home_fragment(name, paths.harness_home(name, "codex").to_string_lossy()))
                .collect())
        })
    }

    pub fn held_credentials(&self) -> BoxFuture<'_, Result<BTreeSet<String>, String>> {
        Box::pin(async move {
            let specs = self
                .reads
                .credential_specs
                .definitions(&self.namespace)
                .await
                .map_err(|error| format!("list credential declarations: {error}"))?;
            let mut held = BTreeSet::new();
            for spec in specs {
                if self.source_is_available(&spec.spec).await {
                    held.insert(spec.metadata.name);
                }
            }
            Ok(held)
        })
    }

    /// Expiry metadata for held material, keyed by scope name. Timestamps
    /// only — material is never read into the result. Declared
    /// `CredentialSpec`s contribute here once an adapter can express expiry
    /// without touching material; today none of the declared sources carry
    /// such metadata, so the map holds only the ambient claude login.
    pub fn credential_expiry(&self) -> BoxFuture<'_, BTreeMap<String, CredentialExpiry>> {
        Box::pin(async move {
            let mut expiry = BTreeMap::new();
            if let Some(ambient) = self.ambient_claude_expiry().await {
                expiry.insert(AMBIENT_CLAUDE_CREDENTIAL_SCOPE.to_string(), ambient);
            }
            expiry
        })
    }

    async fn ambient_claude_expiry(&self) -> Option<CredentialExpiry> {
        let path = match self.env.get("CLAUDE_CONFIG_DIR").filter(|dir| !dir.trim().is_empty()) {
            Some(dir) => PathBuf::from(dir).join(".credentials.json"),
            None => self.expand_path("~/.claude/.credentials.json"),
        };
        let contents = tokio::fs::read(&path).await.ok()?;
        parse_ambient_claude_expiry(&contents, &path)
    }

    pub fn remote_ambient_claude_expiry<'a>(
        host_bag: &'a EnvironmentBag,
        runner: &'a dyn CommandRunner,
    ) -> BoxFuture<'a, Option<CredentialExpiry>> {
        Box::pin(async move {
            let path = match host_bag.find_env_var("CLAUDE_CONFIG_DIR").filter(|dir| !dir.trim().is_empty()) {
                Some(dir) => PathBuf::from(dir).join(".credentials.json"),
                None => PathBuf::from(host_bag.find_env_var("HOME")?).join(".claude/.credentials.json"),
            };
            let contents = runner.run("cat", &[path.to_str()?], Path::new("/"), &ChannelLabel::Default).await.ok()?;
            parse_ambient_claude_expiry(contents.as_bytes(), &path)
        })
    }
}

fn parse_ambient_claude_expiry(contents: &[u8], path: &Path) -> Option<CredentialExpiry> {
    let metadata: AmbientClaudeCredentialsMetadata = match serde_json::from_slice(contents) {
        Ok(metadata) => metadata,
        Err(error) => {
            tracing::debug!(path = %path.display(), line = error.line(), "ambient claude credentials file is not readable as JSON");
            return None;
        }
    };
    let oauth = metadata.claude_ai_oauth?;
    let expires_at = oauth.expires_at.and_then(epoch_to_datetime);
    let refresh_expires_at = oauth.refresh_token_expires_at.and_then(epoch_to_datetime);
    if expires_at.is_none() && refresh_expires_at.is_none() {
        return None;
    }
    Some(CredentialExpiry::builder().maybe_expires_at(expires_at).maybe_refresh_expires_at(refresh_expires_at).build())
}

impl CredentialStore {
    async fn github_app_delivery_lock(&self, key: &(String, String)) -> Arc<Mutex<()>> {
        let mut locks = self.github_app_delivery_locks.lock().await;
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(key).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(key.clone(), Arc::downgrade(&lock));
        lock
    }

    #[cfg(test)]
    pub(crate) async fn prepare(
        &self,
        environment_ref: &str,
        credential_refs: &BTreeSet<String>,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Vec<(String, String)>, String> {
        self.prepare_scoped(environment_ref, credential_refs, &BTreeMap::new(), runner).await
    }

    #[cfg(test)]
    pub(crate) async fn prepare_scoped(
        &self,
        environment_ref: &str,
        credential_refs: &BTreeSet<String>,
        credential_scopes: &BTreeMap<String, BTreeSet<RepositoryKey>>,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Vec<(String, String)>, String> {
        self.prepare_scoped_with_permissions(environment_ref, credential_refs, credential_scopes, &BTreeMap::new(), runner).await
    }

    pub fn prepare_scoped_with_permissions<'a>(
        &'a self,
        environment_ref: &'a str,
        credential_refs: &'a BTreeSet<String>,
        credential_scopes: &'a BTreeMap<String, BTreeSet<RepositoryKey>>,
        credential_permissions: &'a BTreeMap<String, BTreeMap<String, String>>,
        runner: Arc<dyn CommandRunner>,
    ) -> BoxFuture<'a, Result<Vec<(String, String)>, String>> {
        Box::pin(async move {
            self.prepare_scoped_inner(environment_ref, credential_refs, credential_scopes, credential_permissions, runner).await
        })
    }

    async fn prepare_scoped_inner(
        &self,
        environment_ref: &str,
        credential_refs: &BTreeSet<String>,
        credential_scopes: &BTreeMap<String, BTreeSet<RepositoryKey>>,
        credential_permissions: &BTreeMap<String, BTreeMap<String, String>>,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Vec<(String, String)>, String> {
        let mut specs = Vec::new();
        for name in credential_refs {
            let spec = self.spec(name).await?;
            if never_session_delivered(&spec.consumer) {
                // Recorded as an intentional absence so it cannot be confused with a
                // reconstruction gap.
                if matches!(spec.consumer, CredentialConsumer::ClaudeOauth { .. } | CredentialConsumer::AgentServiceKey { .. }) {
                    tracing::debug!(environment = environment_ref, credential = %name, "account credential reaches requesters only through bindings");
                }
                self.record_host_only_reference(environment_ref, name).await;
                continue;
            }
            specs.push((name.clone(), spec));
        }
        // Each adapter delivers fixed env-var names, so a second credential on
        // the same adapter would silently overwrite the first's wiring. Fail
        // loudly instead (registry credentials multiplex per image in
        // prepare_registry_pull and are exempt).
        let mut seen_adapters = BTreeSet::new();
        let mut seen_git_http_hosts = BTreeSet::new();
        for (name, spec) in &specs {
            let git_http_host = match &spec.consumer {
                CredentialConsumer::GitHttpToken { host, .. } => Some(canonical_git_http_host(host)),
                CredentialConsumer::Forgejo { forge_ref, .. } => {
                    Some(self.forgejo_server_url(forge_ref).await.and_then(|url| forgejo_git_host(&url)))
                }
                CredentialConsumer::Gh | CredentialConsumer::GithubApp { .. } => Some(Ok("github.com".to_string())),
                _ => None,
            };
            if let Some(host) = git_http_host {
                let host = host.map_err(|error| bounded_adapter_error(name, spec.consumer.adapter_name(), &error))?;
                if !seen_git_http_hosts.insert(host) {
                    return Err(bounded_adapter_error(
                        name,
                        spec.consumer.adapter_name(),
                        "multiple granted credentials target the same Git HTTPS host",
                    ));
                }
                if matches!(spec.consumer, CredentialConsumer::GitHttpToken { .. }) {
                    continue;
                }
            }
            if !seen_adapters.insert(spec.consumer.delivery_slot()) {
                return Err(bounded_adapter_error(
                    name,
                    spec.consumer.adapter_name(),
                    "multiple granted credentials use this adapter for one environment",
                ));
            }
        }
        if specs.is_empty() {
            return Ok(Vec::new());
        }
        let delivery_paths = if specs.iter().any(|(_, spec)| {
            matches!(
                spec.consumer,
                CredentialConsumer::Gh
                    | CredentialConsumer::GithubApp { .. }
                    | CredentialConsumer::Forgejo { .. }
                    | CredentialConsumer::GitHttpToken { .. }
                    | CredentialConsumer::Codex
                    | CredentialConsumer::ReviewBundleStore { .. }
            )
        }) {
            Some(self.delivery_paths(&*runner).await?)
        } else {
            None
        };
        if specs.iter().any(|(_, spec)| matches!(spec.consumer, CredentialConsumer::GithubApp { .. })) {
            let paths = delivery_paths.as_ref().expect("GitHub App adapter resolves delivery paths");
            let cleanup = {
                let mut cleanups = self.cleaned_delivery_environments.lock().await;
                Arc::clone(cleanups.entry(environment_ref.to_string()).or_insert_with(|| Arc::new(OnceCell::new())))
            };
            if let Err(error) = cleanup.get_or_try_init(|| cleanup_stale_github_app_token_files_with_runner(&*runner, &paths.base)).await {
                tracing::warn!(%environment_ref, %error, "failed to clean up delivered GitHub App token staging files");
            }
        }
        let mut env = BTreeMap::new();
        let mut ledger_deliveries = BTreeMap::new();
        let mut new_git_config_fragments = BTreeMap::new();
        let mut git_config_owner = None;
        let mut pending_git_preflights = Vec::new();
        let mut prepared_cache_keys = Vec::new();
        let mut delivery_guards = Vec::new();
        let mut pending_github_deliveries = Vec::new();
        for (name, spec) in &specs {
            let cache_key = (environment_ref.to_string(), name.clone());
            // Every adapter shares this guard with withdrawal: non-GitHub material
            // must not be revoked between its file/config writes and observation commit.
            // Sorted references keep multi-credential lock acquisition consistent.
            delivery_guards.push(self.github_app_delivery_lock(&cache_key).await.lock_owned().await);
            if let CredentialConsumer::GithubApp { permissions: declaration, .. } = &spec.consumer {
                let requested = capped_github_app_permissions(credential_permissions.get(name), declaration.as_ref())?;
                if self.github_app_deliveries.lock().await.get(&cache_key).is_some_and(|existing| existing.request.permissions != requested)
                {
                    return Err(bounded_adapter_error(
                        name,
                        "github-app",
                        "crews sharing one environment require different minted permissions; use separate credential environments",
                    ));
                }
            }
            let cached_material = {
                let materials = self.materials.lock().await;
                materials.get(&cache_key).cloned()
            };
            // Issued material is minted once per environment and evicted with
            // that environment. Refreshable material is resolved for every
            // preparation; static material follows the same environment cache.
            let resolved = if spec.lifecycle == CredentialLifecycle::Refreshable {
                self.resolve_for_adapter(name, spec, credential_scopes.get(name), credential_permissions.get(name)).await?
            } else if let Some(material) = cached_material {
                ResolvedMaterial { value: material, github_app: None }
            } else {
                let material = self.resolve_for_adapter(name, spec, credential_scopes.get(name), credential_permissions.get(name)).await?;
                self.materials.lock().await.insert(cache_key.clone(), material.value.clone());
                material
            };
            let already_prepared = spec.lifecycle != CredentialLifecycle::Refreshable && self.prepared.lock().await.contains(&cache_key);
            let material = resolved.value.trim_end();
            if let Err(error) = validate_scalar_material(name, spec.consumer.adapter_name(), material) {
                self.materials.lock().await.remove(&cache_key);
                return Err(error);
            }
            if let Some((request, _, _)) = &resolved.github_app {
                let deliveries = self.github_app_deliveries.lock().await;
                if deliveries.get(&cache_key).is_some_and(|existing| existing.request.permissions != request.permissions) {
                    return Err(bounded_adapter_error(
                        name,
                        "github-app",
                        "crews sharing one environment require different minted permissions; use separate credential environments",
                    ));
                }
            }
            // The bot its pull requests are opened by is who the crew's commits are by.
            let identity = match &resolved.github_app {
                Some((request, _, _)) => Some(
                    self.github_app_minter
                        .bot(request.installation_id, material)
                        .await
                        .map_err(|error| bounded_adapter_error(name, "github-app", &error.replace(material, "[redacted]")))?,
                ),
                None => None,
            };
            let delivered = match self
                .prepare_adapter(environment_ref, name, spec, material, Arc::clone(&runner), already_prepared, delivery_paths.as_ref())
                .await
            {
                Ok(delivered) => delivered,
                Err(message) => {
                    self.materials.lock().await.remove(&cache_key);
                    return Err(bounded_adapter_error(name, spec.consumer.adapter_name(), &message.replace(material, "[redacted]")));
                }
            };
            ledger_deliveries.insert(
                name.clone(),
                delivered
                    .env
                    .iter()
                    .filter(|(key, _)| matches!(key.as_str(), "GITHUB_TOKEN_FILE" | "FORGEJO_TOKEN_FILE" | "FORGEJO_API_URL"))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect::<BTreeMap<_, _>>(),
            );
            env.extend(delivered.env);
            env.extend(identity.iter().flat_map(CrewIdentity::environment));
            if let Some((request, expires_at, effective_permissions)) = resolved.github_app {
                let paths = delivery_paths.as_ref().expect("GitHub App adapter resolves delivery paths");
                pending_github_deliveries.push((
                    cache_key.clone(),
                    GithubAppDelivery {
                        generation: uuid::Uuid::new_v4(),
                        // A successful mint accepts the explicit requested permission ceiling.
                        // Without a response or an explicit request, permissions stay unknown.
                        effective_permissions: effective_permissions.or_else(|| request.permissions.clone()),
                        request,
                        runner: Arc::clone(&runner),
                        token_file: github_app_token_file(paths, name),
                        issued_at: self.clock.now(),
                        expires_at,
                        refresh_failures: 0,
                        next_refresh_attempt_at: None,
                        first_refresh_failure_at: None,
                        last_refresh_error: None,
                        installation_repository: match &spec.consumer {
                            CredentialConsumer::GithubApp { installation_repository, .. } => {
                                installation_repository.as_deref().map(String::from)
                            }
                            _ => None,
                        },
                        scope: None,
                        scope_dirty: false,
                        issue_tracker: false,
                    },
                ));
            }
            if let Some(git_credential) = delivered.git_credential {
                git_config_owner.get_or_insert_with(|| (name.clone(), spec.consumer.adapter_name().to_string(), cache_key.clone()));
                let identity = identity.iter().flat_map(CrewIdentity::gitconfig_fragments);
                new_git_config_fragments.insert(name.clone(), std::iter::once(git_credential.fragment).chain(identity).collect::<Vec<_>>());
                if let Some(preflight) = git_credential.preflight {
                    pending_git_preflights.push(
                        PendingGitPreflight::builder()
                            .credential_name(name.clone())
                            .adapter(spec.consumer.adapter_name().to_string())
                            .material(material.to_string())
                            .cache_key(cache_key.clone())
                            .preflight(preflight)
                            .build(),
                    );
                }
            }
            prepared_cache_keys.push(cache_key);
        }
        if !new_git_config_fragments.is_empty() {
            let mut fragments_by_environment = self.git_config_fragments.lock().await;
            let mut composed_fragments = fragments_by_environment.get(environment_ref).cloned().unwrap_or_default();
            composed_fragments.extend(new_git_config_fragments);
            let gitconfig =
                match compose(TargetId::GitConfig, default_gitconfig_fragments().chain(composed_fragments.values().flatten().cloned())) {
                    Ok(gitconfig) => gitconfig,
                    Err(error) => return Err(format!("compose shared Git config: {error}")),
                };
            let delivery_paths = delivery_paths.as_ref().expect("Git credential adapters resolve delivery paths");
            if let Err(error) = runner.write_file(&delivery_paths.git_config, &gitconfig.contents).await {
                let (name, adapter, cache_key) = git_config_owner.expect("Git config fragments have an owner");
                self.materials.lock().await.remove(&cache_key);
                return Err(bounded_adapter_error(&name, &adapter, &format!("write shared Git config: {error}")));
            }
            env.insert("GIT_CONFIG_GLOBAL".to_string(), delivery_paths.git_config.to_string_lossy().into_owned());
            env.insert("GIT_TERMINAL_PROMPT".to_string(), "0".to_string());
            for pending in pending_git_preflights {
                if let Err(message) = pending.preflight.run(&*runner, &pending.material, &delivery_paths.git_config).await {
                    self.materials.lock().await.remove(&pending.cache_key);
                    return Err(bounded_adapter_error(
                        &pending.credential_name,
                        &pending.adapter,
                        &message.replace(&pending.material, "[redacted]"),
                    ));
                }
            }
            fragments_by_environment.insert(environment_ref.to_string(), composed_fragments);
        }
        // Retain only paths and endpoint metadata, keyed by credential so a
        // redelivery can replace its own path without disturbing another grant.
        self.ledger_delivery_environment.lock().await.entry(environment_ref.to_string()).or_default().extend(ledger_deliveries);
        let mut scopes = self.capability_scopes.lock().await;
        for key in &prepared_cache_keys {
            let repositories =
                credential_scopes.get(&key.1).map(|scope| scope.iter().map(ToString::to_string).collect()).unwrap_or_default();
            scopes.insert(key.clone(), repositories);
        }
        drop(scopes);
        // Registration and observation are committed only after shared Git configuration
        // and adapter preflights succeed. Readers keep the previous delivered snapshot.
        self.github_app_deliveries.lock().await.extend(pending_github_deliveries);
        self.prepared.lock().await.extend(prepared_cache_keys.iter().cloned());
        let unscoped_github =
            specs.iter().filter(|(_, spec)| spec.consumer.is_unscoped_github()).map(|(name, _)| name.clone()).collect::<BTreeSet<_>>();
        self.record_delivered_capabilities(&prepared_cache_keys, &unscoped_github).await;
        Ok(env.into_iter().collect())
    }

    async fn record_host_only_reference(&self, environment: &str, name: &str) {
        self.delivered_capabilities.lock().await.entry((environment.to_string(), name.to_string())).or_insert(None);
    }

    /// `unscoped_github` names the credentials among `keys` that authenticate to GitHub with a token
    /// of their own; a GitHub App's are known by their deliveries.
    async fn record_delivered_capabilities(&self, keys: &[(String, String)], unscoped_github: &BTreeSet<String>) {
        let scopes = self.capability_scopes.lock().await;
        let deliveries = self.github_app_deliveries.lock().await;
        let mut observations = self.delivered_capabilities.lock().await;
        for key in keys {
            let delivery = deliveries.get(key);
            let mut repositories = delivery
                .map(|delivery| delivery.request.repositories.clone())
                .unwrap_or_else(|| scopes.get(key).cloned().unwrap_or_default());
            repositories.sort();
            repositories.dedup();
            observations.insert(
                key.clone(),
                Some(DeliveredCapability {
                    capability: flotilla_capability_contract::CredentialCapability::builder()
                        .name(key.1.clone())
                        .repositories(repositories)
                        .maybe_permissions(delivery.and_then(|delivery| delivery.effective_permissions.clone()))
                        .github(delivery.is_some() || unscoped_github.contains(&key.1))
                        .build(),
                    expires_at: delivery.map(|delivery| delivery.expires_at),
                }),
            );
        }
    }

    pub fn ledger_delivery_environment<'a>(&'a self, environment_ref: &'a str) -> BoxFuture<'a, Result<BTreeMap<String, String>, String>> {
        Box::pin(async move {
            let records = self.ledger_delivery_environment.lock().await;
            let mut env = BTreeMap::new();
            if let Some(deliveries) = records.get(environment_ref) {
                for (name, delivery) in deliveries {
                    for (key, value) in delivery {
                        if env.insert(key.clone(), value.clone()).is_some() {
                            return Err(format!("multiple credentials supplied {key} for environment {environment_ref}, including {name}"));
                        }
                    }
                }
            }
            Ok(env)
        })
    }

    /// Rebuild refresh registrations for an already-running environment from
    /// its durable credential requirements. Reconciliation calls this on every
    /// pass, so a live registration makes the operation a no-op.
    #[cfg(test)]
    pub(crate) async fn adopt_github_app_deliveries(
        &self,
        environment_ref: &str,
        credential_refs: &BTreeSet<String>,
        credential_scopes: &BTreeMap<String, BTreeSet<RepositoryKey>>,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<(), CredentialRefreshError> {
        self.adopt_github_app_deliveries_with_permissions(environment_ref, credential_refs, credential_scopes, &BTreeMap::new(), runner)
            .await
    }

    pub fn adopt_github_app_deliveries_with_permissions<'a>(
        &'a self,
        environment_ref: &'a str,
        credential_refs: &'a BTreeSet<String>,
        credential_scopes: &'a BTreeMap<String, BTreeSet<RepositoryKey>>,
        credential_permissions: &'a BTreeMap<String, BTreeMap<String, String>>,
        runner: Arc<dyn CommandRunner>,
    ) -> BoxFuture<'a, Result<(), CredentialRefreshError>> {
        Box::pin(async move {
            let mut github_app_refs = BTreeSet::new();
            for name in credential_refs {
                let spec = match self.spec(name).await {
                    Ok(spec) => spec,
                    Err(message) => return Err(self.record_adoption_failure(environment_ref, message).await),
                };
                if matches!(spec.consumer, CredentialConsumer::GithubApp { .. }) {
                    github_app_refs.insert(name.clone());
                }
            }
            let deliveries = self.github_app_deliveries.lock().await;
            let already_adopted = github_app_refs.iter().all(|name| deliveries.contains_key(&(environment_ref.to_string(), name.clone())));
            drop(deliveries);
            if github_app_refs.is_empty() || already_adopted {
                self.github_app_adoption_failures.lock().await.remove(environment_ref);
                return Ok(());
            }
            let github_app_scopes = credential_scopes
                .iter()
                .filter(|(name, _)| github_app_refs.contains(*name))
                .map(|(name, scopes)| (name.clone(), scopes.clone()))
                .collect();
            if let Err(message) = self
                .prepare_scoped_with_permissions(environment_ref, &github_app_refs, &github_app_scopes, credential_permissions, runner)
                .await
            {
                return Err(self.record_adoption_failure(environment_ref, message).await);
            }
            self.github_app_adoption_failures.lock().await.remove(environment_ref);
            Ok(())
        })
    }

    async fn record_adoption_failure(&self, environment_ref: &str, message: String) -> CredentialRefreshError {
        let mut failures = self.github_app_adoption_failures.lock().await;
        let failures = failures.entry(environment_ref.to_string()).or_default();
        *failures += 1;
        CredentialRefreshError {
            environment_ref: environment_ref.to_string(),
            credential_name: None,
            message,
            should_surface: *failures >= GITHUB_APP_REFRESH_FAILURE_THRESHOLD,
            first_failure_at: None,
        }
    }

    /// Refuses, naming it, while a grant that may give `credential` is unreadable (#5339).
    async fn no_unread_grant(&self, credential: &str) -> Result<(), String> {
        let unread = self.reads.credential_grants.unreadable().await.map_err(|error| error.to_string())?;
        unreadable::none(unread.into_iter().filter(|grant| grant.may_select("credentials", credential)))
    }

    /// Mint an opaque in-memory handle after host-action grant admission.
    pub fn registry_auth<'a>(
        &'a self,
        host: &'a str,
        action: flotilla_resources::HostImageAction,
        credential: &'a str,
        repository: &'a str,
    ) -> BoxFuture<'a, Result<RegistryAuth, String>> {
        Box::pin(async move {
            use flotilla_resources::ImageBuildCapacity;
            let hosts = self.reads.hosts.get_all(&self.namespace, host).await.map_err(|error| error.to_string())?;
            let declared_builder = hosts.iter().any(
                |source| matches!(source.object.spec.image_build_capacity, Some(ImageBuildCapacity::Builder { slots, .. }) if slots > 0),
            );
            let grants = self.reads.credential_grants.definitions(&self.namespace).await.map_err(|error| error.to_string())?;
            if !grants.iter().any(|grant| {
                grant.spec.credentials.contains(credential) && grant.spec.selector.matches_host_action(host, action, declared_builder)
            }) {
                self.no_unread_grant(credential).await?;
                return Err(format!("host {host} has no {action:?} grant for credential {credential}"));
            }
            let spec = self.spec(credential).await?;
            let CredentialConsumer::DockerRegistry { registry, username } = &spec.consumer else {
                return Err("image cache credential must use the docker-registry adapter".into());
            };
            if !image_registry_matches(repository, registry) {
                return Err("image cache credential does not match declared registry".into());
            }
            let material = self.resolve_for_adapter(credential, &spec, None, None).await?;
            let material = material.value.trim_end();
            validate_scalar_material(credential, "docker-registry", material)?;
            Ok(RegistryAuth::new(
                repository.into(),
                action,
                Arc::new(RegistryMaterial { registry: registry.to_string(), username: username.to_string(), password: material.into() }),
            ))
        })
    }

    /// Resolve a named image build secret for the build service on `host`
    /// (ADR 0062, decision B7). The credential must be declared and granted to
    /// this host by a `host_action: {action: image-build-secret}` grant; an
    /// unknown or ungranted name is refused, naming the secret. The material is
    /// never delivered to a crew: the caller hands it only to the build service.
    pub fn build_secret<'a>(&'a self, host: &'a str, credential: &'a str) -> BoxFuture<'a, Result<BuildSecretMaterial, BuildSecretError>> {
        Box::pin(async move {
            use flotilla_resources::HostImageAction;
            let grants = self
                .reads
                .credential_grants
                .definitions(&self.namespace)
                .await
                .map_err(|error| BuildSecretError::Unavailable(format!("credential grants unavailable: {error}")))?;
            if !grants.iter().any(|grant| {
                grant.spec.credentials.contains(credential)
                    && grant.spec.selector.matches_host_action(host, HostImageAction::ImageBuildSecret, false)
            }) {
                self.no_unread_grant(credential).await.map_err(BuildSecretError::Unavailable)?;
                return Err(BuildSecretError::Refused(format!("build secret `{credential}` is not granted to host {host}")));
            }
            let spec = match self.reads.credential_specs.get(&self.namespace, credential).await {
                Ok(object) => object.spec,
                Err(ResourceError::NotFound { .. }) => {
                    return Err(BuildSecretError::Refused(format!("build secret `{credential}` is not a declared credential")))
                }
                Err(error) => {
                    return Err(BuildSecretError::Unavailable(format!("build secret `{credential}` declaration unavailable: {error}")))
                }
            };
            let material = self
                .resolve_for_adapter(credential, &spec, None, None)
                .await
                .map_err(|error| BuildSecretError::Unavailable(format!("build secret `{credential}`: {error}")))?;
            Ok(BuildSecretMaterial(material.value))
        })
    }

    /// Environment admission resolves credentials without invoking a runtime or
    /// writing secrets. The provider performs the pull, once, with this handle.
    pub fn prepare_registry_pull<'a>(
        &'a self,
        _environment_ref: &'a str,
        credential_refs: &'a BTreeSet<String>,
        image: &'a str,
    ) -> BoxFuture<'a, Result<PreparedEnvironmentAuth, String>> {
        Box::pin(async move {
            let mut matching = Vec::new();
            for name in credential_refs {
                let spec = self.spec(name).await?;
                if let CredentialConsumer::DockerRegistry { registry, .. } = &spec.consumer {
                    if image_registry_matches(image, registry) {
                        matching.push((name, spec));
                    }
                }
            }
            if matching.len() > 1 {
                return Err("multiple granted credentials match the image registry".into());
            }
            let Some((name, spec)) = matching.pop() else {
                return Ok(None);
            };
            let CredentialConsumer::DockerRegistry { registry, username } = &spec.consumer else { unreachable!() };
            let material = self.resolve_for_adapter(name, &spec, None, None).await?;
            let password = material.value.trim_end();
            validate_scalar_material(name, "docker-registry", password)?;
            let repository = image.split('@').next().expect("reference");
            // A colon in the final segment denotes a tag, not a registry port.
            let repository = repository.rsplit_once('/').map_or_else(
                || repository.split(':').next().expect("repository").to_string(),
                |(host, path)| format!("{host}/{}", path.split(':').next().expect("repository")),
            );
            Ok(Some(RegistryAuth::new(
                repository,
                flotilla_resources::HostImageAction::ImagePull,
                Arc::new(RegistryMaterial { registry: registry.to_string(), username: username.to_string(), password: password.into() }),
            )))
        })
    }

    /// Mint a read token narrowed to one skill source repository. The value
    /// stays on the daemon host: the caller hands it to the host-side fetch
    /// only, and it never reaches a vessel (#3663).
    pub fn mint_skill_source_token<'a>(&'a self, credential_name: &'a str, repository: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let spec = self.spec(credential_name).await?;
            let repository_name = skill_source_repository(credential_name, &spec, repository)?;
            let CredentialConsumer::GithubApp { installation_id, installation_repository, permissions, .. } = &spec.consumer else {
                return Err(bounded_adapter_error(credential_name, "github-app", "skill source requires a GitHub App consumer and source"));
            };
            let signer =
                self.github_app_signer(&spec.source).map_err(|error| bounded_adapter_error(credential_name, "github-app", &error))?;
            let installation_id = match (installation_id, installation_repository) {
                (Some(id), None) => *id,
                (None, Some(installation_repository)) => {
                    self.resolve_github_app_installation(installation_repository, &signer).await.map_err(|error| error.to_string())?
                }
                (Some(_), Some(_)) => return Err("declare either `installation_id` or `installation_repository`, not both".to_string()),
                (None, None) => return Err("declare either `installation_id` or `installation_repository`".to_string()),
            };
            let mut request =
                GithubAppMintRequest { installation_id, signer, repositories: vec![repository_name], permissions: permissions.clone() };
            let token = self
                .mint_github_app(&mut request, installation_repository.as_deref())
                .await
                .map_err(|error| bounded_adapter_error(credential_name, "github-app", &error.to_string()))?;
            if token.value.trim().is_empty() {
                return Err(bounded_adapter_error(credential_name, "github-app", "installation token response was empty"));
            }
            Ok(token.value.trim_end().to_string())
        })
    }

    pub fn forget_environment<'a>(&'a self, environment_ref: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.delivered_capabilities.lock().await.retain(|(environment, _), _| environment != environment_ref);
            self.work_deliveries.lock().await.remove(environment_ref);
            self.ledger_delivery_environment.lock().await.remove(environment_ref);
            self.capability_endpoints.lock().await.retain(|(environment, _), _| environment != environment_ref);
            self.capability_scopes.lock().await.retain(|(environment, _), _| environment != environment_ref);
            self.cleaned_delivery_environments.lock().await.remove(environment_ref);
            self.prepared.lock().await.retain(|(cached_environment, _)| cached_environment != environment_ref);
            self.materials.lock().await.retain(|(cached_environment, _), _| cached_environment != environment_ref);
            self.git_config_fragments.lock().await.remove(environment_ref);
            self.github_app_deliveries.lock().await.remove_environment(environment_ref);
            self.github_app_adoption_failures.lock().await.remove(environment_ref);
            Ok(())
        })
    }

    /// Remove Docker login caches left by environments which no longer have
    /// either a resource record or a running backing. Legacy flat directories
    /// have no environment identity, so they are removed only when no live
    /// environment or backing could own one.
    pub fn sweep_orphaned_registry_configs<'a>(
        &'a self,
        live_environments: &'a BTreeSet<String>,
        running_backings: &'a BTreeSet<String>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            // Clients may begin preparing caches after the live/backing snapshots.
            // Holding this through deletion serializes sweeping with preparation,
            // including the interval before Docker preflight registers its cache.
            let root = self.state_dir.join("credential-runtime");
            let mut entries = match tokio::fs::read_dir(&root).await {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(format!("list Docker credential caches {}: {error}", root.display())),
            };
            let protected =
                live_environments.iter().chain(running_backings).map(|name| registry_environment_dir(name)).collect::<BTreeSet<_>>();
            while let Some(entry) = entries.next_entry().await.map_err(|error| format!("list Docker credential cache: {error}"))? {
                let kind = entry.file_type().await.map_err(|error| format!("inspect Docker credential cache: {error}"))?;
                if !kind.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let owned = name
                    .strip_prefix("env-")
                    .is_some_and(|hex| !hex.is_empty() && hex.len() % 2 == 0 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
                let legacy =
                    name.len() > 37 && name.as_bytes()[name.len() - 37] == b'-' && uuid::Uuid::parse_str(&name[name.len() - 36..]).is_ok();
                if owned && !protected.contains(&name) {
                    remove_registry_config(&entry.path())
                        .await
                        .map_err(|error| format!("remove orphaned Docker credential cache {}: {error}", entry.path().display()))?;
                    tracing::info!(path = %entry.path().display(), "removed orphaned Docker credential cache");
                } else if legacy && live_environments.is_empty() && running_backings.is_empty() {
                    remove_registry_config(&entry.path())
                        .await
                        .map_err(|error| format!("remove legacy Docker credential cache {}: {error}", entry.path().display()))?;
                    tracing::info!(path = %entry.path().display(), "removed legacy orphaned Docker credential cache");
                }
            }
            Ok(())
        })
    }

    pub fn record_capability_endpoints<'a>(
        &'a self,
        environment: &'a str,
        session: &'a str,
        env: &'a [(String, String)],
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let endpoints = env.iter().filter_map(|(key, value)| flotilla_capability_contract::endpoint_for_env(key, value)).collect();
            self.capability_endpoints.lock().await.insert((environment.to_string(), session.to_string()), endpoints);
        })
    }

    pub fn tracked_work_deliveries(&self) -> BoxFuture<'_, BTreeMap<String, BTreeSet<String>>> {
        Box::pin(async move { self.work_deliveries.lock().await.clone() })
    }

    /// The credentials this daemon delivered to `environment_ref`, read by its key.
    pub fn tracked_work_delivery<'a>(&'a self, environment_ref: &'a str) -> BoxFuture<'a, BTreeSet<String>> {
        Box::pin(async move { self.work_deliveries.lock().await.get(environment_ref).cloned().unwrap_or_default() })
    }

    /// Reconcile the files and cached material for one work environment. The
    /// caller supplies every grant for that environment, including settled
    /// work, so a restarted daemon can remove files it did not prepare itself.
    #[cfg(test)]
    pub(crate) async fn reconcile_work_delivery(
        &self,
        environment_ref: &str,
        granted: &BTreeSet<String>,
        running: &BTreeSet<String>,
        scopes: &BTreeMap<String, BTreeSet<RepositoryKey>>,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<(), String> {
        self.reconcile_work_delivery_with_permissions(environment_ref, granted, running, scopes, &BTreeMap::new(), runner).await
    }

    pub fn reconcile_work_delivery_with_permissions<'a>(
        &'a self,
        environment_ref: &'a str,
        granted: &'a BTreeSet<String>,
        running: &'a BTreeSet<String>,
        scopes: &'a BTreeMap<String, BTreeSet<RepositoryKey>>,
        permissions: &'a BTreeMap<String, BTreeMap<String, String>>,
        runner: Arc<dyn CommandRunner>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let mut delivered = BTreeSet::new();
            for name in granted {
                if never_session_delivered(&self.spec(name).await?.consumer) {
                    self.record_host_only_reference(environment_ref, name).await;
                } else {
                    delivered.insert(name.clone());
                }
            }
            if delivered.is_empty() {
                self.work_deliveries.lock().await.remove(environment_ref);
                self.ledger_delivery_environment.lock().await.remove(environment_ref);
                return Ok(());
            }
            let paths = self.delivery_paths(&*runner).await?;
            for name in delivered.difference(running) {
                let key = (environment_ref.to_string(), name.clone());
                // Serialize withdrawal with a refresh that already minted a successor.
                let _delivery_guard = self.github_app_delivery_lock(&key).await.lock_owned().await;
                let directory = paths.credential_dir(name);
                runner
                    .run("rm", &["-rf", "--", &directory.to_string_lossy()], Path::new("/"), &ChannelLabel::Default)
                    .await
                    .map_err(|error| format!("revoke credential `{name}`: {error}"))?;
                if let Some(record) = self.ledger_delivery_environment.lock().await.get_mut(environment_ref) {
                    record.remove(name);
                }
                self.delivered_capabilities.lock().await.insert(key.clone(), None);
                self.prepared.lock().await.remove(&key);
                self.materials.lock().await.remove(&key);
                // Its issues-only token went with the directory.
                let tracker = issue_tracker_key(&key);
                let mut deliveries = self.github_app_deliveries.lock().await;
                deliveries.remove(&key);
                deliveries.remove(&tracker);
                drop(deliveries);
                self.delivered_capabilities.lock().await.remove(&tracker);
                self.git_config_fragments.lock().await.entry(environment_ref.to_string()).and_modify(|fragments| {
                    fragments.remove(name);
                });
            }
            let missing = {
                let prepared = self.prepared.lock().await;
                running
                    .iter()
                    .filter(|name| delivered.contains(*name) && !prepared.contains(&(environment_ref.to_string(), (*name).clone())))
                    .cloned()
                    .collect::<BTreeSet<_>>()
            };
            if !missing.is_empty() {
                let missing_scopes =
                    scopes.iter().filter(|(name, _)| missing.contains(*name)).map(|(name, scope)| (name.clone(), scope.clone())).collect();
                self.prepare_scoped_with_permissions(environment_ref, &missing, &missing_scopes, permissions, runner.clone()).await?;
            }
            let fragments = self.git_config_fragments.lock().await.get(environment_ref).cloned().unwrap_or_default();
            if fragments.is_empty() {
                runner
                    .run("rm", &["-f", "--", &paths.git_config.to_string_lossy()], Path::new("/"), &ChannelLabel::Default)
                    .await
                    .map_err(|error| format!("remove settled Git credential configuration: {error}"))?;
            } else {
                let gitconfig = compose(TargetId::GitConfig, default_gitconfig_fragments().chain(fragments.values().flatten().cloned()))
                    .map_err(|error| format!("compose active Git credential configuration: {error}"))?;
                runner
                    .write_file(&paths.git_config, &gitconfig.contents)
                    .await
                    .map_err(|error| format!("stage active Git credential configuration: {error}"))?;
            }
            let mut tracked = self.work_deliveries.lock().await;
            let running_delivered = running.intersection(&delivered).cloned().collect::<BTreeSet<_>>();
            if running_delivered.is_empty() {
                tracked.remove(environment_ref);
            } else {
                tracked.insert(environment_ref.to_string(), running_delivered);
            }
            Ok(())
        })
    }

    /// Re-mints and atomically replaces the GitHub App files whose refresh is due; vessels receive
    /// only the resulting file and never the App signing material.
    pub fn refresh_due_github_app_tokens(&self) -> BoxFuture<'_, Vec<CredentialRefreshError>> {
        Box::pin(async move { self.refresh_github_app_tokens(&GithubAppRefreshWake::default()).await.errors })
    }

    /// One refresh pass: the deliveries whose refresh or retry is due, those whose scope `wake`
    /// names or that were given a new scope.
    pub fn refresh_github_app_tokens<'a>(&'a self, wake: &'a GithubAppRefreshWake) -> BoxFuture<'a, GithubAppRefresh> {
        Box::pin(async move {
            let now = self.clock.now();
            // Only the deliveries the indexes name: never a walk over every delivery.
            let deliveries = self.github_app_deliveries.lock().await.candidates(now, wake);
            let mut errors = Vec::new();
            let mut reminted = BTreeSet::new();
            for (key, delivery) in deliveries {
                let touched = delivery.scope_dirty
                    || delivery.scope.as_ref().is_some_and(|scope| scope.projects.iter().any(|project| wake.projects.contains(project)));
                let waiting = delivery.due_at().is_some_and(|due| now < due);
                if waiting && !touched {
                    continue;
                }
                let mut request = delivery.request.clone();
                // An issues-only token's trackers, `owner/name`, written beside it for the `gh` wrapper.
                let mut trackers = Vec::new();
                if let Some(scope) = &delivery.scope {
                    let resolved = if delivery.issue_tracker {
                        self.resolve_issue_trackers(scope).await
                    } else {
                        self.resolve_github_app_scope(scope).await
                    };
                    let repositories = match resolved {
                        Ok(repositories) => repositories,
                        Err(error) => {
                            errors.extend(self.record_refresh_failure(&key, &delivery, &error.to_string()).await);
                            continue;
                        }
                    };
                    if delivery.issue_tracker {
                        if repositories.is_empty() {
                            // The code token reaches every tracker: no issues-only token stands.
                            if let Err(error) = self.quiesce_issue_tracker(&key, &delivery).await {
                                errors.extend(self.record_refresh_failure(&key, &delivery, &error.to_string()).await);
                            }
                            reminted.insert(key.0.clone());
                            continue;
                        }
                        request.repositories = repositories.iter().map(|full| bare_repository_name(full).to_string()).collect();
                        trackers = repositories;
                    } else {
                        request.repositories = repositories;
                        request.permissions = scope.permissions.clone().or_else(|| delivery.request.permissions.clone());
                    }
                }
                let unchanged =
                    request.repositories == delivery.request.repositories && request.permissions == delivery.request.permissions;
                if waiting && unchanged {
                    self.settle_scope(&key, delivery.generation).await;
                    continue;
                }
                let token = match self.mint_github_app(&mut request, delivery.installation_repository.as_deref()).await {
                    Ok(token) => token,
                    Err(error) => {
                        errors.extend(self.record_refresh_failure(&key, &delivery, &error.to_string()).await);
                        continue;
                    }
                };
                if let Err(error) = validate_scalar_material(&key.1, "github-app", token.value.trim_end()) {
                    errors.extend(self.record_refresh_failure(&key, &delivery, &error.to_string()).await);
                    continue;
                }
                let _delivery_guard = self.github_app_delivery_lock(&key).await.lock_owned().await;
                let current = {
                    self.github_app_deliveries.lock().await.get(&key).filter(|current| current.generation == delivery.generation).cloned()
                };
                let Some(current) = current else {
                    continue;
                };
                let replaced = match self.captured(&key.0) {
                    Some(egress) => {
                        let credential = CapturedCredential {
                            name: &key.1,
                            shared: false,
                            headers: capture::github(),
                            material: token.value.trim_end(),
                        };
                        egress.put(&key.0, credential).await
                    }
                    None => match replace_github_app_token_file(&*current.runner, &current.token_file, token.value.trim_end()).await {
                        // The trackers follow their token: until then the wrapper routes the old ones to it.
                        Ok(()) if current.issue_tracker => write_issue_trackers(&*current.runner, &current.token_file, &trackers).await,
                        written => written,
                    },
                };
                if let Err(error) = replaced {
                    errors.extend(self.record_refresh_failure(&key, &current, &error).await);
                    continue;
                }
                // An issues-only token first minted had no expiry to be late for.
                let first_mint = current.issue_tracker && current.request.repositories.is_empty();
                if !first_mint && self.clock.now() + GITHUB_APP_REFRESH_MARGIN >= current.expires_at {
                    errors.push(CredentialRefreshError {
                        environment_ref: key.0.clone(),
                        credential_name: Some(granted_credential(&key.1).to_string()),
                        message: self.refresh_failure_message(&key.1, current.expires_at, "refresh started inside the expiry margin"),
                        should_surface: true,
                        first_failure_at: current.first_refresh_failure_at,
                    });
                }
                let mut deliveries = self.github_app_deliveries.lock().await;
                let generation = delivery.generation;
                deliveries.update(
                    &key,
                    |current| current.generation == generation,
                    |current| {
                        current.expires_at = token.expires_at;
                        current.issued_at = self.clock.now();
                        current.refresh_failures = 0;
                        current.next_refresh_attempt_at = None;
                        current.first_refresh_failure_at = None;
                        current.last_refresh_error = None;
                        current.scope_dirty = false;
                        // Successful remints accept the explicit request when the response omits it;
                        // no request and no response still means unknown.
                        current.effective_permissions = token.permissions.or_else(|| request.permissions.clone());
                        current.request = request;
                    },
                );
                drop(deliveries);
                self.record_delivered_capabilities(std::slice::from_ref(&key), &BTreeSet::new()).await;
                reminted.insert(key.0);
            }
            // Each failure names its delivery's environment.
            reminted.extend(errors.iter().map(|error: &CredentialRefreshError| error.environment_ref.clone()));
            GithubAppRefresh { errors, environments: reminted }
        })
    }

    /// When the next GitHub App refresh or retry falls due, if any delivery has one scheduled.
    pub fn next_github_app_refresh_at(&self) -> BoxFuture<'_, Option<DateTime<Utc>>> {
        Box::pin(async move {
            let now = self.clock.now();
            self.github_app_deliveries.lock().await.next_at(now)
        })
    }

    /// Every GitHub App delivery whose refreshes are failing now, with the latest error and when
    /// its run of failures began.
    pub fn github_app_refresh_failures(&self) -> BoxFuture<'_, Vec<CredentialRefreshError>> {
        Box::pin(async move {
            let now = self.clock.now();
            self.github_app_deliveries
                .lock()
                .await
                .failing()
                .map(|((environment_ref, name), delivery)| CredentialRefreshError {
                    environment_ref: environment_ref.clone(),
                    credential_name: Some(granted_credential(name).to_string()),
                    message: self.refresh_failure_message(
                        name,
                        delivery.expires_at,
                        delivery.last_refresh_error.as_deref().unwrap_or_default(),
                    ),
                    should_surface: delivery.should_surface(now),
                    first_failure_at: delivery.first_refresh_failure_at,
                })
                .collect()
        })
    }

    fn refresh_failure_message(&self, name: &str, expires_at: DateTime<Utc>, error: &str) -> String {
        // An issues-only token's failure is its credential's, told as its issue tracker token's.
        let (name, tracker) = match name.strip_suffix(ISSUE_TRACKER_SUFFIX) {
            Some(granted) => (granted, "issue tracker token: "),
            None => (name, ""),
        };
        let remaining = expires_at - self.clock.now();
        let expired = remaining <= Duration::zero();
        let seconds = if expired { -remaining.num_seconds() } else { remaining.num_seconds() };
        let minutes = seconds.saturating_add(59) / 60;
        let unit = if minutes == 1 { "minute" } else { "minutes" };
        let expiry = if expired { format!("expired {minutes} {unit} ago") } else { format!("expires in {minutes} {unit}") };
        let prefix = format!("credential `{name}` adapter `github-app`: ");
        let detail = error.strip_prefix(&prefix).unwrap_or(error);
        format!("{}; {expiry}", bounded_adapter_error(name, "github-app", &format!("{tracker}{detail}")))
    }

    pub fn set_github_app_scopes<'a>(
        &'a self,
        environment_ref: &'a str,
        scopes: &'a BTreeMap<String, GithubAppScope>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let mut deliveries = self.github_app_deliveries.lock().await;
            for (name, scope) in scopes {
                deliveries.update(
                    &(environment_ref.to_string(), name.clone()),
                    |delivery| delivery.scope.as_ref() != Some(scope),
                    |delivery| {
                        delivery.scope = Some(scope.clone());
                        delivery.scope_dirty = true;
                    },
                );
            }
        })
    }

    /// Keeps each GitHub App delivery's issues-only token in step with `scopes`, after the code
    /// tokens are delivered (#4931). A scope naming issue trackers stands one up beside its code
    /// token, which the next refresh pass mints for the trackers the code token does not reach; a
    /// scope naming none withdraws it. None stands where the code token's permissions leave out
    /// `issues: write`, or where a proxy holds the vessel's credentials: it puts one token to
    /// github.com, and cannot tell which repository a request names.
    pub fn set_github_app_issue_trackers<'a>(
        &'a self,
        environment_ref: &'a str,
        scopes: &'a BTreeMap<String, GithubAppScope>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let now = self.clock.now();
            let captured = self.captured(environment_ref).is_some();
            let mut withdrawn = Vec::new();
            {
                let mut deliveries = self.github_app_deliveries.lock().await;
                for (name, scope) in scopes {
                    let key = (environment_ref.to_string(), name.clone());
                    let tracker_key = issue_tracker_key(&key);
                    let code = deliveries.get(&key).filter(|code| !code.issue_tracker).cloned();
                    let permitted = code.and_then(|code| Some((issue_tracker_permissions(code.request.permissions.as_ref())?, code)));
                    let Some((permissions, code)) = permitted.filter(|_| !captured && !scope.issue_repositories.is_empty()) else {
                        withdrawn.extend(deliveries.remove(&tracker_key).map(|tracker| (tracker_key, tracker)));
                        continue;
                    };
                    if deliveries.contains_key(&tracker_key) {
                        deliveries.update(
                            &tracker_key,
                            |tracker| tracker.scope.as_ref() != Some(scope),
                            |tracker| {
                                tracker.scope = Some(scope.clone());
                                tracker.scope_dirty = true;
                            },
                        );
                        continue;
                    }
                    deliveries.insert(
                        tracker_key,
                        GithubAppDelivery {
                            generation: uuid::Uuid::new_v4(),
                            // No tracker yet: its first mint names them.
                            request: GithubAppMintRequest {
                                repositories: Vec::new(),
                                permissions: Some(permissions),
                                ..code.request.clone()
                            },
                            effective_permissions: None,
                            runner: Arc::clone(&code.runner),
                            token_file: code.token_file.with_file_name(ISSUE_TRACKER_TOKEN_FILE),
                            issued_at: now,
                            // An installation token's lifetime: a first mint failing is told as a refresh's would be.
                            expires_at: now + Duration::hours(1),
                            refresh_failures: 0,
                            next_refresh_attempt_at: None,
                            first_refresh_failure_at: None,
                            last_refresh_error: None,
                            installation_repository: code.installation_repository.clone(),
                            scope: Some(scope.clone()),
                            scope_dirty: true,
                            issue_tracker: true,
                        },
                    );
                }
            }
            let mut errors = Vec::new();
            for (key, tracker) in withdrawn {
                self.delivered_capabilities.lock().await.remove(&key);
                if let Err(error) = remove_issue_tracker_files(&*tracker.runner, &tracker.token_file).await {
                    errors.push(format!("credential `{}`: {error}", granted_credential(&key.1)));
                }
            }
            if errors.is_empty() {
                Ok(())
            } else {
                Err(errors.join("; "))
            }
        })
    }

    /// An issues-only token whose trackers the code token now reaches: its files go, and it waits
    /// for its scope to change. The files are removed even when this daemon minted none, as a
    /// token minted before a restart may still lie beside the code token.
    async fn quiesce_issue_tracker(&self, key: &GithubAppKey, delivery: &GithubAppDelivery) -> Result<(), String> {
        let _delivery_guard = self.github_app_delivery_lock(key).await.lock_owned().await;
        let quiesced = self.github_app_deliveries.lock().await.update(
            key,
            |current| current.generation == delivery.generation,
            |current| {
                current.request.repositories.clear();
                current.effective_permissions = None;
                current.scope_dirty = false;
                current.refresh_failures = 0;
                current.next_refresh_attempt_at = None;
                current.first_refresh_failure_at = None;
                current.last_refresh_error = None;
            },
        );
        self.delivered_capabilities.lock().await.remove(key);
        if quiesced.is_some() {
            remove_issue_tracker_files(&*delivery.runner, &delivery.token_file).await?;
        }
        Ok(())
    }

    async fn resolve_github_app_scope(&self, scope: &GithubAppScope) -> Result<Vec<String>, String> {
        self.github_repository_names(&self.github_app_scope_repositories(scope).await?).await
    }

    /// The issue trackers of `scope` its code scope does not reach, `owner/name`: those of the
    /// code repositories' owner, as one installation's token can name only its own account's.
    async fn resolve_issue_trackers(&self, scope: &GithubAppScope) -> Result<Vec<String>, String> {
        let code = self.github_repository_full_names(&self.github_app_scope_repositories(scope).await?).await?;
        let reachable = code.iter().map(|name| name.to_ascii_lowercase()).collect::<BTreeSet<_>>();
        let owners =
            code.iter().filter_map(|name| name.split_once('/')).map(|(owner, _)| owner.to_ascii_lowercase()).collect::<BTreeSet<_>>();
        let mut trackers = Vec::new();
        for tracker in &scope.issue_repositories {
            let folded = tracker.to_ascii_lowercase();
            if reachable.contains(&folded) {
                continue;
            }
            match folded.split_once('/') {
                Some((owner, _)) if owners.contains(owner) => trackers.push(tracker.clone()),
                _ => {
                    tracing::warn!(%tracker, "issue tracker outside the GitHub App installation's account: no issues-only token reaches it")
                }
            }
        }
        Ok(trackers)
    }

    async fn github_app_scope_repositories(&self, scope: &GithubAppScope) -> Result<BTreeSet<RepositoryKey>, String> {
        let mut repositories = scope.fixed_repositories.clone();
        for name in &scope.projects {
            let project = self
                .reads
                .projects
                .get_read(&self.namespace, name)
                .await
                .map_err(|error| format!("project `{name}` unavailable: {error}"))?;
            repositories.extend(project.object.spec.repositories.iter().map(|repository| repository.repo.clone()));
        }
        if repositories.is_empty() {
            return Err("grant resolved to an empty repository scope".to_string());
        }
        Ok(repositories)
    }

    /// Records a failed refresh of `delivery`, unless it was replaced meanwhile: the error to
    /// report, if it still stands.
    async fn record_refresh_failure(
        &self,
        key: &(String, String),
        delivery: &GithubAppDelivery,
        error: &str,
    ) -> Option<CredentialRefreshError> {
        let now = self.clock.now();
        let mut deliveries = self.github_app_deliveries.lock().await;
        deliveries.update(
            key,
            |current| current.generation == delivery.generation,
            |current| {
                let message = self.refresh_failure_message(&key.1, current.expires_at, error);
                let should_surface = current.record_refresh_failure(now, error.to_owned());
                CredentialRefreshError {
                    environment_ref: key.0.clone(),
                    credential_name: Some(granted_credential(&key.1).to_string()),
                    message,
                    should_surface,
                    first_failure_at: current.first_refresh_failure_at,
                }
            },
        )
    }

    /// The scope `delivery` was given resolves to what it already holds.
    async fn settle_scope(&self, key: &(String, String), generation: uuid::Uuid) {
        self.github_app_deliveries.lock().await.update(
            key,
            |current| current.generation == generation,
            |current| current.scope_dirty = false,
        );
    }

    /// A bound credential's current declaration and material, for its account binding's delivery
    /// (#3907). The material goes only to the plan's delivery; it is never logged or stored.
    pub async fn account_material(&self, name: &str) -> Result<(CredentialSpecSpec, String), String> {
        let spec = self.spec(name).await?;
        let material = self.resolve(name, &spec).await?;
        Ok((spec, material.trim().to_string()))
    }

    /// The writable base a runner's deliveries live under. It prefers `$XDG_RUNTIME_DIR`, so
    /// on a host it may be a tmpfs: it holds only what the next delivery puts back.
    pub async fn writable_base(&self, runner: &dyn CommandRunner) -> Result<PathBuf, String> {
        Ok(self.delivery_paths(runner).await?.base)
    }

    async fn spec(&self, name: &str) -> Result<CredentialSpecSpec, String> {
        self.reads.credential_specs.get(&self.namespace, name).await.map(|object| object.spec).map_err(|error| match error {
            ResourceError::NotFound { .. } => format!("credential `{name}` declaration not found"),
            error => format!("credential `{name}` declaration unavailable: {error}"),
        })
    }

    async fn forgejo_server_url(&self, forge_ref: &str) -> Result<String, String> {
        let forge =
            self.reads.forges.get(&self.namespace, forge_ref).await.map_err(|error| format!("Forge `{forge_ref}` unavailable: {error}"))?;
        if forge.spec.kind != ForgeKind::Forgejo {
            return Err(format!("Forge `{forge_ref}` is not a Forgejo forge"));
        }
        Ok(forge.spec.https_url)
    }

    async fn source_is_available(&self, spec: &CredentialSpecSpec) -> bool {
        // `placement.binaries` is not checked here: it is about where the agent runs, which
        // placement checks against that side's observed facts (the image's for a Docker crew).
        match &spec.source {
            CredentialSource::File { path } => {
                tokio::fs::metadata(self.expand_path(path)).await.is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
            }
            CredentialSource::Env { name } => self.env.get(name).is_some_and(|value| !value.trim().is_empty()),
            CredentialSource::IssueCommand { command, .. } => {
                self.host_bag.lock().expect("host facts lock poisoned").find_binary(command).is_some()
            }
            CredentialSource::GithubApp { app_id_path, private_key_path } => {
                let app_id = tokio::fs::metadata(self.expand_path(app_id_path)).await;
                let private_key = tokio::fs::metadata(self.expand_path(private_key_path)).await;
                [app_id, private_key].into_iter().all(|metadata| metadata.is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0))
            }
            // Only where this host has `[relay]` and its consumer token file holds a token.
            CredentialSource::FlotillaWork => match self.flotilla_work.get() {
                Some(relay) => relay.consumer_token().await.is_ok(),
                None => false,
            },
        }
    }

    async fn resolve(&self, name: &str, spec: &CredentialSpecSpec) -> Result<String, String> {
        let material = match &spec.source {
            CredentialSource::File { path } => {
                tokio::fs::read_to_string(self.expand_path(path)).await.map_err(|error| format!("read host-local source: {error}"))?
            }
            CredentialSource::Env { name: env_name } => {
                self.env.get(env_name).ok_or_else(|| format!("host-local environment variable `{env_name}` is not set"))?
            }
            CredentialSource::IssueCommand { command, args } => {
                let args = args.iter().map(String::as_str).collect::<Vec<_>>();
                self.host_runner
                    .run(command, &args, Path::new("/"), &ChannelLabel::Default)
                    .await
                    .map_err(|_| "issue command failed".to_string())?
            }
            CredentialSource::GithubApp { .. } | CredentialSource::FlotillaWork => {
                return Err("GitHub App material must be resolved by the github-app adapter".to_string())
            }
        };
        if material.trim().is_empty() {
            return Err(format!("credential `{name}` source produced empty material"));
        }
        Ok(material)
    }

    async fn resolve_for_adapter(
        &self,
        name: &str,
        spec: &CredentialSpecSpec,
        repository_scope: Option<&BTreeSet<RepositoryKey>>,
        granted_permissions: Option<&BTreeMap<String, String>>,
    ) -> Result<ResolvedMaterial, String> {
        let result = match (&spec.consumer, &spec.source) {
            (
                CredentialConsumer::GithubApp { installation_id, installation_repository, permissions, .. },
                source @ (CredentialSource::GithubApp { .. } | CredentialSource::FlotillaWork),
            ) => {
                if spec.lifecycle != CredentialLifecycle::Refreshable {
                    return Err(bounded_adapter_error(
                        name,
                        spec.consumer.adapter_name(),
                        "GitHub App credentials must use the refreshable lifecycle",
                    ));
                }
                let repository_scope = repository_scope
                    .filter(|scope| !scope.is_empty())
                    .ok_or_else(|| "grant resolved to an empty repository scope".to_string())?;
                let mut repositories = self.github_repository_names(repository_scope).await?;
                repositories.sort();
                repositories.dedup();
                let signer = self.github_app_signer(source)?;
                let installation_id = match (installation_id, installation_repository) {
                    (Some(id), None) => *id,
                    (None, Some(repository)) => {
                        self.resolve_github_app_installation(repository, &signer).await.map_err(|error| error.to_string())?
                    }
                    (Some(_), Some(_)) => return Err("declare either `installation_id` or `installation_repository`, not both".to_string()),
                    (None, None) => return Err("declare either `installation_id` or `installation_repository`".to_string()),
                };
                let mut request = GithubAppMintRequest {
                    installation_id,
                    signer,
                    repositories,
                    permissions: capped_github_app_permissions(granted_permissions, permissions.as_ref())?,
                };
                self.mint_github_app(&mut request, installation_repository.as_deref())
                    .await
                    .map_err(|error| error.to_string())
                    .map(|token| ResolvedMaterial { value: token.value, github_app: Some((request, token.expires_at, token.permissions)) })
            }
            (CredentialConsumer::GithubApp { .. }, _) => Err("github-app consumer requires a github-app source".to_string()),
            (_, CredentialSource::GithubApp { .. }) => Err("github-app source requires a github-app consumer".to_string()),
            (_, CredentialSource::FlotillaWork) => Err("flotilla-work source requires a github-app consumer".to_string()),
            _ => self.resolve(name, spec).await.map(|value| ResolvedMaterial { value, github_app: None }),
        };
        result.map_err(|error| bounded_adapter_error(name, spec.consumer.adapter_name(), &error))
    }

    /// Who signs for a GitHub App credential's tokens. A `flotilla-work` source needs this host's
    /// `[relay]`; there is no default endpoint.
    fn github_app_signer(&self, source: &CredentialSource) -> Result<GithubAppSigner, String> {
        match source {
            CredentialSource::GithubApp { app_id_path, private_key_path } => {
                Ok(GithubAppSigner::LocalKey { app_id_path: app_id_path.to_string(), private_key_path: private_key_path.to_string() })
            }
            CredentialSource::FlotillaWork => self.flotilla_work.get().cloned().map(GithubAppSigner::FlotillaWork).ok_or_else(|| {
                "the flotilla-work source needs `[relay]` (endpoint, install_id, consumer_token_file) in this host's daemon.toml"
                    .to_string()
            }),
            _ => Err("github-app consumer requires a github-app or flotilla-work source".to_string()),
        }
    }

    async fn resolve_github_app_installation(&self, repository: &str, signer: &GithubAppSigner) -> Result<u64, GithubAppMintError> {
        let request = GithubAppInstallationRequest { repository: repository.to_string(), signer: signer.clone() };
        if let Some(id) = self.github_app_installations.lock().await.get(&request).copied() {
            return Ok(id);
        }
        let id = self.github_app_minter.resolve_installation(&request).await?;
        self.github_app_installations.lock().await.insert(request, id);
        Ok(id)
    }

    async fn mint_github_app(
        &self,
        request: &mut GithubAppMintRequest,
        installation_repository: Option<&str>,
    ) -> Result<GithubAppToken, GithubAppMintError> {
        match self.github_app_minter.mint(request).await {
            Ok(token) => Ok(token),
            Err(GithubAppMintError::InstallationNotFound(_)) if installation_repository.is_some() => {
                let repository = installation_repository.expect("guarded by is_some");
                self.github_app_installations
                    .lock()
                    .await
                    .remove(&GithubAppInstallationRequest { repository: repository.to_string(), signer: request.signer.clone() });
                request.installation_id = self.resolve_github_app_installation(repository, &request.signer).await?;
                self.github_app_minter.mint(request).await
            }
            Err(error) => Err(error),
        }
    }

    async fn github_repository_names(&self, repository_scope: &BTreeSet<RepositoryKey>) -> Result<Vec<String>, String> {
        let mut names = self
            .github_repository_full_names(repository_scope)
            .await?
            .iter()
            .map(|name| bare_repository_name(name).to_string())
            .collect::<Vec<_>>();
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// The GitHub repositories of `repository_scope`, `owner/name`.
    async fn github_repository_full_names(&self, repository_scope: &BTreeSet<RepositoryKey>) -> Result<Vec<String>, String> {
        let forges = self.reads.forges.definitions(&self.namespace).await.map_err(|error| format!("list Forge definitions: {error}"))?;
        let repositories =
            self.reads.repositories.listed(&self.namespace).await.map_err(|error| format!("list repository identities: {error}"))?;
        let mut names = Vec::new();
        for key in repository_scope {
            let repository = repositories
                .iter()
                .find(|repository| repository.object.spec.key() == *key)
                .ok_or_else(|| format!("repository scope references missing repository `{key}`"))?;
            let forge = repository.object.spec.forge().ok_or_else(|| format!("repository `{key}` has no forge identity"))?;
            let service = Url::parse(&forge.service_url).map_err(|error| format!("repository `{key}` has invalid forge URL: {error}"))?;
            let matching = match repository.object.spec.identity() {
                RepositoryIdentity::Forge { forge_ref, .. } => {
                    forges.iter().filter(|candidate| &candidate.spec.forge_id == forge_ref).collect::<Vec<_>>()
                }
                _ => {
                    let remote = repository.object.spec.live_remote().ok_or_else(|| format!("repository `{key}` has no remote"))?;
                    let mut matching = Vec::new();
                    for candidate in &forges {
                        if candidate.spec.repository_path(remote)?.is_some() {
                            matching.push(candidate);
                        }
                    }
                    matching
                }
            };
            if matching.len() > 1 {
                return Err(format!("repository `{key}` matches multiple Forge definitions"));
            }
            let is_github = matching
                .first()
                .map_or_else(|| service.host_str() == Some("github.com"), |candidate| candidate.spec.kind == ForgeKind::Github);
            if !is_github {
                continue;
            }
            if forge.repository.rsplit_once('/').is_none() {
                return Err(format!("repository `{key}` has invalid GitHub identity `{}`", forge.repository));
            }
            names.push(forge.repository.clone());
        }
        if names.is_empty() {
            return Err("grant resolved to an empty GitHub repository scope".to_string());
        }
        if names.len() > 500 {
            return Err("GitHub App repository scope exceeds the 500-repository API limit".to_string());
        }
        names.sort();
        names.dedup();
        Ok(names)
    }

    fn expand_path(&self, path: &str) -> PathBuf {
        expand_path(&*self.env, path)
    }

    pub(crate) async fn delivery_paths(&self, runner: &dyn CommandRunner) -> Result<CredentialDeliveryPaths, String> {
        let runtime_dir =
            self.env.get("XDG_RUNTIME_DIR").map(|value| PathBuf::from(value.trim())).filter(|value| !value.as_os_str().is_empty());
        let base = runner.writable_config_base(runtime_dir.as_deref(), &self.state_dir).await?;
        Ok(CredentialDeliveryPaths::new(base))
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_adapter(
        &self,
        environment_ref: &str,
        name: &str,
        spec: &CredentialSpecSpec,
        material: &str,
        runner: Arc<dyn CommandRunner>,
        already_prepared: bool,
        delivery_paths: Option<&CredentialDeliveryPaths>,
    ) -> Result<AdapterDelivery, String> {
        if let Some(egress) = self.captured(environment_ref) {
            if let Some(delivered) = self.prepare_captured(environment_ref, name, spec, material, egress.as_ref()).await? {
                return Ok(delivered);
            }
        }
        let mut env = BTreeMap::new();
        let mut git_credential = None;
        match &spec.consumer {
            CredentialConsumer::Gh => {
                if !already_prepared {
                    runner
                        .run_with_input(
                            "sh",
                            &["-c", "IFS= read -r token; GH_TOKEN=\"$token\" gh api user --silent"],
                            Path::new("/"),
                            &ChannelLabel::Default,
                            Cow::Borrowed(material.as_bytes()),
                        )
                        .await
                        .map_err(|error| format!("authentication preflight failed: {error}"))?;
                }
                env.insert("GH_TOKEN".to_string(), material.to_string());
                git_credential = Some(GitCredentialContribution {
                    fragment: git_credential_fragment(name, "gh", "https://github.com", "!gh auth git-credential"),
                    preflight: (!already_prepared).then_some(GitCredentialPreflight::Gh),
                });
            }
            CredentialConsumer::GithubApp { .. } => {
                let delivery_paths = delivery_paths.expect("GitHub App adapter resolves delivery paths");
                let credential_dir = delivery_paths.credential_dir(name);
                let token_file = github_app_token_file(delivery_paths, name);
                write_github_app_token_file(&*runner, &token_file, material).await?;
                let token_file = token_file.to_string_lossy().into_owned();
                let gh_path = locate_binary(&*runner, "gh").await?;
                let gh_path = gh_path.as_str();
                let path = runner
                    .run("sh", &["-c", "printf '%s' \"$PATH\""], Path::new("/"), &ChannelLabel::Default)
                    .await
                    .map_err(|error| format!("read executable search path: {error}"))?;
                let gh_wrapper = credential_dir.join("gh");
                let gh_wrapper_contents = gh_wrapper_script(gh_path);
                // Its preflight below runs it through sh, never by path: a concurrent fork may still
                // hold the write descriptor, and exec of the file would fail with ETXTBSY. The crew
                // execs it by name from PATH only after delivery, once no such fork remains.
                write_executable(&*runner, &gh_wrapper, &gh_wrapper_contents, "gh token-file wrapper").await?;
                let git_helper = credential_dir.join("git-credential-github-app");
                let git_helper_contents = "#!/bin/sh\n[ \"$1\" = get ] || exit 0\nprotocol=\nhost=\nwhile IFS='=' read -r key value; do\n  case \"$key\" in\n    protocol) protocol=$value ;;\n    host) host=$value ;;\n  esac\ndone\n[ \"$protocol\" = https ] || exit 0\n[ \"$host\" = github.com ] || exit 0\nprintf 'username=x-access-token\\n'\nprintf 'password='\ncat \"$GITHUB_TOKEN_FILE\"\nprintf '\\n'\n";
                write_executable(&*runner, &git_helper, git_helper_contents, "GitHub App Git credential helper").await?;
                let gh_wrapper_path = gh_wrapper.to_string_lossy().into_owned();
                runner
                    .run(
                        "sh",
                        &[
                            "-c",
                            "unset GH_TOKEN GITHUB_TOKEN; GITHUB_TOKEN_FILE=\"$1\" /bin/sh \"$2\" api installation/repositories --silent",
                            "flotilla-github-app-preflight",
                            &token_file,
                            &gh_wrapper_path,
                        ],
                        Path::new("/"),
                        &ChannelLabel::Default,
                    )
                    .await
                    .map_err(|error| format!("installation authentication preflight failed: {error}"))?;
                env.insert("GITHUB_TOKEN_FILE".to_string(), token_file.clone());
                if let Some(actor_login) = spec.consumer.github_actor_login() {
                    env.insert("PR_SHEPHERD_AS".to_string(), actor_login.to_string());
                }
                env.insert("PATH".to_string(), format!("{}:{path}", credential_dir.to_string_lossy()));
                git_credential = Some(GitCredentialContribution {
                    fragment: git_credential_fragment(name, "github-app", "https://github.com", sh_helper(&git_helper.to_string_lossy())),
                    preflight: Some(GitCredentialPreflight::GithubApp { token_file }),
                });
            }
            CredentialConsumer::Forgejo { forge_ref, username } => {
                let delivery_paths = delivery_paths.expect("Forgejo adapter resolves delivery paths");
                let forgejo_url = self.forgejo_server_url(forge_ref).await?;
                let server_url = forgejo_url.trim_end_matches('/');
                let parsed_url = Url::parse(server_url).map_err(|error| format!("invalid Forgejo server URL: {error}"))?;
                if parsed_url.scheme() != "https" {
                    return Err("Forgejo server URL must use HTTPS".to_string());
                }
                let host = parsed_url.host_str().ok_or_else(|| "Forgejo server URL has no host".to_string())?;
                let credential_url = match parsed_url.port() {
                    Some(port) => format!("https://{host}:{port}"),
                    None => format!("https://{host}"),
                };
                let credential_dir = delivery_paths.credential_dir(name);
                let path = credential_dir.join("token").to_string_lossy().into_owned();
                let helper_path = credential_dir.join("git-credential-forgejo").to_string_lossy().into_owned();
                if !already_prepared {
                    runner
                        .write_file_with_mode(Path::new(&path), material, 0o600)
                        .await
                        .map_err(|error| format!("write token file: {error}"))?;
                    let helper = format!(
                        "#!/bin/sh\n[ \"$1\" = get ] || exit 0\nprotocol=\nhost=\nwhile IFS='=' read -r key value; do\n  case \"$key\" in\n    protocol) protocol=$value ;;\n    host) host=$value ;;\n  esac\ndone\n[ \"$protocol\" = https ] || exit 0\n[ \"$host\" = {} ] || exit 0\nprintf 'username=%s\\n' \"$FORGEJO_USERNAME\"\nprintf 'password='\ncat \"$FORGEJO_TOKEN_FILE\"\nprintf '\\n'\n",
                        shell_quote(&match parsed_url.port() {
                            Some(port) => format!("{host}:{port}"),
                            None => host.to_string(),
                        })
                    );
                    runner
                        .write_file_with_mode(Path::new(&helper_path), &helper, 0o700)
                        .await
                        .map_err(|error| format!("write Git credential helper: {error}"))?;
                    let url = format!("{server_url}/api/v1/user");
                    let curl_config = format!(
                        "silent\nshow-error\nfail\nheader = \"Authorization: token {}\"\nurl = \"{}\"\n",
                        sanitize_curl_config(material),
                        sanitize_curl_config(&url)
                    );
                    runner
                        .run_with_input(
                            "curl",
                            &["--config", "-"],
                            Path::new("/"),
                            &ChannelLabel::Default,
                            Cow::Owned(curl_config.into_bytes()),
                        )
                        .await
                        .map_err(|error| format!("authentication preflight failed: {error}"))?;
                }
                env.insert("FORGEJO_TOKEN_FILE".to_string(), path.clone());
                env.insert("FORGEJO_SERVER_URL".to_string(), server_url.to_string());
                env.insert("FORGEJO_API_URL".to_string(), format!("{server_url}/api/v1"));
                env.insert("FORGEJO_USERNAME".to_string(), username.to_string());
                git_credential = Some(GitCredentialContribution {
                    fragment: git_credential_fragment(name, "forgejo", credential_url, sh_helper(&helper_path)),
                    preflight: (!already_prepared).then(|| GitCredentialPreflight::Forgejo {
                        host: match parsed_url.port() {
                            Some(port) => format!("{host}:{port}"),
                            None => host.to_string(),
                        },
                        token_file: path,
                        username: username.to_string(),
                    }),
                });
            }
            CredentialConsumer::GitHttpToken { host, username } => {
                let delivery_paths = delivery_paths.expect("git-http-token adapter resolves delivery paths");
                let host = canonical_git_http_host(host)?;
                let credential_url = format!("https://{host}");
                if username.is_empty() || username.contains(['\n', '\r']) {
                    return Err("Git HTTPS username must be non-empty and single-line".to_string());
                }
                let credential_dir = delivery_paths.credential_dir(name);
                let path = credential_dir.join("token").to_string_lossy().into_owned();
                let helper_path = credential_dir.join("git-credential-http-token").to_string_lossy().into_owned();
                if !already_prepared {
                    runner
                        .write_file_with_mode(Path::new(&path), material, 0o600)
                        .await
                        .map_err(|error| format!("write token file: {error}"))?;
                    let helper = format!(
                        "#!/bin/sh\n[ \"$1\" = get ] || exit 0\nprotocol=\nrequest_host=\nwhile IFS='=' read -r key value; do\n  case \"$key\" in\n    protocol) protocol=$value ;;\n    host) request_host=$value ;;\n  esac\ndone\n[ \"$protocol\" = https ] || exit 0\n[ \"$request_host\" = {} ] || exit 0\nprintf 'username=%s\\n' {}\nprintf 'password='\ncat {}\nprintf '\\n'\n",
                        shell_quote(&host),
                        shell_quote(username),
                        shell_quote(&path),
                    );
                    runner
                        .write_file_with_mode(Path::new(&helper_path), &helper, 0o700)
                        .await
                        .map_err(|error| format!("write Git credential helper: {error}"))?;
                }
                git_credential = Some(GitCredentialContribution {
                    fragment: git_credential_fragment(name, "git-http-token", credential_url, sh_helper(&helper_path)),
                    preflight: (!already_prepared).then_some(GitCredentialPreflight::GitHttpToken { host }),
                });
            }
            CredentialConsumer::Claude => {
                if !runner
                    .run_output("sh", &["-c", "command -v claude"], Path::new("/"), &ChannelLabel::Default)
                    .await
                    .is_ok_and(|output| output.success())
                {
                    return Err("consumer binary is unavailable".to_string());
                }
                if !already_prepared {
                    api_key_preflight(
                        &*runner,
                        "https://api.anthropic.com/v1/models?limit=1",
                        &[("x-api-key", material), ("anthropic-version", "2023-06-01")],
                    )
                    .await?;
                }
                env.insert("ANTHROPIC_API_KEY".to_string(), material.to_string());
            }
            CredentialConsumer::Codex => {
                let delivery_paths = delivery_paths.expect("Codex adapter resolves delivery paths");
                let codex_home = delivery_paths.credential_dir(name).join("codex").to_string_lossy().into_owned();
                if !already_prepared {
                    runner
                        .run("mkdir", &["-p", &codex_home], Path::new("/"), &ChannelLabel::Default)
                        .await
                        .map_err(|error| format!("create writable login cache: {error}"))?;
                    runner
                        .run_with_input(
                            "sh",
                            &["-c", "CODEX_HOME=\"$1\" codex login --with-api-key", "flotilla-codex-login", &codex_home],
                            Path::new("/"),
                            &ChannelLabel::Default,
                            Cow::Borrowed(material.as_bytes()),
                        )
                        .await
                        .map_err(|error| format!("login transformation failed: {error}"))?;
                    runner
                        .run(
                            "sh",
                            &["-c", "CODEX_HOME=\"$1\" codex login status", "flotilla-codex-status", &codex_home],
                            Path::new("/"),
                            &ChannelLabel::Default,
                        )
                        .await
                        .map_err(|error| format!("login preflight failed: {error}"))?;
                    api_key_preflight(
                        &*runner,
                        "https://api.openai.com/v1/models?limit=1",
                        &[("Authorization", &format!("Bearer {material}"))],
                    )
                    .await?;
                }
                env.insert("CODEX_HOME".to_string(), prepare_harness_home(delivery_paths, name, "codex", &*runner).await?);
            }
            CredentialConsumer::ReviewBundleStore { endpoint, bucket, region, public_base_url, allow_http, virtual_hosted_style } => {
                let delivery_paths = delivery_paths.expect("review bundle store adapter resolves delivery paths");
                serde_json::from_str::<flotilla_resources::ReviewBundleWriteCredential>(material)
                    .map_err(|error| format!("credential file must contain review-bundle access key JSON: {error}"))?;
                let credential_file = delivery_paths.credential_dir(name).join("review-bundle.json");
                if !already_prepared {
                    runner
                        .write_file_with_mode(&credential_file, material, 0o600)
                        .await
                        .map_err(|error| format!("write credential file: {error}"))?;
                }
                env.insert("FLOTILLA_REVIEW_STORE_CREDENTIAL_FILE".to_string(), credential_file.to_string_lossy().into_owned());
                env.insert("FLOTILLA_REVIEW_STORE_ENDPOINT".to_string(), endpoint.to_string());
                env.insert("FLOTILLA_REVIEW_STORE_BUCKET".to_string(), bucket.to_string());
                env.insert("FLOTILLA_REVIEW_STORE_REGION".to_string(), region.to_string());
                env.insert("FLOTILLA_REVIEW_STORE_PUBLIC_BASE_URL".to_string(), public_base_url.to_string());
                env.insert("FLOTILLA_REVIEW_STORE_ALLOW_HTTP".to_string(), allow_http.to_string());
                env.insert("FLOTILLA_REVIEW_STORE_VIRTUAL_HOSTED_STYLE".to_string(), virtual_hosted_style.to_string());
                env.insert("FLOTILLA_REVIEW_STORE_PREFIX".to_string(), format!("{}/", flotilla_resources::REVIEW_BUNDLE_ROOT));
            }
            CredentialConsumer::DockerRegistry { .. }
            | CredentialConsumer::ClaudeOauth { .. }
            | CredentialConsumer::AgentServiceKey { .. } => {}
        }
        Ok(AdapterDelivery { env, git_credential })
    }
}

impl CredentialStore {
    /// A captured vessel's credential: put to the proxy, bound to the vessel's client, with a
    /// placeholder where a tool wants a value. No token file, wrapper or Git helper lands in the
    /// vessel, and no preflight runs from it. `None` for a consumer the proxy does not carry.
    async fn prepare_captured(
        &self,
        environment_ref: &str,
        name: &str,
        spec: &CredentialSpecSpec,
        material: &str,
        egress: &dyn CapturedEgress,
    ) -> Result<Option<AdapterDelivery>, String> {
        let mut env = BTreeMap::new();
        let headers = match &spec.consumer {
            CredentialConsumer::Gh => {
                env.insert("GH_TOKEN".to_string(), PLACEHOLDER.to_string());
                capture::github()
            }
            CredentialConsumer::GithubApp { .. } => {
                env.insert("GH_TOKEN".to_string(), PLACEHOLDER.to_string());
                if let Some(actor_login) = spec.consumer.github_actor_login() {
                    env.insert("PR_SHEPHERD_AS".to_string(), actor_login.to_string());
                }
                capture::github()
            }
            CredentialConsumer::Forgejo { forge_ref, username } => {
                let forgejo_url = self.forgejo_server_url(forge_ref).await?;
                let server_url = forgejo_url.trim_end_matches('/');
                let parsed = Url::parse(server_url).map_err(|error| format!("invalid Forgejo server URL: {error}"))?;
                if parsed.scheme() != "https" {
                    return Err("Forgejo server URL must use HTTPS".to_string());
                }
                let host = parsed.host_str().ok_or_else(|| "Forgejo server URL has no host".to_string())?;
                env.insert("FORGEJO_TOKEN".to_string(), PLACEHOLDER.to_string());
                env.insert("FORGEJO_SERVER_URL".to_string(), server_url.to_string());
                env.insert("FORGEJO_API_URL".to_string(), format!("{server_url}/api/v1"));
                env.insert("FORGEJO_USERNAME".to_string(), username.to_string());
                // Forgejo takes a token as the password of Basic authorization, for Git and its API alike.
                vec![InjectedHeader {
                    destination: format!("{host}:{}", parsed.port_or_known_default().unwrap_or(443)),
                    name: "authorization",
                    form: HeaderForm::Basic { username: username.to_string() },
                }]
            }
            CredentialConsumer::GitHttpToken { host, username } => {
                let host = canonical_git_http_host(host)?;
                let destination = if host.contains(':') { host } else { format!("{host}:443") };
                vec![InjectedHeader { destination, name: "authorization", form: HeaderForm::Basic { username: username.to_string() } }]
            }
            CredentialConsumer::Claude => {
                env.insert("ANTHROPIC_API_KEY".to_string(), PLACEHOLDER.to_string());
                vec![InjectedHeader { destination: "api.anthropic.com:443".into(), name: "x-api-key", form: HeaderForm::Raw }]
            }
            _ => return Ok(None),
        };
        egress.put(environment_ref, CapturedCredential { name, shared: false, headers, material }).await?;
        Ok(Some(AdapterDelivery { env, git_credential: None }))
    }
}

// Keep pre-roll session scratch, but import neither login files nor crew auth
// links. Same-filesystem staging lets physical hard links publish copied files
// without replacing existing state. Expected collisions succeed; other IO errors
// fail the batched find command before the import marker or auth links publish.
/// Credentials a session's delivery never carries. Registry auth serves host image actions. A
/// Claude subscription or an agent service's key reaches a requester only through its account
/// binding (#3907); a vessel-wide reference to one, from a workflow admitted before bindings, is left alone.
fn never_session_delivered(consumer: &CredentialConsumer) -> bool {
    matches!(
        consumer,
        CredentialConsumer::DockerRegistry { .. } | CredentialConsumer::ClaudeOauth { .. } | CredentialConsumer::AgentServiceKey { .. }
    )
}

async fn prepare_harness_home(
    paths: &CredentialDeliveryPaths,
    name: &str,
    harness: &str,
    runner: &dyn CommandRunner,
) -> Result<String, String> {
    let delivered = paths.credential_dir(name).join(harness);
    let home = paths.harness_home(name, harness);
    let excludes = HARNESS_AUTH_FILES.iter().map(|name| format!("--exclude={name}")).collect::<Vec<_>>().join(" ");
    let auth_files = HARNESS_AUTH_FILES.join(" ");
    let script = format!(
        r#"set -eu
mkdir -p "$2"
chmod 700 "$2"
if [ -d "$1" ] && [ ! -e "$2/.flotilla-home-imported" ]; then
  archive=$(mktemp) || exit 1
  staging=$(mktemp -d "$2/.flotilla-import.XXXXXXXX") || {{ rm -f -- "$archive"; exit 1; }}
  trap 'rm -f -- "$archive"; rm -rf -- "$staging"' EXIT
  tar {excludes} -C "$1" -cf "$archive" .
  tar -C "$staging" -xf "$archive"
  find "$staging" -type d -exec sh -c '
    root=$1; destination=$2; shift 2
    for source do mkdir -p "$destination${{source#"$root"}}" || exit 1; done
  ' import-directories "$staging" "$2" {{}} +
  find "$staging" ! -type d -exec sh -c '
    root=$1; destination=$2; shift 2
    for source do
      target="$destination${{source#"$root"}}"
      if [ -e "$target" ] || [ -L "$target" ]; then continue; fi
      ln -P "$source" "$target" || {{ [ -e "$target" ] || [ -L "$target" ]; }} || exit 1
    done
  ' import-files "$staging" "$2" {{}} +
  touch "$2/.flotilla-home-imported"
fi
for file in {auth_files}; do
  if [ -f "$1/$file" ]; then ln -sf "$1/$file" "$2/$file"; fi
done"#
    );
    runner
        .run(
            "sh",
            &["-c", &script, "flotilla-harness-home", &delivered.to_string_lossy(), &home.to_string_lossy()],
            Path::new("/"),
            &ChannelLabel::Default,
        )
        .await?;
    Ok(home.to_string_lossy().into_owned())
}

fn canonical_git_http_host(host: &str) -> Result<String, String> {
    let parsed_url = Url::parse(&format!("https://{host}")).map_err(|error| format!("invalid Git HTTPS host: {error}"))?;
    if parsed_url.username() != ""
        || parsed_url.password().is_some()
        || parsed_url.path() != "/"
        || parsed_url.query().is_some()
        || parsed_url.fragment().is_some()
    {
        return Err("Git HTTPS host must contain only a hostname and optional port".to_string());
    }
    let canonical_host = parsed_url.host_str().ok_or_else(|| "Git HTTPS host has no hostname".to_string())?;
    Ok(match parsed_url.port() {
        Some(port) => format!("{canonical_host}:{port}"),
        None => canonical_host.to_string(),
    })
}

fn forgejo_git_host(server_url: &str) -> Result<String, String> {
    let parsed_url = Url::parse(server_url.trim_end_matches('/')).map_err(|error| format!("invalid Forgejo server URL: {error}"))?;
    if parsed_url.scheme() != "https" {
        return Err("Forgejo server URL must use HTTPS".to_string());
    }
    let host = parsed_url.host_str().ok_or_else(|| "Forgejo server URL has no host".to_string())?;
    Ok(match parsed_url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

/// The Git credential helper value running the script at `path` through sh. The script is never
/// exec'd: this daemon has just written it, and a concurrent fork may still hold the write
/// descriptor, so exec would fail with ETXTBSY.
fn sh_helper(path: &str) -> String {
    format!("!/bin/sh {}", shell_quote(path))
}

fn git_credential_fragment(credential_name: &str, adapter: &str, credential_url: impl Into<String>, helper: impl Into<String>) -> Fragment {
    Fragment::builder()
        .target(TargetId::GitConfig)
        .key(TargetKey::GitConfig(GitConfigKey::subsection("credential", credential_url, "helper")))
        .value(helper)
        .merge(Merge::Append)
        .provenance(Provenance::new(format!("credential/{adapter} {credential_name}")))
        .build()
}

fn codex_home_fragment(credential_name: &str, path: impl Into<String>) -> Fragment {
    agent_environment_fragment("CODEX_HOME", path, format!("credential/codex {credential_name}"))
}

fn github_app_token_file(paths: &CredentialDeliveryPaths, credential_name: &str) -> PathBuf {
    paths.credential_dir(credential_name).join("token")
}

async fn cleanup_stale_github_app_token_files_in(base: &Path) -> Result<(), String> {
    let credentials = base.join("credentials");
    let mut directories = match tokio::fs::read_dir(&credentials).await {
        Ok(directories) => directories,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("list credential directories at {}: {error}", credentials.display())),
    };
    let mut errors = Vec::new();
    while let Some(directory) = directories.next_entry().await.map_err(|error| format!("list credential directories: {error}"))? {
        match directory.file_type().await {
            Ok(file_type) if !file_type.is_dir() => continue,
            Err(error) => {
                errors.push(format!("inspect credential directory {}: {error}", directory.path().display()));
                continue;
            }
            Ok(_) => {}
        }
        if let Err(error) = cleanup_stale_github_app_token_files_in_directory(&directory.path()).await {
            errors.push(error);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

async fn cleanup_stale_github_app_token_files_in_directory(directory: &Path) -> Result<(), String> {
    let mut entries = tokio::fs::read_dir(directory)
        .await
        .map_err(|error| format!("list credential staging files in {}: {error}", directory.display()))?;
    let mut errors = Vec::new();
    while let Some(entry) = entries.next_entry().await.map_err(|error| format!("list credential staging files: {error}"))? {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let written_here = name.starts_with(atomic_write::TEMPORARY_PREFIX) && name.ends_with(".tmp");
        let staged = name
            .strip_prefix("token.tmp-")
            .or_else(|| name.rsplit_once(".flotilla-tmp-").map(|(_, suffix)| suffix))
            .is_some_and(|suffix| uuid::Uuid::parse_str(suffix).is_ok());
        if !written_here && !staged {
            continue;
        }
        match entry.file_type().await {
            Ok(file_type) if !file_type.is_file() => continue,
            Err(error) => {
                errors.push(format!("inspect staging file {}: {error}", entry.path().display()));
                continue;
            }
            Ok(_) => {}
        }
        let path = entry.path();
        if let Err(error) = tokio::fs::remove_file(&path).await {
            errors.push(format!("remove stale GitHub App token staging file {}: {error}", path.display()));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

async fn cleanup_stale_github_app_token_files_with_runner(runner: &dyn CommandRunner, base: &Path) -> Result<(), String> {
    runner
        .run(
            "sh",
            &[
                "-c",
                "failed=0; \
                for directory in \"$1\"/credentials/*; do \
                    [ -d \"$directory\" ] && [ ! -L \"$directory\" ] || continue; \
                    for file in \"$directory\"/token.tmp-* \"$directory\"/*.flotilla-tmp-*; do \
                        [ -f \"$file\" ] && [ ! -L \"$file\" ] || continue; \
                        case \"${file##*/}\" in \
                            token.tmp-????????-????-????-????-????????????|*.flotilla-tmp-????????-????-????-????-????????????) \
                                name=${file##*/}; \
                                suffix=${name#token.tmp-}; suffix=${suffix##*.flotilla-tmp-}; \
                                hex=$(printf '%s' \"$suffix\" | tr -d '-'); \
                                case \"$hex\" in \
                                    ????????????????????????????????) \
                                        case \"$hex\" in *[!0123456789abcdefABCDEF]*) continue;; esac; \
                                        rm -f -- \"$file\" || failed=1;; \
                                esac;; \
                        esac; \
                    done; \
                done; \
                exit \"$failed\"",
                "flotilla-github-app-token-cleanup",
                &base.to_string_lossy(),
            ],
            Path::new("/"),
            &ChannelLabel::Default,
        )
        .await
        .map(|_| ())
        .map_err(|error| format!("clean delivered GitHub App token staging files: {error}"))
}

/// `command -v` reports a missing binary only through its exit status, so the
/// failure is named here rather than taken from its empty stderr.
async fn locate_binary(runner: &dyn CommandRunner, binary: &str) -> Result<String, String> {
    let output = runner
        .run_output("sh", &["-c", &format!("command -v {binary}")], Path::new("/"), &ChannelLabel::Default)
        .await
        .map_err(|error| format!("locate {binary} binary: {error}"))?;
    let path = output.stdout.trim();
    if !output.success() || path.is_empty() {
        let stderr = output.stderr.trim();
        let detail = if stderr.is_empty() { String::new() } else { format!(": {stderr}") };
        return Err(format!("locate {binary} binary: `{binary}` is not on the environment's PATH{detail}"));
    }
    Ok(path.to_string())
}

async fn write_github_app_token_file(runner: &dyn CommandRunner, path: &Path, token: &str) -> Result<(), String> {
    runner.write_file_with_mode(path, token, 0o600).await.map_err(|error| format!("write token file: {error}"))
}

async fn replace_github_app_token_file(runner: &dyn CommandRunner, path: &Path, token: &str) -> Result<(), String> {
    write_github_app_token_file(runner, path, token).await
}

async fn write_executable(runner: &dyn CommandRunner, path: &Path, contents: &str, context: &str) -> Result<(), String> {
    runner.write_file_with_mode(path, contents, 0o700).await.map_err(|error| format!("write {context}: {error}"))
}

fn expand_path(env: &dyn EnvVars, path: &str) -> PathBuf {
    path.strip_prefix("~/")
        .and_then(|relative| env.get("HOME").map(|home| PathBuf::from(home).join(relative)))
        .unwrap_or_else(|| PathBuf::from(path))
}

async fn api_key_preflight(runner: &dyn CommandRunner, url: &str, headers: &[(&str, &str)]) -> Result<(), String> {
    let mut config = "silent\nshow-error\nfail\n".to_string();
    for (name, value) in headers {
        config.push_str(&format!("header = \"{}: {}\"\n", sanitize_curl_config(name), sanitize_curl_config(value)));
    }
    config.push_str(&format!("url = \"{}\"\n", sanitize_curl_config(url)));
    runner
        .run_with_input("curl", &["--config", "-"], Path::new("/"), &ChannelLabel::Default, Cow::Owned(config.into_bytes()))
        .await
        .map(|_| ())
        .map_err(|error| format!("authentication preflight failed: {error}"))
}

/// CredentialStore's sole registry-file lowering helper. A TempDir guard owns
/// every return path and cancellation; neither the handle nor preflight writes.
struct RegistryMaterial {
    registry: String,
    username: String,
    password: String,
}
impl RegistryAuthMaterial for RegistryMaterial {
    fn redact(&self, text: String) -> String {
        use base64::{engine::general_purpose::STANDARD, Engine};
        text.replace(&STANDARD.encode(format!("{}:{}", self.username, self.password)), "[redacted]").replace(&self.password, "[redacted]")
    }
    fn config(&self) -> Result<RegistryConfig, String> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let directory = tempfile::Builder::new().prefix("flotilla-registry-").tempdir().map_err(|e| e.to_string())?;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        let config =
            serde_json::json!({"auths": {&self.registry: {"auth": STANDARD.encode(format!("{}:{}", self.username, self.password))}}});
        let path = directory.path().join("config.json");
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).map_err(|e| e.to_string())?;
        file.write_all(&serde_json::to_vec(&config).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        Ok(RegistryConfig::new(directory.path().into(), directory))
    }
    fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        request.basic_auth(&self.username, Some(&self.password))
    }
    fn basic(&self) -> Result<(String, String), String> {
        Ok((self.username.clone(), self.password.clone()))
    }
}

async fn remove_registry_config(path: &Path) -> Result<(), std::io::Error> {
    match tokio::fs::remove_dir_all(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The claude CLI writes millisecond epochs; treat implausibly-large
/// second values as milliseconds so either unit decodes to the same instant.
/// Non-positive values are sentinels for absent metadata, not dates.
fn epoch_to_datetime(value: i64) -> Option<DateTime<Utc>> {
    const MILLISECOND_THRESHOLD: i64 = 100_000_000_000;
    if value <= 0 {
        return None;
    }
    if value >= MILLISECOND_THRESHOLD {
        DateTime::from_timestamp_millis(value)
    } else {
        DateTime::from_timestamp(value, 0)
    }
}

fn sanitize_curl_config(value: &str) -> String {
    value.replace(['\\', '"', '\r', '\n'], "")
}

fn registry_environment_dir(environment_ref: &str) -> String {
    format!("env-{}", hex::encode(environment_ref))
}

fn image_registry_matches(image: &str, registry: &str) -> bool {
    image == registry || image.strip_prefix(registry).is_some_and(|remainder| remainder.starts_with('/'))
}

fn bounded_adapter_error(name: &str, adapter: &str, detail: &str) -> String {
    const MAX_DETAIL: usize = 512;
    let mut detail = detail.trim().chars().take(MAX_DETAIL).collect::<String>();
    if detail.is_empty() {
        detail = "preflight failed".to_string();
    }
    format!("credential `{name}` adapter `{adapter}`: {detail}")
}

/// Build secret material. Its `Debug` never shows the value.
pub struct BuildSecretMaterial(String);

impl BuildSecretMaterial {
    pub fn expose(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl std::fmt::Debug for BuildSecretMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BuildSecretMaterial([redacted])")
    }
}

/// Why a build secret could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildSecretError {
    /// Unknown or ungranted: identical inputs would be refused again.
    Refused(String),
    /// The store or the credential's host-local source could not be read.
    Unavailable(String),
}

fn validate_scalar_material(name: &str, adapter: &str, material: &str) -> Result<(), String> {
    if material.contains(['\0', '\r', '\n']) {
        Err(bounded_adapter_error(name, adapter, "source produced invalid multiline scalar material"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Mutex as StdMutex,
        },
    };

    use async_trait::async_trait;
    use flotilla_discovery_api::EnvironmentAssertion;
    use flotilla_provider_runtime::CommandOutput;
    use flotilla_provider_runtime::ProcessCommandRunner;
    use flotilla_provisioning_testkit::EngineReads;
    use flotilla_replay_testkit::Masks;
    use flotilla_replay_testkit::ReplayHttpClient;
    use flotilla_replay_testkit::Session;
    use flotilla_resources::CredentialPlacementRequirements;
    use flotilla_resources::ForgeSpec;
    use flotilla_resources::InputMeta;
    use flotilla_resources::ProjectRepositorySpec;
    use flotilla_resources::ProjectSpec;
    use flotilla_resources::RepositorySpec;
    use flotilla_store_testkit::VirtualClock;

    use super::*;

    /// Writes an executable script that a test then execs, from a child process. Other tests in
    /// this binary fork on other threads; a child forked while this process held the file open for
    /// writing keeps that descriptor until it execs, and an exec of the script in that window fails
    /// with ETXTBSY. The writer has exited, closing its descriptor, when this returns.
    fn write_test_executable(path: &Path, contents: &str) {
        let mut writer = std::process::Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("spawn the executable writer");
        std::io::Write::write_all(&mut writer.stdin.take().expect("writer stdin"), contents.as_bytes()).expect("write executable");
        assert!(writer.wait().expect("executable writer").success(), "write {}", path.display());
    }

    /// The credential reads a daemon composes, over `engine`'s ports.
    pub(super) fn reads(engine: &EngineReads) -> CredentialReads {
        CredentialReads {
            credential_specs: engine.listed(),
            credential_grants: engine.listed(),
            hosts: engine.keyed(),
            projects: engine.keyed(),
            forges: engine.listed(),
            repositories: engine.listed(),
        }
    }

    /// The host's runner, keeping each executable it writes open for writing, as a child another
    /// thread forked during the write does until it execs.
    #[derive(Default)]
    struct HeldWriteRunner {
        held: StdMutex<Vec<std::fs::File>>,
    }

    #[async_trait]
    impl CommandRunner for HeldWriteRunner {
        async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
            ProcessCommandRunner.run(cmd, args, cwd, label).await
        }

        async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
            ProcessCommandRunner.run_output(cmd, args, cwd, label).await
        }

        async fn write_file_with_mode(&self, path: &Path, contents: &str, mode: u32) -> Result<(), String> {
            ProcessCommandRunner.write_file_with_mode(path, contents, mode).await?;
            if mode & 0o111 != 0 {
                let file = std::fs::OpenOptions::new().append(true).open(path).map_err(|error| error.to_string())?;
                self.held.lock().expect("held files lock").push(file);
            }
            Ok(())
        }

        async fn write_file(&self, path: &Path, contents: &str) -> Result<(), String> {
            ProcessCommandRunner.write_file(path, contents).await
        }

        async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
            ProcessCommandRunner.exists(cmd, args).await
        }
    }

    // Behaviour: a Git credential helper runs at its preflight while its write descriptor is still
    // held, as by a fork another thread made during the write. A helper exec'd by path would fail
    // with ETXTBSY; delivery runs it through sh. Its state path holds a space and a single quote,
    // which the helper value quotes.
    #[tokio::test]
    async fn delivered_git_helper_runs_while_its_write_descriptor_is_held() {
        let base = tempfile::tempdir().expect("tempdir");
        let engine = EngineReads::open("root-a");
        create_git_http_token_spec(&engine, "lab-forgejo", "forgejo.lab", "TEST_FORGEJO_TOKEN").await;
        let env = Arc::new(TestEnv(BTreeMap::from([("TEST_FORGEJO_TOKEN".to_string(), "forgejo-test-token".to_string())])));
        let runner = Arc::new(HeldWriteRunner::default());
        let store =
            CredentialStore::new(reads(&engine), "flotilla", env, EnvironmentBag::new(), runner.clone(), base.path().join("crew's state"));
        store.prepare("env-a", &BTreeSet::from(["lab-forgejo".to_string()]), runner.clone()).await.expect("the helper ran");
        assert_eq!(runner.held.lock().expect("held files lock").len(), 1, "the helper's descriptor was held");
    }

    #[derive(Default)]
    struct TestEnv(BTreeMap<String, String>);

    impl EnvVars for TestEnv {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
    }

    struct RotatingTokenEnv(StdMutex<VecDeque<String>>);

    impl EnvVars for RotatingTokenEnv {
        fn get(&self, key: &str) -> Option<String> {
            (key == "TEST_CLAUDE_TOKEN").then(|| self.0.lock().expect("rotating token lock").pop_front()).flatten()
        }
    }

    struct FakeGithubAppTokenMinter {
        tokens: StdMutex<VecDeque<Result<GithubAppToken, String>>>,
        requests: StdMutex<Vec<GithubAppMintRequest>>,
    }

    struct BlockingGithubAppTokenMinter {
        now: DateTime<Utc>,
        calls: AtomicUsize,
        refresh_started: tokio::sync::Notify,
        release_refresh: tokio::sync::Notify,
    }

    #[async_trait]
    impl GithubAppTokenMinter for BlockingGithubAppTokenMinter {
        async fn bot(&self, _: u64, _: &str) -> Result<CrewIdentity, String> {
            CrewIdentity::from_answer(br#"{"data":{"viewer":{"login":"example-crew[bot]","databaseId":7}}}"#)
        }

        async fn resolve_installation(&self, _request: &GithubAppInstallationRequest) -> Result<u64, GithubAppMintError> {
            Err(GithubAppMintError::Other("unexpected installation resolution".to_string()))
        }

        async fn mint(&self, _request: &GithubAppMintRequest) -> Result<GithubAppToken, GithubAppMintError> {
            match self.calls.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    Ok(GithubAppToken { permissions: None, value: "initial-token".to_string(), expires_at: self.now + Duration::hours(1) })
                }
                1 => {
                    self.refresh_started.notify_one();
                    self.release_refresh.notified().await;
                    Ok(GithubAppToken {
                        permissions: None,
                        value: "stale-refresh-token".to_string(),
                        expires_at: self.now + Duration::hours(2),
                    })
                }
                2 => Ok(GithubAppToken {
                    permissions: None,
                    value: "reprepared-token".to_string(),
                    expires_at: self.now + Duration::hours(2),
                }),
                call => Err(GithubAppMintError::Other(format!("unexpected mint call {call}"))),
            }
        }
    }

    #[async_trait]
    impl GithubAppTokenMinter for FakeGithubAppTokenMinter {
        async fn bot(&self, _: u64, _: &str) -> Result<CrewIdentity, String> {
            CrewIdentity::from_answer(br#"{"data":{"viewer":{"login":"example-crew[bot]","databaseId":7}}}"#)
        }

        async fn resolve_installation(&self, _request: &GithubAppInstallationRequest) -> Result<u64, GithubAppMintError> {
            Err(GithubAppMintError::Other("unexpected installation resolution".to_string()))
        }

        async fn mint(&self, request: &GithubAppMintRequest) -> Result<GithubAppToken, GithubAppMintError> {
            self.requests.lock().expect("GitHub App requests lock").push(request.clone());
            self.tokens
                .lock()
                .expect("GitHub App tokens lock")
                .pop_front()
                .unwrap_or_else(|| Err("no fake token available".to_string()))
                .map_err(GithubAppMintError::Other)
        }
    }

    // A temporary preparation-cache gap must not revoke the last delivered capability.
    #[tokio::test]
    async fn capability_observation_survives_preparation_gap() {
        use flotilla_capability_contract::SessionCapabilitySource;
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github".into()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::Gh,
                    source: CredentialSource::Env { name: "TEST_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: Default::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("declaration");
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(BTreeMap::from([("TEST_TOKEN".into(), "test-token".into())]))),
            EnvironmentBag::new(),
            runner.clone(),
            PathBuf::from("/state"),
        );
        let key = ("vessel".to_string(), "github".to_string());
        let refs = BTreeSet::from(["github".to_string()]);
        store.prepare_scoped("vessel", &refs, &BTreeMap::new(), runner).await.expect("delivery");
        let delivered = store.credentials("vessel", &refs).await.expect("delivered");
        assert_eq!(delivered.len(), 1);
        store.prepared.lock().await.remove(&key);
        assert_eq!(store.credentials("vessel", &refs).await.expect("refresh gap"), delivered);
        // Forgetting the backing invalidates the observation; it cannot become an empty card.
        store.forget_environment("vessel").await.expect("forget backing");
        assert!(store.credentials("vessel", &refs).await.is_err());
    }

    // Host registry credentials are intentionally absent from sessions, not an unknown delivery.
    #[tokio::test]
    async fn host_registry_reference_has_known_absent_session_delivery() {
        use flotilla_capability_contract::SessionCapabilitySource;
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("registry".into()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::DockerRegistry { registry: "registry.example".into(), username: "test".into() },
                    source: CredentialSource::Env { name: "ABSENT_REGISTRY_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: Default::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("registry declaration");
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            PathBuf::from("/state"),
        );
        let refs = BTreeSet::from(["registry".into()]);
        assert!(store.credentials("env", &refs).await.is_err());
        assert!(store.prepare_scoped("env", &refs, &BTreeMap::new(), runner).await.expect("classify host-only delivery").is_empty());
        assert!(store.credentials("env", &refs).await.expect("known host-only absence").is_empty());
        // Reconciliation also restores this classification after observation memory is forgotten.
        store.forget_environment("env").await.expect("forget");
        assert!(store.credentials("env", &refs).await.is_err());
        store
            .reconcile_work_delivery("env", &refs, &refs, &BTreeMap::new(), Arc::new(RecordingRunner::default()))
            .await
            .expect("reconcile host-only reference");
        assert!(store.credentials("env", &refs).await.expect("reconciled host-only absence").is_empty());
    }

    // Generated operations cover remints, daemon reconstruction gaps, reconciliation, source failures,
    // expiry, withdrawal, redelivery and in-flight refresh. Every step checks the delivered observation
    // through the real CredentialStore; card observation revisions are covered by the core observer's tests. The minter and
    // RecordingRunner replace GitHub/subprocess I/O; storage and the clock are real ports.
    //
    // The operations only read the declarations, so one store holds them for every case. Hegel times
    // a whole case as input generation, and opening a store waits for the disk: a store per case
    // failed its TooSlow check on a busy machine (#5073).
    #[test]
    fn generated_capability_interleavings_preserve_observations() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
        let (engine, repo) = runtime.block_on(async {
            let engine = EngineReads::open("root-a");
            engine
                .keyed::<CredentialSpec>()
                .create(
                    "flotilla",
                    &InputMeta::builder().name("github".into()).build(),
                    CredentialSpecSpec {
                        consumer: CredentialConsumer::GithubApp {
                            actor_login: None,
                            installation_id: Some(1),
                            installation_repository: None,
                            permissions: Some(BTreeMap::from([("contents".into(), "write".into()), ("workflows".into(), "write".into())])),
                        },
                        source: CredentialSource::GithubApp { app_id_path: "/host/id".into(), private_key_path: "/host/key".into() },
                        lifecycle: CredentialLifecycle::Refreshable,
                        placement: Default::default(),
                        authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                    },
                )
                .await
                .expect("declaration");
            let repo = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("repository spec");
            engine
                .keyed::<Repository>()
                .create("flotilla", &InputMeta::builder().name(repo.key().to_string()).build(), repo.clone())
                .await
                .expect("repository");
            (engine, repo)
        });
        hegel::Hegel::new(|tc| capability_interleaving_case(&tc, &engine, &repo)).run();
    }

    fn capability_interleaving_case(tc: &hegel::TestCase, engine: &EngineReads, repo: &RepositorySpec) {
        use hegel::generators as gs;
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(18));
        let operations = (0..count).map(|_| tc.draw(gs::integers::<usize>().min_value(0).max_value(8))).collect::<Vec<_>>();
        tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime").block_on(async {
            use flotilla_capability_contract::{credential_card, SessionCapabilitySource};
            struct Minter {
                clock: Arc<VirtualClock>,
                fail: std::sync::atomic::AtomicBool,
                pause: std::sync::atomic::AtomicBool,
                entered: tokio::sync::Notify,
                release: tokio::sync::Semaphore,
            }
            #[async_trait]
            impl GithubAppTokenMinter for Minter {
                async fn bot(&self, _: u64, _: &str) -> Result<CrewIdentity, String> {
                    CrewIdentity::from_answer(br#"{"data":{"viewer":{"login":"example-crew[bot]","databaseId":7}}}"#)
                }

                async fn resolve_installation(&self, _: &GithubAppInstallationRequest) -> Result<u64, GithubAppMintError> {
                    Ok(1)
                }
                async fn mint(&self, request: &GithubAppMintRequest) -> Result<GithubAppToken, GithubAppMintError> {
                    if self.pause.swap(false, Ordering::SeqCst) {
                        self.entered.notify_one();
                        self.release.acquire().await.expect("release mint").forget();
                    }
                    if self.fail.load(Ordering::SeqCst) {
                        return Err(GithubAppMintError::Other("injected outage".into()));
                    }
                    Ok(GithubAppToken {
                        value: uuid::Uuid::new_v4().to_string(),
                        expires_at: self.clock.now() + Duration::hours(1),
                        permissions: request.permissions.clone(),
                    })
                }
            }
            let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("time");
            let clock = Arc::new(VirtualClock::new(now));
            let minter = Arc::new(Minter {
                clock: clock.clone(),
                fail: std::sync::atomic::AtomicBool::new(false),
                pause: std::sync::atomic::AtomicBool::new(false),
                entered: tokio::sync::Notify::new(),
                release: tokio::sync::Semaphore::new(0),
            });
            let runner = Arc::new(RecordingRunner::default());
            let make_store = || {
                CredentialStore::new_with_github_app_minter(
                    reads(engine),
                    "flotilla",
                    Arc::new(TestEnv::default()),
                    EnvironmentBag::new(),
                    runner.clone(),
                    GithubAppMinting { clock: clock.clone(), minter: minter.clone() },
                    PathBuf::from("/state"),
                )
            };
            let mut store = make_store();
            let refs = BTreeSet::from(["github".to_string()]);
            let scopes = BTreeMap::from([("github".into(), BTreeSet::from([repo.key()]))]);
            store.prepare_scoped("env", &refs, &scopes, runner.clone()).await.expect("launch delivery");
            let initial = store.credentials("env", &refs).await.expect("initial observation");
            let mut expected = initial.clone();
            let mut expiry = clock.now() + Duration::hours(1);
            let mut withdrawn = false;
            assert!(credential_card(&initial).contains("You can push `.github/workflows`"));
            let mut unknown = false;
            // Pinned prefix reproduces the reported gap before generated exploration.
            for operation in [1, 3, 2, 3, 8, 5, 4, 7, 6, 7].into_iter().chain(operations) {
                match operation {
                    0 => {
                        if !withdrawn && !unknown {
                            clock.advance(Duration::minutes(31));
                            minter.fail.store(false, Ordering::SeqCst);
                            store.refresh_due_github_app_tokens().await;
                            expiry = clock.now() + Duration::hours(1);
                            expected = initial.clone();
                        }
                    }
                    1 => {
                        store = make_store();
                        unknown = true;
                    }
                    2 => {
                        minter.fail.store(false, Ordering::SeqCst);
                        let remints = unknown || withdrawn;
                        store.reconcile_work_delivery("env", &refs, &refs, &scopes, runner.clone()).await.expect("reconcile");
                        if remints {
                            expiry = clock.now() + Duration::hours(1);
                        }
                        unknown = false;
                        withdrawn = false;
                        expected = if clock.now() < expiry { initial.clone() } else { vec![] };
                    }
                    3 => {}
                    4 => {
                        minter.fail.store(true, Ordering::SeqCst);
                        store.refresh_due_github_app_tokens().await;
                        minter.fail.store(false, Ordering::SeqCst);
                    }
                    5 => {
                        clock.advance(Duration::hours(2));
                        expected.clear();
                    }
                    6 => {
                        store.reconcile_work_delivery("env", &refs, &BTreeSet::new(), &scopes, runner.clone()).await.expect("withdraw");
                        unknown = false;
                        withdrawn = true;
                        expected.clear();
                    }
                    7 => {
                        minter.fail.store(false, Ordering::SeqCst);
                        store.prepare_scoped("env", &refs, &scopes, runner.clone()).await.expect("redelivery");
                        unknown = false;
                        withdrawn = false;
                        expiry = clock.now() + Duration::hours(1);
                        expected = initial.clone();
                    }
                    8 => {
                        if !withdrawn && !unknown {
                            clock.advance(Duration::minutes(31));
                            if clock.now() >= expiry {
                                expected.clear();
                            }
                            minter.pause.store(true, Ordering::SeqCst);
                            let refresh = store.refresh_due_github_app_tokens();
                            tokio::pin!(refresh);
                            tokio::select! {
                                _ = minter.entered.notified() => {},
                                _ = &mut refresh => panic!("refresh must pause at the injected mint boundary"),
                            }
                            // Card refresh and reconciliation interleave with an in-flight token mint.
                            let during = store.credentials("env", &refs).await.expect("in-flight observation");
                            assert_eq!(during, expected);
                            store
                                .reconcile_work_delivery("env", &refs, &refs, &scopes, runner.clone())
                                .await
                                .expect("in-flight reconciliation");
                            minter.release.add_permits(1);
                            refresh.await;
                            expiry = clock.now() + Duration::hours(1);
                            expected = initial.clone();
                        }
                    }
                    _ => unreachable!(),
                }
                match store.credentials("env", &refs).await {
                    Ok(actual) => {
                        assert!(!unknown);
                        assert_eq!(actual, expected, "operation {operation}");
                    }
                    Err(_) => {
                        assert!(unknown);
                    }
                }
            }
        });
    }

    #[test]
    fn github_app_refresh_deadline_keeps_fifteen_minutes_of_lead() {
        let issued_at: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        assert_eq!(github_app_refresh_at(issued_at, issued_at + Duration::hours(1)), issued_at + Duration::minutes(30));
        assert_eq!(github_app_refresh_at(issued_at, issued_at + Duration::minutes(20)), issued_at + Duration::minutes(5));
    }

    #[tokio::test]
    async fn github_app_refreshes_at_half_life_after_a_stalled_tick() {
        let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        let clock = Arc::new(VirtualClock::new(now));
        let minter = Arc::new(FakeGithubAppTokenMinter {
            tokens: StdMutex::new(VecDeque::from([
                Ok(GithubAppToken { permissions: None, value: "replacement".to_string(), expires_at: now + Duration::hours(2) }),
                Ok(GithubAppToken { permissions: None, value: "late-replacement".to_string(), expires_at: now + Duration::hours(3) }),
            ])),
            requests: StdMutex::new(Vec::new()),
        });
        let runner = Arc::new(RecordingRunner::default());
        let engine = EngineReads::open("root-a");
        let store = CredentialStore::new_with_github_app_minter(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            GithubAppMinting { clock: clock.clone(), minter: minter.clone() },
            PathBuf::from("/state"),
        );
        store.github_app_deliveries.lock().await.insert(
            ("vessel".to_string(), "github-app".to_string()),
            GithubAppDelivery {
                effective_permissions: None,
                generation: uuid::Uuid::new_v4(),
                request: GithubAppMintRequest {
                    installation_id: 1,
                    signer: GithubAppSigner::LocalKey { app_id_path: "app-id".to_string(), private_key_path: "key".to_string() },
                    repositories: vec!["flotilla".to_string()],
                    permissions: None,
                },
                runner,
                token_file: PathBuf::from("/state/credentials/github-app/token"),
                issued_at: now,
                expires_at: now + Duration::hours(1),
                refresh_failures: 0,
                next_refresh_attempt_at: None,
                first_refresh_failure_at: None,
                last_refresh_error: None,
                installation_repository: None,
                scope: None,
                scope_dirty: false,
                issue_tracker: false,
            },
        );
        clock.advance(Duration::minutes(29));
        assert!(store.refresh_due_github_app_tokens().await.is_empty());
        assert!(minter.requests.lock().expect("requests lock").is_empty());
        clock.advance(Duration::minutes(11)); // The scheduler missed the exact half-life tick.
        assert!(store.refresh_due_github_app_tokens().await.is_empty());
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 1, "refresh before the five-minute expiry margin");
        clock.advance(Duration::minutes(76));
        let errors = store.refresh_due_github_app_tokens().await;
        assert_eq!(errors.len(), 1);
        assert!(errors[0].should_surface, "a successful but late refresh still needs attention");
        assert!(errors[0].message.contains("refresh started inside the expiry margin"));
        assert!(errors[0].message.contains("expires in 4 minutes"));
        clock.advance(Duration::minutes(60));
        let errors = store.refresh_due_github_app_tokens().await;
        assert_eq!(errors.len(), 1);
        assert!(errors[0].should_surface, "one failed refresh within the expiry margin needs attention immediately");
    }

    #[tokio::test]
    async fn github_app_refresh_failures_back_off_until_expiry_margin() {
        let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        let clock = Arc::new(VirtualClock::new(now));
        let minter = Arc::new(FakeGithubAppTokenMinter {
            tokens: StdMutex::new(VecDeque::from([
                Err("outage 1".to_string()),
                Err("outage 2".to_string()),
                Err("outage 3".to_string()),
                Err("outage 4".to_string()),
                Err("outage 5".to_string()),
                Err("outage 6".to_string()),
                Err("outage 7".to_string()),
                Ok(GithubAppToken { permissions: None, value: "recovered".to_string(), expires_at: now + Duration::hours(2) }),
                Err("new outage".to_string()),
                Ok(GithubAppToken { permissions: None, value: "recovered again".to_string(), expires_at: now + Duration::hours(3) }),
            ])),
            requests: StdMutex::new(Vec::new()),
        });
        let runner = Arc::new(RecordingRunner::default());
        let engine = EngineReads::open("root-a");
        let store = CredentialStore::new_with_github_app_minter(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            GithubAppMinting { clock: clock.clone(), minter: minter.clone() },
            PathBuf::from("/state"),
        );
        store.github_app_deliveries.lock().await.insert(
            ("vessel".to_string(), "github-app".to_string()),
            GithubAppDelivery {
                effective_permissions: None,
                generation: uuid::Uuid::new_v4(),
                request: GithubAppMintRequest {
                    installation_id: 1,
                    signer: GithubAppSigner::LocalKey { app_id_path: "app-id".to_string(), private_key_path: "key".to_string() },
                    repositories: vec!["flotilla".to_string()],
                    permissions: None,
                },
                runner,
                token_file: PathBuf::from("/state/credentials/github-app/token"),
                issued_at: now,
                expires_at: now + Duration::hours(1),
                refresh_failures: 0,
                next_refresh_attempt_at: None,
                first_refresh_failure_at: None,
                last_refresh_error: None,
                installation_repository: None,
                scope: None,
                scope_dirty: false,
                issue_tracker: false,
            },
        );

        clock.advance(Duration::minutes(30));
        assert_eq!(store.refresh_due_github_app_tokens().await.len(), 1);
        for (advance, expected_calls) in [
            (Duration::seconds(30), 2),
            (Duration::minutes(1), 3),
            (Duration::minutes(2), 4),
            (Duration::minutes(4), 5),
            (Duration::minutes(5), 6),
        ] {
            clock.advance(advance - Duration::seconds(1));
            assert!(store.refresh_due_github_app_tokens().await.is_empty(), "retry must wait for backoff");
            assert_eq!(minter.requests.lock().expect("requests lock").len(), expected_calls - 1);
            clock.advance(Duration::seconds(1));
            assert_eq!(store.refresh_due_github_app_tokens().await.len(), 1);
            assert_eq!(minter.requests.lock().expect("requests lock").len(), expected_calls);
        }
        clock.advance(Duration::minutes(4));
        assert!(store.refresh_due_github_app_tokens().await.is_empty(), "backoff remains capped at five minutes");
        clock.advance(Duration::minutes(8) + Duration::seconds(20));
        assert_eq!(store.refresh_due_github_app_tokens().await.len(), 1);
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 7);
        // Inside the expiry margin the backoff holds, clamped to expiry, rather than retrying at every pass.
        clock.advance(Duration::seconds(10));
        assert!(store.refresh_due_github_app_tokens().await.is_empty(), "the margin does not cut the backoff short");
        assert_eq!(store.next_github_app_refresh_at().await, Some(now + Duration::minutes(59) + Duration::seconds(50)));
        clock.advance(Duration::minutes(4) + Duration::seconds(50));
        let errors = store.refresh_due_github_app_tokens().await;
        assert_eq!(errors.len(), 1);
        assert!(errors[0].should_surface, "entry into expiry margin needs immediate attention");
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 8);

        clock.advance(Duration::minutes(30) + Duration::seconds(10));
        let errors = store.refresh_due_github_app_tokens().await;
        assert_eq!(errors.len(), 1);
        assert!(!errors[0].should_surface, "a new token starts a new failure sequence");
        clock.advance(Duration::seconds(29));
        assert!(store.refresh_due_github_app_tokens().await.is_empty());
        clock.advance(Duration::seconds(1));
        assert!(store.refresh_due_github_app_tokens().await.is_empty());
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 10, "backoff resets after a successful mint");
    }

    #[tokio::test]
    async fn an_expired_github_app_delivery_keeps_retrying_until_the_mint_succeeds() {
        let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        let clock = Arc::new(VirtualClock::new(now));
        let minter = Arc::new(FakeGithubAppTokenMinter {
            tokens: StdMutex::new(VecDeque::from([
                Err("outage 1".to_string()),
                Err("outage 2".to_string()),
                Ok(GithubAppToken { permissions: None, value: "recovered".to_string(), expires_at: now + Duration::hours(6) }),
            ])),
            requests: StdMutex::new(Vec::new()),
        });
        let runner = Arc::new(RecordingRunner::default());
        let engine = EngineReads::open("root-a");
        let store = CredentialStore::new_with_github_app_minter(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            GithubAppMinting { clock: clock.clone(), minter: minter.clone() },
            PathBuf::from("/state"),
        );
        store.github_app_deliveries.lock().await.insert(
            ("vessel".to_string(), "github-app".to_string()),
            GithubAppDelivery {
                effective_permissions: None,
                generation: uuid::Uuid::new_v4(),
                request: GithubAppMintRequest {
                    installation_id: 1,
                    signer: GithubAppSigner::LocalKey { app_id_path: "app-id".to_string(), private_key_path: "key".to_string() },
                    repositories: vec!["flotilla".to_string()],
                    permissions: None,
                },
                runner,
                token_file: PathBuf::from("/state/credentials/github-app/token"),
                issued_at: now,
                expires_at: now + Duration::hours(1),
                refresh_failures: 0,
                next_refresh_attempt_at: None,
                first_refresh_failure_at: None,
                last_refresh_error: None,
                installation_repository: None,
                scope: None,
                scope_dirty: false,
                issue_tracker: false,
            },
        );
        // A failure just before expiry backs off no further than expiry; the one at expiry retries
        // at the capped backoff.
        clock.advance(Duration::minutes(59) + Duration::seconds(50));
        assert_eq!(store.refresh_due_github_app_tokens().await.len(), 1);
        assert_eq!(store.next_github_app_refresh_at().await, Some(now + Duration::hours(1)));
        clock.advance(Duration::seconds(10));
        assert_eq!(store.refresh_due_github_app_tokens().await.len(), 1);
        assert_eq!(store.next_github_app_refresh_at().await, Some(now + Duration::hours(1) + Duration::minutes(1)));
        let failing = store.github_app_refresh_failures().await;
        assert_eq!(failing.len(), 1);
        assert!(failing[0].should_surface && failing[0].message.contains("expired"), "{failing:?}");
        assert_eq!(failing[0].first_failure_at, Some(now + Duration::minutes(59) + Duration::seconds(50)));
        // The mint recovers hours later, with no definition change.
        clock.advance(Duration::hours(3));
        let errors = store.refresh_due_github_app_tokens().await;
        assert!(errors.len() == 1 && errors[0].message.contains("refresh started inside the expiry margin"), "{errors:?}");
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 3);
        assert!(store.github_app_refresh_failures().await.is_empty());
        assert!(store.next_github_app_refresh_at().await.is_some());
    }

    // A re-mint names its environment whether it fails or not, so its cards read the delivery
    // again: the failure at expiry drops the credential from what the environment reports, and
    // from the card section rendered from it.
    #[tokio::test]
    async fn a_failed_re_mint_past_expiry_names_its_environment_and_drops_the_credential() {
        use flotilla_capability_contract::SessionCapabilitySource;
        let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        let clock = Arc::new(VirtualClock::new(now));
        let minter = Arc::new(FakeGithubAppTokenMinter {
            tokens: StdMutex::new(VecDeque::from([
                Ok(GithubAppToken { permissions: None, value: "refreshed".to_string(), expires_at: now + Duration::hours(1) }),
                Err("outage 1".to_string()),
                Err("outage 2".to_string()),
            ])),
            requests: StdMutex::new(Vec::new()),
        });
        let runner = Arc::new(RecordingRunner::default());
        let engine = EngineReads::open("root-a");
        let store = CredentialStore::new_with_github_app_minter(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            GithubAppMinting { clock: clock.clone(), minter: minter.clone() },
            PathBuf::from("/state"),
        );
        let key = ("vessel".to_string(), "github-app".to_string());
        store.github_app_deliveries.lock().await.insert(
            key.clone(),
            GithubAppDelivery {
                effective_permissions: None,
                generation: uuid::Uuid::new_v4(),
                request: GithubAppMintRequest {
                    installation_id: 1,
                    signer: GithubAppSigner::LocalKey { app_id_path: "app-id".to_string(), private_key_path: "key".to_string() },
                    repositories: vec!["flotilla".to_string()],
                    permissions: None,
                },
                runner,
                token_file: PathBuf::from("/state/credentials/github-app/token"),
                issued_at: now - Duration::hours(1),
                expires_at: now,
                refresh_failures: 0,
                next_refresh_attempt_at: None,
                first_refresh_failure_at: None,
                last_refresh_error: None,
                installation_repository: None,
                scope: None,
                scope_dirty: false,
                issue_tracker: false,
            },
        );
        store.record_delivered_capabilities(std::slice::from_ref(&key), &BTreeSet::new()).await;
        let references = BTreeSet::from(["github-app".to_string()]);
        let card =
            || async { flotilla_capability_contract::credential_card(&store.credentials("vessel", &references).await.expect("observed")) };
        let named = || async { store.refresh_github_app_tokens(&GithubAppRefreshWake::default()).await.environments };
        assert_eq!(named().await, BTreeSet::from(["vessel".to_string()]), "a re-mint that succeeds names its environment");
        assert!(card().await.contains("github-app"));
        // A failure before expiry names it too, and the credential is still delivered.
        clock.advance(Duration::minutes(59) + Duration::seconds(50));
        assert_eq!(named().await, BTreeSet::from(["vessel".to_string()]));
        assert!(card().await.contains("github-app"));
        // The failure at expiry names it; the card no longer lists the credential.
        clock.advance(Duration::seconds(10));
        assert_eq!(named().await, BTreeSet::from(["vessel".to_string()]));
        assert!(store.next_github_app_refresh_at().await.is_some(), "an expired delivery keeps retrying");
        assert!(store.credentials("vessel", &references).await.expect("observed").is_empty());
        assert!(!card().await.contains("github-app"), "{}", card().await);
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 3);
    }

    #[tokio::test]
    async fn github_app_mint_uses_resolved_permissions_for_each_crew() {
        let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        let minter = Arc::new(FakeGithubAppTokenMinter {
            tokens: StdMutex::new(VecDeque::from([
                Ok(GithubAppToken { permissions: None, value: "coder-token".to_string(), expires_at: now + Duration::hours(1) }),
                Ok(GithubAppToken { permissions: None, value: "reviewer-token".to_string(), expires_at: now + Duration::hours(1) }),
            ])),
            requests: StdMutex::new(Vec::new()),
        });
        let engine = EngineReads::open("root-a");
        let repository = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("repository");
        engine
            .keyed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(repository.key().to_string()).build(), repository.clone())
            .await
            .expect("create repository");
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new_with_github_app_minter(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner,
            GithubAppMinting { clock: Arc::new(VirtualClock::new(now)), minter: minter.clone() },
            PathBuf::from("/state"),
        );
        let spec = CredentialSpecSpec {
            consumer: CredentialConsumer::GithubApp {
                actor_login: None,
                installation_id: Some(9876),
                installation_repository: None,
                permissions: Some(BTreeMap::from([("contents".to_string(), "write".to_string())])),
            },
            source: CredentialSource::GithubApp { app_id_path: "/host/app-id".into(), private_key_path: "/host/key".into() },
            lifecycle: CredentialLifecycle::Refreshable,
            placement: CredentialPlacementRequirements::default(),
            authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
        };
        let scope = BTreeSet::from([repository.key()]);
        for permissions in [
            BTreeMap::from([("contents".to_string(), "write".to_string())]),
            BTreeMap::from([("contents".to_string(), "read".to_string())]),
        ] {
            store.resolve_for_adapter("github-app", &spec, Some(&scope), Some(&permissions)).await.expect("mint token");
        }
        let requests = minter.requests.lock().expect("requests lock");
        assert_eq!(requests[0].permissions.as_ref().expect("coder permissions")["contents"], "write");
        assert_eq!(requests[1].permissions.as_ref().expect("reviewer permissions")["contents"], "read");
    }

    #[tokio::test]
    async fn project_membership_remints_live_token_without_widening_fixed_scope() {
        use flotilla_capability_contract::credential_card;
        use flotilla_capability_contract::SessionCapabilitySource;
        let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        let clock = Arc::new(VirtualClock::new(now));
        let minter = Arc::new(FakeGithubAppTokenMinter {
            tokens: StdMutex::new(VecDeque::from([
                Ok(GithubAppToken { permissions: None, value: "project-initial".to_string(), expires_at: now + Duration::hours(1) }),
                Ok(GithubAppToken { permissions: None, value: "fixed-initial".to_string(), expires_at: now + Duration::hours(1) }),
                Ok(GithubAppToken {
                    permissions: Some(BTreeMap::from([("workflows".into(), "write".into()), ("contents".into(), "write".into())])),
                    value: "project-expanded".to_string(),
                    expires_at: now + Duration::hours(1),
                }),
                Ok(GithubAppToken { permissions: None, value: "different-role".to_string(), expires_at: now + Duration::hours(1) }),
            ])),
            requests: StdMutex::new(Vec::new()),
        });
        let engine = EngineReads::open("root-a");
        let first = RepositorySpec::remote("https://github.com/flotilla-org/first").expect("first repository");
        let second = RepositorySpec::remote("https://github.com/flotilla-org/second").expect("second repository");
        for spec in [&first, &second] {
            engine
                .keyed::<Repository>()
                .create("flotilla", &InputMeta::builder().name(spec.key().to_string()).build(), spec.clone())
                .await
                .expect("create repository");
        }
        let project = |repositories: Vec<RepositoryKey>| {
            ProjectSpec::builder()
                .display_name("Island".to_string())
                .default_workflow_ref("workflow".to_string())
                .repositories(repositories.into_iter().map(|repo| ProjectRepositorySpec::builder().repo(repo).build()).collect())
                .build()
        };
        let projects = engine.keyed::<Project>();
        projects
            .create("flotilla", &InputMeta::builder().name("island".to_string()).build(), project(vec![first.key()]))
            .await
            .expect("create project");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github-app".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GithubApp {
                        actor_login: None,
                        installation_id: Some(9876),
                        installation_repository: None,
                        permissions: None,
                    },
                    source: CredentialSource::GithubApp {
                        app_id_path: "/host-only/github-app.id".into(),
                        private_key_path: "/host-only/github-app.pem".into(),
                    },
                    lifecycle: CredentialLifecycle::Refreshable,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new_with_github_app_minter(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            GithubAppMinting { clock: clock.clone(), minter: minter.clone() },
            PathBuf::from("/state"),
        );
        let refs = BTreeSet::from(["github-app".to_string()]);
        let initial = BTreeMap::from([("github-app".to_string(), BTreeSet::from([first.key()]))]);
        store.prepare_scoped("project-env", &refs, &initial, runner.clone()).await.expect("prepare project credential");
        store.prepare_scoped("fixed-env", &refs, &initial, runner.clone()).await.expect("prepare fixed credential");
        assert!(!credential_card(&store.credentials("project-env", &refs).await.expect("launch capabilities"))
            .contains("You can push `.github/workflows`"));
        store
            .set_github_app_scopes(
                "project-env",
                &BTreeMap::from([(
                    "github-app".to_string(),
                    GithubAppScope {
                        fixed_repositories: BTreeSet::new(),
                        projects: BTreeSet::from(["island".to_string()]),
                        permissions: None,
                        issue_repositories: BTreeSet::new(),
                    },
                )]),
            )
            .await;
        store
            .set_github_app_scopes(
                "fixed-env",
                &BTreeMap::from([(
                    "github-app".to_string(),
                    GithubAppScope {
                        fixed_repositories: BTreeSet::from([first.key()]),
                        projects: BTreeSet::new(),
                        permissions: None,
                        issue_repositories: BTreeSet::new(),
                    },
                )]),
            )
            .await;
        projects.delete("flotilla", "island").await.expect("remove old project membership");
        projects
            .create("flotilla", &InputMeta::builder().name("island".to_string()).build(), project(vec![first.key(), second.key()]))
            .await
            .expect("expand project membership");

        assert!(store.refresh_due_github_app_tokens().await.is_empty());
        let observed = store.credentials("project-env", &refs).await.expect("live refreshed delivery");
        assert_eq!(observed[0].repositories, ["first", "second"]);
        assert!(credential_card(&observed).contains("You can push `.github/workflows`"));
        assert_eq!(store.credentials("fixed-env", &refs).await.expect("fixed delivery")[0].repositories, ["first"]);
        {
            let requests = minter.requests.lock().expect("requests lock");
            assert_eq!(requests.len(), 3, "membership change remints before expiry; explicit scope stays unchanged");
            assert_eq!(requests[2].repositories, ["first", "second"]);
        }
        {
            let token_writes = runner.writes.lock().expect("writes lock");
            assert!(token_writes.iter().any(|(_, contents)| contents.contains("project-expanded")));
        }
        let different_permissions =
            BTreeMap::from([("github-app".to_string(), BTreeMap::from([("contents".to_string(), "read".to_string())]))]);
        let error = store
            .prepare_scoped_with_permissions("project-env", &refs, &initial, &different_permissions, runner.clone())
            .await
            .expect_err("shared environment must not overwrite a different crew's token");
        assert!(error.contains("different minted permissions"), "{error}");
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 3, "conflicting crew must not mint a discarded token");
        assert!(!runner.writes.lock().expect("writes lock").iter().any(|(_, contents)| contents.contains("different-role")));
        // Shared environments cannot advertise credentials outside this session's
        // references. Failed remints preserve the previous effective card.
        assert!(store.credentials("project-env", &BTreeSet::new()).await.expect("ungranted credential").is_empty());
        let before_failure = store.credentials("project-env", &refs).await.expect("effective card");
        {
            let mut tokens = minter.tokens.lock().expect("tokens");
            tokens.clear();
            tokens.push_back(Err("mint unavailable".into()));
        }
        store
            .set_github_app_scopes(
                "project-env",
                &BTreeMap::from([(
                    "github-app".into(),
                    GithubAppScope {
                        fixed_repositories: BTreeSet::from([second.key()]),
                        projects: BTreeSet::new(),
                        permissions: None,
                        issue_repositories: BTreeSet::new(),
                    },
                )]),
            )
            .await;
        assert_eq!(store.refresh_due_github_app_tokens().await.len(), 1);
        assert_eq!(store.credentials("project-env", &refs).await.expect("failed refresh card"), before_failure);
        clock.advance(Duration::hours(2));
        assert!(store.credentials("project-env", &refs).await.expect("expired grant").is_empty());
    }

    type RecordedCall = (String, Vec<String>, Vec<u8>);

    #[derive(Default)]
    struct RecordingRunner {
        calls: StdMutex<Vec<RecordedCall>>,
        writes: StdMutex<Vec<(PathBuf, String)>>,
        protected_writes: StdMutex<Vec<(PathBuf, u32)>>,
        runtime_dir_checks: StdMutex<VecDeque<bool>>,
        // Pause the Docker login process boundary while its cache is unindexed.
        registry_login_gate: Option<Arc<(tokio::sync::Notify, tokio::sync::Semaphore)>>,
    }

    #[async_trait]
    impl CommandRunner for RecordingRunner {
        // This double represents the guarded Flotilla host runner, including its directory namespace.
        fn scratch_namespace(&self) -> &str {
            "flotilla"
        }

        async fn run(&self, cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            self.calls.lock().expect("calls lock").push((cmd.to_string(), args.iter().map(|arg| (*arg).to_string()).collect(), Vec::new()));
            if cmd == "sh" && args.contains(&"command -v gh") {
                Ok("/usr/bin/gh\n".to_string())
            } else if cmd == "sh" && args.contains(&"printf '%s' \"$PATH\"") {
                Ok("/usr/bin:/bin".to_string())
            } else {
                Ok(String::new())
            }
        }

        async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
            let stdout = self.run(cmd, args, cwd, label).await?;
            let success = if cmd == "sh" && args.contains(&"rigging-xdg-runtime-dir") {
                self.runtime_dir_checks.lock().expect("runtime dir checks lock").pop_front().unwrap_or(true)
            } else {
                true
            };
            Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(if success { 0 } else { 1 }) })
        }

        async fn run_with_input(
            &self,
            cmd: &str,
            args: &[&str],
            _cwd: &Path,
            _label: &ChannelLabel,
            input: Cow<'_, [u8]>,
        ) -> Result<String, String> {
            self.calls.lock().expect("calls lock").push((
                cmd.to_string(),
                args.iter().map(|arg| (*arg).to_string()).collect(),
                input.into_owned(),
            ));
            if cmd == "docker" && args.contains(&"login") {
                if let Some(gate) = &self.registry_login_gate {
                    gate.0.notify_one();
                    gate.1.acquire().await.expect("release registry login").forget();
                }
            }
            Ok(String::new())
        }

        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            true
        }

        async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
            self.writes.lock().expect("writes lock").push((path.to_path_buf(), content.to_string()));
            Ok(())
        }

        async fn write_file_with_mode(&self, path: &Path, content: &str, mode: u32) -> Result<(), String> {
            assert!(matches!(mode, 0o600 | 0o700));
            self.protected_writes.lock().expect("protected writes lock").push((path.to_path_buf(), mode));
            self.write_file(path, content).await
        }
    }

    struct MissingBinaryRunner;

    #[async_trait]
    impl CommandRunner for MissingBinaryRunner {
        async fn run(&self, _cmd: &str, _args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            Err(String::new())
        }

        async fn run_output(&self, _cmd: &str, _args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
            Ok(CommandOutput { stdout: String::new(), stderr: String::new(), exit_code: Some(1) })
        }

        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            false
        }
    }

    // `command -v` exits 1 with no output for a missing binary; the error names the binary.
    #[tokio::test]
    async fn missing_binary_error_names_the_binary() {
        let error = locate_binary(&MissingBinaryRunner, "gh").await.expect_err("gh is missing");
        assert_eq!(error, "locate gh binary: `gh` is not on the environment's PATH");
    }

    struct FailedTokenWriteRunner;

    struct PathCommandRunner {
        bin_dir: PathBuf,
    }

    #[async_trait]
    impl CommandRunner for PathCommandRunner {
        async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
            let output = self.run_output(cmd, args, cwd, label).await?;
            if output.success() {
                Ok(output.stdout)
            } else {
                Err(output.stderr)
            }
        }

        async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
            let output = tokio::process::Command::new(cmd)
                .args(args)
                .current_dir(cwd)
                .env("PATH", format!("{}:/usr/bin:/bin", self.bin_dir.display()))
                .output()
                .await
                .map_err(|error| error.to_string())?;
            Ok(CommandOutput {
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                exit_code: output.status.code(),
            })
        }

        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            false
        }
    }

    #[async_trait]
    impl CommandRunner for FailedTokenWriteRunner {
        async fn run(&self, cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            assert_eq!(cmd, "rm", "only cleanup may run after a failed write");
            assert_eq!(&args[..2], &["-f", "--"]);
            tokio::fs::remove_file(args[2]).await.map_err(|error| error.to_string())?;
            Ok(String::new())
        }

        async fn run_output(&self, _cmd: &str, _args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
            Err("unexpected command".to_string())
        }

        async fn run_with_input(
            &self,
            _cmd: &str,
            _args: &[&str],
            _cwd: &Path,
            _label: &ChannelLabel,
            _input: Cow<'_, [u8]>,
        ) -> Result<String, String> {
            Err("unexpected command".to_string())
        }

        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            false
        }

        async fn write_file_with_mode(&self, _path: &Path, _content: &str, mode: u32) -> Result<(), String> {
            assert_eq!(mode, 0o600);
            Err("simulated interrupted credential write".to_string())
        }
    }

    #[tokio::test]
    async fn failed_github_app_refresh_preserves_live_token_and_removes_partial_file() {
        let directory = tempfile::tempdir().expect("create credential directory");
        let token_file = directory.path().join("token");
        tokio::fs::write(&token_file, "still-valid-token").await.expect("stage old token");

        let error = replace_github_app_token_file(&FailedTokenWriteRunner, &token_file, "new-token")
            .await
            .expect_err("interrupted refresh must fail");

        assert!(error.contains("simulated interrupted credential write"));
        assert_eq!(tokio::fs::read_to_string(&token_file).await.expect("read old token"), "still-valid-token");
        assert_eq!(std::fs::read_dir(directory.path()).expect("list credential directory").count(), 1);
    }

    #[tokio::test]
    async fn startup_cleanup_removes_only_github_app_staging_files() {
        let state = tempfile::tempdir().expect("create state directory");
        let credential_dir = state.path().join("credentials/github-app");
        tokio::fs::create_dir_all(&credential_dir).await.expect("create credential directory");
        let abandoned = credential_dir.join(format!("token.tmp-{}", uuid::Uuid::new_v4()));
        let current_abandoned = credential_dir.join(format!("token.flotilla-tmp-{}", uuid::Uuid::new_v4()));
        let helper_abandoned = credential_dir.join(format!("git-credential-github-app.flotilla-tmp-{}", uuid::Uuid::new_v4()));
        let atomic_abandoned = credential_dir.join(format!("{}a1b2c3.tmp", atomic_write::TEMPORARY_PREFIX));
        let live = credential_dir.join("token");
        let unrelated = credential_dir.join("token.tmp-other");
        for path in [&abandoned, &current_abandoned, &helper_abandoned, &atomic_abandoned, &live, &unrelated] {
            tokio::fs::write(path, "secret material").await.expect("write credential file");
        }
        cleanup_stale_github_app_token_files_in(state.path()).await.expect("clean staging files");

        assert!(!abandoned.exists());
        assert!(!current_abandoned.exists());
        assert!(!helper_abandoned.exists());
        assert!(!atomic_abandoned.exists());
        assert!(unrelated.exists());
        assert!(live.exists());
    }

    #[tokio::test]
    async fn startup_cleanup_sweeps_both_bases_even_if_one_fails() {
        let state = tempfile::tempdir().expect("create state directory");
        let runtime = tempfile::tempdir().expect("create runtime directory");
        let runtime_base = runtime.path().join("flotilla");
        let state_credentials = state.path().join("credentials/github-app");
        let runtime_credentials = runtime_base.join("credentials/github-app");
        for directory in [&state_credentials, &runtime_credentials] {
            tokio::fs::create_dir_all(directory).await.expect("create credential directory");
        }
        let state_staging = state_credentials.join(format!("token.tmp-{}", uuid::Uuid::new_v4()));
        let runtime_staging = runtime_credentials.join(format!("token.tmp-{}", uuid::Uuid::new_v4()));
        for path in [&state_staging, &runtime_staging] {
            tokio::fs::write(path, "abandoned material").await.expect("write staging file");
        }
        let engine = EngineReads::open("root-a");
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(BTreeMap::from([("XDG_RUNTIME_DIR".to_string(), runtime.path().to_string_lossy().into_owned())]))),
            EnvironmentBag::new(),
            Arc::new(RecordingRunner::default()),
            state.path().to_path_buf(),
        );

        store.cleanup_stale_github_app_token_files().await.expect("sweep both credential bases");
        assert!(!state_staging.exists());
        assert!(!runtime_staging.exists());

        tokio::fs::remove_dir_all(state.path().join("credentials")).await.expect("remove state credentials directory");
        tokio::fs::write(state.path().join("credentials"), "block directory listing").await.expect("block state credentials directory");
        tokio::fs::write(&runtime_staging, "abandoned material").await.expect("write another staging file");
        store.cleanup_stale_github_app_token_files().await.expect_err("report state directory error");
        assert!(!runtime_staging.exists(), "a bad state base must not prevent sweeping the runtime base");
    }

    #[tokio::test]
    async fn delivered_environment_cleanup_removes_staging_file_without_touching_live_token() {
        let base = tempfile::tempdir().expect("create delivery base");
        let credential_dir = base.path().join("credentials/github-app");
        tokio::fs::create_dir_all(&credential_dir).await.expect("create credential directory");
        let abandoned = credential_dir.join(format!("token.tmp-{}", uuid::Uuid::new_v4()));
        let current_abandoned = credential_dir.join(format!("token.flotilla-tmp-{}", uuid::Uuid::new_v4()));
        let helper_abandoned = credential_dir.join(format!("gh.flotilla-tmp-{}", uuid::Uuid::new_v4()));
        let live = credential_dir.join("token");
        let malformed = credential_dir.join("token.tmp-zzzzzzzz-zzzz-zzzz-zzzz-zzzzzzzzzzzz");
        tokio::fs::write(&abandoned, "abandoned material").await.expect("write staging file");
        tokio::fs::write(&current_abandoned, "abandoned material").await.expect("write current staging file");
        tokio::fs::write(&helper_abandoned, "abandoned material").await.expect("write helper staging file");
        tokio::fs::write(&live, "live material").await.expect("write live token");
        tokio::fs::write(&malformed, "unrelated material").await.expect("write unrelated file");

        cleanup_stale_github_app_token_files_with_runner(&ProcessCommandRunner, base.path()).await.expect("clean delivered staging file");

        assert!(!abandoned.exists());
        assert!(!current_abandoned.exists());
        assert!(!helper_abandoned.exists());
        assert!(live.exists());
        assert!(malformed.exists());
    }

    #[tokio::test]
    async fn delivered_cleanup_continues_after_one_removal_fails() {
        let base = tempfile::tempdir().expect("create delivery base");
        let bin_dir = tempfile::tempdir().expect("create command directory");
        let fake_rm = bin_dir.path().join("rm");
        write_test_executable(&fake_rm, "#!/bin/sh\ncase \"$3\" in */blocked/*) exit 1;; esac\nexec /bin/rm \"$@\"\n");
        let blocked = base.path().join("credentials/blocked").join(format!("token.tmp-{}", uuid::Uuid::new_v4()));
        let healthy = base.path().join("credentials/healthy").join(format!("token.tmp-{}", uuid::Uuid::new_v4()));
        for path in [&blocked, &healthy] {
            tokio::fs::create_dir_all(path.parent().expect("credential directory")).await.expect("create credential directory");
            tokio::fs::write(path, "abandoned material").await.expect("write staging file");
        }

        cleanup_stale_github_app_token_files_with_runner(&PathCommandRunner { bin_dir: bin_dir.path().to_path_buf() }, base.path())
            .await
            .expect_err("report failed removal after sweeping other directories");

        assert!(blocked.exists());
        assert!(!healthy.exists());
    }

    #[test]
    fn adapter_errors_are_named_and_bounded() {
        let error = bounded_adapter_error("model-api", "codex", &"x".repeat(2_000));
        assert!(error.starts_with("credential `model-api` adapter `codex`: "));
        assert!(error.len() < 600);
    }

    #[test]
    fn registry_matching_does_not_confuse_prefixes() {
        assert!(image_registry_matches("forgejo.lab/org/image:tag", "forgejo.lab"));
        assert!(!image_registry_matches("forgejo.lab.evil/org/image:tag", "forgejo.lab"));
    }

    fn store_with_env(env: BTreeMap<String, String>) -> CredentialStore {
        let engine = EngineReads::open("root-a");
        CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(env)),
            EnvironmentBag::new(),
            Arc::new(RecordingRunner::default()),
            PathBuf::from("/tmp/flotilla-test-state"),
        )
    }

    // Session endpoint observations must not leak or overwrite one another in
    // shared environments. Relaunch replaces only that session's delivered facts.
    #[tokio::test]
    async fn capability_endpoints_isolate_sessions_in_shared_environments() {
        use flotilla_capability_contract::SessionCapabilitySource;
        let store = store_with_env(BTreeMap::new());
        let first = vec![("HTTPS_PROXY".into(), "https://first:secret@127.0.0.1:7001/private".into())];
        let second = vec![("DISPLAY".into(), ":2".into())];
        store.record_capability_endpoints("shared", "first", &first).await;
        let baseline = store.endpoints("shared", "first").await.unwrap();
        store.record_capability_endpoints("shared", "second", &second).await;
        assert_eq!(store.endpoints("shared", "first").await.unwrap(), baseline);
        assert_eq!(store.endpoints("shared", "second").await.unwrap(), BTreeMap::from([("GUI display".into(), ":2".into())]));
        assert!(store.endpoints("shared", "unknown").await.unwrap().is_empty());
        assert!(store.endpoints("other", "first").await.unwrap().is_empty());
        store.record_capability_endpoints("shared", "second", &[]).await;
        assert!(store.endpoints("shared", "second").await.unwrap().is_empty());
        assert_eq!(store.endpoints("shared", "first").await.unwrap(), baseline);
        store.forget_environment("shared").await.unwrap();
        assert!(store.endpoints("shared", "first").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn ambient_claude_expiry_probe_reports_timestamps_and_never_material() {
        let home = tempfile::tempdir().expect("home dir");
        let claude_dir = home.path().join(".claude");
        tokio::fs::create_dir_all(&claude_dir).await.expect("create claude dir");
        let expires_at_ms: i64 = 1_756_000_000_000;
        let refresh_expires_at_secs: i64 = 1_753_000_000;
        let credentials = format!(
            r#"{{"claudeAiOauth":{{"accessToken":"sk-ant-oat01-material","refreshToken":"sk-ant-ort01-material","expiresAt":{expires_at_ms},"refreshTokenExpiresAt":{refresh_expires_at_secs},"scopes":["user:inference"],"subscriptionType":"max"}}}}"#
        );
        tokio::fs::write(claude_dir.join(".credentials.json"), &credentials).await.expect("write credentials file");
        let store = store_with_env(BTreeMap::from([("HOME".to_string(), home.path().to_string_lossy().into_owned())]));

        let expiry = store.credential_expiry().await;

        let ambient = expiry.get(AMBIENT_CLAUDE_CREDENTIAL_SCOPE).expect("ambient claude entry");
        assert_eq!(ambient.expires_at, DateTime::from_timestamp_millis(expires_at_ms));
        assert_eq!(ambient.refresh_expires_at, DateTime::from_timestamp(refresh_expires_at_secs, 0));
        let encoded = serde_json::to_string(&expiry).expect("serialize expiry map");
        assert!(!encoded.contains("material") && !encoded.contains("sk-ant"), "material leaked into expiry metadata: {encoded}");
    }

    #[tokio::test]
    async fn ambient_claude_expiry_probe_prefers_the_configured_claude_dir() {
        let config_dir = tempfile::tempdir().expect("config dir");
        tokio::fs::write(config_dir.path().join(".credentials.json"), r#"{"claudeAiOauth":{"expiresAt":1756000000000}}"#)
            .await
            .expect("write credentials file");
        let store = store_with_env(BTreeMap::from([("CLAUDE_CONFIG_DIR".to_string(), config_dir.path().to_string_lossy().into_owned())]));

        let expiry = store.credential_expiry().await;

        let ambient = expiry.get(AMBIENT_CLAUDE_CREDENTIAL_SCOPE).expect("ambient claude entry");
        assert_eq!(ambient.expires_at, DateTime::from_timestamp_millis(1_756_000_000_000));
        assert_eq!(ambient.refresh_expires_at, None);
    }

    #[tokio::test]
    async fn ambient_claude_expiry_probe_is_silent_without_a_login_or_metadata() {
        let home = tempfile::tempdir().expect("home dir");
        let store = store_with_env(BTreeMap::from([("HOME".to_string(), home.path().to_string_lossy().into_owned())]));
        assert_eq!(store.credential_expiry().await, BTreeMap::new());

        let claude_dir = home.path().join(".claude");
        tokio::fs::create_dir_all(&claude_dir).await.expect("create claude dir");
        tokio::fs::write(claude_dir.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-material"}}"#)
            .await
            .expect("write credentials file");
        assert_eq!(store.credential_expiry().await, BTreeMap::new());

        tokio::fs::write(claude_dir.join(".credentials.json"), "not json").await.expect("write malformed file");
        assert_eq!(store.credential_expiry().await, BTreeMap::new());
    }

    #[tokio::test]
    async fn ambient_claude_expiry_probe_treats_non_positive_timestamps_as_absent() {
        let home = tempfile::tempdir().expect("home dir");
        let claude_dir = home.path().join(".claude");
        tokio::fs::create_dir_all(&claude_dir).await.expect("create claude dir");
        tokio::fs::write(claude_dir.join(".credentials.json"), r#"{"claudeAiOauth":{"expiresAt":0,"refreshTokenExpiresAt":-1}}"#)
            .await
            .expect("write credentials file");
        let store = store_with_env(BTreeMap::from([("HOME".to_string(), home.path().to_string_lossy().into_owned())]));

        assert_eq!(store.credential_expiry().await, BTreeMap::new());
    }

    #[tokio::test]
    async fn ambient_claude_expiry_probe_preserves_live_metadata_alongside_a_sentinel() {
        let home = tempfile::tempdir().expect("home dir");
        let claude_dir = home.path().join(".claude");
        tokio::fs::create_dir_all(&claude_dir).await.expect("create claude dir");
        let refresh_expires_at_ms: i64 = 1_756_000_000_000;
        let credentials = format!(r#"{{"claudeAiOauth":{{"expiresAt":0,"refreshTokenExpiresAt":{refresh_expires_at_ms}}}}}"#);
        tokio::fs::write(claude_dir.join(".credentials.json"), credentials).await.expect("write credentials file");
        let store = store_with_env(BTreeMap::from([("HOME".to_string(), home.path().to_string_lossy().into_owned())]));

        let expiry = store.credential_expiry().await;

        let ambient = expiry.get(AMBIENT_CLAUDE_CREDENTIAL_SCOPE).expect("ambient claude entry");
        assert_eq!(ambient.expires_at, None);
        assert_eq!(ambient.refresh_expires_at, DateTime::from_timestamp_millis(refresh_expires_at_ms));
    }

    #[tokio::test]
    async fn github_app_resolves_caches_and_invalidates_installation_ids_through_replayed_http() {
        let state = tempfile::tempdir().expect("create state directory");
        let app_id_path = state.path().join("github-app.id");
        let private_key_path = state.path().join("github-app.pem");
        tokio::fs::write(&app_id_path, "12345\n").await.expect("write App id");
        tokio::fs::write(&private_key_path, flotilla_credentials_testkit::GITHUB_APP_TEST_PRIVATE_KEY)
            .await
            .expect("write App private key");
        let engine = EngineReads::open("root-a");
        let repository_spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("GitHub repository spec");
        let repository_key = repository_spec.key();
        engine
            .keyed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(repository_spec.key().to_string()).build(), repository_spec.clone())
            .await
            .expect("create repository");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github-app".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GithubApp {
                        actor_login: Some("configured-crew[bot]".into()),
                        installation_id: None,
                        installation_repository: Some("flotilla-org/flotilla".into()),
                        permissions: None,
                    },
                    source: CredentialSource::GithubApp {
                        app_id_path: app_id_path.to_string_lossy().into_owned().into(),
                        private_key_path: private_key_path.to_string_lossy().into_owned().into(),
                    },
                    lifecycle: CredentialLifecycle::Refreshable,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        let fixture = r#"
interactions:
  - channel: http
    method: GET
    url: "https://api.github.com/repos/flotilla-org/flotilla/installation"
    status: 200
    response_body: '{"id":9876}'
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    request_body: '{"repositories":["flotilla"]}'
    status: 201
    response_body: '{"token":"one","expires_at":"2026-08-03T17:00:00Z"}'
  - channel: http
    method: POST
    url: "https://api.github.com/graphql"
    status: 200
    response_body: '{"data":{"viewer":{"login":"example-crew[bot]","databaseId":7}}}'
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    request_body: '{"repositories":["flotilla"]}'
    status: 404
    response_body: '{}'
  - channel: http
    method: GET
    url: "https://api.github.com/repos/flotilla-org/flotilla/installation"
    status: 200
    response_body: '{"id":9999}'
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9999/access_tokens"
    request_body: '{"repositories":["flotilla"]}'
    status: 201
    response_body: '{"token":"two","expires_at":"2026-08-03T18:00:00Z"}'
  - channel: http
    method: POST
    url: "https://api.github.com/graphql"
    status: 200
    response_body: '{"data":{"viewer":{"login":"example-crew[bot]","databaseId":7}}}'
"#;
        let session = Session::replaying_from_str(fixture, Masks::new());
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new_with_http(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            Arc::new(ReplayHttpClient::new(session.clone())),
            state.path().to_path_buf(),
        );
        let refs = BTreeSet::from(["github-app".to_string()]);
        let scopes = BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository_key]))]);
        let delivered = store.prepare_scoped("env-a", &refs, &scopes, runner.clone()).await.expect("first preparation");
        assert!(delivered.contains(&("PR_SHEPHERD_AS".to_string(), "configured-crew[bot]".to_string())));
        store.prepare_scoped("env-a", &refs, &scopes, runner).await.expect("second preparation after invalidation");
        session.assert_complete();
    }

    /// An engine holding the flotilla repository and one `flotilla-work` GitHub App credential.
    async fn flotilla_work_engine(permissions: Option<BTreeMap<String, String>>) -> (EngineReads, RepositoryKey) {
        let engine = EngineReads::open("root-a");
        let repository_spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("GitHub repository spec");
        let repository_key = repository_spec.key();
        engine
            .keyed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(repository_key.to_string()).build(), repository_spec)
            .await
            .expect("create repository");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github-app".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GithubApp {
                        actor_login: Some("configured-crew[bot]".into()),
                        installation_id: None,
                        installation_repository: Some("flotilla-org/flotilla".into()),
                        permissions,
                    },
                    source: CredentialSource::FlotillaWork,
                    lifecycle: CredentialLifecycle::Refreshable,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        (engine, repository_key)
    }

    fn flotilla_work_store(engine: &EngineReads, state: &Path, session: &Session, runner: Arc<RecordingRunner>) -> CredentialStore {
        CredentialStore::new_with_http(
            reads(engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner,
            Arc::new(ReplayHttpClient::new(session.clone())),
            state.to_path_buf(),
        )
    }

    // Behaviour (#4985): a `flotilla-work` source finds its installation and mints its tokens on
    // the relay of this host's `[relay]`, with the install's consumer token read on each request,
    // so a rotated token is used at once, and the repositories and permissions passed through.
    // No App key is read.
    #[tokio::test]
    async fn flotilla_work_source_mints_on_the_relay_with_the_current_consumer_token() {
        let state = tempfile::tempdir().expect("create state directory");
        let token_file = state.path().join("relay-consumer-token");
        tokio::fs::write(&token_file, "consumer-one\n").await.expect("write consumer token");
        let (engine, repository_key) = flotilla_work_engine(Some(BTreeMap::from([("contents".to_string(), "write".to_string())]))).await;
        let fixture = r#"
interactions:
  - channel: http
    method: GET
    url: "https://relay.example/i/lab/github/installation?repository=flotilla-org%2Fflotilla"
    request_headers:
      authorization: "Bearer consumer-one"
    status: 200
    response_body: '{"installation_id":9876,"account":"flotilla-org"}'
  - channel: http
    method: POST
    url: "https://relay.example/i/lab/github/tokens"
    request_headers:
      authorization: "Bearer consumer-one"
    request_body: '{"installation_id":9876,"repositories":["flotilla"],"permissions":{"contents":"write"}}'
    status: 200
    response_body: '{"token":"minted-one","expires_at":"2026-08-03T17:00:00Z","permissions":{"contents":"write"},"repositories":["flotilla"]}'
  - channel: http
    method: POST
    url: "https://api.github.com/graphql"
    request_headers:
      authorization: "Bearer minted-one"
    request_body: '{"query":"{viewer{login databaseId}}"}'
    status: 200
    response_body: '{"data":{"viewer":{"login":"flotilla-crew-rehearsal[bot]","databaseId":4987}}}'
  - channel: http
    method: POST
    url: "https://relay.example/i/lab/github/tokens"
    request_headers:
      authorization: "Bearer consumer-two"
    request_body: '{"installation_id":9876,"repositories":["flotilla"],"permissions":{"contents":"write"}}'
    status: 200
    response_body: '{"token":"minted-two","expires_at":"2026-08-03T18:00:00Z","repositories":["flotilla"]}'
"#;
        let session = Session::replaying_from_str(fixture, Masks::new());
        let runner = Arc::new(RecordingRunner::default());
        let store = flotilla_work_store(&engine, state.path(), &session, runner.clone());
        store.set_flotilla_work(RelayConfig {
            endpoint: "https://relay.example/".into(),
            install_id: "lab".into(),
            consumer_token_file: token_file.clone(),
        });
        assert!(store.held_credentials().await.expect("held").contains("github-app"));
        let refs = BTreeSet::from(["github-app".to_string()]);
        let scopes = BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository_key]))]);
        let delivered = store.prepare_scoped("env-a", &refs, &scopes, runner.clone()).await.expect("first preparation");
        assert!(delivered.contains(&("PR_SHEPHERD_AS".to_string(), "configured-crew[bot]".to_string())));
        // #5445: its commits are by the bot of the App that minted its token, asked for once.
        for role in ["AUTHOR", "COMMITTER"] {
            let email = "4987+flotilla-crew-rehearsal[bot]@users.noreply.github.com";
            assert!(delivered.contains(&(format!("GIT_{role}_NAME"), "flotilla-crew-rehearsal[bot]".to_string())));
            assert!(delivered.contains(&(format!("GIT_{role}_EMAIL"), email.to_string())));
        }
        let written = |token: &str| runner.writes.lock().expect("writes lock").iter().any(|(_, contents)| contents.trim() == token);
        assert!(written("minted-one"));
        tokio::fs::write(&token_file, "consumer-two\n").await.expect("rotate consumer token");
        store.prepare_scoped("env-a", &refs, &scopes, runner.clone()).await.expect("preparation after rotation");
        assert!(written("minted-two"));
        session.assert_complete();
    }

    // Behaviour (#4985): the relay's refusal reaches the operator naming what it refused.
    #[tokio::test]
    async fn flotilla_work_refusal_names_the_unbound_installation() {
        let state = tempfile::tempdir().expect("create state directory");
        let token_file = state.path().join("relay-consumer-token");
        tokio::fs::write(&token_file, "consumer-one").await.expect("write consumer token");
        let (engine, repository_key) = flotilla_work_engine(None).await;
        let fixture = r#"
interactions:
  - channel: http
    method: GET
    url: "https://relay.example/i/lab/github/installation?repository=flotilla-org%2Fflotilla"
    status: 200
    response_body: '{"installation_id":9876,"account":"flotilla-org"}'
  - channel: http
    method: POST
    url: "https://relay.example/i/lab/github/tokens"
    request_body: '{"installation_id":9876,"repositories":["flotilla"]}'
    status: 403
    response_body: 'installation 9876 is not bound to install lab'
"#;
        let session = Session::replaying_from_str(fixture, Masks::new());
        let runner = Arc::new(RecordingRunner::default());
        let store = flotilla_work_store(&engine, state.path(), &session, runner.clone());
        store.set_flotilla_work(RelayConfig {
            endpoint: "https://relay.example".into(),
            install_id: "lab".into(),
            consumer_token_file: token_file,
        });
        let refs = BTreeSet::from(["github-app".to_string()]);
        let scopes = BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository_key]))]);
        let error = store.prepare_scoped("env-a", &refs, &scopes, runner).await.expect_err("refused");
        assert!(error.contains("installation 9876 is not bound to install lab"), "{error}");
        assert!(error.contains("HTTP 403"), "{error}");
        session.assert_complete();
    }

    // Behaviour (#4985): without `[relay]`, or with an empty consumer token file, the source is not
    // held on this host, and delivery says which setting is missing; nothing is requested.
    #[tokio::test]
    async fn flotilla_work_source_needs_this_hosts_relay_and_a_consumer_token() {
        let state = tempfile::tempdir().expect("create state directory");
        let (engine, repository_key) = flotilla_work_engine(None).await;
        let session = Session::replaying_from_str("interactions: []", Masks::new());
        let runner = Arc::new(RecordingRunner::default());
        let unconfigured = flotilla_work_store(&engine, state.path(), &session, runner.clone());
        assert!(!unconfigured.held_credentials().await.expect("held").contains("github-app"));
        let refs = BTreeSet::from(["github-app".to_string()]);
        let scopes = BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository_key]))]);
        let error = unconfigured.prepare_scoped("env-a", &refs, &scopes, runner.clone()).await.expect_err("no relay");
        assert!(error.contains("`[relay]`"), "{error}");

        let token_file = state.path().join("relay-consumer-token");
        tokio::fs::write(&token_file, "").await.expect("write empty consumer token");
        let empty = flotilla_work_store(&engine, state.path(), &session, runner);
        empty.set_flotilla_work(RelayConfig {
            endpoint: "https://relay.example".into(),
            install_id: "lab".into(),
            consumer_token_file: token_file,
        });
        // The fixture holds no interaction: any request would fail the replay.
        assert!(!empty.held_credentials().await.expect("held").contains("github-app"));
    }

    #[tokio::test]
    async fn github_app_installation_resolution_error_names_the_declared_repository() {
        let state = tempfile::tempdir().expect("create state directory");
        let app_id_path = state.path().join("github-app.id");
        let private_key_path = state.path().join("github-app.pem");
        tokio::fs::write(&app_id_path, "12345\n").await.expect("write App id");
        tokio::fs::write(&private_key_path, flotilla_credentials_testkit::GITHUB_APP_TEST_PRIVATE_KEY)
            .await
            .expect("write App private key");
        let session = Session::replaying_from_str(
            r#"interactions:
  - channel: http
    method: GET
    url: "https://api.github.com/repos/example/missing/installation"
    status: 404
    response_body: '{}'
"#,
            Masks::new(),
        );
        let minter = RealGithubAppTokenMinter {
            env: Arc::new(TestEnv::default()),
            http: Arc::new(ReplayHttpClient::new(session.clone())),
            clock: Arc::new(VirtualClock::new("2026-08-03T16:00:00Z".parse().expect("time"))),
            bots: Default::default(),
        };
        let error = minter
            .resolve_installation(&GithubAppInstallationRequest {
                repository: "example/missing".to_string(),
                signer: GithubAppSigner::LocalKey {
                    app_id_path: app_id_path.to_string_lossy().into_owned(),
                    private_key_path: private_key_path.to_string_lossy().into_owned(),
                },
            })
            .await
            .expect_err("missing installation must fail");
        assert!(error.to_string().contains("example/missing"), "error must name the repository: {error}");
        session.assert_complete();
    }

    #[tokio::test]
    async fn github_app_host_direct_and_contained_delivery_match_and_no_grant_stays_empty() {
        let state = tempfile::tempdir().expect("create state directory");
        let app_id_path = state.path().join("github-app.id");
        let private_key_path = state.path().join("github-app.pem");
        tokio::fs::write(&app_id_path, "12345\n").await.expect("write App id");
        tokio::fs::write(&private_key_path, flotilla_credentials_testkit::GITHUB_APP_TEST_PRIVATE_KEY)
            .await
            .expect("write App private key");

        let engine = EngineReads::open("root-a");
        let repository_spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("GitHub repository spec");
        let repository_key = repository_spec.key();
        engine
            .keyed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(repository_spec.key().to_string()).build(), repository_spec.clone())
            .await
            .expect("create repository");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github-app".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GithubApp {
                        actor_login: None,
                        installation_id: Some(9876),
                        installation_repository: None,
                        permissions: None,
                    },
                    source: CredentialSource::GithubApp {
                        app_id_path: app_id_path.to_string_lossy().into_owned().into(),
                        private_key_path: private_key_path.to_string_lossy().into_owned().into(),
                    },
                    lifecycle: CredentialLifecycle::Refreshable,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");

        let fixture = r#"
interactions:
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    request_headers:
      accept: "application/vnd.github+json"
      x-github-api-version: "2022-11-28"
    request_body: '{"repositories":["flotilla"]}'
    status: 201
    response_body: '{"token":"installation-token-one","expires_at":"2026-08-03T17:00:00Z"}'
  - channel: http
    method: POST
    url: "https://api.github.com/graphql"
    request_headers:
      authorization: "Bearer installation-token-one"
    request_body: '{"query":"{viewer{login databaseId}}"}'
    status: 200
    response_body: '{"data":{"viewer":{"login":"flotilla-crew-rehearsal[bot]","databaseId":4987}}}'
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    request_headers:
      accept: "application/vnd.github+json"
      x-github-api-version: "2022-11-28"
    request_body: '{"repositories":["flotilla"]}'
    status: 201
    response_body: '{"token":"installation-token-two","expires_at":"2026-08-03T18:00:00Z"}'
"#;
        let session = Session::replaying_from_str(fixture, Masks::new());
        let http = Arc::new(ReplayHttpClient::new(session.clone()));
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new_with_http(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            http,
            state.path().to_path_buf(),
        );
        let refs = BTreeSet::from(["github-app".to_string()]);
        let scopes = BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository_key]))]);
        let first = store.prepare_scoped("host-direct-kiwi", &refs, &scopes, runner.clone()).await.expect("host-direct preparation");
        let second = store.prepare_scoped("contained-crew", &refs, &scopes, runner.clone()).await.expect("contained preparation");
        let no_grant = store
            .prepare_scoped("host-direct-without-grant", &BTreeSet::new(), &BTreeMap::new(), runner.clone())
            .await
            .expect("ungranted crew preparation");

        let first = first.into_iter().collect::<BTreeMap<_, _>>();
        let second = second.into_iter().collect::<BTreeMap<_, _>>();
        assert!(!first.contains_key("GH_TOKEN") && !second.contains_key("GH_TOKEN"));
        assert_eq!(first, second, "both placements must use the same credential adapter output");
        assert!(no_grant.is_empty(), "an ungranted host-direct crew must receive no credential environment");
        assert!(first["GITHUB_TOKEN_FILE"].ends_with("/credentials/github-app/token"));
        assert!(first["PATH"].contains("/credentials/github-app:"), "gh wrapper directory must be on PATH");
        assert!(first["GIT_CONFIG_GLOBAL"].ends_with("/credentials/gitconfig"));
        assert_eq!(first["GIT_TERMINAL_PROMPT"], "0");
        let writes = runner.writes.lock().expect("writes lock");
        assert!(writes.iter().any(|(_, contents)| contents.contains("installation-token-one")));
        assert!(writes.iter().any(|(_, contents)| contents.contains("installation-token-two")));
        assert!(writes
            .iter()
            .any(|(path, contents)| path.ends_with("credentials/github-app/gh") && contents.contains("GITHUB_TOKEN_FILE")));
        assert!(writes
            .iter()
            .any(|(path, contents)| path.ends_with("credentials/github-app/git-credential-github-app")
                && contents.contains("GITHUB_TOKEN_FILE")));
        assert!(writes
            .iter()
            .any(|(path, contents)| path.ends_with("credentials/gitconfig") && contents.contains("name = flotilla-crew-rehearsal[bot]")));
        drop(writes);
        let calls = runner.calls.lock().expect("calls lock");
        assert_eq!(
            calls
                .iter()
                .filter(|(command, args, _)| {
                    command == "sh" && args.iter().any(|arg| arg.contains("api installation/repositories --silent"))
                })
                .count(),
            2,
        );
        session.assert_complete();
    }

    #[tokio::test]
    async fn skill_source_credential_is_one_shot_and_narrowed_to_its_repository() {
        let state = tempfile::tempdir().expect("create state directory");
        let app_id_path = state.path().join("github-app.id");
        let private_key_path = state.path().join("github-app.pem");
        tokio::fs::write(&app_id_path, "12345\n").await.expect("write App id");
        tokio::fs::write(&private_key_path, flotilla_credentials_testkit::GITHUB_APP_TEST_PRIVATE_KEY)
            .await
            .expect("write App private key");
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github-skills-fork".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GithubApp {
                        actor_login: None,
                        installation_id: Some(9876),
                        installation_repository: None,
                        permissions: Some(BTreeMap::from([("contents".to_string(), "read".to_string())])),
                    },
                    source: CredentialSource::GithubApp {
                        app_id_path: app_id_path.to_string_lossy().into_owned().into(),
                        private_key_path: private_key_path.to_string_lossy().into_owned().into(),
                    },
                    lifecycle: CredentialLifecycle::Refreshable,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create skill credential declaration");
        let fixture = r#"
interactions:
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    request_body: '{"repositories":["mattpocock-skills"],"permissions":{"contents":"read"}}'
    status: 201
    response_body: '{"token":"skill-token","expires_at":"2026-08-03T17:00:00Z"}'
"#;
        let session = Session::replaying_from_str(fixture, Masks::new());
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new_with_http(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            Arc::new(ReplayHttpClient::new(session.clone())),
            state.path().to_path_buf(),
        );

        let token = store
            .mint_skill_source_token("github-skills-fork", "https://github.com/flotilla-org/mattpocock-skills.git")
            .await
            .expect("mint narrowed skill-source credential");

        assert_eq!(token, "skill-token");
        assert!(runner.writes.lock().expect("writes lock").is_empty(), "a skill-source token never reaches a vessel");
        assert!(store.github_app_deliveries.lock().await.is_empty(), "one-shot skill tokens must not enter refresh registrations");
        session.assert_complete();
    }

    #[tokio::test]
    async fn github_app_sends_configured_permissions_and_surfaces_downscope_refusal_detail() {
        let state = tempfile::tempdir().expect("create state directory");
        let app_id_path = state.path().join("github-app.id");
        let private_key_path = state.path().join("github-app.pem");
        tokio::fs::write(&app_id_path, "12345\n").await.expect("write App id");
        tokio::fs::write(&private_key_path, flotilla_credentials_testkit::GITHUB_APP_TEST_PRIVATE_KEY)
            .await
            .expect("write App private key");

        let fixture = r#"
interactions:
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    request_headers:
      accept: "application/vnd.github+json"
      x-github-api-version: "2022-11-28"
    request_body: '{"repositories":["flotilla"],"permissions":{"contents":"write"}}'
    status: 422
    response_body: '{"message":"The permissions requested are not granted to this installation."}'
"#;
        let session = Session::replaying_from_str(fixture, Masks::new());
        let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        let minter = RealGithubAppTokenMinter {
            env: Arc::new(TestEnv::default()),
            http: Arc::new(ReplayHttpClient::new(session.clone())),
            clock: Arc::new(VirtualClock::new(now)),
            bots: Default::default(),
        };
        let result = minter
            .mint(&GithubAppMintRequest {
                installation_id: 9876,
                signer: GithubAppSigner::LocalKey {
                    app_id_path: app_id_path.to_string_lossy().into_owned(),
                    private_key_path: private_key_path.to_string_lossy().into_owned(),
                },
                repositories: vec!["flotilla".to_string()],
                permissions: Some(BTreeMap::from([("contents".to_string(), "write".to_string())])),
            })
            .await;
        let Err(error) = result else {
            panic!("unsupported downscope must fail");
        };

        let error = error.to_string();
        assert!(error.contains("HTTP 422 Unprocessable Entity"), "unexpected mint error: {error}");
        assert!(error.contains("permissions requested are not granted"), "GitHub response detail missing: {error}");
        session.assert_complete();
    }

    #[tokio::test]
    async fn github_app_fixed_installation_id_preserves_404_response_detail() {
        let state = tempfile::tempdir().expect("create state directory");
        let app_id_path = state.path().join("github-app.id");
        let private_key_path = state.path().join("github-app.pem");
        tokio::fs::write(&app_id_path, "12345\n").await.expect("write App id");
        tokio::fs::write(&private_key_path, flotilla_credentials_testkit::GITHUB_APP_TEST_PRIVATE_KEY)
            .await
            .expect("write App private key");
        let fixture = r#"
interactions:
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    request_body: '{"repositories":["flotilla"]}'
    status: 404
    response_body: '{"message":"installation was removed"}'
"#;
        let session = Session::replaying_from_str(fixture, Masks::new());
        let minter = RealGithubAppTokenMinter {
            env: Arc::new(TestEnv::default()),
            http: Arc::new(ReplayHttpClient::new(session.clone())),
            clock: Arc::new(VirtualClock::new("2026-08-03T16:00:00Z".parse().expect("time"))),
            bots: Default::default(),
        };
        let result = minter
            .mint(&GithubAppMintRequest {
                installation_id: 9876,
                signer: GithubAppSigner::LocalKey {
                    app_id_path: app_id_path.to_string_lossy().into_owned(),
                    private_key_path: private_key_path.to_string_lossy().into_owned(),
                },
                repositories: vec!["flotilla".to_string()],
                permissions: None,
            })
            .await;
        let Err(error) = result else {
            panic!("removed fixed installation must fail");
        };
        let error = error.to_string();

        assert!(error.contains("HTTP 404 Not Found"), "unexpected mint error: {error}");
        assert!(error.contains("installation was removed"), "GitHub response detail missing: {error}");
        session.assert_complete();
    }

    #[tokio::test]
    async fn github_app_delivery_uses_replicated_scope_rebuilds_after_store_restart_and_rotates() {
        let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        let clock = Arc::new(VirtualClock::new(now));
        let minter = Arc::new(FakeGithubAppTokenMinter {
            tokens: StdMutex::new(VecDeque::from([
                Ok(GithubAppToken { permissions: None, value: "installation-token-one".to_string(), expires_at: now + Duration::hours(1) }),
                Err("temporary adoption outage one".to_string()),
                Err("temporary adoption outage two".to_string()),
                Err("persistent adoption outage".to_string()),
                Ok(GithubAppToken { permissions: None, value: "installation-token-two".to_string(), expires_at: now + Duration::hours(2) }),
                Err("temporary outage one".to_string()),
                Err("temporary outage two".to_string()),
                Err("persistent outage".to_string()),
                Ok(GithubAppToken {
                    permissions: None,
                    value: "installation-token-three".to_string(),
                    expires_at: now + Duration::hours(3),
                }),
                Ok(GithubAppToken {
                    permissions: None,
                    value: "installation-token-four".to_string(),
                    expires_at: now + Duration::hours(4),
                }),
            ])),
            requests: StdMutex::new(Vec::new()),
        });
        let engine = EngineReads::open("minting-root");
        let repository_spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("GitHub repository spec");
        let repository_key = repository_spec.key();
        let repository_root = engine.other_home("repository-root");
        repository_root.repository(&repository_key.to_string(), &repository_spec).await;
        engine.receive(&repository_root);
        assert!(engine.listed::<Repository>().local("flotilla").await.expect("list local repositories").is_empty());
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github-app".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GithubApp {
                        actor_login: None,
                        installation_id: Some(9876),
                        installation_repository: None,
                        permissions: None,
                    },
                    source: CredentialSource::GithubApp {
                        app_id_path: "/host-only/github-app.id".into(),
                        private_key_path: "/host-only/github-app.pem".into(),
                    },
                    lifecycle: CredentialLifecycle::Refreshable,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new_with_github_app_minter(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            GithubAppMinting { clock: clock.clone(), minter: minter.clone() },
            PathBuf::from("/state"),
        );
        let refs = BTreeSet::from(["github-app".to_string()]);
        let scopes = BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository_key]))]);

        assert_eq!(
            store.refresh_failure_message(
                "github-app",
                now + Duration::seconds(45),
                "credential `github-app` adapter `github-app`: invalid scalar",
            ),
            "credential `github-app` adapter `github-app`: invalid scalar; expires in 1 minute"
        );
        let environment = store
            .prepare_scoped("standing-vessel", &refs, &scopes, runner.clone())
            .await
            .expect("prepare standing vessel")
            .into_iter()
            .collect::<BTreeMap<_, _>>();

        assert!(!environment.contains_key("GH_TOKEN"), "the installation token must not be baked into the vessel environment");
        let token_file = environment.get("GITHUB_TOKEN_FILE").expect("token file environment variable");
        assert!(token_file.ends_with("/credentials/github-app/token"));
        assert_eq!(environment.get("PATH"), Some(&"/state/credentials/github-app:/usr/bin:/bin".to_string()));
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 1);

        drop(store);
        let store = CredentialStore::new_with_github_app_minter(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            GithubAppMinting { clock: clock.clone(), minter: minter.clone() },
            PathBuf::from("/state"),
        );
        for expected_surface in [false, false, true] {
            let error =
                store.adopt_github_app_deliveries("standing-vessel", &refs, &scopes, runner.clone()).await.expect_err("adoption outage");
            assert_eq!(error.should_surface, expected_surface);
        }
        store.adopt_github_app_deliveries("standing-vessel", &refs, &scopes, runner.clone()).await.expect("re-adopt standing vessel");
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 5, "startup adoption retries and rebuilds the registration");

        clock.advance(Duration::minutes(60));
        let first_failure = store.refresh_due_github_app_tokens().await;
        assert_eq!(first_failure.len(), 1);
        assert!(!first_failure[0].should_surface, "one transient failure must remain retryable");
        clock.advance(Duration::seconds(30));
        let second_failure = store.refresh_due_github_app_tokens().await;
        assert!(!second_failure[0].should_surface, "two transient failures must remain retryable");
        clock.advance(Duration::minutes(1));
        let third_failure = store.refresh_due_github_app_tokens().await;
        assert!(third_failure[0].should_surface, "a repeated unrefreshable delivery must become visible");
        clock.advance(Duration::minutes(2));
        assert!(store.refresh_due_github_app_tokens().await.is_empty());
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 9, "recovered material keeps retrying and eventually rotates");
        let token_writes = runner
            .writes
            .lock()
            .expect("writes lock")
            .iter()
            .filter(|(path, _)| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("token")))
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(token_writes.len(), 3);
        assert!(token_writes[0].1.contains("installation-token-one"));
        assert!(token_writes[1].1.contains("installation-token-two"));
        assert!(token_writes[2].1.contains("installation-token-three"));
        assert_eq!(token_writes[0].0, token_writes[2].0, "runner atomically replaces the token at its stable path");
        assert!(runner
            .protected_writes
            .lock()
            .expect("protected writes lock")
            .iter()
            .any(|(path, mode)| { path == &token_writes[2].0 && *mode == 0o600 }));
        {
            let writes = runner.writes.lock().expect("writes lock");
            let gh_wrapper = writes.iter().find(|(path, _)| path.file_name().is_some_and(|name| name == "gh")).expect("gh wrapper");
            // Which token it hands `gh` is `the_gh_wrapper_uses_the_issues_token_only_for_its_trackers`'s.
            assert!(gh_wrapper.1.contains("$GITHUB_TOKEN_FILE"));
            let git_helper =
                writes.iter().find(|(path, _)| path.ends_with("git-credential-github-app")).expect("GitHub App Git credential helper");
            assert!(git_helper.1.contains("cat \"$GITHUB_TOKEN_FILE\""));
        }
        {
            let calls = runner.calls.lock().expect("calls lock");
            assert!(calls.iter().any(|(command, args, _)| {
                command == "sh"
                    && args.iter().any(|arg| arg.contains("GITHUB_TOKEN_FILE=\"$1\" /bin/sh \"$2\" api installation/repositories"))
            }));
            assert!(calls
                .iter()
                .any(|(command, args, _)| { command == "sh" && args.iter().any(|arg| arg.contains("git credential fill")) }));
        }

        store
            .reconcile_work_delivery("standing-vessel", &refs, &BTreeSet::new(), &scopes, runner.clone())
            .await
            .expect("settled work revokes the installation delivery");
        assert!(store.github_app_deliveries.lock().await.is_empty());
        store
            .adopt_github_app_deliveries("standing-vessel", &refs, &scopes, runner.clone())
            .await
            .expect("reactivated work mints a fresh installation token");
        assert_eq!(minter.requests.lock().expect("requests lock").len(), 10);

        let missing = EngineReads::open("missing-root");
        let missing_store = CredentialStore::new_with_github_app_minter(
            reads(&missing),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            GithubAppMinting { clock, minter },
            PathBuf::from("/state"),
        );
        for expected_surface in [false, false, true] {
            let error = missing_store
                .adopt_github_app_deliveries("missing-github-app", &refs, &scopes, runner.clone())
                .await
                .expect_err("missing scoped GitHub App declaration must remain visible");
            assert_eq!(error.should_surface, expected_surface);
        }
    }

    #[tokio::test]
    async fn stale_in_flight_refresh_cannot_overwrite_a_reprepared_delivery() {
        let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        let clock = Arc::new(VirtualClock::new(now));
        let minter = Arc::new(BlockingGithubAppTokenMinter {
            now,
            calls: AtomicUsize::new(0),
            refresh_started: tokio::sync::Notify::new(),
            release_refresh: tokio::sync::Notify::new(),
        });
        let engine = EngineReads::open("root-a");
        let repository_spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("GitHub repository spec");
        let repository_key = repository_spec.key();
        engine
            .keyed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(repository_spec.key().to_string()).build(), repository_spec.clone())
            .await
            .expect("create repository");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github-app".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GithubApp {
                        actor_login: None,
                        installation_id: Some(9876),
                        installation_repository: None,
                        permissions: None,
                    },
                    source: CredentialSource::GithubApp {
                        app_id_path: "/host-only/github-app.id".into(),
                        private_key_path: "/host-only/github-app.pem".into(),
                    },
                    lifecycle: CredentialLifecycle::Refreshable,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        let runner = Arc::new(RecordingRunner::default());
        let store = Arc::new(CredentialStore::new_with_github_app_minter(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            GithubAppMinting { clock: clock.clone(), minter: minter.clone() },
            PathBuf::from("/state"),
        ));
        let refs = BTreeSet::from(["github-app".to_string()]);
        let scopes = BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository_key]))]);
        store.prepare_scoped("standing-vessel", &refs, &scopes, runner.clone()).await.expect("initial preparation");
        clock.advance(Duration::minutes(55));

        let refresh_store = Arc::clone(&store);
        let refresh = tokio::spawn(async move { refresh_store.refresh_due_github_app_tokens().await });
        minter.refresh_started.notified().await;
        store.prepare_scoped("standing-vessel", &refs, &scopes, runner.clone()).await.expect("replacement preparation");
        minter.release_refresh.notify_one();
        assert!(refresh.await.expect("refresh task").is_empty());

        let token_writes =
            runner.writes.lock().expect("writes lock").iter().filter(|(path, _)| path.ends_with("token")).cloned().collect::<Vec<_>>();
        assert_eq!(token_writes.iter().map(|(_, token)| token.as_str()).collect::<Vec<_>>(), ["initial-token", "reprepared-token"]);
    }

    #[tokio::test(start_paused = true)]
    async fn slow_github_app_preflight_does_not_delay_an_independent_environment() {
        struct PausedPreflightRunner {
            inner: RecordingRunner,
            first_preflight: AtomicUsize,
            started: tokio::sync::Notify,
            release: tokio::sync::Notify,
        }

        #[async_trait]
        impl CommandRunner for PausedPreflightRunner {
            async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
                if args.iter().any(|arg| arg.contains("api installation/repositories"))
                    && self.first_preflight.fetch_add(1, Ordering::SeqCst) == 0
                {
                    self.started.notify_one();
                    self.release.notified().await;
                }
                self.inner.run(cmd, args, cwd, label).await
            }

            async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
                self.inner.run_output(cmd, args, cwd, label).await
            }

            async fn run_with_input(
                &self,
                cmd: &str,
                args: &[&str],
                cwd: &Path,
                label: &ChannelLabel,
                input: Cow<'_, [u8]>,
            ) -> Result<String, String> {
                self.inner.run_with_input(cmd, args, cwd, label, input).await
            }

            async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
                self.inner.exists(cmd, args).await
            }

            async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
                self.inner.write_file(path, content).await
            }

            async fn write_file_with_mode(&self, path: &Path, content: &str, mode: u32) -> Result<(), String> {
                self.inner.write_file_with_mode(path, content, mode).await
            }
        }

        let now: DateTime<Utc> = "2026-08-03T16:00:00Z".parse().expect("test timestamp");
        let engine = EngineReads::open("root-a");
        let repository_spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("repository spec");
        let repository_key = repository_spec.key();
        engine
            .keyed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(repository_spec.key().to_string()).build(), repository_spec.clone())
            .await
            .expect("repository");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github-app".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GithubApp {
                        actor_login: None,
                        installation_id: Some(9876),
                        installation_repository: None,
                        permissions: None,
                    },
                    source: CredentialSource::GithubApp { app_id_path: "/host/app.id".into(), private_key_path: "/host/app.pem".into() },
                    lifecycle: CredentialLifecycle::Refreshable,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("credential");
        let minter = Arc::new(FakeGithubAppTokenMinter {
            tokens: StdMutex::new(VecDeque::from([
                Ok(GithubAppToken { permissions: None, value: "first-token".to_string(), expires_at: now + Duration::hours(1) }),
                Ok(GithubAppToken { permissions: None, value: "second-token".to_string(), expires_at: now + Duration::hours(1) }),
            ])),
            requests: StdMutex::new(Vec::new()),
        });
        let runner = Arc::new(PausedPreflightRunner {
            inner: RecordingRunner::default(),
            first_preflight: AtomicUsize::new(0),
            started: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        });
        let store = Arc::new(CredentialStore::new_with_github_app_minter(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner.clone(),
            GithubAppMinting { clock: Arc::new(VirtualClock::new(now)), minter },
            PathBuf::from("/state"),
        ));
        let refs = BTreeSet::from(["github-app".to_string()]);
        let scopes = BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository_key]))]);
        let first_store = Arc::clone(&store);
        let first_runner = Arc::clone(&runner);
        let first_refs = refs.clone();
        let first_scopes = scopes.clone();
        let first = tokio::spawn(async move { first_store.prepare_scoped("env-a", &first_refs, &first_scopes, first_runner).await });
        runner.started.notified().await;
        let second =
            tokio::time::timeout(std::time::Duration::from_secs(1), store.prepare_scoped("env-b", &refs, &scopes, runner.clone())).await;
        runner.release.notify_one();
        first.await.expect("first task").expect("first delivery");
        second.expect("independent delivery must finish during another preflight").expect("second delivery");
    }

    #[tokio::test]
    async fn github_app_repository_scope_rejections_fail_before_minting() {
        let engine = EngineReads::open("root-a");
        let non_github_spec = RepositorySpec::remote("https://gitlab.example/flotilla-org/flotilla").expect("non-GitHub repository spec");
        let non_github_key = non_github_spec.key();
        engine
            .keyed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(non_github_spec.key().to_string()).build(), non_github_spec.clone())
            .await
            .expect("create non-GitHub repository");
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            runner,
            PathBuf::from("/tmp/flotilla-test-state"),
        );
        let spec = CredentialSpecSpec {
            consumer: CredentialConsumer::GithubApp {
                actor_login: None,
                installation_id: Some(9876),
                installation_repository: None,
                permissions: None,
            },
            source: CredentialSource::GithubApp {
                app_id_path: "/not-read/github-app.id".into(),
                private_key_path: "/not-read/github-app.pem".into(),
            },
            lifecycle: CredentialLifecycle::Refreshable,
            placement: CredentialPlacementRequirements::default(),
            authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
        };

        for scope in [None, Some(&BTreeSet::new())] {
            let error = store.resolve_for_adapter("github-app", &spec, scope, None).await.expect_err("empty scopes must fail");
            assert!(error.contains("empty repository scope"), "unexpected error: {error}");
        }
        let missing_key = RepositoryKey("missing-repository".to_string());
        let error = store.github_repository_names(&BTreeSet::from([missing_key])).await.expect_err("missing repository must fail");
        assert!(error.contains("missing repository"), "unexpected error: {error}");
        let error =
            store.github_repository_names(&BTreeSet::from([non_github_key])).await.expect_err("scope without GitHub repository must fail");
        assert!(error.contains("empty GitHub repository scope"), "unexpected error: {error}");
        let oversized_scope = (0..501).map(|index| RepositoryKey(format!("repository-{index}"))).collect();
        let error = store.github_repository_names(&oversized_scope).await.expect_err("oversized repository scope must fail");
        assert!(error.contains("missing repository"), "unexpected error: {error}");
        let mut static_spec = spec;
        static_spec.lifecycle = CredentialLifecycle::Static;
        let non_empty_scope = BTreeSet::from([RepositoryKey("not-resolved".to_string())]);
        let error = store
            .resolve_for_adapter("github-app", &static_spec, Some(&non_empty_scope), None)
            .await
            .expect_err("non-refreshable GitHub App credentials must fail");
        assert!(error.contains("must use the refreshable lifecycle"), "unexpected error: {error}");
    }

    #[tokio::test]
    async fn mixed_forge_scope_selects_only_github_repositories_for_app() {
        let engine = EngineReads::open("root-a");
        let github = ForgeSpec::builder()
            .forge_id("github".to_string())
            .kind(ForgeKind::Github)
            .hosts(BTreeSet::from(["github.com".to_string()]))
            .https_url("https://github.com".to_string())
            .git_ssh_host("github.com".to_string())
            .build();
        let forgejo = ForgeSpec::builder()
            .forge_id("lab".to_string())
            .kind(ForgeKind::Forgejo)
            .hosts(BTreeSet::from(["lab-alias".to_string(), "forgejo.lab".to_string()]))
            .https_url("https://forgejo.lab".to_string())
            .git_ssh_host("lab-alias".to_string())
            .build();
        for forge in [&github, &forgejo] {
            engine
                .keyed::<Forge>()
                .create("flotilla", &InputMeta::builder().name(forge.forge_id.clone()).build(), forge.clone())
                .await
                .expect("create Forge");
        }
        let github_repo = RepositorySpec::remote("https://github.com/rjwittams/ghostty")
            .expect("GitHub repository")
            .on_forge(&github)
            .expect("resolve GitHub Forge");
        let forgejo_repo = RepositorySpec::remote("https://forgejo.lab/ghostty-ops/work")
            .expect("Forgejo repository")
            .on_forge(&forgejo)
            .expect("resolve Forgejo Forge");
        for repository in [&github_repo, &forgejo_repo] {
            engine
                .keyed::<Repository>()
                .create("flotilla", &InputMeta::builder().name(repository.key().to_string()).build(), repository.clone())
                .await
                .expect("create repository");
        }
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            Arc::new(RecordingRunner::default()),
            PathBuf::from("/tmp/flotilla-test-state"),
        );
        let scope = BTreeSet::from([github_repo.key(), forgejo_repo.key()]);
        assert_eq!(store.github_repository_names(&scope).await.expect("partition mixed scope"), ["ghostty"]);
    }

    #[tokio::test]
    async fn codex_material_is_transformed_by_stdin_login_and_never_passed_through_as_env() {
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("model-api".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::Codex,
                    source: CredentialSource::Env { name: "TEST_OPENAI_KEY".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        let secret = "test-secret-never-in-argv";
        let env = Arc::new(TestEnv(BTreeMap::from([("TEST_OPENAI_KEY".to_string(), secret.to_string())])));
        let runner = Arc::new(RecordingRunner::default());
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("codex", "/usr/bin/codex"));
        let store = CredentialStore::new(reads(&engine), "flotilla", env, bag, runner.clone(), PathBuf::from("/tmp/flotilla-test-state"));
        let credential_refs = BTreeSet::from(["model-api".to_string()]);

        assert_eq!(store.vessel_config_fragments(&credential_refs, &BTreeMap::new()).await.expect("Codex fragment").len(), 1);
        assert!(store
            .vessel_config_fragments(&credential_refs, &BTreeMap::from([("CODEX_HOME".to_string(), "/image/codex".to_string())]),)
            .await
            .expect("explicit Codex home")
            .is_empty());

        let delivered = store.prepare("env-a", &credential_refs, runner.clone()).await.expect("prepare codex credential");

        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].0, "CODEX_HOME");
        assert_eq!(delivered[0].1, "/tmp/flotilla-test-state/agent-homes/model-api/codex");
        assert!(!delivered.iter().any(|(name, value)| name == "OPENAI_API_KEY" || value == secret));
        let calls = runner.calls.lock().expect("calls lock");
        assert!(calls.iter().any(|(cmd, args, input)| {
            cmd == "sh" && args.iter().any(|arg| arg == "CODEX_HOME=\"$1\" codex login --with-api-key") && input == secret.as_bytes()
        }));
        assert!(calls.iter().any(|(cmd, args, _)| cmd == "sh" && args.iter().any(|arg| arg.contains("codex login status"))));
        assert!(calls.iter().flat_map(|(_, args, _)| args).all(|arg| !arg.starts_with("/run/flotilla")));
        assert!(calls.iter().flat_map(|(_, args, _)| args).all(|arg| !arg.contains(secret)));
    }

    // Host runners use the platform's tar. Import must work on GNU/BSD tar,
    // preserve newer destination files on the first import, and link live auth.
    #[tokio::test]
    async fn harness_home_import_preserves_existing_sessions() {
        use flotilla_provider_runtime::ProcessCommandRunner;
        struct HostTarRunner {
            tar: String,
            commands: Option<PathBuf>,
        }
        // Substitute only the executable at the host process boundary, running
        // the actual migration against native tar and an optional BSD tar binary.
        #[async_trait]
        impl CommandRunner for HostTarRunner {
            async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
                let path = self
                    .commands
                    .as_ref()
                    .map(|path| format!("PATH={}:$PATH; export PATH;\n", shell_quote(path.to_str().unwrap())))
                    .unwrap_or_default();
                let script = format!("{path}tar() {{ command {} \"$@\"; }}\n{}", shell_quote(&self.tar), args[1]);
                let mut args = args.to_vec();
                args[1] = &script;
                ProcessCommandRunner.run_output(cmd, &args, cwd, label).await
            }
            async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
                let output = self.run_output(cmd, args, cwd, label).await?;
                if output.success() {
                    Ok(output.stdout)
                } else {
                    Err(output.stderr)
                }
            }
            async fn exists(&self, _: &str, _: &[&str]) -> bool {
                false
            }
        }
        // macOS exercises BSD tar natively. Linux can also exercise a real
        // libarchive binary without mutating the process-wide PATH.
        for binary in std::iter::once("tar".to_string()).chain(std::env::var("FLOTILLA_TEST_BSDTAR")) {
            let runner = HostTarRunner { tar: binary, commands: None };
            let directory = tempfile::tempdir().unwrap();
            let paths = CredentialDeliveryPaths::new(directory.path().join("config ' quoted"));
            for harness in ["codex", "claude"] {
                let source = paths.credential_dir("login").join(harness);
                let home = paths.harness_home("login", harness);
                std::fs::create_dir_all(source.join("crews/coder/sessions")).unwrap();
                std::fs::write(source.join("crews/coder/sessions/legacy"), "old session").unwrap();
                std::os::unix::fs::symlink("legacy", source.join("crews/coder/sessions/link")).unwrap();
                std::os::unix::fs::symlink("absent", source.join("crews/coder/sessions/dangling")).unwrap();
                for name in HARNESS_AUTH_FILES {
                    std::fs::write(source.join(name), "live credential").unwrap();
                    std::fs::write(source.join("crews/coder").join(name), "old crew credential").unwrap();
                }
                if harness == "claude" {
                    std::fs::create_dir_all(home.join("crews/coder/sessions")).unwrap();
                    std::fs::write(home.join("crews/coder/sessions/legacy"), "new session").unwrap();
                }
                let selected = prepare_harness_home(&paths, "login", harness, &runner).await.unwrap();
                assert_eq!(Path::new(&selected), home);
                assert!(home.join(".flotilla-home-imported").is_file());
                assert_eq!(std::fs::read_link(home.join("crews/coder/sessions/link")).unwrap(), Path::new("legacy"));
                assert_eq!(std::fs::read_link(home.join("crews/coder/sessions/dangling")).unwrap(), Path::new("absent"));
                assert_eq!(
                    std::fs::read_to_string(home.join("crews/coder/sessions/legacy")).unwrap(),
                    if harness == "claude" { "new session" } else { "old session" }
                );
                for name in HARNESS_AUTH_FILES {
                    assert!(home.join(name).is_symlink(), "login must remain linked to private delivery");
                    assert!(!home.join("crews/coder").join(name).exists(), "legacy crew auth must not be copied");
                    std::fs::write(source.join(name), "rotated credential").unwrap();
                    assert_eq!(std::fs::read_to_string(home.join(name)).unwrap(), "rotated credential");
                }
            }
            // A genuine publication failure must not be mistaken for a skip.
            // Inject only the failing link executable, leaving migration real.
            let commands = directory.path().join("commands");
            std::fs::create_dir(&commands).unwrap();
            let link = commands.join("ln");
            write_test_executable(&link, "#!/bin/sh\nprintf 'injected import link failure\\n' >&2\nexit 73\n");
            let source = paths.credential_dir("broken").join("codex");
            std::fs::create_dir_all(&source).unwrap();
            std::fs::write(source.join("session"), "recoverable state").unwrap();
            std::fs::write(source.join("auth.json"), "private credential").unwrap();
            let runner = HostTarRunner { tar: runner.tar, commands: Some(commands) };
            let failure = prepare_harness_home(&paths, "broken", "codex", &runner).await.unwrap_err();
            assert!(failure.contains("injected import link failure"));
            let home = paths.harness_home("broken", "codex");
            assert!(!home.join(".flotilla-home-imported").exists());
            assert!(!home.join("auth.json").exists());
        }
    }

    #[tokio::test]
    async fn held_credentials_are_about_host_local_material_not_vessel_binaries() {
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("model-api".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::Codex,
                    source: CredentialSource::Env { name: "TEST_OPENAI_KEY".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        let env = Arc::new(TestEnv(BTreeMap::from([("TEST_OPENAI_KEY".to_string(), "host-secret".to_string())])));
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            env,
            EnvironmentBag::new(),
            Arc::new(RecordingRunner::default()),
            PathBuf::from("/tmp/flotilla-test-state"),
        );

        assert_eq!(store.held_credentials().await.expect("resolve held credentials"), BTreeSet::from(["model-api".to_string()]));
    }

    #[tokio::test]
    async fn forgetting_an_environment_evicts_material_and_preflight_state() {
        let engine = EngineReads::open("root-a");
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            Arc::new(RecordingRunner::default()),
            PathBuf::from("/tmp/flotilla-test-state"),
        );
        store
            .prepared
            .lock()
            .await
            .extend([("env-a".to_string(), "model-api".to_string()), ("env-b".to_string(), "model-api".to_string())]);
        store.materials.lock().await.extend([
            (("env-a".to_string(), "model-api".to_string()), "secret-a".to_string()),
            (("env-b".to_string(), "model-api".to_string()), "secret-b".to_string()),
        ]);
        for environment_ref in ["env-a", "env-b"] {
            store.git_config_fragments.lock().await.insert(
                environment_ref.to_string(),
                BTreeMap::from([(
                    "github".to_string(),
                    vec![git_credential_fragment("github", "gh", "https://github.com", "!gh auth git-credential")],
                )]),
            );
        }

        store.forget_environment("env-a").await.expect("forget environment");

        assert_eq!(store.prepared.lock().await.clone(), BTreeSet::from([("env-b".to_string(), "model-api".to_string())]));
        assert_eq!(
            store.materials.lock().await.clone(),
            BTreeMap::from([(("env-b".to_string(), "model-api".to_string()), "secret-b".to_string())])
        );
        assert_eq!(store.git_config_fragments.lock().await.keys().cloned().collect::<Vec<_>>(), vec!["env-b".to_string()]);
    }

    #[tokio::test]
    async fn work_delivery_reconciles_running_complete_and_reactivated_turns() {
        let state = tempfile::tempdir().expect("state directory");
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github-work".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GitHttpToken { host: "github.com".into(), username: "bot".into() },
                    source: CredentialSource::Env { name: "TEST_CLAUDE_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Issued,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create issued credential");
        let runner = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(RotatingTokenEnv(StdMutex::new(VecDeque::from(["first-token".to_string(), "second-token".to_string()])))),
            EnvironmentBag::new(),
            runner.clone(),
            state.path().to_path_buf(),
        );
        let granted = BTreeSet::from(["github-work".to_string()]);
        let absent = BTreeSet::new();
        let scopes = BTreeMap::new();
        let git_config = state.path().join("credentials/gitconfig");
        let git_config = git_config.to_string_lossy().into_owned();
        let can_fill_git_credential = || {
            let runner = runner.clone();
            let git_config = git_config.clone();
            async move {
                runner
                    .run(
                        "sh",
                        &[
                            "-c",
                            "export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=\"$1\" GIT_TERMINAL_PROMPT=0; printf 'protocol=https\\nhost=github.com\\n\\n' | git credential fill",
                            "credential-probe",
                            &git_config,
                        ],
                        Path::new("/"),
                        &ChannelLabel::Default,
                    )
                    .await
                    .is_ok()
            }
        };

        store.reconcile_work_delivery("env-a", &granted, &granted, &scopes, runner.clone()).await.expect("running work mints");
        assert!(can_fill_git_credential().await);

        store.reconcile_work_delivery("env-a", &granted, &absent, &scopes, runner.clone()).await.expect("completed work revokes");
        assert!(!can_fill_git_credential().await);

        store.reconcile_work_delivery("env-a", &granted, &granted, &scopes, runner.clone()).await.expect("reactivated work re-mints");
        assert!(can_fill_git_credential().await);

        store.reconcile_work_delivery("env-a", &granted, &absent, &scopes, runner.clone()).await.expect("settle second turn");
        assert!(!can_fill_git_credential().await);
        let error = store
            .reconcile_work_delivery("env-a", &granted, &granted, &scopes, runner)
            .await
            .expect_err("a missing source must report a mint failure");
        assert!(error.contains("TEST_CLAUDE_TOKEN"), "actual source failure should be reported: {error}");
    }

    #[tokio::test]
    async fn gh_material_authenticates_both_gh_and_git_without_interactive_prompts() {
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::Gh,
                    source: CredentialSource::Env { name: "TEST_GITHUB_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        let secret = "github-test-token";
        let env = Arc::new(TestEnv(BTreeMap::from([("TEST_GITHUB_TOKEN".to_string(), secret.to_string())])));
        let runner = Arc::new(RecordingRunner::default());
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("gh", "/usr/bin/gh"));
        let store = CredentialStore::new(reads(&engine), "flotilla", env, bag, runner.clone(), PathBuf::from("/tmp/flotilla-test-state"));

        let delivered =
            store.prepare("env-a", &BTreeSet::from(["github".to_string()]), runner.clone()).await.expect("prepare GitHub credential");

        assert_eq!(
            delivered,
            vec![
                ("GH_TOKEN".to_string(), secret.to_string()),
                ("GIT_CONFIG_GLOBAL".to_string(), "/tmp/flotilla-test-state/credentials/gitconfig".to_string()),
                ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
            ]
        );
        let writes = runner.writes.lock().expect("writes lock");
        assert_eq!(writes.as_slice(), &[(
            PathBuf::from("/tmp/flotilla-test-state/credentials/gitconfig"),
            "# fragment: credential/gh github\n[credential \"https://github.com\"]\n\thelper = !gh auth git-credential\n\n# fragment: vessel/crew-identity\n[user]\n\temail = flotilla-crew@flotilla.invalid\n\n# fragment: vessel/crew-identity\n[user]\n\tname = flotilla-crew\n".to_string()
        )]);
        let calls = runner.calls.lock().expect("calls lock");
        assert!(calls.iter().any(|(cmd, args, input)| {
            cmd == "sh" && args.iter().any(|arg| arg.contains("gh api user --silent")) && input == secret.as_bytes()
        }));
        assert!(calls.iter().any(|(cmd, args, input)| {
            cmd == "sh" && args.iter().any(|arg| arg.contains("GIT_CONFIG_GLOBAL")) && input == secret.as_bytes()
        }));
        assert!(calls.iter().flat_map(|(_, args, _)| args).all(|arg| !arg.starts_with("/run/flotilla")));
        assert!(calls.iter().flat_map(|(_, args, _)| args).all(|arg| !arg.contains(secret)));
    }

    /// A put to a captured vessel's proxy: its environment, credential name, headers and material.
    type CapturedPut = (String, String, Vec<InjectedHeader>, String);

    /// The credentials put to a captured vessel's proxy, by environment.
    #[derive(Default)]
    struct RecordingEgress {
        captured: BTreeSet<String>,
        puts: StdMutex<Vec<CapturedPut>>,
    }

    impl CapturedEgress for RecordingEgress {
        fn captured(&self, environment: &str) -> bool {
            self.captured.contains(environment)
        }

        fn put<'a>(
            &'a self,
            environment: &'a str,
            credential: CapturedCredential<'a>,
        ) -> futures::future::BoxFuture<'a, Result<(), String>> {
            self.puts.lock().expect("puts lock").push((
                environment.to_owned(),
                credential.name.to_owned(),
                credential.headers,
                credential.material.to_owned(),
            ));
            Box::pin(async { Ok(()) })
        }
    }

    // Behaviour: a captured vessel's GitHub credential goes to its proxy, which writes it onto
    // GitHub's requests; the vessel holds a placeholder, and gets no token file, Git helper or
    // preflight. An open vessel of the same store keeps its direct delivery.
    #[tokio::test]
    async fn a_captured_vessel_holds_a_placeholder_while_its_proxy_holds_the_token() {
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::Gh,
                    source: CredentialSource::Env { name: "TEST_GITHUB_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        let secret = "github-test-token";
        let env = Arc::new(TestEnv(BTreeMap::from([("TEST_GITHUB_TOKEN".to_string(), secret.to_string())])));
        let runner = Arc::new(RecordingRunner::default());
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("gh", "/usr/bin/gh"));
        let store = CredentialStore::new(reads(&engine), "flotilla", env, bag, runner.clone(), PathBuf::from("/tmp/flotilla-test-state"));
        let egress = Arc::new(RecordingEgress { captured: BTreeSet::from(["env-captured".to_string()]), ..Default::default() });
        store.set_captured_egress(egress.clone());
        let github = BTreeSet::from(["github".to_string()]);

        let captured = store.prepare("env-captured", &github, runner.clone()).await.expect("prepare captured GitHub credential");
        let calls_while_captured = runner.calls.lock().expect("calls lock").len();
        let writes_while_captured = runner.writes.lock().expect("writes lock").clone();
        let open = store.prepare("env-open", &github, runner.clone()).await.expect("prepare open GitHub credential");

        assert!(captured.contains(&("GH_TOKEN".to_string(), PLACEHOLDER.to_string())), "{captured:?}");
        assert!(captured.iter().all(|(_, value)| !value.contains(secret)), "{captured:?}");
        assert_eq!(calls_while_captured, 0);
        assert!(writes_while_captured.iter().all(|(_, text)| !text.contains("credential")), "{writes_while_captured:?}");
        assert_eq!(
            egress.puts.lock().expect("puts lock").as_slice(),
            &[("env-captured".to_string(), "github".to_string(), capture::github(), secret.to_string())]
        );
        assert!(open.contains(&("GH_TOKEN".to_string(), secret.to_string())), "{open:?}");
    }

    #[tokio::test]
    async fn github_and_git_http_token_helpers_compose_without_cross_talk() {
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::Gh,
                    source: CredentialSource::Env { name: "TEST_GITHUB_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create GitHub credential declaration");
        create_git_http_token_spec(&engine, "lab-forgejo", "forgejo.lab", "TEST_FORGEJO_TOKEN").await;
        let env = Arc::new(TestEnv(BTreeMap::from([
            ("TEST_GITHUB_TOKEN".to_string(), "github-test-token".to_string()),
            ("TEST_FORGEJO_TOKEN".to_string(), "forgejo-test-token".to_string()),
        ])));
        let runner = Arc::new(RecordingRunner::default());
        let bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::binary("gh", "/usr/bin/gh"))
            .with(EnvironmentAssertion::binary("curl", "/usr/bin/curl"));
        let store = CredentialStore::new(reads(&engine), "flotilla", env, bag, runner.clone(), PathBuf::from("/tmp/flotilla-test-state"));

        let delivered: BTreeMap<String, String> = store
            .prepare("env-a", &BTreeSet::from(["github".to_string(), "lab-forgejo".to_string()]), runner.clone())
            .await
            .expect("prepare GitHub and Git HTTP credentials")
            .into_iter()
            .collect();

        assert_eq!(delivered.get("GIT_CONFIG_GLOBAL"), Some(&"/tmp/flotilla-test-state/credentials/gitconfig".to_string()));
        assert_eq!(delivered.get("GIT_TERMINAL_PROMPT"), Some(&"0".to_string()));
        assert!(!delivered
            .keys()
            .any(|key| key == "GIT_CONFIG_COUNT" || key.starts_with("GIT_CONFIG_KEY_") || key.starts_with("GIT_CONFIG_VALUE_")));
        let writes = runner.writes.lock().expect("writes lock");
        let gitconfig = writes
            .iter()
            .rev()
            .find(|(path, _)| path == Path::new("/tmp/flotilla-test-state/credentials/gitconfig"))
            .map(|(_, content)| content)
            .expect("staged shared Git config");
        assert!(gitconfig.contains("[credential \"https://github.com\"]\n\thelper = !gh auth git-credential"));
        assert!(gitconfig.contains(
            "[credential \"https://forgejo.lab\"]\n\thelper = !/bin/sh '/tmp/flotilla-test-state/credentials/lab-forgejo/git-credential-http-token'"
        ));
        assert!(gitconfig.contains("# fragment: credential/gh github"));
        assert!(gitconfig.contains("# fragment: credential/git-http-token lab-forgejo"));
        let calls = runner.calls.lock().expect("calls lock");
        assert!(calls.iter().any(|(cmd, args, _)| {
            cmd == "sh"
                && args.iter().any(|arg| arg.contains("GIT_CONFIG_GLOBAL"))
                && args.iter().any(|arg| arg.contains("host=github.com"))
        }));
        assert!(calls.iter().any(|(cmd, args, _)| {
            cmd == "sh"
                && args.iter().any(|arg| arg.contains("GIT_CONFIG_GLOBAL"))
                && args.iter().any(|arg| arg.contains("host=%s"))
                && args.iter().any(|arg| arg == "forgejo.lab")
        }));
    }

    #[tokio::test]
    async fn gitconfig_keeps_fragments_from_disjoint_preparations_of_one_environment() {
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::Gh,
                    source: CredentialSource::Env { name: "TEST_GITHUB_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create GitHub credential declaration");
        create_git_http_token_spec(&engine, "lab-forgejo", "forgejo.lab", "TEST_FORGEJO_TOKEN").await;
        let env = Arc::new(TestEnv(BTreeMap::from([
            ("TEST_GITHUB_TOKEN".to_string(), "github-test-token".to_string()),
            ("TEST_FORGEJO_TOKEN".to_string(), "forgejo-test-token".to_string()),
        ])));
        let runner = Arc::new(RecordingRunner::default());
        let bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::binary("gh", "/usr/bin/gh"))
            .with(EnvironmentAssertion::binary("curl", "/usr/bin/curl"));
        let store = CredentialStore::new(reads(&engine), "flotilla", env, bag, runner.clone(), PathBuf::from("/tmp/flotilla-test-state"));

        store.prepare("env-a", &BTreeSet::from(["github".to_string()]), runner.clone()).await.expect("prepare GitHub credential");
        store.prepare("env-a", &BTreeSet::from(["lab-forgejo".to_string()]), runner.clone()).await.expect("prepare Git HTTP credential");

        let writes = runner.writes.lock().expect("writes lock");
        let gitconfig = writes
            .iter()
            .rev()
            .find(|(path, _)| path == Path::new("/tmp/flotilla-test-state/credentials/gitconfig"))
            .map(|(_, content)| content)
            .expect("staged shared Git config");
        assert!(gitconfig.contains("[credential \"https://github.com\"]\n\thelper = !gh auth git-credential"));
        assert!(gitconfig.contains(
            "[credential \"https://forgejo.lab\"]\n\thelper = !/bin/sh '/tmp/flotilla-test-state/credentials/lab-forgejo/git-credential-http-token'"
        ));
    }

    #[tokio::test]
    async fn git_http_token_is_delivered_as_a_protected_file_and_persisted_helper() {
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("lab-forgejo".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GitHttpToken { host: "forgejo.lab".into(), username: "crew-reader".into() },
                    source: CredentialSource::Env { name: "TEST_FORGEJO_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        let secret = "forgejo-test-token";
        let env = Arc::new(TestEnv(BTreeMap::from([("TEST_FORGEJO_TOKEN".to_string(), secret.to_string())])));
        let runner = Arc::new(RecordingRunner::default());
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("curl", "/usr/bin/curl"));
        let store = CredentialStore::new(reads(&engine), "flotilla", env, bag, runner.clone(), PathBuf::from("/tmp/flotilla-test-state"));

        let delivered = store
            .prepare("env-a", &BTreeSet::from(["lab-forgejo".to_string()]), runner.clone())
            .await
            .expect("prepare Git HTTP credential");

        assert_eq!(
            delivered,
            vec![
                ("GIT_CONFIG_GLOBAL".to_string(), "/tmp/flotilla-test-state/credentials/gitconfig".to_string()),
                ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
            ]
        );
        let writes = runner.writes.lock().expect("writes lock");
        assert_eq!(writes[0], (PathBuf::from("/tmp/flotilla-test-state/credentials/lab-forgejo/token"), secret.to_string()));
        assert_eq!(writes[1].0, PathBuf::from("/tmp/flotilla-test-state/credentials/lab-forgejo/git-credential-http-token"));
        assert!(writes[1].1.contains("[ \"$protocol\" = https ]"));
        assert!(writes[1].1.contains("[ \"$request_host\" = 'forgejo.lab' ]"));
        assert!(writes[1].1.contains("printf 'username=%s\\n' 'crew-reader'"));
        assert!(writes[1].1.contains("cat '/tmp/flotilla-test-state/credentials/lab-forgejo/token'"));
        assert!(!writes[1].1.contains(secret));
        assert_eq!(
            writes[2],
            (
                PathBuf::from("/tmp/flotilla-test-state/credentials/gitconfig"),
                "# fragment: credential/git-http-token lab-forgejo\n[credential \"https://forgejo.lab\"]\n\thelper = !/bin/sh '/tmp/flotilla-test-state/credentials/lab-forgejo/git-credential-http-token'\n\n# fragment: vessel/crew-identity\n[user]\n\temail = flotilla-crew@flotilla.invalid\n\n# fragment: vessel/crew-identity\n[user]\n\tname = flotilla-crew\n".to_string()
            )
        );
        let protected = runner.protected_writes.lock().expect("protected writes lock");
        assert!(protected.contains(&(PathBuf::from("/tmp/flotilla-test-state/credentials/lab-forgejo/token"), 0o600)));
        assert!(protected.contains(&(PathBuf::from("/tmp/flotilla-test-state/credentials/lab-forgejo/git-credential-http-token"), 0o700)));
        let calls = runner.calls.lock().expect("calls lock");
        assert!(calls.iter().any(|(cmd, args, input)| {
            cmd == "sh"
                && args.iter().any(|arg| arg.contains("GIT_CONFIG_NOSYSTEM=1"))
                && args.iter().any(|arg| arg == "forgejo.lab")
                && input.is_empty()
        }));
        assert!(calls.iter().flat_map(|(_, args, _)| args).all(|arg| !arg.starts_with("/run/flotilla")));
        assert!(calls.iter().flat_map(|(_, args, _)| args).all(|arg| !arg.contains(secret)));
    }

    #[tokio::test]
    async fn review_store_credential_is_staged_as_a_scoped_file() {
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("review-store".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::ReviewBundleStore {
                        endpoint: "http://rustfs.lab:9000".into(),
                        bucket: "flotilla".into(),
                        region: "us-east-1".into(),
                        public_base_url: "https://reviews.example/flotilla".into(),
                        allow_http: true,
                        virtual_hosted_style: false,
                    },
                    source: CredentialSource::Env { name: "TEST_REVIEW_STORE_CREDENTIAL".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create review store credential declaration");
        let material = r#"{"access_key_id":"crew","secret_access_key":"secret"}"#;
        let env = Arc::new(TestEnv(BTreeMap::from([("TEST_REVIEW_STORE_CREDENTIAL".to_string(), material.to_string())])));
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            env,
            EnvironmentBag::new(),
            runner.clone(),
            PathBuf::from("/tmp/flotilla-test-state"),
        );

        let delivered: BTreeMap<_, _> = store
            .prepare("env-a", &BTreeSet::from(["review-store".to_string()]), runner.clone())
            .await
            .expect("prepare review store credential")
            .into_iter()
            .collect();

        assert_eq!(delivered["FLOTILLA_REVIEW_STORE_PREFIX"], "reviews/");
        assert_eq!(delivered["FLOTILLA_REVIEW_STORE_ENDPOINT"], "http://rustfs.lab:9000");
        let credential_file = &delivered["FLOTILLA_REVIEW_STORE_CREDENTIAL_FILE"];
        assert!(runner
            .writes
            .lock()
            .expect("writes lock")
            .iter()
            .any(|(path, contents)| path == Path::new(credential_file) && contents == material));
        assert!(runner.protected_writes.lock().expect("protected writes lock").contains(&(PathBuf::from(credential_file), 0o600)));
    }

    async fn create_git_http_token_spec(engine: &EngineReads, name: &str, host: &str, source_env: &str) {
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name(name.to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::GitHttpToken { host: host.to_string().into(), username: "crew-reader".into() },
                    source: CredentialSource::Env { name: source_env.to_string().into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
    }

    #[tokio::test]
    async fn git_http_token_host_rejects_a_url() {
        let engine = EngineReads::open("root-a");
        create_git_http_token_spec(&engine, "lab-forgejo", "http://forgejo.lab", "TEST_FORGEJO_TOKEN").await;
        let env = Arc::new(TestEnv(BTreeMap::from([("TEST_FORGEJO_TOKEN".to_string(), "forgejo-test-token".to_string())])));
        let runner = Arc::new(RecordingRunner::default());
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("curl", "/usr/bin/curl"));
        let store = CredentialStore::new(reads(&engine), "flotilla", env, bag, runner.clone(), PathBuf::from("/tmp/flotilla-test-state"));

        let error = store
            .prepare("env-a", &BTreeSet::from(["lab-forgejo".to_string()]), runner.clone())
            .await
            .expect_err("a host containing a URL must be rejected");

        assert!(error.contains("must contain only a hostname"), "unexpected error: {error}");
        assert!(runner.writes.lock().expect("writes lock").is_empty(), "no material may be written for a rejected URL");
    }

    #[test]
    fn git_http_token_host_is_canonicalized_before_delivery() {
        assert_eq!(canonical_git_http_host("FORGEJO.LAB/"), Ok("forgejo.lab".to_string()));
        assert_eq!(canonical_git_http_host("forgejo.lab:3000/"), Ok("forgejo.lab:3000".to_string()));
    }

    #[tokio::test]
    async fn git_http_token_host_must_parse() {
        let engine = EngineReads::open("root-a");
        create_git_http_token_spec(&engine, "lab-forgejo", "not a host", "TEST_FORGEJO_TOKEN").await;
        let env = Arc::new(TestEnv(BTreeMap::from([("TEST_FORGEJO_TOKEN".to_string(), "forgejo-test-token".to_string())])));
        let runner = Arc::new(RecordingRunner::default());
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("curl", "/usr/bin/curl"));
        let store = CredentialStore::new(reads(&engine), "flotilla", env, bag, runner.clone(), PathBuf::from("/tmp/flotilla-test-state"));

        let error = store
            .prepare("env-a", &BTreeSet::from(["lab-forgejo".to_string()]), runner.clone())
            .await
            .expect_err("an unparsable Git HTTPS host must be rejected");

        assert!(error.contains("invalid Git HTTPS host"), "unexpected error: {error}");
        assert!(runner.writes.lock().expect("writes lock").is_empty(), "no material may be written for a rejected URL");
    }

    #[tokio::test]
    async fn git_http_token_helper_and_config_agree_on_an_explicit_port() {
        let engine = EngineReads::open("root-a");
        create_git_http_token_spec(&engine, "lab-forgejo", "forgejo.lab:3000", "TEST_FORGEJO_TOKEN").await;
        let env = Arc::new(TestEnv(BTreeMap::from([("TEST_FORGEJO_TOKEN".to_string(), "forgejo-test-token".to_string())])));
        let runner = Arc::new(RecordingRunner::default());
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("curl", "/usr/bin/curl"));
        let store = CredentialStore::new(reads(&engine), "flotilla", env, bag, runner.clone(), PathBuf::from("/tmp/flotilla-test-state"));

        let delivered: BTreeMap<String, String> = store
            .prepare("env-a", &BTreeSet::from(["lab-forgejo".to_string()]), runner.clone())
            .await
            .expect("prepare Git HTTP credential with an explicit port")
            .into_iter()
            .collect();

        assert_eq!(delivered.get("GIT_CONFIG_GLOBAL"), Some(&"/tmp/flotilla-test-state/credentials/gitconfig".to_string()));
        let writes = runner.writes.lock().expect("writes lock");
        assert!(
            writes[1].1.contains("[ \"$request_host\" = 'forgejo.lab:3000' ]"),
            "helper must compare against the host:port form git passes when a port is present"
        );
        assert!(writes[2].1.contains("[credential \"https://forgejo.lab:3000\"]"));
    }

    #[tokio::test]
    async fn git_http_token_credentials_for_multiple_hosts_coexist() {
        let engine = EngineReads::open("root-a");
        create_git_http_token_spec(&engine, "lab-a", "forgejo.lab", "TEST_TOKEN_A").await;
        create_git_http_token_spec(&engine, "lab-b", "other.lab", "TEST_TOKEN_B").await;
        let runner = Arc::new(RecordingRunner::default());
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("curl", "/usr/bin/curl"));
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(BTreeMap::from([
                ("TEST_TOKEN_A".to_string(), "token-a".to_string()),
                ("TEST_TOKEN_B".to_string(), "token-b".to_string()),
            ]))),
            bag,
            runner.clone(),
            PathBuf::from("/tmp/flotilla-test-state"),
        );

        let delivered = store
            .prepare("env-a", &BTreeSet::from(["lab-a".to_string(), "lab-b".to_string()]), runner.clone())
            .await
            .expect("host-specific helpers coexist");

        assert!(delivered.iter().any(|(key, _)| key == "GIT_CONFIG_GLOBAL"));
        let writes = runner.writes.lock().expect("writes lock");
        let gitconfig = &writes.last().expect("composed Git config").1;
        assert!(gitconfig.contains("[credential \"https://forgejo.lab\"]"));
        assert!(gitconfig.contains("[credential \"https://other.lab\"]"));
    }

    #[tokio::test]
    async fn git_http_token_credentials_for_the_same_canonical_host_fail_before_delivery() {
        let engine = EngineReads::open("root-a");
        create_git_http_token_spec(&engine, "lab-a", "FORGEJO.LAB", "TEST_TOKEN_A").await;
        create_git_http_token_spec(&engine, "lab-b", "forgejo.lab/", "TEST_TOKEN_B").await;
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(BTreeMap::from([
                ("TEST_TOKEN_A".to_string(), "token-a".to_string()),
                ("TEST_TOKEN_B".to_string(), "token-b".to_string()),
            ]))),
            EnvironmentBag::new(),
            runner.clone(),
            PathBuf::from("/tmp/flotilla-test-state"),
        );

        let error = store
            .prepare("env-a", &BTreeSet::from(["lab-a".to_string(), "lab-b".to_string()]), runner.clone())
            .await
            .expect_err("duplicate canonical hosts must be rejected");

        assert!(error.contains("multiple granted credentials target the same Git HTTPS host"), "unexpected error: {error}");
        assert!(runner.writes.lock().expect("writes lock").is_empty());
    }

    #[tokio::test]
    async fn forgejo_and_git_http_token_credentials_for_the_same_host_fail_before_delivery() {
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<Forge>()
            .create(
                "flotilla",
                &InputMeta::builder().name("lab".to_string()).build(),
                ForgeSpec::builder()
                    .forge_id("lab".to_string())
                    .kind(ForgeKind::Forgejo)
                    .hosts(BTreeSet::from(["forgejo.lab".to_string()]))
                    .https_url("https://FORGEJO.LAB/".to_string())
                    .git_ssh_host("forgejo.lab".to_string())
                    .build(),
            )
            .await
            .expect("create Forge definition");
        create_git_http_token_spec(&engine, "git-only", "forgejo.lab", "TEST_GIT_TOKEN").await;
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("forgejo-api".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::Forgejo { forge_ref: "lab".into(), username: "crew-reader".into() },
                    source: CredentialSource::Env { name: "TEST_FORGEJO_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create Forgejo credential declaration");
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(BTreeMap::from([
                ("TEST_GIT_TOKEN".to_string(), "git-token".to_string()),
                ("TEST_FORGEJO_TOKEN".to_string(), "forgejo-token".to_string()),
            ]))),
            EnvironmentBag::new(),
            runner.clone(),
            PathBuf::from("/tmp/flotilla-test-state"),
        );

        let error = store
            .prepare("env-a", &BTreeSet::from(["forgejo-api".to_string(), "git-only".to_string()]), runner.clone())
            .await
            .expect_err("cross-adapter duplicate hosts must be rejected");

        assert!(error.contains("multiple granted credentials target the same Git HTTPS host"), "unexpected error: {error}");
        assert!(runner.writes.lock().expect("writes lock").is_empty());
    }

    #[tokio::test]
    async fn forgejo_helper_matches_literal_hosts() {
        // Format-string glue: exercise port and shell metacharacter hosts through
        // delivery, then require exact host matching from the real sh helper.
        for host in ["forgejo.lab:3000", "forgejo.lab';false;'"] {
            let engine = EngineReads::open("root-a");
            let forge = ForgeSpec::builder()
                .forge_id("lab".to_string())
                .kind(ForgeKind::Forgejo)
                .hosts(BTreeSet::from(["forgejo.lab".to_string()]))
                .https_url(format!("https://{host}"))
                .git_ssh_host("forgejo.lab".to_string())
                .build();
            engine
                .keyed::<Forge>()
                .create("flotilla", &InputMeta::builder().name("lab".to_string()).build(), forge.clone())
                .await
                .expect("create Forge definition");
            engine
                .keyed::<CredentialSpec>()
                .create(
                    "flotilla",
                    &InputMeta::builder().name("forgejo-api".to_string()).build(),
                    CredentialSpecSpec {
                        consumer: CredentialConsumer::Forgejo { forge_ref: "lab".into(), username: "crew".into() },
                        source: CredentialSource::Env { name: "TEST_FORGEJO_TOKEN".into() },
                        lifecycle: CredentialLifecycle::Static,
                        placement: CredentialPlacementRequirements::default(),
                        authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                    },
                )
                .await
                .expect("create credential declaration");
            let runner = Arc::new(RecordingRunner::default());
            let store = CredentialStore::new(
                reads(&engine),
                "flotilla",
                Arc::new(TestEnv(BTreeMap::from([("TEST_FORGEJO_TOKEN".to_string(), "secret".to_string())]))),
                EnvironmentBag::new(),
                runner.clone(),
                PathBuf::from("/tmp/flotilla-test-state"),
            );
            store.prepare("env-a", &BTreeSet::from(["forgejo-api".to_string()]), runner.clone()).await.expect("prepare Forgejo credential");
            let helper = runner
                .writes
                .lock()
                .unwrap()
                .iter()
                .find(|(path, _)| path.ends_with("git-credential-forgejo"))
                .expect("rendered helper")
                .1
                .clone();
            let temp = tempfile::tempdir().unwrap();
            let token = temp.path().join("token");
            std::fs::write(&token, "test-secret").unwrap();
            for (request_host, expected) in [(host, "username=crew\npassword=test-secret\n"), ("other.lab", "")] {
                use std::io::Write;
                let mut child = std::process::Command::new("sh")
                    .args(["-c", &helper, "helper", "get"])
                    .env("FORGEJO_USERNAME", "crew")
                    .env("FORGEJO_TOKEN_FILE", &token)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .unwrap();
                write!(child.stdin.take().unwrap(), "protocol=https\nhost={request_host}\n\n").unwrap();
                let output = child.wait_with_output().unwrap();
                assert!(output.status.success(), "host {host}: {:?}", output);
                assert_eq!(String::from_utf8(output.stdout).unwrap(), expected, "host {host}");
            }
        }
    }

    #[tokio::test]
    async fn forgejo_delivery_derives_urls_from_referenced_forge() {
        let engine = EngineReads::open("root-a");
        let forge = ForgeSpec::builder()
            .forge_id("lab".to_string())
            .kind(ForgeKind::Forgejo)
            .hosts(BTreeSet::from(["forgejo.lab".to_string()]))
            .https_url("https://forgejo.lab".to_string())
            .git_ssh_host("forgejo.lab".to_string())
            .build();
        engine
            .keyed::<Forge>()
            .create("flotilla", &InputMeta::builder().name("lab".to_string()).build(), forge.clone())
            .await
            .expect("create Forge definition");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("forgejo-api".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::Forgejo { forge_ref: "lab".into(), username: "crew".into() },
                    source: CredentialSource::Env { name: "TEST_FORGEJO_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create credential declaration");
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(BTreeMap::from([("TEST_FORGEJO_TOKEN".to_string(), "secret".to_string())]))),
            EnvironmentBag::new(),
            runner.clone(),
            PathBuf::from("/tmp/flotilla-test-state"),
        );
        let env: BTreeMap<_, _> = store
            .prepare("env-a", &BTreeSet::from(["forgejo-api".to_string()]), runner)
            .await
            .expect("prepare Forgejo credential")
            .into_iter()
            .collect();
        assert_eq!(env.get("FORGEJO_SERVER_URL").map(String::as_str), Some("https://forgejo.lab"));
        assert_eq!(env.get("FORGEJO_API_URL").map(String::as_str), Some("https://forgejo.lab/api/v1"));
        let ledger_env = store.ledger_delivery_environment("env-a").await.expect("Forgejo delivery record");
        assert_eq!(ledger_env.get("FORGEJO_TOKEN_FILE"), env.get("FORGEJO_TOKEN_FILE"));
        assert_eq!(ledger_env.get("FORGEJO_API_URL"), env.get("FORGEJO_API_URL"));
        assert!(!ledger_env.contains_key("FORGEJO_SERVER_URL"));
        store.forget_environment("env-a").await.expect("forget Forgejo delivery");
        assert!(store.ledger_delivery_environment("env-a").await.expect("forgotten record").is_empty());
    }

    #[tokio::test]
    async fn github_and_git_http_token_credentials_for_github_fail_before_delivery() {
        let engine = EngineReads::open("root-a");
        create_git_http_token_spec(&engine, "git-only", "GITHUB.COM/", "TEST_GIT_TOKEN").await;
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("github".to_string()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::Gh,
                    source: CredentialSource::Env { name: "TEST_GITHUB_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("create GitHub credential declaration");
        let runner = Arc::new(RecordingRunner::default());
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(BTreeMap::from([
                ("TEST_GIT_TOKEN".to_string(), "git-token".to_string()),
                ("TEST_GITHUB_TOKEN".to_string(), "github-token".to_string()),
            ]))),
            EnvironmentBag::new(),
            runner.clone(),
            PathBuf::from("/tmp/flotilla-test-state"),
        );

        let error = store
            .prepare("env-a", &BTreeSet::from(["git-only".to_string(), "github".to_string()]), runner.clone())
            .await
            .expect_err("GitHub cross-adapter duplicate hosts must be rejected");

        assert!(error.contains("multiple granted credentials target the same Git HTTPS host"), "unexpected error: {error}");
        assert!(runner.writes.lock().expect("writes lock").is_empty());
    }

    // #2729: image push needs a declared builder and a host-action grant.
    // Each operation gets a distinct config that is gone when it returns;
    // credentials are supplied on stdin and never in argv or a crew environment.
    #[tokio::test]
    async fn image_push_requires_host_grant_and_uses_throwaway_config() {
        use flotilla_resources::{
            CredentialGrant, CredentialGrantSelector, CredentialGrantSpec, HostActionSelector, HostImageAction, HostSpec,
            ImageBuildCapacity, ImageBuildReservation,
        };
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("registry".into()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::DockerRegistry { registry: "registry.example".into(), username: "builder".into() },
                    source: CredentialSource::Env { name: "TEST_REGISTRY_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: Default::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("credential");
        engine.put_host_at_its_home("builder", &HostSpec::default(), None).await;
        let runner = Arc::new(RecordingRunner::default());
        let state = tempfile::tempdir().expect("state");
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(BTreeMap::from([("TEST_REGISTRY_TOKEN".into(), "test-secret".into())]))),
            EnvironmentBag::new(),
            runner.clone(),
            state.path().into(),
        );
        let operation = || store.registry_auth("builder", HostImageAction::ImagePush, "registry", "registry.example/images");
        assert!(operation().await.expect_err("no grant").contains("no ImagePush grant"));
        engine
            .keyed::<CredentialGrant>()
            .create(
                "flotilla",
                &InputMeta::builder().name("push".into()).build(),
                CredentialGrantSpec::builder()
                    .selector(
                        CredentialGrantSelector::builder()
                            .host_action(HostActionSelector::builder().action(HostImageAction::ImagePush).build())
                            .build(),
                    )
                    .credentials(BTreeSet::from(["registry".into()]))
                    .build(),
            )
            .await
            .expect("grant");
        assert!(operation().await.is_err(), "implicit build capacity cannot authorize pushes");
        assert!(runner.calls.lock().expect("calls").is_empty());
        let spec = HostSpec {
            image_build_capacity: Some(ImageBuildCapacity::Builder {
                architecture: "amd64".into(),
                slots: 1,
                reservation: ImageBuildReservation { cpu: 1, disk_bytes: 1024 },
            }),
            ..HostSpec::default()
        };
        engine.put_host_at_its_home("builder", &spec, None).await;
        let first = operation().await.expect("mint push auth");
        let second = operation().await.expect("mint second push auth");
        assert!(runner.calls.lock().expect("calls").is_empty(), "minting is executor-neutral");
        assert!(first.validate("registry.example/images:label", HostImageAction::ImagePush).is_ok());
        assert!(first.validate("registry.example/other:label", HostImageAction::ImagePush).is_err());
        assert!(first.validate("registry.example/images:label", HostImageAction::ImagePull).is_err());
        assert!(!format!("{first:?}").contains("test-secret"));
        assert_eq!(RegistryAuth::redact(Some(&first), "error: test-secret".into()), "error: [redacted]");
        let config = RegistryAuth::config(Some(&first)).expect("lower config");
        let second_config = RegistryAuth::config(Some(&second)).expect("second config");
        assert_ne!(config.path(), second_config.path());
        let path = config.path().to_path_buf();
        assert_eq!(std::fs::metadata(&path).expect("directory").permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(path.join("config.json")).expect("file").permissions().mode() & 0o777, 0o600);
        drop(config);
        assert!(RegistryAuth::config(Some(&first)).is_err(), "one operation per handle, including clones");
        assert!(RegistryAuth::config(Some(&first.clone())).is_err());
        assert!(!path.exists(), "lowered config is operation-owned");
    }

    // ADR 0062 B7: a build secret resolves by name only for a host holding an
    // image-build-secret grant for it. An unknown or ungranted name is refused
    // naming the secret; other host actions and other hosts never authorize it;
    // a granted name whose host-local source is missing is unavailable, not
    // refused; and the material never appears in Debug output.
    #[tokio::test]
    async fn build_secrets_require_a_host_grant_and_name_the_secret() {
        use flotilla_resources::{CredentialGrant, CredentialGrantSelector, CredentialGrantSpec, HostActionSelector, HostImageAction};
        let engine = EngineReads::open("root-a");
        for (name, env) in [("npm-token", "TEST_NPM_TOKEN"), ("absent-source", "TEST_ABSENT")] {
            engine
                .keyed::<CredentialSpec>()
                .create(
                    "flotilla",
                    &InputMeta::builder().name(name.into()).build(),
                    CredentialSpecSpec {
                        consumer: CredentialConsumer::Codex,
                        source: CredentialSource::Env { name: env.into() },
                        lifecycle: CredentialLifecycle::Static,
                        placement: Default::default(),
                        authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                    },
                )
                .await
                .expect("credential");
        }
        let grant = |name: &str, action: HostImageAction, hosts: &[&str], credentials: &[&str]| {
            (
                InputMeta::builder().name(name.into()).build(),
                CredentialGrantSpec::builder()
                    .selector(
                        CredentialGrantSelector::builder()
                            .host_action(
                                HostActionSelector::builder()
                                    .action(action)
                                    .hosts(hosts.iter().map(|host| host.to_string()).collect())
                                    .build(),
                            )
                            .build(),
                    )
                    .credentials(credentials.iter().map(|name| name.to_string()).collect())
                    .build(),
            )
        };
        let grants = engine.keyed::<CredentialGrant>();
        for (meta, spec) in [
            grant("pull", HostImageAction::ImagePull, &[], &["npm-token"]),
            grant("secrets", HostImageAction::ImageBuildSecret, &["builder"], &["npm-token", "absent-source", "undeclared"]),
        ] {
            grants.create("flotilla", &meta, spec).await.expect("grant");
        }
        let state = tempfile::tempdir().expect("state");
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(BTreeMap::from([("TEST_NPM_TOKEN".into(), "npm-secret".into())]))),
            EnvironmentBag::new(),
            Arc::new(RecordingRunner::default()),
            state.path().into(),
        );
        let material = store.build_secret("builder", "npm-token").await.expect("granted secret");
        assert_eq!(material.expose(), b"npm-secret");
        assert!(!format!("{material:?}").contains("npm-secret"));
        for (host, name) in [("other", "npm-token"), ("builder", "ungranted"), ("builder", "undeclared")] {
            match store.build_secret(host, name).await.expect_err("refused") {
                BuildSecretError::Refused(reason) => assert!(reason.contains(&format!("`{name}`")), "{reason}"),
                other => panic!("expected a refusal for {name} on {host}, got {other:?}"),
            }
        }
        assert!(matches!(store.build_secret("builder", "absent-source").await, Err(BuildSecretError::Unavailable(_))));
    }

    // Subprocess boundary double: observes the real lowered files, then fails
    // or pauses so the adapter's error/cancellation cleanup can be checked.
    #[derive(Default)]
    struct RegistryOperationRunner {
        pause: bool,
        path: std::sync::Mutex<Option<PathBuf>>,
        entered: tokio::sync::Notify,
    }
    #[async_trait]
    impl CommandRunner for RegistryOperationRunner {
        async fn run(&self, command: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
            assert_eq!(command, "docker");
            assert_eq!(args[0], "--config");
            assert_eq!(args[2], "pull");
            let path = PathBuf::from(args[1]);
            assert!(path.join("config.json").is_file());
            *self.path.lock().expect("path") = Some(path);
            self.entered.notify_one();
            if self.pause {
                std::future::pending::<()>().await;
            }
            Err("backend rejected test-secret".into())
        }
        async fn run_output(&self, _: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
            panic!("unexpected output operation")
        }
        async fn exists(&self, _: &str, _: &[&str]) -> bool {
            false
        }
    }

    // Errors and cancellation of the actual cache adapter drop its private
    // configuration, and runtime diagnostics cannot expose admitted material.
    #[tokio::test]
    async fn cancelled_host_image_operation_removes_private_config() {
        use flotilla_environment::environment::command_image_cache;
        for pause in [false, true] {
            let runner = Arc::new(RegistryOperationRunner { pause, ..Default::default() });
            let cache = command_image_cache(runner.clone());
            let auth = RegistryAuth::new(
                "registry.example/images".into(),
                flotilla_resources::HostImageAction::ImagePull,
                Arc::new(RegistryMaterial { registry: "registry.example".into(), username: "user".into(), password: "test-secret".into() }),
            );
            let task =
                tokio::spawn(async move { cache.pull(&format!("registry.example/images@sha256:{}", "3".repeat(64)), Some(&auth)).await });
            runner.entered.notified().await;
            let path = runner.path.lock().expect("path").clone().expect("operation path");
            if pause {
                assert!(path.is_dir());
                task.abort();
                assert!(task.await.expect_err("cancelled").is_cancelled());
            } else {
                let error = task.await.expect("task").expect_err("operation error");
                assert_eq!(error, "backend rejected [redacted]");
            }
            assert!(!path.exists(), "configuration removed after error or cancellation");
        }
    }

    // Pull admission must mint in memory without preflight Docker operations or
    // disk files. A retained handle remains usable after environment cleanup.
    #[tokio::test]
    async fn registry_pull_admission_is_in_memory() {
        let engine = EngineReads::open("root-a");
        engine
            .keyed::<CredentialSpec>()
            .create(
                "flotilla",
                &InputMeta::builder().name("private-registry".into()).build(),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::DockerRegistry { registry: "registry.example".into(), username: "crew".into() },
                    source: CredentialSource::Env { name: "TEST_REGISTRY_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: Default::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("credential");
        let runner = Arc::new(RecordingRunner::default());
        let state = tempfile::tempdir().expect("state");
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv(BTreeMap::from([("TEST_REGISTRY_TOKEN".into(), "test-secret".into())]))),
            EnvironmentBag::new(),
            runner.clone(),
            state.path().into(),
        );
        let auth = store
            .prepare_registry_pull("env", &BTreeSet::from(["private-registry".into()]), "registry.example/crew:latest")
            .await
            .expect("mint")
            .expect("auth");
        assert!(runner.calls.lock().expect("calls").is_empty());
        assert_eq!(std::fs::read_dir(state.path()).expect("state").count(), 0);
        store.forget_environment("env").await.expect("forget");
        assert!(auth.validate("registry.example/crew:latest", flotilla_resources::HostImageAction::ImagePull).is_ok());
    }

    // Startup finds a live environment's registry directory by this name (#5270).
    #[test]
    fn a_registry_directory_names_its_environment_in_hex() {
        assert_eq!(super::registry_environment_dir("a/é"), "env-612fc3a9");
    }

    #[tokio::test]
    async fn registry_sweep_removes_orphans_and_preserves_live_environment_directories() {
        let state = tempfile::tempdir().expect("state directory");
        let root = state.path().join("credential-runtime");
        let live = root.join(registry_environment_dir("live-env")).join(uuid::Uuid::new_v4().to_string());
        let running = root.join(registry_environment_dir("running-env")).join(uuid::Uuid::new_v4().to_string());
        let orphan = root.join(registry_environment_dir("orphan-env")).join(uuid::Uuid::new_v4().to_string());
        let legacy = root.join(format!("private-registry-{}", uuid::Uuid::new_v4()));
        for path in [&live, &running, &orphan] {
            std::fs::create_dir_all(path).expect("cache directory");
            std::fs::write(path.join("config.json"), "secret").expect("cache file");
        }
        std::fs::create_dir_all(&legacy).expect("legacy cache directory");
        let engine = EngineReads::open("root-a");
        let store = CredentialStore::new(
            reads(&engine),
            "flotilla",
            Arc::new(TestEnv::default()),
            EnvironmentBag::new(),
            Arc::new(RecordingRunner::default()),
            state.path().to_path_buf(),
        );
        store
            .sweep_orphaned_registry_configs(&BTreeSet::from(["live-env".to_string()]), &BTreeSet::from(["running-env".to_string()]))
            .await
            .expect("sweep cache directories");
        assert!(live.is_dir(), "live Environment directory must remain");
        assert!(running.is_dir(), "running backing directory must remain");
        assert!(!orphan.exists(), "orphan directory must be removed");
        assert!(legacy.is_dir(), "unattributed legacy cache could belong to a live environment");
        store.sweep_orphaned_registry_configs(&BTreeSet::new(), &BTreeSet::new()).await.expect("sweep with no live owners");
        assert!(!legacy.exists(), "legacy orphan must be removed once no environment can own it");
    }

    // #4931: the crew's `gh` uses the issues-only token for a call that names one of its trackers,
    // and the code token for every other call. The repository a call names is its `-R`/`--repo`,
    // else its first argument that is a github.com URL or a `repos/OWNER/NAME` API path, else
    // `GH_REPO`; GitHub's names are case-insensitive. Without an issues-only token beside it, every
    // call uses the code token. The generator draws each way of naming a repository (flag forms,
    // host and URL prefixes, URLs, API paths, `GH_REPO`), repositories that equal the tracker,
    // differ from it only in case, or share its owner, name or prefix, and a body whose text
    // carries another repository's URL, which must not decide.
    #[hegel::test(test_cases = 60)]
    fn the_gh_wrapper_uses_the_issues_token_only_for_its_trackers(tc: hegel::TestCase) {
        use hegel::generators as gs;
        const TRACKER: &str = "flotilla-org/wheelhouse";
        let repositories = [
            "flotilla-org/wheelhouse",
            "FLOTILLA-ORG/Wheelhouse",
            "flotilla-org/flotilla",
            "flotilla-org/wheelhouse-extra",
            "other/wheelhouse",
        ];
        let repository = || repositories[tc.draw(gs::integers::<usize>().min_value(0).max_value(repositories.len() - 1))];
        let explicit = tc.draw(gs::booleans()).then(repository);
        let implied = tc.draw(gs::booleans()).then(repository);
        let gh_repo = tc.draw(gs::booleans()).then(repository);
        let body = repository();
        let trackers_present = tc.draw(gs::booleans());
        let explicit_form = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
        let explicit_prefix = ["", "github.com/", "https://github.com/"][tc.draw(gs::integers::<usize>().min_value(0).max_value(2))];
        let implied_form = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
        let implied_first = tc.draw(gs::booleans());

        let mut arguments = vec!["issue".to_string(), "comment".to_string(), "918".to_string()];
        let implied_arguments = implied.map(|repository| match implied_form {
            0 => vec![format!("https://github.com/{repository}/issues/918")],
            1 => vec![format!("repos/{repository}/issues/918/comments")],
            _ => vec![format!("/repos/{repository}/labels")],
        });
        if implied_first {
            arguments.extend(implied_arguments.clone().unwrap_or_default());
        }
        if let Some(repository) = explicit {
            let named = format!("{explicit_prefix}{repository}");
            arguments.extend(match explicit_form {
                0 => vec!["-R".to_string(), named],
                1 => vec!["--repo".to_string(), named],
                2 => vec![format!("--repo={named}")],
                _ => vec![format!("-R{named}")],
            });
        }
        if !implied_first {
            arguments.extend(implied_arguments.unwrap_or_default());
        }
        arguments.extend(["--body".to_string(), format!("see https://github.com/{body}/pull/1")]);

        let directory = tempfile::tempdir().expect("tempdir");
        let path = |name: &str| directory.path().join(name);
        // The real `gh` is a subprocess boundary: this one prints the token it was given.
        write_test_executable(&path("real-gh"), "#!/bin/sh\nprintf '%s' \"$GH_TOKEN\"\n");
        std::fs::write(path("gh"), gh_wrapper_script(&path("real-gh").to_string_lossy())).expect("write wrapper");
        std::fs::write(path("token"), "code-token").expect("write code token");
        if trackers_present {
            std::fs::write(path(ISSUE_TRACKER_TOKEN_FILE), "issues-token").expect("write issues token");
            std::fs::write(path(ISSUE_TRACKER_REPOSITORIES_FILE), format!("{TRACKER}\n")).expect("write trackers");
        }
        let mut command = std::process::Command::new("sh");
        command.arg(path("gh")).args(&arguments).env("GITHUB_TOKEN_FILE", path("token")).env_remove("GH_REPO");
        if let Some(repository) = gh_repo {
            command.env("GH_REPO", repository);
        }
        let output = command.output().expect("run the wrapper");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

        let named = explicit.or(implied).or(gh_repo);
        let tracker = trackers_present && named.is_some_and(|named| named.eq_ignore_ascii_case(TRACKER));
        let expected = if tracker { "issues-token" } else { "code-token" };
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "gh {arguments:?} with GH_REPO {gh_repo:?}");
    }
}

#[cfg(test)]
#[path = "credential/http_contract.rs"]
mod http_contract;

#[async_trait]
impl flotilla_capability_contract::SessionCapabilitySource for CredentialStore {
    async fn endpoints(&self, environment: &str, session: &str) -> Result<BTreeMap<String, String>, String> {
        Ok(self.capability_endpoints.lock().await.get(&(environment.to_string(), session.to_string())).cloned().unwrap_or_default())
    }

    async fn credentials(
        &self,
        environment: &str,
        references: &BTreeSet<String>,
    ) -> Result<Vec<flotilla_capability_contract::CredentialCapability>, String> {
        let observations = self.delivered_capabilities.lock().await;
        let now = self.clock.now();
        let mut capabilities = Vec::new();
        for name in references {
            match observations.get(&(environment.to_string(), name.clone())) {
                Some(Some(delivered)) if delivered.expires_at.is_none_or(|expiry| now < expiry) => {
                    capabilities.push(delivered.capability.clone());
                    // Its issues-only token, while one is minted and current (#4931).
                    let tracker = issue_tracker_key(&(environment.to_string(), name.clone()));
                    if let Some(Some(delivered)) = observations.get(&tracker) {
                        if delivered.expires_at.is_none_or(|expiry| now < expiry) {
                            capabilities.push(delivered.capability.clone());
                        }
                    }
                }
                Some(_) => {} // Explicit withdrawal or expiry without a delivered successor.
                // Missing memory cannot prove non-delivery: token files can survive restart.
                // Preparation failures block launch and are retried by reconciliation;
                // until recovery, refusing the read preserves the last published card.
                None => return Err(format!("credential `{name}` delivery observation unavailable for environment `{environment}`")),
            }
        }
        Ok(capabilities)
    }
}
