//! Which credential reads GitHub, and bounded, shared checks of it; diagnostics never retain tool output.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_discovery_api::{EnvironmentAssertion, EnvironmentBag};
use flotilla_provider_runtime::{default_channel_label, CommandRunner};
use flotilla_resources::{ForgeKind, ForgeSpec, RepositoryIdentity, RepositorySpec};
use tokio::time::Instant;

const MAX_AGE: Duration = Duration::from_secs(30);
/// How long a named credential's failure is reported after its last check: reads check it each
/// time, so one that nothing reads with any more is not.
const CREDENTIAL_FAILURE_AGE: Duration = Duration::from_secs(10 * 60);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// What a check of this host's GitHub login found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostLogin {
    Available,
    /// The check completed and there is no valid login.
    Unavailable,
    /// The check did not complete, so whether there is a login is not known.
    Unchecked,
}

/// The process boundary for checking this host's GitHub login.
#[async_trait]
pub trait ObservationCredentialProbe: Send + Sync {
    async fn check(&self, runner: &dyn CommandRunner, host: &str) -> HostLogin;
}

struct GhAuthProbe;
#[async_trait]
impl ObservationCredentialProbe for GhAuthProbe {
    async fn check(&self, runner: &dyn CommandRunner, host: &str) -> HostLogin {
        match runner.run_output("gh", &["auth", "status", "--hostname", host], Path::new("/"), &default_channel_label()).await {
            Ok(output) if output.success() => HostLogin::Available,
            // gh reports a login it could not reach GitHub to check with the same exit code.
            Ok(output) if [&output.stdout, &output.stderr].iter().any(|text| text.contains("Timeout trying to log in")) => {
                HostLogin::Unchecked
            }
            Ok(_) => HostLogin::Unavailable,
            Err(_) => HostLogin::Unchecked,
        }
    }
}

/// GitHub as one granted credential reads it.
#[async_trait]
pub trait CredentialReader: Send + Sync {
    fn credential(&self) -> &str;
    /// Runs `gh` reads with the credential's own token, and nothing else.
    fn runner(&self) -> Arc<dyn CommandRunner>;
    /// Whether the credential can read now. An error names the credential, and says whether it was
    /// refused or could not be checked.
    async fn check(&self) -> Result<(), String>;
}

/// The credential a repository's GitHub is read with.
#[derive(Clone)]
pub enum GithubReader {
    /// This host's own `gh` login.
    HostLogin,
    Credential(Arc<dyn CredentialReader>),
}

impl GithubReader {
    /// The granted credential's name; `None` for the host login.
    pub fn credential(&self) -> Option<&str> {
        match self {
            Self::HostLogin => None,
            Self::Credential(reader) => Some(reader.credential()),
        }
    }

    /// The runner this reader's `gh` calls are made on, where `host` runs the host login's.
    pub fn runner(&self, host: &Arc<dyn CommandRunner>) -> Arc<dyn CommandRunner> {
        match self {
            Self::HostLogin => Arc::clone(host),
            Self::Credential(reader) => reader.runner(),
        }
    }

    /// `bag` as providers read by this reader are discovered from it.
    pub fn assert_in(&self, bag: EnvironmentBag) -> EnvironmentBag {
        match self.credential() {
            None => bag,
            Some(credential) => bag.with(EnvironmentAssertion::GithubReader { credential: credential.to_owned() }),
        }
    }
}

/// A repository, or an issue source, read from a forge.
#[derive(Debug, Clone, bon::Builder)]
pub struct ReadSubject<'a> {
    pub namespace: &'a str,
    /// The project the read is for, where the caller knows it.
    pub project: Option<&'a str>,
    pub service: &'a str,
    /// `owner/name`.
    pub repository: &'a str,
}

/// The rule for which credential reads a subject, over the declared projects and grants.
#[async_trait]
pub trait GithubReaders: Send + Sync {
    /// An error means the rule could not be applied; no other reader stands in.
    async fn reader(&self, subject: &ReadSubject<'_>) -> Result<GithubReader, String>;
}

/// A credential a service was read with: `None` is the host login.
type CheckedKey = (String, Option<String>);

struct CheckedCredential {
    at: Instant,
    result: Result<(), String>,
}

/// A credential whose last check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialFailure {
    pub service: String,
    pub credential: Option<String>,
    pub error: String,
}

pub struct ObservationCredentials {
    probe: Arc<dyn ObservationCredentialProbe>,
    readers: OnceLock<Arc<dyn GithubReaders>>,
    checked: Mutex<BTreeMap<CheckedKey, CheckedCredential>>,
    flight: tokio::sync::Mutex<()>,
}

impl Default for ObservationCredentials {
    fn default() -> Self {
        Self::new(Arc::new(GhAuthProbe))
    }
}

impl ObservationCredentials {
    pub fn new(probe: Arc<dyn ObservationCredentialProbe>) -> Self {
        Self { probe, readers: OnceLock::new(), checked: Mutex::new(BTreeMap::new()), flight: tokio::sync::Mutex::new(()) }
    }

    /// Set by the composition root, which holds the records the rule reads. Without it there are
    /// no projects to grant a credential to, and the host login reads.
    pub fn install_readers(&self, readers: Arc<dyn GithubReaders>) {
        assert!(self.readers.set(readers).is_ok(), "one rule decides which credential reads GitHub");
    }

    /// The credential `subject` is read with.
    pub async fn reader(&self, subject: &ReadSubject<'_>) -> Result<GithubReader, String> {
        match self.readers.get() {
            Some(readers) => readers.reader(subject).await,
            None => Ok(GithubReader::HostLogin),
        }
    }

    pub fn repository_services<'a>(
        repositories: impl IntoIterator<Item = &'a RepositorySpec>,
        forges: &[ForgeSpec],
    ) -> Result<BTreeSet<String>, String> {
        let mut services = BTreeSet::new();
        for repository in repositories {
            if let RepositoryIdentity::Forge { forge_ref, .. } = repository.identity() {
                let forge =
                    forges.iter().find(|forge| &forge.forge_id == forge_ref).ok_or_else(|| format!("Forge {forge_ref} unavailable"))?;
                services.insert(forge.https_url.trim_end_matches('/').to_string());
            }
            services.extend(repository.forge().map(|forge| forge.service_url.clone()));
            services.extend(repository.issue_source_forge().map(|forge| forge.service_url));
        }
        Ok(services)
    }

    /// The repositories read from `service` for `repositories`: their code and their issues.
    pub fn repositories_of<'a>(repositories: impl IntoIterator<Item = &'a RepositorySpec>, service: &str) -> BTreeSet<String> {
        let service = service.trim_end_matches('/');
        repositories
            .into_iter()
            .flat_map(|repository| repository.forge().cloned().into_iter().chain(repository.issue_source_forge()))
            .filter(|forge| forge.service_url.trim_end_matches('/') == service)
            .map(|forge| forge.repository)
            .collect()
    }

    pub fn github_service(service: &str, forges: &[ForgeSpec]) -> bool {
        forges
            .iter()
            .find(|forge| forge.owns_issue_service(service))
            .map_or(service.trim_end_matches('/') == "https://github.com", |forge| forge.kind == ForgeKind::Github)
    }

    /// Requires the credential the GitHub repository in `bag` is read with, and answers it. A
    /// repository of another forge has none, and reads nothing with the host login's runner.
    pub async fn require_for_bag(&self, host: &dyn CommandRunner, namespace: &str, bag: &EnvironmentBag) -> Result<GithubReader, String> {
        let Some((service, repository)) = Self::github_of_bag(bag) else { return Ok(GithubReader::HostLogin) };
        let reader = self.reader(&ReadSubject::builder().namespace(namespace).service(&service).repository(&repository).build()).await?;
        self.require(host, &service, &reader).await?;
        Ok(reader)
    }

    /// The credential the GitHub repository in `bag` is read with, unchecked.
    pub async fn reader_for_bag(&self, namespace: &str, bag: &EnvironmentBag) -> Result<GithubReader, String> {
        let Some((service, repository)) = Self::github_of_bag(bag) else { return Ok(GithubReader::HostLogin) };
        self.reader(&ReadSubject::builder().namespace(namespace).service(&service).repository(&repository).build()).await
    }

    fn github_of_bag(bag: &EnvironmentBag) -> Option<(String, String)> {
        if bag.uses_forgejo() {
            return None;
        }
        let (host, owner, repository) = bag.find_origin_remote()?;
        let service = match bag.find_origin_forge() {
            Some(forge) if forge.kind == ForgeKind::Github => forge.https_url.as_str(),
            _ if host.eq_ignore_ascii_case("github.com") => "https://github.com",
            _ => return None,
        };
        Some((service.trim_end_matches('/').to_owned(), format!("{owner}/{repository}")))
    }

    /// Refuses a read that `reader` cannot make now, saying which credential and why.
    pub async fn require(&self, host: &dyn CommandRunner, service: &str, reader: &GithubReader) -> Result<(), String> {
        let service = service.trim_end_matches('/');
        let result = match reader {
            // The reader holds its own token and refusals, so each check is already bounded.
            GithubReader::Credential(credential) => credential.check().await,
            GithubReader::HostLogin => {
                // Coalesce admission, issue and change-request checks. Surface reads only
                // inspect the completed cache and never wait for this process boundary.
                let _flight = self.flight.lock().await;
                let key = (service.to_owned(), None);
                if let Some(cached) =
                    self.checked.lock().expect("credential checks").get(&key).filter(|cached| cached.at.elapsed() < MAX_AGE)
                {
                    return cached.result.clone();
                }
                let result = self.check_host_login(host, service).await;
                self.record(key, result.clone());
                return result;
            }
        };
        self.record((service.to_owned(), reader.credential().map(str::to_owned)), result.clone());
        result
    }

    async fn check_host_login(&self, runner: &dyn CommandRunner, service: &str) -> Result<(), String> {
        let host = service.strip_prefix("https://").and_then(|rest| rest.split('/').next()).unwrap_or("");
        let login = if host.is_empty() {
            HostLogin::Unavailable
        } else {
            tokio::time::timeout(PROBE_TIMEOUT, self.probe.check(runner, host)).await.unwrap_or(HostLogin::Unchecked)
        };
        let found = match login {
            HostLogin::Available => return Ok(()),
            HostLogin::Unavailable => {
                "unavailable for {service}: controller gh login is missing or invalid; configure or repair the controller's GitHub observation credential"
            }
            HostLogin::Unchecked => "not checked for {service}: whether the controller's gh login is valid could not be checked; it is tried again",
        };
        Err(format!("GitHub observation credential {}", found.replace("{service}", service)))
    }

    fn record(&self, key: CheckedKey, result: Result<(), String>) {
        self.checked.lock().expect("credential checks").insert(key, CheckedCredential { at: Instant::now(), result });
    }

    /// Checks again each service the host login has been checked for. A named credential is
    /// checked by the reads made with it.
    pub async fn refresh_known(&self, runner: &dyn CommandRunner) {
        let services = self
            .checked
            .lock()
            .expect("credential checks")
            .keys()
            .filter(|(_, credential)| credential.is_none())
            .map(|(service, _)| service.clone())
            .collect::<Vec<_>>();
        for service in services {
            let _ = self.require(runner, &service, &GithubReader::HostLogin).await;
        }
    }

    pub fn failures(&self) -> Vec<CredentialFailure> {
        let mut checked = self.checked.lock().expect("credential checks");
        checked.retain(|(_, credential), check| credential.is_none() || check.at.elapsed() < CREDENTIAL_FAILURE_AGE);
        checked
            .iter()
            .filter_map(|((service, credential), check)| {
                let error = check.result.as_ref().err()?.clone();
                Some(CredentialFailure { service: service.clone(), credential: credential.clone(), error })
            })
            .collect()
    }
}
