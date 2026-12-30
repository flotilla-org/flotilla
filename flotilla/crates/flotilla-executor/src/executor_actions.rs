//! Provider execution, repository administration, and resource mutation commands.
//!
//! Handlers use the capability-owned port below; the composition root supplies
//! orchestration collaborators and shares their existing state.
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::commands::RepositoryIdentityChange;
use flotilla_protocol::Command;
use flotilla_protocol::CommandAction;
use flotilla_protocol::CommandValue;
use flotilla_protocol::DaemonEvent;
use flotilla_protocol::HostName;
use flotilla_protocol::IssueRef;
use flotilla_protocol::IssueSource;
use flotilla_protocol::NodeId;
use flotilla_protocol::ProviderData;
use flotilla_protocol::RepoIdentity;
use flotilla_protocol::RepoSelector;
use flotilla_protocol::ResourceJsonResponse;
use flotilla_read_surface::DynamicResourceObject;
use flotilla_resources::InputMeta;
use flotilla_resources::Repository;
use flotilla_resources::RepositoryKey;
use flotilla_resources::RepositorySpec;
use flotilla_resources::ResourceError;
use flotilla_resources::ResourceObject;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::action_support::{
    fallback_repo_identity, repository_event_identity, request_manifest_resolution, retry_resource_apply, AddRepoOutcome,
};
use crate::executor;
use crate::step::run_step_plan;
use flotilla_daemon_api::action_events::ActionEvents;
use flotilla_discovery::environments::EnvironmentLifecycle;
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_provider_runtime::CommandRunner;

/// A post-install under way, independent of the port that started it.
pub type PostInstall = Pin<Box<dyn Future<Output = Result<PostInstallReport, String>> + Send>>;

/// Host-owned rollout result. Serialization failure remains distinct from an
/// installation failure: the former is the command's error, with no report.
pub struct PostInstallReport {
    pub failed: bool,
    pub report: Result<serde_json::Value, String>,
}

/// Host-owned provider discovery, repository administration and intent admission.
/// Execution collaborators and shared resource/cancellation state are supplied
/// directly; the port contains only orchestration that remains owned by the host.
#[async_trait]
pub trait ExecutorActionPort: Send + Sync {
    fn post_install_cleat(&self, incoming: PathBuf, generation: String, diagnostics_dir: PathBuf) -> Result<PostInstall, String>;
    fn vcs_resolver(&self) -> Result<Arc<dyn flotilla_vcs::vcs::CheckoutVcsResolver>, String>;
    async fn resolve_repo_for_command(&self, command: &Command) -> Result<PathBuf, String>;
    /// The runner `repository`'s `gh` reads are made on: the one of the credential that reads it.
    async fn github_runner(&self, repository: &RepositorySpec) -> Result<Arc<dyn CommandRunner>, String>;
    async fn repository_registry(&self, repository: &ResourceObject<Repository>) -> Result<Arc<ProviderRegistry>, String>;
    async fn executor_provider_data(&self, repo_identity: &RepoIdentity, _repo_root: &Path, registry: &ProviderRegistry) -> ProviderData;
    async fn execution_registry(&self, repository: &ResourceObject<Repository>, path: &Path) -> Result<Arc<ProviderRegistry>, String>;
    async fn add_repo(&self, path: &Path) -> Result<AddRepoOutcome, String>;
    async fn apply_intent_document(&self, namespace: &str, document: serde_json::Value) -> Result<DynamicResourceObject, ResourceError>;
    async fn detect_repo_identity(&self, repo_path: &Path) -> RepoIdentity;
    async fn local_checkout_for_repository(&self, key: &RepositoryKey) -> Result<Option<PathBuf>, String>;
    async fn reconcile_now(&self, namespace: &str, kind: &str, name: &str) -> Result<String, String>;
    /// Whether this host follows `home` now, through an available Binding of its front door.
    async fn follows_home(&self, home: &NodeId) -> bool;
    /// Removes every record this host holds of `home`, which must be neither this host's own home
    /// nor one it still follows.
    async fn forget_home(&self, home: &NodeId) -> Result<(), String>;
    /// Runs this host's detectors again; what they learn is held and followed.
    async fn redetect_host(&self);
    async fn refresh(&self, repo: &RepoSelector) -> Result<Option<RepositoryIdentityChange>, String>;
    async fn remove_repo(&self, path: &Path) -> Result<(), String>;
    async fn repository_for_selector(
        &self,
        selector: &RepoSelector,
    ) -> Result<ResourceObject<Repository>, flotilla_protocol::DispatcherError>;
    fn resolve_observation_root_selector(&self, selector: &RepoSelector) -> Result<PathBuf, String>;
    async fn tracked_repo_identity_for_path(&self, repo_path: &Path) -> Option<RepoIdentity>;
}

/// The local checkout of the repository `selector` names, read through `port`.
pub async fn resolve_repo_selector(
    port: &dyn ExecutorActionPort,
    selector: &RepoSelector,
) -> Result<PathBuf, flotilla_protocol::DispatcherError> {
    let repository = port.repository_for_selector(selector).await?;
    let key = repository.spec.key();
    port.local_checkout_for_repository(&key).await?.ok_or_else(|| {
        flotilla_protocol::DispatcherError::new(
            flotilla_protocol::DispatcherErrorClass::Missing,
            format!("Repository {key} has no available checkout on this host"),
        )
    })
}

pub struct ExecutorActions<'a> {
    pub port: &'a dyn ExecutorActionPort,
    pub namespace: &'a std::sync::RwLock<String>,
    /// The generic resource read surface, through which the resource verbs write each kind.
    pub resource_reads: &'a flotilla_read_surface::ResourceReads,
    pub manifest_roots: &'a dyn flotilla_resources::manifest_roots::ManifestRoots,
    pub active_commands: &'a Arc<Mutex<HashMap<u64, CancellationToken>>>,
    pub observed_checkout_reconciliation: &'a Arc<Mutex<()>>,
    pub discovered_checkouts: &'a flotilla_resources::discovered_checkouts::DiscoveredCheckouts,
    pub environment_lifecycle: Arc<dyn EnvironmentLifecycle>,
    pub runner: &'a Arc<dyn CommandRunner>,
    pub host_name: &'a HostName,
    pub events: ActionEvents<'a>,
}

impl ExecutorActions<'_> {
    async fn provisioning_namespace(&self) -> String {
        flotilla_daemon_api::action_namespace::provisioning_namespace(self.namespace)
    }
    /// Runs one command between its Started and Finished events, about no repository. A body that
    /// fails refuses the command before its Finished event.
    async fn run_action(
        &self,
        id: u64,
        command: &Command,
        body: impl Future<Output = Result<CommandValue, String>>,
    ) -> Result<u64, String> {
        let identity = self.events.start(id, command.description().to_string());
        let result = body.await?;
        self.events.finish(id, identity, result);
        Ok(id)
    }

    /// Runs one command about the repository `identity` names, checked out at `repo`, between its
    /// Started and Finished events; the body answers with the identity its Finished event names.
    async fn run_repo_action(
        &self,
        id: u64,
        command: &Command,
        identity: RepoIdentity,
        repo: Option<PathBuf>,
        body: impl Future<Output = (CommandValue, RepoIdentity)>,
    ) -> u64 {
        self.events.sink.emit(DaemonEvent::CommandStarted {
            command_id: id,
            node_id: self.events.node_id.clone(),
            repo_identity: identity,
            repo: repo.clone(),
            description: command.description().to_string(),
        });
        let (result, repo_identity) = body.await;
        self.events.sink.emit(DaemonEvent::CommandFinished {
            command_id: id,
            node_id: self.events.node_id.clone(),
            repo_identity,
            repo,
            result,
            ran_at: None,
        });
        id
    }

    pub async fn execute_action_resource_apply(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::ResourceApply { namespace, document } = &command.action else {
            return Err("ResourceApply action selected the wrong handler".to_string());
        };
        self.run_action(id, command, async {
            // Artifact reservations and Message admission can race status writers.
            // Both mutations are replay-safe; retain a bounded conflict budget.
            let kind = document.get("kind").and_then(serde_json::Value::as_str).unwrap_or("");
            let applied = retry_resource_apply(kind, || self.port.apply_intent_document(namespace, document.clone())).await;
            Ok(match applied {
                Ok(applied) => CommandValue::ResourceObject(Box::new(ResourceJsonResponse {
                    kind: applied.kind,
                    plural: applied.plural,
                    namespace: applied.namespace,
                    value: applied.value,
                    replica_origin: None,
                })),
                Err(error) => CommandValue::Error { message: error.to_string() },
            })
        })
        .await
    }

    pub async fn execute_action_repository_remote_remove(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::RepositoryRemoteRemove { namespace, name, remote } = &command.action else {
            return Err("RepositoryRemoteRemove action selected the wrong handler".to_string());
        };
        self.run_action(id, command, async {
            Ok(match self.resource_reads.of::<Repository>() {
                Err(error) => CommandValue::Error { message: error.to_string() },
                Ok(repositories) => match repositories.get(namespace, name).await {
                    Ok(repository) => match repository.spec.clone().remove_remote(remote) {
                        Ok(spec) => match repositories
                            .update(namespace, &InputMeta::from(&repository.metadata), &repository.metadata.resource_version, spec)
                            .await
                        {
                            Ok(_) => CommandValue::Ok,
                            Err(error) => CommandValue::Error { message: error.to_string() },
                        },
                        Err(message) => CommandValue::Error { message },
                    },
                    Err(error) => CommandValue::Error { message: error.to_string() },
                },
            })
        })
        .await
    }

    pub async fn execute_action_resource_manifest_resolve(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::ResourceManifestResolve { namespace, kind, name, resolution, requested_by } = &command.action else {
            return Err("ResourceManifestResolve action selected the wrong handler".to_string());
        };
        self.run_action(id, command, async {
            let result =
                request_manifest_resolution(self.resource_reads, self.manifest_roots, namespace, kind, name, *resolution, requested_by)
                    .await;
            Ok(match result {
                Ok(root) => CommandValue::ResourceObject(Box::new(root)),
                Err(error) => CommandValue::Error { message: error },
            })
        })
        .await
    }

    pub async fn execute_action_resource_reconcile_now(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::ResourceReconcileNow { namespace, kind, name } = &command.action else {
            return Err("ResourceReconcileNow action selected the wrong handler".to_string());
        };
        self.run_action(id, command, async {
            Ok(match self.port.reconcile_now(namespace, kind, name).await {
                Ok(message) => CommandValue::ResourceReconciled { resource_kind: kind.clone(), name: name.clone(), message },
                Err(message) => CommandValue::Error { message },
            })
        })
        .await
    }

    pub async fn execute_action_resource_status_patch(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::ResourceStatusPatch { namespace, kind, name, status } = &command.action else {
            return Err("ResourceStatusPatch action selected the wrong handler".to_string());
        };
        self.run_action(id, command, async {
            Ok(match self.resource_reads.patch_status(namespace, kind, name, status.clone()).await {
                Ok(patched) => CommandValue::ResourceObject(Box::new(ResourceJsonResponse {
                    kind: patched.kind,
                    plural: patched.plural,
                    namespace: patched.namespace,
                    value: patched.value,
                    replica_origin: None,
                })),
                Err(error) => CommandValue::Error { message: error.to_string() },
            })
        })
        .await
    }

    pub async fn execute_action_resource_delete(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::ResourceDelete { namespace, kind, name, replica_origin } = &command.action else {
            return Err("ResourceDelete action selected the wrong handler".to_string());
        };
        self.run_action(id, command, async {
            let Some(origin_root) = replica_origin else {
                // Serialize deletion and cleanup with adopted checkout writes.
                let _reconciliation = self.observed_checkout_reconciliation.lock().await;
                return Ok(match self.resource_reads.delete(namespace, kind, name).await {
                    Ok(deleted) => {
                        let response = Box::new(ResourceJsonResponse {
                            kind: deleted.object.kind,
                            plural: deleted.object.plural,
                            namespace: deleted.object.namespace,
                            value: deleted.object.value,
                            replica_origin: None,
                        });
                        if deleted.already_deleted {
                            CommandValue::ResourceAlreadyDeleted(response)
                        } else {
                            CommandValue::ResourceDeleted(response)
                        }
                    }
                    Err(error) => CommandValue::Error { message: error.to_string() },
                });
            };
            let deleted = if self.port.follows_home(origin_root).await {
                Err(ResourceError::invalid(format!("replica origin {origin_root} is linked; delete the authoritative resource instead")))
            } else {
                self.resource_reads.collect_replica(namespace, kind, name, origin_root).await
            };
            Ok(match deleted {
                Ok(deleted) => CommandValue::ResourceDeleted(Box::new(ResourceJsonResponse {
                    kind: deleted.kind,
                    plural: deleted.plural,
                    namespace: deleted.namespace,
                    value: deleted.value,
                    replica_origin: replica_origin.clone(),
                })),
                Err(error) => CommandValue::Error { message: error.to_string() },
            })
        })
        .await
    }

    pub async fn execute_action_refresh_all(&self, id: u64, command: &Command) -> Result<u64, String> {
        if !matches!(command.action, CommandAction::Refresh { repo: None }) {
            return Err("Refresh action selected the wrong handler".to_string());
        }
        let repositories = self
            .resource_reads
            .of::<Repository>()
            .map_err(|error| error.to_string())?
            .listed(&self.provisioning_namespace().await)
            .await
            .map_err(|error| error.to_string())?;
        self.run_action(id, command, async {
            // First, so the repositories are read with the tools the host has now.
            self.port.redetect_host().await;
            let mut refreshed = Vec::new();
            let mut identity_changes = Vec::new();
            let refreshing = async {
                for repository in &repositories {
                    let key = repository.object.spec.key();
                    if let Some(change) = self.port.refresh(&RepoSelector::Repository(key.clone())).await? {
                        identity_changes.push(change);
                    }
                    if let Some(path) = self.port.local_checkout_for_repository(&key).await? {
                        refreshed.push(path);
                    }
                }
                Ok::<(), String>(())
            };
            Ok(match refreshing.await {
                Ok(()) => CommandValue::Refreshed { repos: refreshed, repository_count: repositories.len(), identity_changes },
                Err(message) => CommandValue::Error { message },
            })
        })
        .await
    }

    pub async fn execute_action_track_repo_path(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::TrackRepoPath { path } = &command.action else {
            return Err("TrackRepoPath action selected the wrong handler".to_string());
        };
        let repo_identity = self.port.detect_repo_identity(path).await;
        Ok(self
            .run_repo_action(id, command, repo_identity.clone(), Some(path.clone()), async {
                let result = match self.port.add_repo(path).await {
                    Ok(outcome) => CommandValue::RepoTracked {
                        path: outcome.tracked_path,
                        resolved_from: outcome.resolved_from,
                        identity_change: outcome.identity_change,
                    },
                    Err(message) => CommandValue::Error { message },
                };
                (result, self.port.tracked_repo_identity_for_path(path).await.unwrap_or(repo_identity))
            })
            .await)
    }

    pub async fn execute_action_untrack_repo(&self, id: u64, command: &Command) -> Result<u64, flotilla_protocol::DispatcherError> {
        let CommandAction::UntrackRepo { repo } = &command.action else {
            return Err("UntrackRepo action selected the wrong handler".into());
        };
        let repo_path = match resolve_repo_selector(self.port, repo).await {
            Ok(path) => path,
            Err(tracked_error) => self.port.resolve_observation_root_selector(repo).map_err(|_| tracked_error)?,
        };
        let repo_identity =
            self.port.tracked_repo_identity_for_path(&repo_path).await.unwrap_or_else(|| fallback_repo_identity(&repo_path));
        Ok(self
            .run_repo_action(id, command, repo_identity.clone(), Some(repo_path.clone()), async {
                let result = match self.port.remove_repo(&repo_path).await {
                    Ok(()) => CommandValue::RepoUntracked { path: repo_path.clone() },
                    Err(message) => CommandValue::Error { message },
                };
                (result, repo_identity)
            })
            .await)
    }

    pub async fn execute_action_refresh_repo(&self, id: u64, command: &Command) -> Result<u64, flotilla_protocol::DispatcherError> {
        let CommandAction::Refresh { repo: Some(selector) } = &command.action else {
            return Err("Refresh action selected the wrong handler".into());
        };
        let repository = self.port.repository_for_selector(selector).await?;
        let repo_path = self.port.local_checkout_for_repository(&repository.spec.key()).await?;
        let repo_identity = repository_event_identity(&repository.spec, repo_path.as_deref());
        Ok(self
            .run_repo_action(id, command, repo_identity.clone(), repo_path.clone(), async {
                let result = match self.port.refresh(selector).await {
                    Ok(identity_change) => CommandValue::Refreshed {
                        repository_count: 1,
                        repos: repo_path.clone().into_iter().collect(),
                        identity_changes: identity_change.into_iter().collect(),
                    },
                    Err(message) => CommandValue::Error { message },
                };
                (result, repo_identity)
            })
            .await)
    }
}

impl ExecutorActions<'_> {
    pub async fn execute_provider_action(&self, id: u64, command: Command) -> Result<u64, String> {
        let command_node_id = self.events.node_id.clone();
        // Gather what the spawned task needs — validate repo before broadcasting
        let repo = self.port.resolve_repo_for_command(&command).await?;
        let runner = Arc::clone(self.runner);
        let event_sink = self.events.sink.clone();
        let repository = self.port.repository_for_selector(&RepoSelector::Path(repo.clone())).await?;
        let repo_identity = repository_event_identity(&repository.spec, None);
        let registry = self.port.execution_registry(&repository, &repo).await?;
        let providers_data = Arc::new(self.port.executor_provider_data(&repo_identity, &repo, &registry).await);

        let description = command.description().to_string();
        let repo_path = repo.to_path_buf();

        let active_ref = Arc::clone(self.active_commands);
        let token = CancellationToken::new();
        {
            let mut guard = active_ref.lock().await;
            guard.insert(id, token.clone());
        }

        self.events.sink.emit(DaemonEvent::CommandStarted {
            command_id: id,
            node_id: command_node_id.clone(),
            repo_identity: repo_identity.clone(),
            repo: Some(repo_path.clone()),
            description,
        });

        let local_host = self.host_name.clone();
        let local_node_id = self.events.node_id.clone();
        let local_host_id = self.environment_lifecycle.local_host_id().clone();
        let vcs_resolver = self.port.vcs_resolver()?;
        let github_runner = self.port.github_runner(&repository.spec).await;
        let discovered_checkouts = self.discovered_checkouts.clone();
        tokio::spawn(flotilla_store::load_metrics::inherit(async move {
            let resolver_registry = Arc::clone(&registry);
            let resolver_providers_data = Arc::clone(&providers_data);
            let resolver_runner = Arc::clone(&runner);
            let resolver_local_host = local_host.clone();
            let ee_repo_path = ExecutionEnvironmentPath::new(&repo_path);
            let resolver_repo = executor::RepoExecutionContext { identity: repo_identity.clone(), root: ee_repo_path.clone() };

            let plan =
                executor::build_plan(command, providers_data, local_host).await.map_err(executor::PlannerRefusal::into_command_value);

            match plan {
                Err(result) => {
                    {
                        let mut guard = active_ref.lock().await;
                        guard.remove(&id);
                    }
                    event_sink.emit(DaemonEvent::CommandFinished {
                        command_id: id,
                        node_id: command_node_id.clone(),
                        repo_identity: repo_identity.clone(),
                        repo: Some(repo_path),
                        result,
                        ran_at: None,
                    });
                }
                Ok(step_plan) => {
                    let resolver = executor::ExecutorStepResolver {
                        repo: resolver_repo,
                        registry: resolver_registry,
                        providers_data: resolver_providers_data,
                        runner: resolver_runner,
                        github_runner,
                        local_host: resolver_local_host.clone(),
                        local_host_id,
                        vcs_resolver: Arc::clone(&vcs_resolver),
                        discovered_checkouts,
                    };
                    let result = run_step_plan(
                        step_plan,
                        id,
                        local_node_id,
                        repo_identity.clone(),
                        ExecutionEnvironmentPath::new(&repo_path),
                        token,
                        event_sink.clone(),
                        &resolver,
                    )
                    .await;
                    let mut guard = active_ref.lock().await;
                    guard.remove(&id);
                    event_sink.emit(DaemonEvent::CommandFinished {
                        command_id: id,
                        node_id: command_node_id,
                        repo_identity,
                        repo: Some(repo_path),
                        result,
                        ran_at: None,
                    });
                }
            }
        }));

        Ok(id)
    }
    pub async fn execute_action_repository_forge(&self, command_id: u64, command: &Command) -> Result<u64, String> {
        let selector = command.context_repo.as_ref().ok_or("command requires Repository context")?;
        let repository = self.port.repository_for_selector(selector).await?;
        if repository.spec.forge().is_none() {
            return Err("Repository has no forge identity".into());
        }
        let identity = repository_event_identity(&repository.spec, None);
        let registry = self.port.repository_registry(&repository).await?;
        let action = command.action.clone();
        let event_sink = self.events.sink.clone();
        let node_id = self.events.node_id.clone();
        let active_commands = Arc::clone(self.active_commands);
        let cancel = CancellationToken::new();
        active_commands.lock().await.insert(command_id, cancel.clone());
        event_sink.emit(DaemonEvent::CommandStarted {
            command_id,
            node_id: node_id.clone(),
            repo_identity: identity.clone(),
            repo: None,
            description: command.description().into(),
        });
        tokio::spawn(async move {
            let operation = async {
                if let CommandAction::OpenIssue { id } = &action {
                    let forge = repository.spec.issue_source_forge().ok_or("Repository has no forge issue source")?;
                    let source = IssueSource { service: forge.service_url, scope: forge.repository };
                    let provider = registry.issue_provider_for(&source).ok_or("no issue provider available for Repository")?;
                    return provider.open_in_browser(&IssueRef { source, id: id.clone() }).await;
                }
                if let CommandAction::MergeChangeRequest { id, confirmed } = &action {
                    if repository.spec.is_fork() {
                        return Err(format!("merging change request {id} is forbidden for fork-stance repository; landing is human-only"));
                    }
                    if !confirmed {
                        return Err(format!("merging change request {id} requires explicit confirmation"));
                    }
                }
                let provider = registry.change_requests.preferred().ok_or("no change request provider is active for this Repository")?;
                match action {
                    CommandAction::OpenChangeRequest { id } => provider.open_in_browser(&id).await,
                    CommandAction::CloseChangeRequest { id } => provider.close_change_request(&id).await,
                    CommandAction::MergeChangeRequest { id, .. } => provider.merge_change_request(&id).await,
                    CommandAction::LinkIssuesToChangeRequest { change_request_id, issue_ids } => {
                        provider.link_issues(&change_request_id, &issue_ids).await
                    }
                    _ => Err("not a Repository forge action".into()),
                }
            };
            let result = tokio::select! {
                result = operation => match result { Ok(()) => CommandValue::Ok, Err(message) => CommandValue::Error { message } },
                _ = cancel.cancelled() => CommandValue::Cancelled,
            };
            active_commands.lock().await.remove(&command_id);
            event_sink.emit(DaemonEvent::CommandFinished {
                command_id,
                node_id,
                repo_identity: identity,
                repo: None,
                result,
                ran_at: None,
            });
        });
        Ok(command_id)
    }
}

impl ExecutorActions<'_> {
    /// Starts the post-install and returns: it takes as long as its slowest vessel, longer than a
    /// client waits for the answer to one request. Its Finished event carries the report.
    pub async fn execute_action_fleet_post_install(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::FleetPostInstall { cleat_bin, generation, diagnostics_dir } = &command.action else {
            return Err("FleetPostInstall action selected the wrong handler".into());
        };
        let post_install = self.port.post_install_cleat(cleat_bin.clone(), generation.clone(), diagnostics_dir.clone())?;
        let identity = self.events.start(id, command.description().to_string());
        let (node_id, sink) = (self.events.node_id.clone(), Arc::clone(self.events.sink));
        let run = async move {
            let report = post_install.await.and_then(|PostInstallReport { failed, report }| Ok((failed, report?)));
            let result = match report {
                Ok((failed, report)) => CommandValue::FleetPostInstall { failed, report },
                Err(message) => CommandValue::Error { message },
            };
            ActionEvents { node_id: &node_id, sink: &sink }.finish(id, identity, result);
        };
        tokio::spawn(run.in_current_span());
        Ok(id)
    }

    pub async fn execute_action_fleet_forget_home(&self, id: u64, command: &Command) -> Result<u64, String> {
        let CommandAction::FleetForgetHome { home } = &command.action else {
            return Err("FleetForgetHome action selected the wrong handler".into());
        };
        self.run_action(id, command, async {
            Ok(match self.port.forget_home(home).await {
                Ok(()) => CommandValue::Ok,
                Err(message) => CommandValue::Error { message },
            })
        })
        .await
    }
}
