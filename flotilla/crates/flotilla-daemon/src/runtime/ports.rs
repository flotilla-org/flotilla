//! Core controller ports and environment-routing Clone/Checkout adapters.

use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::{Arc, Mutex as StdMutex, Weak},
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_core::in_process::{
    github_readers::{reader_identity, GithubTokenSource},
    InProcessDaemon, OperatorReconciler,
};
use flotilla_credentials::{CloneDelivery, CredentialStore};
use flotilla_crew::reconcilers::vessel::WorktreeMetadataResolver;
use flotilla_discovery::observation_credentials::GithubReader;
use flotilla_protocol::RepoSelector;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provisioning::checkout_runtime::{
    removal_source_path, removal_target_path, ChangeRequestObservations, CheckoutControllerRuntime, CheckoutRemoval,
    CheckoutRemovalOutcome, PreparedCheckout, RemovalOwner,
};
use flotilla_provisioning::reconcilers::clone::runtime::CloneControllerRuntime;
use flotilla_provisioning::reconcilers::{CloneRuntime, ForgeDefaultBranchResolver};
use flotilla_resources::{canonicalize_repo_url, CloneCredentials, Forge, ForgeIdentity};
use flotilla_vcs::vcs::CheckoutMaterialisationError;
use flotilla_vcs::vcs::CheckoutRegistration;
use flotilla_vcs::vcs::{GitToken, WorktreeMetadata};
use tracing::warn;

use super::credential_delivery::Delivery;
use super::state::ControllerRuntimeState;
use crate::resource_manifest::ResourceManifestReconciler;

pub(super) struct RuntimeOperatorReconciler {
    /// Weak: the daemon holds its reconciler, and the runtime's state holds the daemon.
    pub(super) state: Weak<ControllerRuntimeState>,
    pub(super) manifests: Option<flotilla_config::ResourceManifestsConfig>,
    pub(super) local_root: String,
    /// This host's fleet, which the charter must name (#4980).
    pub(super) fleet: Option<String>,
}

#[async_trait]
impl OperatorReconciler for RuntimeOperatorReconciler {
    async fn reconcile_now(&self, namespace: &str, kind: &str, name: &str) -> Result<String, String> {
        let state = self.state.upgrade().ok_or("the daemon's runtime has stopped")?;
        let normalized = kind.to_ascii_lowercase().replace(['_', '-'], "");
        match normalized.as_str() {
            "manifestroot" | "manifestroots" => {
                let roots = state.daemon.manifest_roots();
                let root = roots.root(namespace, name).await?.ok_or_else(|| format!("ManifestRoot {name} not found"))?;
                if root.spec.host != self.local_root {
                    return Err(format!("manifest root `{name}` is owned by another host; run `flotilla reconcile` there"));
                }
                let manifests = self.manifests.as_ref().ok_or_else(|| "manifest reconciliation is not configured".to_string())?;
                if root.spec.path != manifests.dir.to_string_lossy() || root.spec.source != manifests.source || root.spec.binding != manifests.binding {
                    return Err(format!("manifest root `{name}` does not match the declared source"));
                }
                let mut reconciler =
                    ResourceManifestReconciler::new(state.daemon.resource_reads(), roots, state.daemon.charter_authoring(), namespace, manifests.dir.clone())
                        .with_declared_source(manifests.source.clone(), manifests.reconciler_root.clone())
                        .with_binding(manifests.binding.clone())
                        .with_vcs(if manifests.binding.is_some() { state.daemon.local_charter_vcs()? }
                            else { state.daemon.local_vcs_for_checkout(&manifests.dir).await? })
                        .with_follow_cache(crate::resource_manifest::manifest_follow_cache(state.config.state_dir().as_path()))
                        .with_fleet(self.fleet.clone())
                        .with_people(Arc::clone(state.daemon.fleet_people()))
                        .with_project_operations(state.daemon.clone());
                let report = reconciler.reconcile_once().await?;
                Ok(format!(
                    "manifest root {name}: {} created, {} updated, {} unchanged, {} errors",
                    report.created,
                    report.updated,
                    report.unchanged,
                    report.errors.len()
                ))
            }
            "repository" | "repositories" | "repo" => {
                state.daemon.refresh_strict(&RepoSelector::Query(name.to_string())).await?;
                Ok(format!("Repository/{name} refreshed"))
            }
            "clone" | "clones" => {
                // An ended clone starts its next launch; a live one is tried again when what it
                // waits on changes, so there is nothing to wake.
                let reads = state.daemon.lifecycle_reads();
                let clone = flotilla_resources::clone_records::launched(name).to_owned();
                let renewal = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.clones()?.renew(&clone)))
                    .await
                    .map_err(|error| format!("renew clone: {error}"))??;
                Ok(match renewal {
                    flotilla_resources::clone_records::CloneRenewal::Started(launch) => format!("Clone/{name}: launch {launch} requested"),
                    flotilla_resources::clone_records::CloneRenewal::Live(record) if record.reading.is_ready() => {
                        format!("Clone/{name} is already ready")
                    }
                    flotilla_resources::clone_records::CloneRenewal::Live(record) => {
                        format!("Clone/{name} has not ended ({:?}); it is tried again when what it waits on changes", record.reading)
                    }
                })
            }
            "credentialdelivery" | "workcredential" | "workcredentials" => {
                Ok(match state.credential_events.deliver(name).await? {
                    Delivery::Made => format!("CredentialDelivery/{name} reconciled"),
                    Delivery::Owed(why) => format!("CredentialDelivery/{name} is not delivered yet, and is tried again on its own: {why}"),
                })
            }
            // Convoy is woken by the daemon itself (`InProcessDaemon::wake_convoy`).
            _ => Err(format!(
                "resource kind `{kind}` is not one `flotilla reconcile` acts on; expected Clone, Convoy, CredentialDelivery, ManifestRoot, or Repository"
            )),
        }
    }
}

/// Granted projects' GitHub is read with tokens the credential store mints and renews.
pub(super) struct StoreReadTokens(pub(super) Arc<CredentialStore>);

#[async_trait]
impl GithubTokenSource for StoreReadTokens {
    async fn read_token(&self, credential: &str, repositories: &BTreeSet<String>) -> Result<String, String> {
        self.0.github_read_token(credential, repositories).await
    }
    async fn rejected(&self, credential: &str, repositories: &BTreeSet<String>, token: &str) {
        self.0.github_read_token_rejected(credential, repositories, token).await
    }
    async fn charter_token(&self, repository: &str) -> Result<GitToken, String> {
        let value = self.0.charter_read_token(repository).await?;
        Ok(GitToken { credential: flotilla_credentials::CHARTER_CREDENTIAL.into(), value })
    }
    async fn charter_token_rejected(&self, repository: &str, token: &str) {
        self.0.charter_read_token_rejected(repository, token).await
    }
}

/// Process-local six-hour successes, keyed by service/repository. Per-key locks
/// coalesce concurrent prepares without blocking unrelated repositories.
/// [Workload note](https://github.com/flotilla-org/flotilla/blob/main/docs/implementation-choices/forge-budget-bleed.md).
pub(super) struct GhForgeDefaultBranchResolver {
    runner: Arc<dyn CommandRunner>,
    /// Says which credential reads a repository; without it the host login does.
    readers: Option<Arc<InProcessDaemon>>,
    cache: StdMutex<DefaultBranchCache>,
}
#[derive(Default)]
struct DefaultBranchCache {
    last_prune: Option<tokio::time::Instant>,
    /// By service, repository and the credential that read it.
    entries: HashMap<(String, String, Option<String>), Arc<tokio::sync::Mutex<BranchLookup>>>,
}
#[derive(Default)]
struct BranchLookup {
    success: Option<(tokio::time::Instant, String)>,
    retry_at: Option<DateTime<Utc>>,
}
impl GhForgeDefaultBranchResolver {
    pub(super) fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner, readers: None, cache: Default::default() }
    }

    pub(super) fn with_readers(mut self, daemon: Arc<InProcessDaemon>) -> Self {
        self.readers = Some(daemon);
        self
    }
}
#[async_trait]
impl ForgeDefaultBranchResolver for GhForgeDefaultBranchResolver {
    #[tracing::instrument(name = "repository_default_branch", skip_all)]
    async fn default_branch(&self, forge: &ForgeIdentity) -> Result<Option<String>, String> {
        if forge.service_url.trim_end_matches('/') != "https://github.com" {
            return Ok(None);
        }
        let reader = match &self.readers {
            Some(daemon) => daemon.github_reader(&forge.service_url, &forge.repository).await?,
            None => GithubReader::HostLogin,
        };
        let identity = reader_identity(&reader);
        let key = (forge.service_url.trim_end_matches('/').to_string(), forge.repository.clone(), reader.credential().map(str::to_owned));
        let lookup = {
            let mut cache = self.cache.lock().expect("default branch cache lock");
            let now = tokio::time::Instant::now();
            // A concurrent Arc drop can only retain an idle entry for one extra
            // pruning pass. Removing the map's Arc never invalidates a caller's Arc.
            if cache.last_prune.is_none_or(|at| now.duration_since(at) >= std::time::Duration::from_secs(60)) {
                cache.entries.retain(|_, entry| {
                    Arc::strong_count(entry) > 1
                        || entry.try_lock().map_or(true, |lookup| {
                            lookup.success.as_ref().is_some_and(|(expires, _)| *expires > now)
                                || lookup.retry_at.is_some_and(|at| at > flotilla_resources::clock::now())
                        })
                });
                cache.last_prune = Some(now);
            }
            Arc::clone(cache.entries.entry(key).or_default())
        };
        let mut lookup = lookup.lock().await;
        if let Some((_, branch)) = lookup.success.as_ref().filter(|(at, _)| *at > tokio::time::Instant::now()) {
            return Ok(Some(branch.clone()));
        }
        lookup.success = None;
        if let Some(retry_at) = lookup.retry_at.filter(|at| *at > flotilla_resources::clock::now()) {
            return Err(format!("github rate limited (budget=REST core, identity={identity}, retry_at={})", retry_at.to_rfc3339()));
        }
        lookup.retry_at = None;
        let endpoint = format!("repos/{}", forge.repository);
        let output = match reader
            .runner(&self.runner)
            .run("gh", &["api", &endpoint, "--jq", ".default_branch"], Path::new("/"), &ChannelLabel::Default)
            .await
        {
            Ok(output) => output,
            Err(error) => {
                lookup.retry_at = error
                    .strip_prefix("github rate limited (")
                    .and_then(|fields| fields.strip_suffix(')'))
                    .and_then(|fields| fields.rsplit_once("retry_at="))
                    .and_then(|(_, deadline)| deadline.parse().ok());
                return Err(error);
            }
        };
        let branch = output.trim();
        if branch.is_empty() {
            return Ok(None);
        }
        // Owner-ruled TTL: branch changes can lag six hours; a repository rename
        // with a new service/repository key is a cache miss immediately.
        lookup.success = Some((tokio::time::Instant::now() + std::time::Duration::from_secs(6 * 60 * 60), branch.to_string()));
        Ok(Some(branch.to_string()))
    }
}

/// Any forge's default branch, as its Git remote advertises HEAD to the daemon's identity for the
/// forge. A fresh host has no checkout or clone of a repository to observe it from, and a project
/// is not ready to dispatch until its repositories' default branches resolve.
pub(super) struct GitForgeDefaultBranchResolver {
    daemon: Arc<InProcessDaemon>,
    /// Successes by remote URL, kept as long as the GitHub resolver keeps its own.
    resolved: StdMutex<HashMap<String, (tokio::time::Instant, String)>>,
}

impl GitForgeDefaultBranchResolver {
    pub(super) fn new(daemon: Arc<InProcessDaemon>) -> Self {
        Self { daemon, resolved: Default::default() }
    }
}

#[async_trait]
impl ForgeDefaultBranchResolver for GitForgeDefaultBranchResolver {
    #[tracing::instrument(name = "repository_default_branch_git", skip_all)]
    async fn default_branch(&self, forge: &ForgeIdentity) -> Result<Option<String>, String> {
        let url = forge.url();
        let now = tokio::time::Instant::now();
        {
            let mut resolved = self.resolved.lock().expect("default branch cache lock");
            resolved.retain(|_, (expires, _)| *expires > now);
            if let Some((_, branch)) = resolved.get(&url) {
                return Ok(Some(branch.clone()));
            }
        }
        // Git here signs in as this host, which never reads for a granted project.
        if self.daemon.github_reader(&forge.service_url, &forge.repository).await?.credential().is_some() {
            return Ok(None);
        }
        let runner = self.daemon.local_forge_git_runner().ok_or("the local environment has no command runner")?;
        let branch = flotilla_vcs::vcs::remote_default_branch(runner.as_ref(), &url).await?;
        if let Some(branch) = &branch {
            let expires = now + std::time::Duration::from_secs(6 * 60 * 60);
            self.resolved.lock().expect("default branch cache lock").insert(url, (expires, branch.clone()));
        }
        Ok(branch)
    }
}

/// How long one resolver may take: a start may be waiting for what it comes to.
const DEFAULT_BRANCH_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// The first resolver that knows the forge answers. A failing resolver does
/// not hide a later one's answer; its error is reported only when none answers.
pub(super) struct ChainedForgeDefaultBranchResolver(pub(super) Vec<Arc<dyn ForgeDefaultBranchResolver>>);

#[async_trait]
impl ForgeDefaultBranchResolver for ChainedForgeDefaultBranchResolver {
    async fn default_branch(&self, forge: &ForgeIdentity) -> Result<Option<String>, String> {
        let mut first_error = None;
        for resolver in &self.0 {
            let answered = tokio::time::timeout(DEFAULT_BRANCH_DEADLINE, resolver.default_branch(forge)).await;
            let answered =
                answered.unwrap_or_else(|_| Err(format!("{} did not answer within {DEFAULT_BRANCH_DEADLINE:?}", forge.service_url)));
            match answered {
                Ok(Some(branch)) => return Ok(Some(branch)),
                Ok(None) => {}
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok(None), Err)
    }
}

pub(super) struct RoutingCloneRuntime {
    pub(super) state: Arc<ControllerRuntimeState>,
}

impl RoutingCloneRuntime {
    pub(super) async fn runtime_for(&self, env_ref: &str, checkout: &str) -> Result<CloneControllerRuntime, String> {
        let environment = self
            .state
            .daemon
            .resolve_environment_ref(env_ref)
            .ok_or_else(|| format!("command runner unavailable for clone environment {env_ref}"))?;
        let vcs = self.state.daemon.vcs_for_checkout(&environment.id, Path::new(checkout)).await?;
        let runner = environment.runner;
        let namespace = self.state.daemon.provisioning_namespace().await;
        let forges = self
            .state
            .daemon
            .resource_reads()
            .listed::<Forge>()
            .listed(&namespace)
            .await
            .map_err(|error| format!("list Forge definitions: {error}"))?
            .into_iter()
            .map(|forge| forge.object.spec)
            .collect();
        Ok(CloneControllerRuntime::new(runner, Some(vcs), Arc::clone(&self.state.clone_flights), forges))
    }
}

#[async_trait]
impl CloneRuntime for RoutingCloneRuntime {
    async fn clone_and_inspect(&self, repo_url: &str, target_path: &str) -> Result<Option<String>, String> {
        self.runtime_for(&self.state.host_direct_environment_name, target_path).await?.clone_and_inspect(repo_url, target_path).await
    }

    async fn inspect_existing(&self, target_path: &str) -> Result<Option<String>, String> {
        self.runtime_for(&self.state.host_direct_environment_name, target_path).await?.inspect_existing(target_path).await
    }

    async fn clone_and_inspect_in(&self, env_ref: &str, repo_url: &str, target_path: &str) -> Result<Option<String>, String> {
        self.runtime_for(env_ref, target_path).await?.clone_and_inspect(repo_url, target_path).await
    }

    async fn inspect_existing_in(&self, env_ref: &str, target_path: &str) -> Result<Option<String>, String> {
        self.runtime_for(env_ref, target_path).await?.inspect_existing(target_path).await
    }
}

/// The replicated observations of change requests a checkout's commits are judged landed against.
pub(super) fn change_request_observations(state: &ControllerRuntimeState) -> ChangeRequestObservations {
    let reads = state.daemon.resource_reads();
    ChangeRequestObservations::new(reads.queried(), reads.queried(), &state.namespace)
}

pub(super) struct RoutingCheckoutRuntime {
    pub(super) state: Arc<ControllerRuntimeState>,
    pub(super) change_requests: Option<ChangeRequestObservations>,
}

#[async_trait]
impl WorktreeMetadataResolver for RoutingCheckoutRuntime {
    async fn worktree_metadata(&self, env_ref: &str, target: &str) -> Result<WorktreeMetadata, String> {
        let runtime = self.runtime_for(env_ref, target).await?;
        runtime.vcs(target)?.worktree_metadata(Path::new(target)).await
    }
    async fn owner(&self, env_ref: &str, target: &str) -> Result<flotilla_resources::EnvironmentUser, String> {
        use std::os::unix::fs::MetadataExt;
        if env_ref != self.state.host_direct_environment_name {
            return Err(format!("worktree {target} is not on this host"));
        }
        let metadata = tokio::fs::metadata(target).await.map_err(|error| format!("inspect worktree {target}: {error}"))?;
        Ok(flotilla_resources::EnvironmentUser { uid: metadata.uid(), gid: metadata.gid() })
    }
}

impl RoutingCheckoutRuntime {
    /// The VCS a fresh clone runs through. A clone whose repository has grants
    /// gets them delivered into its environment first, as a crew session's are,
    /// and its Git runs with the delivered environment (#4218).
    pub(super) async fn fresh_clone_vcs(
        &self,
        env_ref: &str,
        url: &str,
        target: &str,
        credentials: &CloneCredentials,
    ) -> Result<(Arc<dyn flotilla_vcs::vcs::Vcs>, Option<CloneDelivery>), String> {
        if credentials.is_empty() {
            return Ok((self.runtime_for(env_ref, target).await?.vcs(target)?, None));
        }
        let environment = self
            .state
            .daemon
            .resolve_environment_ref(env_ref)
            .ok_or_else(|| format!("checkout environment {env_ref} is unavailable on this host"))?;
        let store = self.state.credential_store.as_ref().ok_or("host-local credential store unavailable for clone delivery")?;
        let delivery = store
            .prepare_clone(env_ref, target, credentials, environment.runner)
            .await
            .map_err(|error| refused_clone_grant(url, credentials, &error))?;
        // The same Git clone over the same environment runner as the discovered
        // VCS: a fresh clone uses only its runner, never its checkout strategy.
        Ok((Arc::new(flotilla_vcs::vcs::FlotillaVcs::fresh_clone(Arc::clone(&delivery.runner))), Some(delivery)))
    }

    pub(super) async fn runtime_for(&self, env_ref: &str, checkout: &str) -> Result<CheckoutControllerRuntime, String> {
        let environment = self
            .state
            .daemon
            .resolve_environment_ref(env_ref)
            .ok_or_else(|| format!("checkout environment {env_ref} is unavailable on this host"))?;
        let vcs = self.state.daemon.vcs_for_checkout(&environment.id, Path::new(checkout)).await?;
        Ok(CheckoutControllerRuntime::new(environment.runner, Some(vcs), self.change_requests.clone()))
    }

    /// A runtime for a host clone a vessel can write, with no VCS discovered at it:
    /// discovery would run host Git in a clone whose configuration the vessel
    /// chooses (#4567). The runtime inspects it without Git until #4606.
    pub(super) fn vessel_owned_runtime(&self, env_ref: &str) -> Result<CheckoutControllerRuntime, String> {
        let environment = self
            .state
            .daemon
            .resolve_environment_ref(env_ref)
            .ok_or_else(|| format!("checkout environment {env_ref} is unavailable on this host"))?;
        Ok(CheckoutControllerRuntime::new(environment.runner, None, self.change_requests.clone()))
    }
}

/// This host's checkout work in its environments, for the engine's Checkout controller (#3108).
impl RoutingCheckoutRuntime {
    pub(super) async fn protect_worktree_in(&self, env_ref: &str, clone_path: &str, target: &str, reason: &str) -> Result<(), String> {
        let runtime = self.runtime_for(env_ref, clone_path).await?;
        let vcs = runtime.vcs(clone_path)?;
        vcs.checkout_registration(target, CheckoutRegistration::Protect { reason }).await
    }

    pub(super) async fn checkout_path_exists_in(&self, env_ref: &str, path: &str) -> Result<Option<bool>, String> {
        if env_ref != self.state.host_direct_environment_name {
            return Ok(None);
        }
        // `test -e` conflates ENOENT with permission failures. Only the host's
        // filesystem error can make absence authoritative for teardown.
        match tokio::fs::symlink_metadata(path).await {
            Ok(_) => Ok(Some(true)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Some(false)),
            Err(error) => Err(format!("inspect worktree path {path}: {error}")),
        }
    }

    pub(super) async fn create_worktree_in(
        &self,
        env_ref: &str,
        clone_path: &str,
        branch: &str,
        base_ref: Option<&str>,
        target_path: &str,
        registration_reason: &str,
    ) -> Result<PreparedCheckout, CheckoutMaterialisationError> {
        let runtime = self.runtime_for(env_ref, clone_path).await?;
        let vcs = runtime.vcs(clone_path)?;
        let materialisation = vcs.materialise_checkout(branch, base_ref, target_path, registration_reason).await?;
        Ok(PreparedCheckout { commit: materialisation.commit, branch_provenance: materialisation.provenance })
    }

    pub(super) async fn create_local_clone_in(
        &self,
        env_ref: &str,
        request: flotilla_vcs::vcs::LocalCloneRequest<'_>,
    ) -> Result<(PreparedCheckout, Option<String>), String> {
        self.runtime_for(env_ref, request.source).await?.create_local_clone(request).await
    }

    pub(super) async fn create_fresh_clone_in(
        &self,
        env_ref: &str,
        repo_url: &str,
        branch: &str,
        base_ref: Option<&str>,
        target_path: &str,
        credentials: &CloneCredentials,
    ) -> Result<PreparedCheckout, String> {
        let (vcs, delivery) = self.fresh_clone_vcs(env_ref, repo_url, target_path, credentials).await?;
        let materialised = vcs.materialise_fresh_clone(repo_url, branch, base_ref, target_path).await;
        finish_clone_delivery(delivery, target_path).await;
        let materialisation = materialised.map_err(|error| unauthorised_clone(repo_url, credentials, error))?;
        Ok(PreparedCheckout { commit: materialisation.commit, branch_provenance: materialisation.provenance })
    }

    pub(super) async fn remove_checkout_in(
        &self,
        env_ref: &str,
        removal: &CheckoutRemoval,
        owner: &RemovalOwner,
    ) -> Result<CheckoutRemovalOutcome, String> {
        // Shared by every namespace and execution environment on this daemon.
        // Hold capacity through saving work and every deletion in the
        // removal, releasing it on success, failure, or cancellation.
        let _permit = self.state.checkout_removals.acquire().await.map_err(|error| error.to_string())?;
        let runtime = match removal {
            CheckoutRemoval::LocalClone { .. } => self.vessel_owned_runtime(env_ref)?,
            _ => self.runtime_for(env_ref, removal_source_path(removal)).await?,
        };
        // An environment's reference clone is mounted read-only; its host clone keeps the work.
        // Without one, a clone's work goes to this host's own clone of its repository (#5106).
        let keeping = match (self.reference_keeper(env_ref), removal) {
            (None, CheckoutRemoval::FreshClone { target_path }) => self.managed_keeper(owner, env_ref, target_path).await?,
            (keeping, _) => keeping,
        };
        let keeper =
            keeping.as_ref().map(|(runner, clone)| flotilla_vcs::vcs::SavedWorkKeeper { runner: runner.as_ref(), clone: clone.as_path() });
        // Discovered checkouts are at physical paths of this host, which one that is gone no longer
        // resolves to; a path in another environment names nothing on this host.
        let target = (env_ref == self.state.host_direct_environment_name)
            .then(|| flotilla_paths::path_context::canonical_or_original(Path::new(removal_target_path(removal))));
        let outcome = runtime.remove_checkout_keeping(removal, owner, keeper).await?;
        if let Some(target) = target {
            self.state.daemon.discovered_checkouts().forget_removed(&target);
        }
        Ok(outcome)
    }

    /// Whether the clone at `path` in environment `env_ref` holds work its removal would save.
    pub(super) async fn clone_holds_unsaved_in(&self, env_ref: &str, path: &str, owner: &RemovalOwner) -> Result<bool, String> {
        self.runtime_for(env_ref, path).await?.clone_holds_unsaved(path, owner).await
    }

    /// This host's managed clone of the repository `owner`'s checkout is of, with the runner that
    /// reaches it; none where the host holds none but the checkout itself.
    async fn managed_keeper(
        &self,
        owner: &RemovalOwner,
        env_ref: &str,
        checkout: &str,
    ) -> Result<Option<(Arc<dyn CommandRunner>, std::path::PathBuf)>, String> {
        let Some(repository) = owner.repository_url.as_deref().and_then(|url| canonicalize_repo_url(url).ok()) else {
            return Ok(None);
        };
        let Some(runner) = self.state.daemon.local_command_runner() else { return Ok(None) };
        let reads = self.state.daemon.lifecycle_reads();
        let mut clones = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.clones()?.here()))
            .await
            .map_err(|error| format!("read this host's clones: {error}"))??;
        let host = &self.state.host_direct_environment_name;
        clones.retain(|clone| {
            clone.reading.is_ready()
                && clone.spec.env_ref == *host
                && !(env_ref == host && clone.spec.path == checkout)
                && canonicalize_repo_url(&clone.spec.url).is_ok_and(|url| url == repository)
        });
        // One flotilla cloned before one it found, then by name: every removal picks the same.
        clones.sort_by(|a, b| (a.discovered, &a.name).cmp(&(b.discovered, &b.name)));
        Ok(clones.into_iter().next().map(|clone| (runner, std::path::PathBuf::from(clone.spec.path))))
    }

    /// This host's clone behind environment `env_ref`'s reference mount, with the runner that
    /// reaches it; none for an environment without one.
    fn reference_keeper(&self, env_ref: &str) -> Option<(Arc<dyn CommandRunner>, std::path::PathBuf)> {
        let environment = self.state.daemon.resolve_environment_ref(env_ref)?;
        let reference = flotilla_paths::path_context::ExecutionEnvironmentPath::new(flotilla_vcs::providers::clone::REFERENCE_CLONE_DIR);
        let host = self.state.daemon.environment_manager().resolve_environment_path_to_host_path(&environment.id, &reference)?;
        Some((self.state.daemon.local_command_runner()?, host.path))
    }
}

/// Git's own words when a forge asks for a sign-in the clone cannot give.
const GIT_SIGN_IN_REFUSALS: &[&str] =
    &["could not read Username", "could not read Password", "terminal prompts disabled", "Authentication failed"];
/// What GitHub says both of a missing repository and of a private one the clone cannot see.
const GIT_NOT_FOUND: &str = "Repository not found";

/// The clone's environment file holds raw tokens; it goes once the clone's Git is done.
pub(super) async fn finish_clone_delivery(delivery: Option<CloneDelivery>, target: &str) {
    let Some(delivery) = delivery else { return };
    if let Err(error) = delivery.finish().await {
        warn!(%target, %error, "could not remove a clone's credential environment file");
    }
}

fn clone_forge(url: &str) -> String {
    canonicalize_repo_url(url)
        .ok()
        .and_then(|canonical| canonical.split_once("://").and_then(|(_, rest)| rest.split('/').next().map(str::to_string)))
        .unwrap_or_else(|| url.to_string())
}

fn clone_grants(credentials: &CloneCredentials) -> String {
    credentials.refs.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ")
}

/// A grant whose delivery failed: name the repository, its forge and the grant.
fn refused_clone_grant(url: &str, credentials: &CloneCredentials, error: &str) -> String {
    format!("cannot clone {url}: delivering its granted credentials {} for {} failed: {error}", clone_grants(credentials), clone_forge(url))
}

/// A clone the forge refused for want of a sign-in says which grant is missing
/// or refused, instead of leaving only Git's prompt failure (#4218).
pub(super) fn unauthorised_clone(url: &str, credentials: &CloneCredentials, error: String) -> String {
    let refused = if GIT_SIGN_IN_REFUSALS.iter().any(|refusal| error.contains(refusal)) {
        "requires a sign-in"
    } else if error.contains(GIT_NOT_FOUND) {
        "reports the repository not found, or requires a sign-in"
    } else {
        return error;
    };
    let forge = clone_forge(url);
    if credentials.is_empty() {
        format!("cannot clone {url}: {forge} {refused}, and no credential grant covers this repository; if it is private, grant a credential for {forge} to it ({error})")
    } else {
        format!("cannot clone {url}: {forge} {refused}, and refused the granted credentials {} ({error})", clone_grants(credentials))
    }
}

#[cfg(test)]
mod unauthorised_clone_tests {
    use super::*;

    const URL: &str = "https://forge.test/acme/widgets";

    fn granted() -> CloneCredentials {
        CloneCredentials { refs: ["lab-forge".to_string()].into(), ..CloneCredentials::default() }
    }

    #[test]
    fn a_forge_that_refuses_the_granted_credentials_names_them() {
        let error = unauthorised_clone(URL, &granted(), "remote: Authentication failed for 'https://forge.test/'".into());
        assert!(
            error.starts_with(&format!(
                "cannot clone {URL}: forge.test requires a sign-in, and refused the granted credentials `lab-forge`"
            )),
            "{error}"
        );
    }

    #[test]
    fn not_found_is_reported_as_possibly_missing_rather_than_certainly_unauthorised() {
        let error = unauthorised_clone(URL, &CloneCredentials::default(), "remote: Repository not found.".into());
        assert!(error.contains("forge.test reports the repository not found, or requires a sign-in"), "{error}");
    }

    #[test]
    fn a_clone_failure_unrelated_to_sign_in_keeps_git_s_words() {
        let error = "fatal: unable to access: Could not resolve host: forge.test".to_string();
        assert_eq!(unauthorised_clone(URL, &granted(), error.clone()), error);
    }
}

#[cfg(test)]
mod chained_default_branch_tests {
    use flotilla_resources::InputMeta;

    use super::*;

    // Process boundary fake: count only the default-branch gh command.
    struct DefaultBranchRunner {
        calls: std::sync::atomic::AtomicUsize,
        failures: std::sync::atomic::AtomicUsize,
        error: Option<String>,
    }
    #[async_trait]
    impl CommandRunner for DefaultBranchRunner {
        async fn run_output(
            &self,
            cmd: &str,
            args: &[&str],
            cwd: &Path,
            label: &ChannelLabel,
        ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
            self.run(cmd, args, cwd, label).await.map(|stdout| flotilla_provider_runtime::CommandOutput {
                stdout,
                stderr: String::new(),
                exit_code: Some(0),
            })
        }
        async fn exists(&self, _: &str, _: &[&str]) -> bool {
            true
        }
        async fn run(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
            assert_eq!(cmd, "gh");
            assert_eq!(args, ["api", "repos/org/repo", "--jq", ".default_branch"]);
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self
                .failures
                .try_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |left| left.checked_sub(1))
                .is_ok()
            {
                Err(self.error.clone().unwrap_or_else(|| "temporary forge failure".into()))
            } else {
                Ok("main\n".into())
            }
        }
    }
    async fn default_branch_fixture(
        failures: usize,
    ) -> (
        Arc<DefaultBranchRunner>,
        flotilla_provisioning::reconcilers::RepositoryObserver,
        flotilla_resources::ResourceObject<flotilla_resources::Repository>,
    ) {
        let runner = Arc::new(DefaultBranchRunner { calls: Default::default(), failures: failures.into(), error: None });
        let engine = flotilla_provisioning_testkit::EngineReads::open_in("home", "ops");
        let spec = flotilla_resources::RepositorySpec::remote("https://github.com/org/repo.git").expect("spec");
        let repository = engine
            .keyed::<flotilla_resources::Repository>()
            .create("ops", &InputMeta::builder().name(spec.key().to_string()).build(), spec.clone())
            .await
            .expect("repository");
        // No clone holds a default branch, so the forge's answer decides.
        let reconciler = flotilla_provisioning::reconcilers::RepositoryObserver::new(
            Default::default(),
            flotilla_provisioning_testkit::EngineFixture::default().reads(),
        )
        .with_forge_default_branch_resolver(Arc::new(GhForgeDefaultBranchResolver::new(runner.clone())));
        (runner, reconciler, repository)
    }
    // #3710: reconciliation resync and repeated prepares reuse six-hour successes.
    #[tokio::test(start_paused = true)]
    async fn forge_default_branch_cached_across_prepares() {
        let (runner, reconciler, repository) = default_branch_fixture(0).await;
        for _ in 0..10 {
            assert_eq!(
                reconciler.observe(&repository.metadata.name, &repository.spec).await.expect("prepare").default_branch.as_deref(),
                Some("main")
            );
            tokio::time::advance(std::time::Duration::from_secs(60)).await;
        }
        assert_eq!(runner.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    // #3710: an ordinary failure is retried on the very next prepare.
    #[tokio::test]
    async fn failed_default_branch_lookup_not_cached() {
        let (runner, reconciler, repository) = default_branch_fixture(1).await;
        assert!(reconciler.observe(&repository.metadata.name, &repository.spec).await.expect("failed lookup").default_branch.is_none());
        assert_eq!(
            reconciler.observe(&repository.metadata.name, &repository.spec).await.expect("retry").default_branch.as_deref(),
            Some("main")
        );
        assert_eq!(runner.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
    // #3710: a success is valid strictly before six hours, then refreshed.
    #[tokio::test(start_paused = true)]
    async fn default_branch_refreshes_after_ttl() {
        let (runner, reconciler, repository) = default_branch_fixture(0).await;
        reconciler.observe(&repository.metadata.name, &repository.spec).await.expect("first");
        tokio::time::advance(std::time::Duration::from_secs(6 * 60 * 60 - 1)).await;
        reconciler.observe(&repository.metadata.name, &repository.spec).await.expect("cached");
        assert_eq!(runner.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        reconciler.observe(&repository.metadata.name, &repository.spec).await.expect("refreshed");
        assert_eq!(runner.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    // Pin the public producer: the HTTP classifier's retry_at error must suppress the next prepare.
    #[tokio::test]
    async fn default_branch_honours_cooldowns_from_github_error_producers() {
        use flotilla_forge_github::github::{rate_limit_error_from_response, rate_limit_reset};
        use std::sync::atomic::Ordering;
        let raw = "HTTP/2 429 Too Many Requests\r\nRetry-After: 600\r\n\r\n{\"message\":\"secondary rate limit\"}";
        let error = rate_limit_error_from_response(raw, "REST core", "host gh login").expect("HTTP producer");
        assert!(error.contains("retry_at="));
        let expected_retry = rate_limit_reset(&error).expect("producer retry date");
        let runner = Arc::new(DefaultBranchRunner { calls: 0.into(), failures: 2.into(), error: Some(error) });
        let resolver = GhForgeDefaultBranchResolver::new(runner.clone());
        let forge = ForgeIdentity { service_url: "https://github.com".into(), repository: "org/repo".into() };
        resolver.default_branch(&forge).await.expect_err("first limit");
        let cooldown = resolver.default_branch(&forge).await.expect_err("cooldown");
        assert_eq!(rate_limit_reset(&cooldown), Some(expected_retry));
        assert_eq!(runner.calls.load(Ordering::SeqCst), 1, "cooldown must avoid another command");
    }

    struct Answer(Result<Option<&'static str>, &'static str>);

    #[async_trait]
    impl ForgeDefaultBranchResolver for Answer {
        async fn default_branch(&self, _forge: &ForgeIdentity) -> Result<Option<String>, String> {
            self.0.map(|branch| branch.map(str::to_string)).map_err(str::to_string)
        }
    }

    async fn resolve(answers: Vec<Result<Option<&'static str>, &'static str>>) -> Result<Option<String>, String> {
        let chain = ChainedForgeDefaultBranchResolver(
            answers.into_iter().map(|answer| Arc::new(Answer(answer)) as Arc<dyn ForgeDefaultBranchResolver>).collect(),
        );
        chain.default_branch(&ForgeIdentity { service_url: "https://forge.example".into(), repository: "team/app".into() }).await
    }

    // Behaviour: the first resolver with an answer wins; an earlier failure
    // neither hides a later answer nor is lost when nobody answers.
    #[tokio::test]
    async fn the_first_answer_wins_and_errors_surface_only_without_one() {
        assert_eq!(resolve(vec![Ok(None), Ok(Some("main")), Ok(Some("trunk"))]).await, Ok(Some("main".into())));
        assert_eq!(resolve(vec![Err("unreachable"), Ok(Some("main"))]).await, Ok(Some("main".into())));
        assert_eq!(resolve(vec![Ok(None), Err("first"), Err("second")]).await, Err("first".into()));
        assert_eq!(resolve(vec![Ok(None), Ok(None)]).await, Ok(None));
        assert_eq!(resolve(Vec::new()).await, Ok(None));
    }
}

#[derive(bon::Builder)]
pub(super) struct HostImageIo {
    pub cache: Arc<dyn flotilla_environment::environment::LocalImageCache>,
}

#[async_trait]
impl flotilla_provisioning::image_inventory::ImageInventoryIo for HostImageIo {
    async fn inventory(&self) -> Result<BTreeSet<String>, String> {
        self.cache.inventory().await
    }
}
