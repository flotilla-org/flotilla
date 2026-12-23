//! The daemon's own read-only GitHub tokens for the projects granted a `flotilla-work` credential.
//! A token stays in this process's memory, is minted when a read needs one, and is renewed by the
//! first read past the point crews' tokens are renewed at.
use super::*;

/// What the daemon's reads of GitHub need, each at `read`. `docs/configuration.md` lists the calls
/// each one is for.
const READ_PERMISSIONS: [&str; 6] = ["checks", "contents", "issues", "metadata", "pull_requests", "statuses"];

/// The credential, and the repositories (`owner/name`) its token is narrowed to.
type ReadScope = (String, BTreeSet<String>);

pub(super) type ReadTokens = Mutex<BTreeMap<ReadScope, Arc<Mutex<ReadToken>>>>;

#[derive(Default)]
pub(super) struct ReadToken {
    /// The declaration the token and the failure come from: another one starts over.
    declared: Option<CredentialSpecSpec>,
    held: Option<HeldToken>,
    failure: Option<ReadFailure>,
}

struct HeldToken {
    value: String,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

/// The last failed mint, reported to every read until the next is due.
struct ReadFailure {
    error: String,
    failures: u32,
    retry_at: DateTime<Utc>,
}

enum ReadMintError {
    /// The credential may not read: a token already held is given up.
    Refused(String),
    /// Whether it may read is not known.
    Unchecked(String),
}

impl ReadToken {
    fn usable(&self, now: DateTime<Utc>) -> Option<&HeldToken> {
        self.held.as_ref().filter(|held| now < held.expires_at)
    }

    fn record_failure(&mut self, error: String, now: DateTime<Utc>) {
        let failures = self.failure.as_ref().map_or(1, |failure| failure.failures.saturating_add(1));
        let doubled = GITHUB_APP_INITIAL_REFRESH_BACKOFF * 2_i32.pow((failures - 1).min(8));
        self.failure = Some(ReadFailure { error, failures, retry_at: now + doubled.min(GITHUB_APP_MAX_REFRESH_BACKOFF) });
    }
}

fn quoted_names<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names.into_iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ")
}

impl CredentialStore {
    async fn read_token_slot(&self, credential: &str, repositories: &BTreeSet<String>) -> Arc<Mutex<ReadToken>> {
        Arc::clone(self.read_tokens.lock().await.entry((credential.to_owned(), repositories.clone())).or_default())
    }

    /// A token of the `flotilla-work` credential `credential` that only reads, and only
    /// `repositories` (`owner/name`, all of one owner). While flotilla.work cannot be reached, a
    /// held token serves until it expires; once flotilla.work refuses one, none does. The error
    /// names the credential and says which of the two it was.
    pub async fn github_read_token(&self, credential: &str, repositories: &BTreeSet<String>) -> Result<String, String> {
        let slot = self.read_token_slot(credential, repositories).await;
        let mut slot = slot.lock().await;
        let spec = match self.reads.credential_specs.get(&self.namespace, credential).await {
            Ok(object) => object.spec,
            Err(ResourceError::NotFound { .. }) => {
                *slot = ReadToken::default();
                return Err(format!("credential `{credential}` is granted to read this project's GitHub and is not declared"));
            }
            Err(error) => return Err(format!("credential `{credential}` could not be checked: {error}")),
        };
        if slot.declared.as_ref() != Some(&spec) {
            *slot = ReadToken { declared: Some(spec.clone()), ..ReadToken::default() };
        }
        let now = self.clock.now();
        if let Some(held) = slot.usable(now).filter(|held| now < github_app_refresh_at(held.issued_at, held.expires_at)) {
            return Ok(held.value.clone());
        }
        if let Some(failure) = slot.failure.as_ref().filter(|failure| now < failure.retry_at) {
            return slot.usable(now).map(|held| held.value.clone()).ok_or_else(|| failure.error.clone());
        }
        match self.mint_github_read_token(&spec, repositories).await {
            Ok(token) => {
                let value = token.value;
                let held = HeldToken { value: value.clone(), issued_at: now, expires_at: token.expires_at };
                *slot = ReadToken { declared: Some(spec), held: Some(held), failure: None };
                Ok(value)
            }
            Err(error) => {
                let detail = |detail: &str| detail.trim().chars().take(512).collect::<String>();
                let error = match error {
                    ReadMintError::Refused(reason) => {
                        slot.held = None;
                        format!("credential `{credential}` refused: {}", detail(&reason))
                    }
                    ReadMintError::Unchecked(reason) => format!("credential `{credential}` could not be checked: {}", detail(&reason)),
                };
                slot.record_failure(error.clone(), now);
                match slot.usable(now) {
                    Some(held) => {
                        tracing::warn!(credential, %error, expires_at = %held.expires_at, "GitHub read token not renewed; the held one serves until it expires");
                        Ok(held.value.clone())
                    }
                    None => Err(error),
                }
            }
        }
    }

    /// GitHub rejected `token`: it is not used again, and the next one is minted after the backoff.
    pub async fn github_read_token_rejected(&self, credential: &str, repositories: &BTreeSet<String>, token: &str) {
        let slot = self.read_token_slot(credential, repositories).await;
        let mut slot = slot.lock().await;
        if slot.held.take_if(|held| held.value == token).is_some() {
            slot.record_failure(format!("credential `{credential}` refused: GitHub no longer accepts its token"), self.clock.now());
        }
    }

    async fn mint_github_read_token(
        &self,
        spec: &CredentialSpecSpec,
        repositories: &BTreeSet<String>,
    ) -> Result<GithubAppToken, ReadMintError> {
        use ReadMintError::{Refused, Unchecked};
        let (CredentialConsumer::GithubApp { installation_id, installation_repository, permissions, .. }, CredentialSource::FlotillaWork) =
            (&spec.consumer, &spec.source)
        else {
            return Err(Refused("reading GitHub needs a github-app consumer with a flotilla-work source".into()));
        };
        let wanted = READ_PERMISSIONS.iter().map(|name| ((*name).to_owned(), "read".to_owned())).collect::<BTreeMap<_, _>>();
        let allowed = capped_github_app_permissions(Some(&wanted), permissions.as_ref()).map_err(Refused)?.unwrap_or_default();
        // GitHub gives every token `metadata: read`, so a declaration need not list it.
        let undeclared = READ_PERMISSIONS.iter().filter(|name| **name != "metadata" && !allowed.contains_key(**name)).copied();
        let undeclared = quoted_names(undeclared);
        if !undeclared.is_empty() {
            return Err(Refused(format!("its declared permissions leave out {undeclared}, which reading the project's GitHub needs")));
        }
        let signer = self.github_app_signer(&spec.source).map_err(Unchecked)?;
        let installation_id = match (installation_id, installation_repository) {
            (Some(id), None) => *id,
            (None, Some(repository)) => self.resolve_github_app_installation(repository, &signer).await.map_err(ReadMintError::from)?,
            _ => return Err(Refused("declare either `installation_id` or `installation_repository`".into())),
        };
        let mut request = GithubAppMintRequest {
            installation_id,
            signer,
            repositories: repositories.iter().map(|repository| bare_repository_name(repository).to_owned()).collect(),
            permissions: Some(wanted),
        };
        let token = match self.mint_github_app(&mut request, installation_repository.as_deref()).await {
            Ok(token) => token,
            Err(GithubAppMintError::Refused(refusal)) if refusal.contains("permissions requested are not granted") => {
                let missing = self.missing_read_permissions(&request).await;
                return Err(Refused(if missing.is_empty() {
                    refusal
                } else {
                    format!("its GitHub App installation lacks read permission for {}: {refusal}", quoted_names(missing))
                }));
            }
            Err(error) => return Err(error.into()),
        };
        if let Some(granted) = &token.permissions {
            let missing = quoted_names(READ_PERMISSIONS.iter().filter(|name| !granted.contains_key(**name)).copied());
            if !missing.is_empty() {
                return Err(Refused(format!("its GitHub App installation lacks read permission for {missing}")));
            }
        }
        Ok(token)
    }

    /// GitHub refuses a set of permissions without saying which it lacks, so each is asked for alone.
    async fn missing_read_permissions(&self, request: &GithubAppMintRequest) -> Vec<&'static str> {
        let mut missing = Vec::new();
        for name in READ_PERMISSIONS {
            let alone =
                GithubAppMintRequest { permissions: Some(BTreeMap::from([(name.to_owned(), "read".to_owned())])), ..request.clone() };
            if matches!(self.github_app_minter.mint(&alone).await, Err(GithubAppMintError::Refused(_))) {
                missing.push(name);
            }
        }
        missing
    }
}

impl From<GithubAppMintError> for ReadMintError {
    fn from(error: GithubAppMintError) -> Self {
        match error {
            GithubAppMintError::InstallationNotFound(reason) | GithubAppMintError::Refused(reason) => Self::Refused(reason),
            GithubAppMintError::Other(reason) => Self::Unchecked(reason),
        }
    }
}

#[cfg(test)]
#[path = "github_reads_tests.rs"]
mod tests;
