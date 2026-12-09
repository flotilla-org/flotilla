use std::collections::{BTreeMap, BTreeSet};

pub use flotilla_protocol::{RepositoryKey, RepositoryRelation, RepositoryUpstream};
use serde::{Deserialize, Serialize};

use crate::{resource::define_resource, status_patch::StatusPatch, LifecycleAuthority, ResourceError};

define_resource!(
    Repository,
    "repositories",
    RepositorySpec,
    RepositoryStatus,
    RepositoryStatusPatch,
    replication = crate::ReplicationClass::ConvergentFacts,
    validate_spec_update = validate_repository_spec_update,
    queryable = &[
        "metadata.name",
        "metadata.annotations.\"flotilla.work/verification-command-project\"",
        "spec.catalog_targets.*",
        FORGE_SERVICE_URL_FIELD,
        WORKSPACE_SLUGS_FIELD
    ],
    indexed_values = indexed_values
);

/// The declared field selecting the Repositories on a forge, by the forge's service URL as
/// [`forge_service_url_key`] writes it.
pub const FORGE_SERVICE_URL_FIELD: &str = "spec.forge.service_url";

/// The declared field selecting the Repositories that hold a workspace slug in common: the
/// normalized leaf and catalog slugs [`repository_workspace_slugs`] compares, a virtual
/// projection of the identity like the catalog targets (no stored column).
pub const WORKSPACE_SLUGS_FIELD: &str = "spec.workspace_slugs.*";

/// The normalized leaf and catalog slugs workspace slug allocation compares for `spec`.
pub fn workspace_slugs(spec: &RepositorySpec) -> BTreeSet<String> {
    BTreeSet::from([normalize_workspace_slug(&spec.leaf_slug()), normalize_workspace_slug(&spec.catalog_slug())])
}

/// A forge service URL as [`FORGE_SERVICE_URL_FIELD`] holds it: without a trailing slash, so a
/// Forge's `https_url` and a Repository's service URL meet whichever of them carries one.
pub fn forge_service_url_key(url: &str) -> &str {
    url.trim_end_matches('/')
}

fn indexed_values(spec: &RepositorySpec, path: &str) -> Option<Vec<String>> {
    match path {
        "spec.catalog_targets.*" => Some(catalog_targets(spec)),
        FORGE_SERVICE_URL_FIELD => {
            Some(spec.forge().map(|forge| forge_service_url_key(&forge.service_url).to_owned()).into_iter().collect())
        }
        WORKSPACE_SLUGS_FIELD => Some(workspace_slugs(spec).into_iter().collect()),
        _ => None,
    }
}

/// Catalog aliases are a virtual indexed projection of the immutable repository identity; the
/// spec keeps its stored shape.
fn catalog_targets(spec: &RepositorySpec) -> Vec<String> {
    let mut targets = BTreeSet::from([spec.leaf_slug(), spec.catalog_slug()]);
    match spec.identity() {
        RepositoryIdentity::Forge { owner, repo_name, .. } => {
            targets.insert(format!("{owner}/{repo_name}"));
        }
        RepositoryIdentity::Remote { canonical_remote } => {
            targets.insert(crate::descriptive_repo_slug(canonical_remote));
            if let Some(forge) = spec.forge() {
                targets.insert(forge.repository.clone());
            }
        }
        RepositoryIdentity::Local { .. } => {}
    }
    targets.into_iter().collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RepositoryIdentity {
    Forge { forge_ref: String, owner: String, repo_name: String },
    Remote { canonical_remote: String },
    Local { host_ref: String, git_common_dir: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeIdentity {
    pub service_url: String,
    pub repository: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepositorySpec {
    identity: RepositoryIdentity,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    remotes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    forge: Option<ForgeIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    upstream: Option<RepositoryUpstream>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    allow_reviewless_workflows: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    verification_commands: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "RepositoryVcsSpec::is_empty")]
    vcs: RepositoryVcsSpec,
    #[serde(default, skip_serializing_if = "RepositoryProviderPreference::is_empty")]
    change_request: RepositoryProviderPreference,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryVcsSpec {
    #[serde(default, skip_serializing_if = "RepositoryGitSpec::is_empty")]
    pub git: RepositoryGitSpec,
}

impl RepositoryVcsSpec {
    fn is_empty(&self) -> bool {
        self.git.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryGitSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_path: Option<String>,
}

impl RepositoryGitSpec {
    fn is_empty(&self) -> bool {
        self.checkout_path.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryProviderPreference {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
}

impl RepositoryProviderPreference {
    fn is_empty(&self) -> bool {
        self.backend.is_none()
    }
}

impl RepositorySpec {
    fn validate_forge_remotes(&self, remotes: &[String]) -> Result<(), String> {
        if let RepositoryIdentity::Forge { owner, repo_name, .. } = &self.identity {
            let expected = format!("{owner}/{repo_name}");
            let forge_host = self.forge.as_ref().map(|forge| service_host(&forge.service_url));
            for remote in remotes {
                // A remote on another service is a mirror of this repository (the lab
                // Forgejo's copy of a GitHub repository), under whatever path that
                // service gives it. Only remotes on the forge's own service must name it.
                if forge_host.is_some_and(|host| service_host(remote) != host) {
                    continue;
                }
                // The logical service can include an installation prefix. Its
                // canonical remote carries that prefix, while transport aliases
                // may still name owner/repo directly.
                let canonical_path =
                    self.forge.as_ref().and_then(|forge| remote.strip_prefix(&format!("{}/", forge.service_url.trim_end_matches('/'))));
                if canonical_path != Some(expected.as_str()) && forge_from_canonical_remote(remote)?.repository != expected {
                    return Err(format!("remote `{remote}` does not match forge repository `{expected}`"));
                }
            }
        }
        Ok(())
    }

    /// Resolve a transport URL against a federated Forge definition.
    pub fn on_forge(mut self, forge: &crate::ForgeSpec) -> Result<Self, String> {
        let mut path = None;
        for remote in &self.remotes {
            if let Some(candidate) = forge.repository_path(remote)? {
                if path.as_ref().is_some_and(|existing| existing != &candidate) {
                    return Err("repository remotes disagree on forge repository path".to_string());
                }
                path = Some(candidate);
            }
        }
        let (owner, repo_name) = path.ok_or_else(|| "repository remote does not belong to Forge".to_string())?;
        if forge.forge_id.trim().is_empty() {
            return Err("forge_id cannot be empty".to_string());
        }
        let canonical_remote = format!("{}/{owner}/{repo_name}", forge.https_url.trim_end_matches('/'));
        self = self.update_remotes(canonical_remote)?;
        self.identity = RepositoryIdentity::Forge { forge_ref: forge.forge_id.clone(), owner: owner.clone(), repo_name: repo_name.clone() };
        self.forge = Some(ForgeIdentity {
            service_url: forge.https_url.trim_end_matches('/').to_string(),
            repository: format!("{owner}/{repo_name}"),
        });
        Ok(self)
    }

    /// Combine declarations that were previously split by transport hostname.
    /// Configuration conflicts need operator resolution rather than a lossy sweep.
    pub fn merge_forge_migration(mut self, other: &Self) -> Result<Self, String> {
        if self.identity != other.identity {
            return Err("cannot merge distinct Repository identities".to_string());
        }
        for remote in &other.remotes {
            if !self.remotes.contains(remote) {
                self.remotes.push(remote.clone());
            }
        }
        match (&self.upstream, &other.upstream) {
            (None, Some(value)) => self.upstream = Some(value.clone()),
            (Some(left), Some(right)) if left != right => return Err("repository upstream declarations conflict".to_string()),
            _ => {}
        }
        self.allow_reviewless_workflows |= other.allow_reviewless_workflows;
        for (name, command) in &other.verification_commands {
            if self.verification_commands.insert(name.clone(), command.clone()).is_some_and(|existing| existing != *command) {
                return Err(format!("repository verification command `{name}` conflicts"));
            }
        }
        fn merge_option(target: &mut Option<String>, source: &Option<String>, field: &str) -> Result<(), String> {
            match (target.as_ref(), source) {
                (None, Some(value)) => *target = Some(value.clone()),
                (Some(left), Some(right)) if left != right => return Err(format!("repository {field} declarations conflict")),
                _ => {}
            }
            Ok(())
        }
        merge_option(&mut self.vcs.git.checkout_path, &other.vcs.git.checkout_path, "checkout path")?;
        merge_option(&mut self.change_request.backend, &other.change_request.backend, "change request backend")?;
        Ok(self)
    }

    pub fn remote(remote: impl Into<String>) -> Result<Self, String> {
        let remote = remote.into();
        if let Some(host) = ssh_remote_host(&remote) {
            return Err(format!("SSH remote host `{host}` must be resolved before creating RepositorySpec"));
        }
        let canonical_remote = crate::canonicalize_repo_url(&remote)?;
        let forge = forge_from_canonical_remote(&canonical_remote)?;
        Ok(Self {
            remotes: vec![canonical_remote.clone()],
            identity: RepositoryIdentity::Remote { canonical_remote },
            forge: Some(forge),
            upstream: None,
            allow_reviewless_workflows: false,
            verification_commands: BTreeMap::new(),
            vcs: RepositoryVcsSpec::default(),
            change_request: RepositoryProviderPreference::default(),
        })
    }

    pub fn local(host_ref: impl Into<String>, git_common_dir: impl Into<String>) -> Result<Self, String> {
        let host_ref = host_ref.into();
        let git_common_dir = git_common_dir.into();
        if host_ref.trim().is_empty() {
            return Err("local repository host_ref cannot be empty".to_string());
        }
        let path = std::path::Path::new(&git_common_dir);
        if !path.is_absolute() {
            return Err("local repository git_common_dir must be absolute".to_string());
        }
        let normalized = normalize_absolute_path(path)?;
        Ok(Self {
            identity: RepositoryIdentity::Local { host_ref, git_common_dir: normalized },
            remotes: Vec::new(),
            forge: None,
            upstream: None,
            allow_reviewless_workflows: false,
            verification_commands: BTreeMap::new(),
            vcs: RepositoryVcsSpec::default(),
            change_request: RepositoryProviderPreference::default(),
        })
    }

    pub fn key(&self) -> RepositoryKey {
        match &self.identity {
            RepositoryIdentity::Forge { forge_ref, owner, repo_name } => RepositoryKey(crate::forge_repo_key(forge_ref, owner, repo_name)),
            RepositoryIdentity::Remote { canonical_remote } => RepositoryKey(crate::repo_key(canonical_remote)),
            RepositoryIdentity::Local { host_ref, git_common_dir } => {
                RepositoryKey(crate::repo_key(&format!("local\0{host_ref}\0{git_common_dir}")))
            }
        }
    }

    pub fn clone_key(&self, env_ref: &str) -> Result<String, String> {
        match &self.identity {
            RepositoryIdentity::Forge { forge_ref, owner, repo_name } => Ok(crate::forge_clone_key(forge_ref, owner, repo_name, env_ref)),
            RepositoryIdentity::Remote { canonical_remote } => Ok(crate::clone_key(canonical_remote, env_ref)),
            RepositoryIdentity::Local { .. } => Err("a local Repository cannot be cloned".to_string()),
        }
    }

    pub fn identity(&self) -> &RepositoryIdentity {
        &self.identity
    }

    /// Declared transport remotes, live first. Identity remains the remote
    /// from which the Repository was first materialized.
    pub fn remotes(&self) -> &[String] {
        &self.remotes
    }

    pub fn with_remotes(mut self, remotes: impl IntoIterator<Item = impl Into<String>>) -> Result<Self, String> {
        let remotes = remotes.into_iter().map(|remote| crate::canonicalize_repo_url(&remote.into())).collect::<Result<Vec<_>, _>>()?;
        self.validate_forge_remotes(&remotes)?;
        if remotes.is_empty() {
            return Err("repository remotes cannot be empty".to_string());
        }
        let mut unique = BTreeSet::new();
        if remotes.iter().any(|remote| !unique.insert(remote.clone())) {
            return Err("repository remotes must be unique".to_string());
        }
        let observed = match &self.identity {
            RepositoryIdentity::Forge { .. } => &remotes[0],
            RepositoryIdentity::Remote { canonical_remote } => canonical_remote,
            RepositoryIdentity::Local { .. } => return Err("a local Repository cannot declare transport remotes".to_string()),
        };
        if !remotes.contains(observed) {
            return Err(format!("declared remotes do not include observed remote `{observed}`"));
        }
        let canonical_remote = remotes[0].clone();
        if !matches!(self.identity, RepositoryIdentity::Forge { .. }) {
            self.forge = Some(forge_from_canonical_remote(&canonical_remote)?);
        }
        if !matches!(self.identity, RepositoryIdentity::Forge { .. }) {
            self.identity = RepositoryIdentity::Remote { canonical_remote };
        }
        self.remotes = remotes;
        Ok(self)
    }

    /// Record a newly observed live remote without changing Repository identity.
    pub fn update_remotes(mut self, live_remote: impl Into<String>) -> Result<Self, String> {
        let live_remote = crate::canonicalize_repo_url(&live_remote.into())?;
        self.validate_forge_remotes(std::slice::from_ref(&live_remote))?;
        let canonical_remote = match &self.identity {
            RepositoryIdentity::Remote { canonical_remote } => canonical_remote.clone(),
            RepositoryIdentity::Forge { .. } => self.remotes.first().ok_or("forge Repository has no remote")?.clone(),
            RepositoryIdentity::Local { .. } => return Err("a local Repository cannot declare transport remotes".to_string()),
        };
        let mut remotes = vec![live_remote.clone()];
        remotes.extend(self.remotes.into_iter().filter(|remote| remote != &live_remote));
        if !remotes.contains(&canonical_remote) {
            remotes.push(canonical_remote);
        }
        if !matches!(self.identity, RepositoryIdentity::Forge { .. }) {
            self.forge = Some(forge_from_canonical_remote(&live_remote)?);
        }
        self.remotes = remotes;
        Ok(self)
    }

    /// Remove a declared transport remote while preserving the Repository's
    /// stable identity. This is an operator repair operation; observations use
    /// [`Self::update_remotes`] and remain additive.
    pub fn remove_remote(mut self, remote: impl Into<String>) -> Result<Self, String> {
        let remote = crate::canonicalize_repo_url(&remote.into())?;
        match &self.identity {
            RepositoryIdentity::Remote { canonical_remote } if &remote == canonical_remote => {
                return Err(format!("cannot remove stable identity remote `{canonical_remote}`"));
            }
            RepositoryIdentity::Forge { .. } if self.remotes.len() == 1 => {
                return Err("cannot remove the last forge Repository remote".to_string());
            }
            RepositoryIdentity::Local { .. } => return Err("a local Repository cannot declare transport remotes".to_string()),
            _ => {}
        }
        if !self.remotes.iter().any(|declared| declared == &remote) {
            return Err(format!("remote `{remote}` is not declared by this Repository"));
        }
        self.remotes.retain(|declared| declared != &remote);
        if !matches!(self.identity, RepositoryIdentity::Forge { .. }) {
            self.forge =
                Some(forge_from_canonical_remote(self.remotes.first().expect("remote Repository retains its stable identity remote"))?);
        }
        Ok(self)
    }

    pub fn with_declared_remotes(mut self, remotes: impl IntoIterator<Item = impl Into<String>>) -> Result<Self, String> {
        let remotes = remotes.into_iter().map(|remote| crate::canonicalize_repo_url(&remote.into())).collect::<Result<Vec<_>, _>>()?;
        self.validate_forge_remotes(&remotes)?;
        match &self.identity {
            RepositoryIdentity::Remote { canonical_remote } if !remotes.contains(canonical_remote) => {
                return Err(format!("declared remotes do not include stable identity remote `{canonical_remote}`"));
            }
            RepositoryIdentity::Local { .. } => return Err("a local Repository cannot declare transport remotes".to_string()),
            _ => {}
        }
        let mut unique = BTreeSet::new();
        if remotes.is_empty() || remotes.iter().any(|remote| !unique.insert(remote.clone())) {
            return Err("repository remotes must be non-empty and unique".to_string());
        }
        if !matches!(self.identity, RepositoryIdentity::Forge { .. }) {
            self.forge = Some(forge_from_canonical_remote(&remotes[0])?);
        }
        self.remotes = remotes;
        Ok(self)
    }

    pub fn with_stable_identity_from(mut self, stable: &Self) -> Result<Self, String> {
        match (&self.identity, &stable.identity) {
            (
                RepositoryIdentity::Remote { .. } | RepositoryIdentity::Forge { .. },
                RepositoryIdentity::Remote { .. } | RepositoryIdentity::Forge { .. },
            ) => {
                self.identity = stable.identity.clone();
                self.remotes = stable.remotes.clone();
                self.forge = stable.forge.clone();
                Ok(self)
            }
            _ => Err("stable Repository identity can only be applied between remote repositories".to_string()),
        }
    }

    pub fn live_remote(&self) -> Option<&str> {
        self.remotes.first().map(String::as_str)
    }

    pub fn declares_remote(&self, remote: &str) -> bool {
        crate::canonicalize_repo_url(remote).is_ok_and(|remote| self.remotes.contains(&remote))
    }

    pub fn forge(&self) -> Option<&ForgeIdentity> {
        self.forge.as_ref()
    }

    /// Forge identity used for issue-source derivation.
    ///
    /// A live transport may use an SSH alias host while retaining the same
    /// repository path. In that case the stable remote supplies the canonical
    /// service. A changed repository path is a real move and continues to use
    /// the live forge identity.
    pub fn issue_source_forge(&self) -> Option<ForgeIdentity> {
        let live = self.forge.as_ref()?;
        let canonical_remote = match &self.identity {
            RepositoryIdentity::Remote { canonical_remote } => canonical_remote,
            RepositoryIdentity::Forge { .. } => return Some(live.clone()),
            RepositoryIdentity::Local { .. } => return Some(live.clone()),
        };
        let stable = forge_from_canonical_remote(canonical_remote).unwrap_or_else(|_| live.clone());
        if stable.repository == live.repository {
            Some(stable)
        } else {
            Some(live.clone())
        }
    }

    pub fn upstream(&self) -> Option<&RepositoryUpstream> {
        self.upstream.as_ref()
    }

    pub fn is_fork(&self) -> bool {
        self.upstream.as_ref().is_some_and(|upstream| upstream.relation == RepositoryRelation::Fork)
    }

    pub fn allows_reviewless_workflows(&self) -> bool {
        self.allow_reviewless_workflows
    }

    pub fn verification_commands(&self) -> &BTreeMap<String, String> {
        &self.verification_commands
    }

    pub fn vcs(&self) -> &RepositoryVcsSpec {
        &self.vcs
    }

    pub fn change_request(&self) -> &RepositoryProviderPreference {
        &self.change_request
    }

    pub fn with_vcs(mut self, vcs: RepositoryVcsSpec) -> Self {
        self.vcs = vcs;
        self
    }

    pub fn with_change_request(mut self, change_request: RepositoryProviderPreference) -> Self {
        self.change_request = change_request;
        self
    }

    pub fn with_upstream(mut self, url: impl Into<String>, relation: RepositoryRelation) -> Result<Self, String> {
        let url = crate::canonicalize_repo_url(&url.into())?;
        self.upstream = Some(RepositoryUpstream { url, relation });
        Ok(self)
    }

    pub fn with_allow_reviewless_workflows(mut self, allow: bool) -> Self {
        self.allow_reviewless_workflows = allow;
        self
    }

    pub fn with_verification_commands(mut self, commands: BTreeMap<String, String>) -> Self {
        self.verification_commands = commands;
        self
    }

    pub fn verify_key(&self, key: &RepositoryKey) -> Result<(), String> {
        let actual = self.key();
        if &actual == key {
            Ok(())
        } else {
            Err(format!("repository key {key} resolves to identity {}, expected {actual}", identity_description(&self.identity)))
        }
    }

    pub fn leaf_slug(&self) -> String {
        match &self.identity {
            RepositoryIdentity::Forge { repo_name, .. } => repo_name.to_ascii_lowercase(),
            RepositoryIdentity::Remote { canonical_remote } => {
                canonical_remote.split('/').next_back().unwrap_or("repository").trim_end_matches(".git").to_ascii_lowercase()
            }
            RepositoryIdentity::Local { git_common_dir, .. } => std::path::Path::new(git_common_dir)
                .parent()
                .and_then(std::path::Path::file_name)
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or("repository")
                .to_ascii_lowercase(),
        }
    }

    pub fn matches_catalog_target(&self, target: &str) -> bool {
        if self.leaf_slug() == target {
            return true;
        }
        match &self.identity {
            RepositoryIdentity::Forge { owner, repo_name, .. } => target == format!("{owner}/{repo_name}") || self.catalog_slug() == target,
            RepositoryIdentity::Remote { canonical_remote } => {
                self.forge.as_ref().is_some_and(|forge| forge.repository == target)
                    || crate::descriptive_repo_slug(canonical_remote) == target
            }
            RepositoryIdentity::Local { .. } => false,
        }
    }

    pub fn catalog_slug(&self) -> String {
        match &self.identity {
            RepositoryIdentity::Forge { forge_ref, owner, repo_name } => {
                crate::descriptive_repo_slug(&format!("https://{forge_ref}/{owner}/{repo_name}"))
            }
            RepositoryIdentity::Remote { canonical_remote } => crate::descriptive_repo_slug(canonical_remote),
            RepositoryIdentity::Local { .. } => self.leaf_slug(),
        }
    }

    /// Canonical value for the cross-producer `vcs.repo` fact: a forge slug
    /// when one exists, otherwise the globally qualified `host:path`
    /// Repository identity.
    pub fn repo_fact_value(&self) -> String {
        self.forge.as_ref().map_or_else(|| self.qualified_label(), |forge| forge.repository.clone())
    }

    /// Globally qualified, human-readable label suitable for fleet exchange.
    pub fn qualified_label(&self) -> String {
        match &self.identity {
            RepositoryIdentity::Forge { forge_ref, owner, repo_name } => format!("{forge_ref}/{owner}/{repo_name}"),
            RepositoryIdentity::Remote { canonical_remote } => {
                canonical_remote.split_once("://").map_or_else(|| canonical_remote.clone(), |(_, label)| label.to_string())
            }
            RepositoryIdentity::Local { .. } => identity_description(&self.identity),
        }
    }
}

/// Human-readable labels for a repository catalog.
///
/// Repository keys remain opaque identity. Remote presentation uses the
/// forge's `owner/repository` slug; local repositories use their leaf slug.
/// The full readable identity is the fallback when those labels collide.
pub fn repository_display_labels<'a>(
    repositories: impl IntoIterator<Item = (&'a RepositoryKey, &'a RepositorySpec)>,
) -> BTreeMap<RepositoryKey, String> {
    let repositories = repositories.into_iter().collect::<Vec<_>>();
    let candidates = repositories
        .iter()
        .map(|(key, spec)| {
            let label = spec.forge().map_or_else(|| spec.leaf_slug(), |forge| forge.repository.clone());
            ((*key).clone(), label)
        })
        .collect::<BTreeMap<_, _>>();
    let mut candidate_counts = BTreeMap::<String, usize>::new();
    for label in candidates.values() {
        *candidate_counts.entry(label.clone()).or_default() += 1;
    }

    repositories
        .into_iter()
        .map(|(key, spec)| {
            let candidate = &candidates[key];
            let label = if candidate_counts[candidate] == 1 { candidate.clone() } else { spec.qualified_label() };
            (key.clone(), label)
        })
        .collect()
}

/// Short, path-safe repository names, qualified only when names collide.
///
/// Repository keys remain opaque identity and must not leak into paths as the
/// whole directory name. A key prefix is used only as a final disambiguator,
/// after both the URL basename and readable remote-derived slug collide.
pub fn repository_workspace_slugs<'a>(
    repositories: impl IntoIterator<Item = (&'a RepositoryKey, &'a RepositorySpec)>,
) -> BTreeMap<RepositoryKey, String> {
    let repositories = repositories.into_iter().collect::<Vec<_>>();
    let leaf_slugs =
        repositories.iter().map(|(key, spec)| ((*key).clone(), normalize_workspace_slug(&spec.leaf_slug()))).collect::<BTreeMap<_, _>>();
    let mut leaf_slug_counts = BTreeMap::<String, usize>::new();
    for slug in leaf_slugs.values() {
        *leaf_slug_counts.entry(slug.clone()).or_default() += 1;
    }

    let candidates = repositories
        .iter()
        .map(|(key, spec)| {
            let leaf_slug = &leaf_slugs[*key];
            let candidate =
                if leaf_slug_counts[leaf_slug] == 1 { leaf_slug.clone() } else { normalize_workspace_slug(&spec.catalog_slug()) };
            ((*key).clone(), candidate)
        })
        .collect::<BTreeMap<_, _>>();
    let mut candidate_counts = BTreeMap::<String, usize>::new();
    for slug in candidates.values() {
        *candidate_counts.entry(slug.clone()).or_default() += 1;
    }

    candidates
        .into_iter()
        .map(|(key, candidate)| {
            let slug = if candidate_counts[&candidate] == 1 { candidate } else { disambiguate_workspace_slug(&candidate, &key) };
            (key, slug)
        })
        .collect()
}

fn normalize_workspace_slug(candidate: &str) -> String {
    let normalized = candidate
        .chars()
        .map(|character| if character.is_ascii_alphanumeric() { character.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let normalized = if normalized.is_empty() { "repository" } else { &normalized };
    normalized.chars().take(48).collect::<String>().trim_matches('-').to_string()
}

fn disambiguate_workspace_slug(slug: &str, repo_ref: &RepositoryKey) -> String {
    let suffix = repo_ref.0.chars().take(8).collect::<String>();
    let max_base_len = 48_usize.saturating_sub(suffix.len() + 1);
    let base = slug.chars().take(max_base_len).collect::<String>().trim_matches('-').to_string();
    format!("{base}-{suffix}")
}

impl<'de> Deserialize<'de> for RepositorySpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct StoredRepositorySpec {
            identity: RepositoryIdentity,
            #[serde(default)]
            remotes: Vec<String>,
            #[serde(default)]
            forge: Option<ForgeIdentity>,
            #[serde(default)]
            upstream: Option<RepositoryUpstream>,
            #[serde(default)]
            allow_reviewless_workflows: bool,
            #[serde(default)]
            verification_commands: BTreeMap<String, String>,
            #[serde(default)]
            vcs: RepositoryVcsSpec,
            #[serde(default)]
            change_request: RepositoryProviderPreference,
        }

        let stored = StoredRepositorySpec::deserialize(deserializer)?;
        if matches!(stored.identity, RepositoryIdentity::Local { .. }) && !stored.remotes.is_empty() {
            return Err(serde::de::Error::custom("a local Repository cannot declare transport remotes"));
        }
        let mut normalized = match &stored.identity {
            RepositoryIdentity::Forge { forge_ref, owner, repo_name } => {
                if forge_ref.trim().is_empty()
                    || owner.trim().is_empty()
                    || repo_name.trim().is_empty()
                    || repo_name.contains('/')
                    || repo_name.ends_with(".git")
                {
                    return Err(serde::de::Error::custom("forge Repository identity is not normalized"));
                }
                let expected_path = format!("{owner}/{repo_name}");
                if stored.forge.as_ref().is_none_or(|forge| forge.repository != expected_path) {
                    return Err(serde::de::Error::custom("forge Repository must declare its matching service and repository path"));
                }
                let canonical = stored
                    .remotes
                    .iter()
                    .map(|remote| crate::canonicalize_repo_url(remote))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(serde::de::Error::custom)?;
                if canonical != stored.remotes || canonical.iter().collect::<BTreeSet<_>>().len() != canonical.len() {
                    return Err(serde::de::Error::custom("forge Repository remotes must be canonical and unique"));
                }
                let first = stored.remotes.first().ok_or_else(|| serde::de::Error::custom("forge Repository requires a remote"))?;
                RepositorySpec::remote(first).map(|mut spec| {
                    spec.remotes = stored.remotes.clone();
                    spec.identity =
                        RepositoryIdentity::Forge { forge_ref: forge_ref.clone(), owner: owner.clone(), repo_name: repo_name.clone() };
                    spec.forge = stored.forge.clone();
                    spec
                })
            }
            RepositoryIdentity::Remote { canonical_remote } => RepositorySpec::remote(canonical_remote).and_then(|mut spec| {
                let remotes = if stored.remotes.is_empty() { vec![canonical_remote.clone()] } else { stored.remotes.clone() };
                for remote in remotes.iter().rev() {
                    spec = spec.update_remotes(remote)?;
                }
                Ok(spec)
            }),
            RepositoryIdentity::Local { host_ref, git_common_dir } => RepositorySpec::local(host_ref, git_common_dir),
        }
        .map_err(serde::de::Error::custom)?;
        normalized.validate_forge_remotes(&normalized.remotes).map_err(serde::de::Error::custom)?;
        if normalized.identity != stored.identity {
            return Err(serde::de::Error::custom("repository identity is not canonical"));
        }
        if normalized.remotes != stored.remotes && !stored.remotes.is_empty() {
            return Err(serde::de::Error::custom("repository remotes must be canonical, unique, and include the stable identity"));
        }
        if normalized.forge != stored.forge {
            return Err(serde::de::Error::custom("repository forge must be derived from the live remote"));
        }
        if let Some(upstream) = stored.upstream {
            normalized = normalized.with_upstream(&upstream.url, upstream.relation).map_err(serde::de::Error::custom)?;
            if normalized.upstream.as_ref() != Some(&upstream) {
                return Err(serde::de::Error::custom("repository upstream URL must be canonical"));
            }
        }
        normalized.allow_reviewless_workflows = stored.allow_reviewless_workflows;
        normalized.verification_commands = stored.verification_commands;
        normalized.vcs = stored.vcs;
        normalized.change_request = stored.change_request;
        Ok(normalized)
    }
}

fn validate_repository_spec_update(current: &RepositorySpec, requested: &RepositorySpec) -> Result<(), ResourceError> {
    if current.identity != requested.identity {
        return Err(ResourceError::invalid("Repository identity is immutable after creation"));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultBranchProvenance {
    LocalTrunk,
    RemoteSymbolicHead,
    Forge,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DefaultBranchObservation {
    pub branch: String,
    pub provenance: DefaultBranchProvenance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepositoryCheckoutKind {
    Observed,
    Worktree,
    FreshClone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryCheckoutRef {
    pub checkout_ref: String,
    pub kind: RepositoryCheckoutKind,
    pub authority: LifecycleAuthority,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct RepositoryStatus {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub checkouts_by_host: BTreeMap<String, Vec<RepositoryCheckoutRef>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_branch_observations: Vec<DefaultBranchObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryStatusPatch {
    Replace(RepositoryStatus),
}

impl StatusPatch<RepositoryStatus> for RepositoryStatusPatch {
    fn apply(&self, status: &mut RepositoryStatus) {
        match self {
            Self::Replace(replacement) => *status = replacement.clone(),
        }
    }
}

pub fn resolve_default_branch(observations: &[DefaultBranchObservation]) -> (Option<String>, Vec<String>) {
    let mut diagnostics = Vec::new();
    let all_branches = observations.iter().map(|observation| observation.branch.as_str()).collect::<BTreeSet<_>>();
    if all_branches.len() > 1 {
        diagnostics.push(format!("default branch observations disagree: {}", all_branches.into_iter().collect::<Vec<_>>().join(", ")));
    }

    for provenance in [DefaultBranchProvenance::Forge, DefaultBranchProvenance::RemoteSymbolicHead, DefaultBranchProvenance::LocalTrunk] {
        let candidates = observations
            .iter()
            .filter(|observation| observation.provenance == provenance)
            .map(|observation| observation.branch.clone())
            .collect::<BTreeSet<_>>();
        if candidates.len() == 1 {
            return (candidates.into_iter().next(), diagnostics);
        }
        if candidates.len() > 1 {
            diagnostics.push(format!("ambiguous {provenance:?} default branch observations"));
            return (None, diagnostics);
        }
    }
    (None, diagnostics)
}

/// The host of a URL (`https://github.com/a/b` gives `github.com`), or the whole string when it has
/// no scheme.
fn service_host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

fn forge_from_canonical_remote(canonical_remote: &str) -> Result<ForgeIdentity, String> {
    let (scheme, rest) =
        canonical_remote.split_once("://").ok_or_else(|| format!("canonical repository remote has no scheme: {canonical_remote}"))?;
    let (host, repository) =
        rest.split_once('/').ok_or_else(|| format!("canonical repository remote has no repository path: {canonical_remote}"))?;
    Ok(ForgeIdentity { service_url: format!("{scheme}://{host}"), repository: repository.to_string() })
}

fn normalize_absolute_path(path: &std::path::Path) -> Result<String, String> {
    let mut normalized = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            std::path::Component::RootDir => normalized.push(std::path::MAIN_SEPARATOR.to_string()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !normalized.pop() {
                    return Err(format!("path escapes its root: {}", path.display()));
                }
            }
            std::path::Component::Normal(component) => normalized.push(component),
        }
    }
    Ok(normalized.to_string_lossy().into_owned())
}

fn identity_description(identity: &RepositoryIdentity) -> String {
    match identity {
        RepositoryIdentity::Forge { forge_ref, owner, repo_name } => format!("{forge_ref}/{owner}/{repo_name}"),
        RepositoryIdentity::Remote { canonical_remote } => canonical_remote.clone(),
        RepositoryIdentity::Local { host_ref, git_common_dir } => format!("{host_ref}:{git_common_dir}"),
    }
}

fn ssh_remote_host(remote: &str) -> Option<&str> {
    let host = if let Some(rest) = remote.strip_prefix("ssh://") {
        let authority = rest.split('/').next()?;
        authority.rsplit_once('@').map_or(authority, |(_, host)| host)
    } else if remote.contains("://") {
        return None;
    } else {
        let (authority, path) = remote.split_once(':')?;
        if path.is_empty() {
            return None;
        }
        authority.rsplit_once('@').map_or(authority, |(_, host)| host)
    };
    Some(host)
}

#[cfg(test)]
mod fact_dialect_tests {
    use super::RepositorySpec;

    #[test]
    fn repo_fact_uses_forge_slug_with_host_path_fallback() {
        let forge = RepositorySpec::remote("https://github.com/flotilla-org/flotilla.git").expect("forge repository");
        let local = RepositorySpec::local("feta", "/srv/flotilla/.git").expect("local repository");

        assert_eq!(forge.repo_fact_value(), "flotilla-org/flotilla");
        assert_eq!(local.repo_fact_value(), "feta:/srv/flotilla/.git");
    }

    #[test]
    fn operator_can_remove_a_wrong_secondary_remote() {
        let stable = "https://github.com/flotilla-org/flotilla";
        let wrong = "https://github.com/wrong/flotilla";
        let spec = RepositorySpec::remote(stable)
            .expect("repository")
            .with_declared_remotes([wrong, stable])
            .expect("remote declaration")
            .remove_remote(wrong)
            .expect("remove wrong remote");

        assert_eq!(spec.remotes(), [stable]);
        assert_eq!(spec.live_remote(), Some(stable));
        assert_eq!(spec.forge().expect("forge").repository, "flotilla-org/flotilla");
    }

    #[test]
    fn operator_cannot_remove_the_stable_identity_remote() {
        let stable = "https://github.com/flotilla-org/flotilla";
        let error = RepositorySpec::remote(stable).expect("repository").remove_remote(stable).expect_err("stable remote removal");
        assert!(error.contains("stable identity remote"));
    }
}

#[cfg(test)]
mod prefixed_service_tests {
    use super::*;
    use hegel::generators as gs;

    // A declared Forge repository round-trips without treating its installation
    // prefix as part of the owner. Invalid owner changes are still refused.
    #[hegel::test]
    fn prefixed_forge_repository_round_trips(tc: hegel::TestCase) {
        // Cover root, single/nested prefixes and a prefix equal to the owner.
        let prefixes = ["", "/forge", "/team", "/forge/nested"];
        let prefix = prefixes[tc.draw(gs::integers::<usize>().min_value(0).max_value(prefixes.len() - 1))];
        let forge = crate::ForgeSpec::builder()
            .forge_id("lab".into())
            .kind(crate::ForgeKind::Forgejo)
            .hosts(BTreeSet::from(["lab.example".into()]))
            .https_url(format!("https://lab.example{prefix}"))
            .git_ssh_host("ssh-lab".into())
            .build();
        let spec = RepositorySpec::remote(format!("https://lab.example{prefix}/team/repo"))
            .expect("remote")
            .on_forge(&forge)
            .expect("logical forge");
        let encoded = serde_json::to_value(&spec).expect("encode");
        let decoded: RepositorySpec = serde_json::from_value(encoded).expect("decode prefixed service");
        assert_eq!(decoded, spec);
        assert_eq!(decoded.forge().expect("forge").repository, "team/repo");
        assert!(decoded.with_remotes([format!("https://lab.example{prefix}/other/repo")]).is_err());
    }
}

#[cfg(test)]
mod slug_component_tests {
    use super::{repository_workspace_slugs, workspace_slugs, RepositorySpec};

    fn spec(url: &str) -> RepositorySpec {
        RepositorySpec::remote(url).expect("remote")
    }

    // Behaviour: repositories whose leaf slugs differ as written but collide once normalized hold
    // a workspace slug in common, so the index finds each as the other's peer.
    #[test]
    fn leaf_slugs_that_collide_only_once_normalized_share_an_indexed_slug() {
        let (a, b, unrelated) =
            (spec("https://example.com/x/foo.bar.git"), spec("https://example.com/y/foo_bar.git"), spec("https://example.com/z/other.git"));
        assert!(!workspace_slugs(&a).is_disjoint(&workspace_slugs(&b)));
        assert!(workspace_slugs(&a).is_disjoint(&workspace_slugs(&unrelated)));
        let (ka, kb) = (a.key(), b.key());
        let slugs = repository_workspace_slugs([(&ka, &a), (&kb, &b)]);
        assert_ne!(slugs[&ka], slugs[&kb]);
    }
}

#[cfg(test)]
mod mirror_remote_tests {
    use super::*;

    fn github() -> crate::ForgeSpec {
        crate::ForgeSpec::builder()
            .forge_id("github".into())
            .kind(crate::ForgeKind::Github)
            .hosts(BTreeSet::from(["github.com".into()]))
            .https_url("https://github.com".into())
            .git_ssh_host("github.com".into())
            .build()
    }

    // Behaviour: a repository that also lists a mirror on another service (the lab Forgejo's
    // `lab/flotilla`) takes its forge identity, and the record that writes reads back. A fleet
    // store held such a record; a daemon starting over it wrote one it could not decode.
    #[test]
    fn a_forge_repository_with_a_mirror_on_another_service_round_trips() {
        let spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla")
            .expect("remote")
            .with_declared_remotes(["https://github.com/flotilla-org/flotilla", "https://forgejo.lab.flotilla.work/lab/flotilla"])
            .expect("mirror declared")
            .on_forge(&github())
            .expect("forge identity");
        let decoded: RepositorySpec = serde_json::from_value(serde_json::to_value(&spec).expect("encode")).expect("decode");
        assert_eq!(decoded, spec);
        assert_eq!(decoded.remotes(), ["https://github.com/flotilla-org/flotilla", "https://forgejo.lab.flotilla.work/lab/flotilla"]);
    }

    // Behaviour: a remote on the forge's own service that names another repository is still refused.
    #[test]
    fn a_remote_on_the_forge_naming_another_repository_is_refused() {
        let spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("remote").on_forge(&github()).expect("forge");
        assert!(spec.with_declared_remotes(["https://github.com/flotilla-org/flotilla", "https://github.com/other/flotilla"]).is_err());
    }
}
