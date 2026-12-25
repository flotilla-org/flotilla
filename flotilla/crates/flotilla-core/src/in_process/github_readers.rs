//! Which credential reads GitHub for a project: the one rule every GitHub read of this daemon asks.
//!
//! A project granted a `flotilla-work` credential for a repository is read with a token minted from
//! it, and with nothing else. Every other repository is read with this host's `gh` login.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, OnceLock},
};

use async_trait::async_trait;
use flotilla_config::github_https_repository;
use flotilla_discovery::observation_credentials::{CredentialReader, GithubReader, GithubReaders, ReadSubject};
use flotilla_forge_github::{
    credential_runner::{credential_identity, CredentialRunner, ReadTokens},
    forge_budget::{ForgeBudgets, HOST_IDENTITY},
};
use flotilla_protocol::IssueSource;
use flotilla_provider_runtime::CommandRunner;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    normalize_issue_source, resolve_project_issue_sources_from_inventory, CredentialGrant, CredentialGrantSelector, CredentialSource,
    CredentialSpec, IssueSourceResolution, Project, Repository, RepositoryKey, RepositoryTrust, ResourceError, ResourceObject,
};
use flotilla_store::kind_ports::KindListed;
use flotilla_vcs::vcs::{GitToken, GitTokens};

/// Installation tokens reach GitHub.com alone.
const GITHUB: &str = "https://github.com";

/// The name `reader`'s budgets, limits and errors carry.
pub fn reader_identity(reader: &GithubReader) -> Arc<str> {
    reader.credential().map_or_else(|| HOST_IDENTITY.into(), credential_identity)
}

/// Mints the tokens a granted credential reads with. An error names the credential, says whether it
/// was refused or could not be checked, and never holds a token.
#[async_trait]
pub trait GithubTokenSource: Send + Sync {
    /// A token of `credential` that reads `repositories` (`owner/name`, one owner) and nothing more.
    async fn read_token(&self, credential: &str, repositories: &BTreeSet<String>) -> Result<String, String>;
    /// GitHub no longer accepts `token`.
    async fn rejected(&self, credential: &str, repositories: &BTreeSet<String>, token: &str);
    /// A token that only fetches `repository` (`owner/name`), the fleet's charter's.
    async fn charter_token(&self, repository: &str) -> Result<GitToken, String>;
    /// GitHub no longer accepts `token`.
    async fn charter_token_rejected(&self, repository: &str, token: &str);
}

/// Signs the daemon's Git in to the fleet charter's repository, where `daemon.toml` says to with
/// `[manifests] git_credential`. Every other repository is fetched as the host.
pub(super) struct CharterGitTokens {
    /// `owner/name`.
    pub(super) repository: String,
    pub(super) source: InstalledSource,
}

#[async_trait]
impl GitTokens for CharterGitTokens {
    async fn token(&self, repo: &str) -> Result<Option<GitToken>, String> {
        if !github_https_repository(repo).is_some_and(|repository| repository.eq_ignore_ascii_case(&self.repository)) {
            return Ok(None);
        }
        let source = self.source.get().ok_or("the charter's credential could not be checked: this host does not mint tokens yet")?;
        source.charter_token(&self.repository).await.map(Some)
    }

    async fn rejected(&self, _repo: &str, token: &GitToken) {
        if let Some(source) = self.source.get() {
            source.charter_token_rejected(&self.repository, &token.value).await;
        }
    }
}

pub(super) type InstalledSource = Arc<OnceLock<Arc<dyn GithubTokenSource>>>;

/// What a credential reads: the repositories its token is narrowed to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ReadGrant {
    credential: String,
    repositories: BTreeSet<String>,
}

struct GrantTokens {
    grant: ReadGrant,
    source: InstalledSource,
}

#[async_trait]
impl ReadTokens for GrantTokens {
    async fn token(&self) -> Result<String, String> {
        let ReadGrant { credential, repositories } = &self.grant;
        let source = self
            .source
            .get()
            .ok_or_else(|| format!("credential `{credential}` could not be checked: this host does not mint tokens yet"))?;
        source.read_token(credential, repositories).await
    }

    async fn rejected(&self, token: &str) {
        if let Some(source) = self.source.get() {
            source.rejected(&self.grant.credential, &self.grant.repositories, token).await;
        }
    }
}

struct GrantReader {
    credential: String,
    tokens: Arc<GrantTokens>,
    runner: Arc<dyn CommandRunner>,
}

#[async_trait]
impl CredentialReader for GrantReader {
    fn credential(&self) -> &str {
        &self.credential
    }
    fn runner(&self) -> Arc<dyn CommandRunner> {
        Arc::clone(&self.runner)
    }
    async fn check(&self) -> Result<(), String> {
        self.tokens.token().await.map(drop)
    }
}

pub(super) struct GrantedGithubReaders {
    grants: Arc<dyn KindListed<CredentialGrant>>,
    credentials: Arc<dyn KindListed<CredentialSpec>>,
    projects: Arc<dyn KindListed<Project>>,
    repositories: Arc<dyn KindListed<Repository>>,
    /// Runs commands without accounting for them: each reader accounts for its own.
    runner: Arc<dyn CommandRunner>,
    budgets: ForgeBudgets,
    source: InstalledSource,
    /// One reader a grant, so its runner is the same for as long as the grant is.
    readers: Mutex<HashMap<ReadGrant, Arc<GrantReader>>>,
}

/// A project's GitHub repositories: `owner/name` by key, with the trust its grants select on.
type Members = BTreeMap<RepositoryKey, (String, RepositoryTrust)>;

impl GrantedGithubReaders {
    pub(super) fn new(reads: &ResourceReads, runner: Arc<dyn CommandRunner>, budgets: ForgeBudgets, source: InstalledSource) -> Self {
        Self {
            grants: reads.listed(),
            credentials: reads.listed(),
            projects: reads.listed(),
            repositories: reads.listed(),
            runner,
            budgets,
            source,
            readers: Mutex::default(),
        }
    }

    fn reader_of(&self, grant: ReadGrant) -> Arc<GrantReader> {
        let mut readers = self.readers.lock().expect("GitHub readers lock");
        let reader = readers.entry(grant.clone()).or_insert_with(|| {
            let credential = grant.credential.clone();
            let tokens = Arc::new(GrantTokens { grant, source: Arc::clone(&self.source) });
            let runner = CredentialRunner::new(
                Arc::clone(&self.runner),
                self.budgets.clone(),
                &credential,
                Arc::clone(&tokens) as Arc<dyn ReadTokens>,
            );
            Arc::new(GrantReader { credential, tokens, runner: Arc::new(runner) })
        });
        Arc::clone(reader)
    }

    /// The grant that reads `subject`. Without a project, that of the projects naming it: a
    /// granted project is never read with the host login, so its credential comes before the
    /// login another project would read with, and the earliest declared project's before others'.
    async fn grant(&self, subject: &ReadSubject<'_>) -> Result<Option<ReadGrant>, ResourceError> {
        let grants = self.grants.definitions(subject.namespace).await?;
        let credentials = self.credentials.definitions(subject.namespace).await?;
        let reading = ReadingGrants::of(&grants, &credentials);
        if reading.0.is_empty() {
            return Ok(None);
        }
        let mut projects = self.projects.definitions(subject.namespace).await?;
        match subject.project {
            Some(name) => projects.retain(|project| project.metadata.name == name),
            None => projects.sort_by_key(|project| (project.metadata.creation_timestamp, project.metadata.name.clone())),
        }
        let repositories = self.repositories.listed(subject.namespace).await?;
        let repositories =
            repositories.into_iter().map(|read| (read.object.metadata.name.clone(), Ok(read.object))).collect::<BTreeMap<_, _>>();
        Ok(projects.iter().find_map(|project| reading.of_project(project, &repositories, subject.repository)))
    }
}

/// The grants to work whose credential could read GitHub, in name order: those of a
/// `flotilla-work` credential, and of one that is not declared, which could have been one.
struct ReadingGrants<'a>(Vec<(&'a CredentialGrantSelector, &'a str)>);

impl<'a> ReadingGrants<'a> {
    fn of(grants: &'a [ResourceObject<CredentialGrant>], credentials: &[ResourceObject<CredentialSpec>]) -> Self {
        let mut reading = grants
            .iter()
            .filter(|grant| grant.spec.selector.host_action.is_none())
            .flat_map(|grant| grant.spec.credentials.iter().map(move |credential| (&grant.metadata.name, &grant.spec.selector, credential)))
            .filter(|(_, _, credential)| {
                credentials
                    .iter()
                    .find(|declared| declared.metadata.name == **credential)
                    .is_none_or(|declared| matches!(declared.spec.source, CredentialSource::FlotillaWork))
            })
            .collect::<Vec<_>>();
        reading.sort_by_key(|(grant, _, credential)| (*grant, *credential));
        Self(reading.into_iter().map(|(_, selector, credential)| (selector, credential.as_str())).collect())
    }

    /// The grant that reads `repository` for `project`, if the project names it and is granted one.
    fn of_project(
        &self,
        project: &ResourceObject<Project>,
        repositories: &BTreeMap<String, Result<ResourceObject<Repository>, ResourceError>>,
        repository: &str,
    ) -> Option<ReadGrant> {
        let members = members(project, repositories);
        let name = project.metadata.name.as_str();
        let member = members.iter().find(|(_, (member, _))| member.eq_ignore_ascii_case(repository));
        let Some((key, (repository, trust))) = member else {
            // An issue source outside the project's repositories is read alone, with the
            // credential granted to the project's work.
            if !names_source(project, repositories, repository) {
                return None;
            }
            let work = members.into_iter().map(|(key, (_, trust))| (key, trust)).collect();
            let (_, credential) = self.0.iter().find(|(selector, _)| selects(selector, name, &work))?;
            return Some(ReadGrant { credential: (*credential).to_owned(), repositories: BTreeSet::from([repository.to_owned()]) });
        };
        let one = |key: &RepositoryKey, trust: RepositoryTrust| BTreeMap::from([(key.clone(), trust)]);
        let (_, credential) = self.0.iter().find(|(selector, _)| selects(selector, name, &one(key, *trust)))?;
        // An installation belongs to one owner, so a token reads the granted repositories of one.
        let owner = |repository: &str| repository.split('/').next().unwrap_or_default().to_ascii_lowercase();
        let granted = members
            .iter()
            .filter(|(_, (other, _))| owner(other) == owner(repository))
            .filter(|(key, (_, trust))| {
                self.0.iter().any(|(selector, other)| other == credential && selects(selector, name, &one(key, *trust)))
            })
            .map(|(_, (other, _))| other.clone())
            .collect();
        Some(ReadGrant { credential: (*credential).to_owned(), repositories: granted })
    }
}

/// Whether the grant selects `project`'s work on `repositories`, in any of its roles.
fn selects(selector: &CredentialGrantSelector, project: &str, repositories: &BTreeMap<RepositoryKey, RepositoryTrust>) -> bool {
    match selector.roles.first() {
        // The roles are alternatives, so the first stands for them all.
        Some(role) => selector.matches(Some(project), repositories, role),
        None => selector.matches(Some(project), repositories, ""),
    }
}

fn members(
    project: &ResourceObject<Project>,
    repositories: &BTreeMap<String, Result<ResourceObject<Repository>, ResourceError>>,
) -> Members {
    project
        .spec
        .repositories
        .iter()
        .filter_map(|member| {
            let Some(Ok(repository)) = repositories.get(&member.repo.to_string()) else { return None };
            // A mirror can carry the live transport of a repository whose issues stay on GitHub.
            let mut forges = repository.spec.forge().cloned().into_iter().chain(repository.spec.issue_source_forge());
            let forge = forges.find(|forge| forge.service_url.trim_end_matches('/') == GITHUB)?;
            let trust = if repository.spec.is_fork() { RepositoryTrust::Fork } else { RepositoryTrust::Own };
            Some((member.repo.clone(), (forge.repository, trust)))
        })
        .collect()
}

fn names_source(
    project: &ResourceObject<Project>,
    repositories: &BTreeMap<String, Result<ResourceObject<Repository>, ResourceError>>,
    repository: &str,
) -> bool {
    let source = normalize_issue_source(&IssueSource { service: GITHUB.into(), scope: repository.to_owned() });
    match resolve_project_issue_sources_from_inventory(repositories, &project.spec) {
        IssueSourceResolution::Available { bindings } => bindings.iter().any(|binding| binding.source == source),
        IssueSourceResolution::Unavailable(_) => {
            project.spec.issue_source_bindings.iter().any(|binding| !binding.exclude && normalize_issue_source(&binding.source) == source)
        }
    }
}

#[async_trait]
impl GithubReaders for GrantedGithubReaders {
    async fn reader(&self, subject: &ReadSubject<'_>) -> Result<GithubReader, String> {
        if subject.service.trim_end_matches('/') != GITHUB {
            return Ok(GithubReader::HostLogin);
        }
        let grant = self
            .grant(subject)
            .await
            .map_err(|error| format!("which credential reads {GITHUB}/{} could not be checked: {error}", subject.repository))?;
        Ok(match grant {
            Some(grant) => GithubReader::Credential(self.reader_of(grant)),
            None => GithubReader::HostLogin,
        })
    }
}

#[cfg(test)]
#[path = "github_readers_tests.rs"]
mod tests;
