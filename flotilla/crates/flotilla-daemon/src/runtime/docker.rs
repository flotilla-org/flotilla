//! Docker resource runtime and provisioning cleanup.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_config::ConfigStore;
use flotilla_credentials::{compose_agent_environment, crew_git_identity_fragments, AgentMaterialRegistry, CredentialStore};
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_discovery::{rerun_unanswered_detectors, run_provisioned_host_detectors, ProvisionedDetection};
use flotilla_discovery_api::EnvironmentBag;
use flotilla_environment::environment::{
    contained_daemon_socket_path, CreateOpts, EnvironmentHandle, EnvironmentProvider, EnvironmentProvisionError, EnvironmentTool,
    EnvironmentToolAsset, EnvironmentToolAssetAccess, EnvironmentToolAssetKind, EnvironmentVariableUpdate, VesselError, DAEMON_SOCKET_ENV,
};
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::{ConfiguredResourceLimits, EnvironmentId};
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provisioning::reconcilers::{EnvironmentProvisioning, EnvironmentRuntime, LocalProvisioning};
use flotilla_resources::{EnvironmentSpec, ResourceError, CREDENTIAL_PERMISSIONS_ENV, CREDENTIAL_REFS_ENV, CREDENTIAL_SCOPES_ENV};
use tracing::{info, warn};

use super::credentials::stage_agent_environment;
use super::session_logs;
use super::state::ControllerRuntimeState;
use crate::environment_tools::{EnvironmentToolContext, DOCKER_PROVIDER_KIND};

pub(super) struct DockerControllerRuntime {
    pub(super) state: Arc<ControllerRuntimeState>,
}

impl DockerControllerRuntime {
    pub(super) async fn provision_docker(
        &self,
        name: &str,
        spec: &flotilla_resources::DockerEnvironmentSpec,
    ) -> Result<EnvironmentProvisioning, EnvironmentProvisionError> {
        let result = self.provision_contained(name, spec).await;
        // RetryAdoption keeps the socket paired with the retained backing.
        if matches!(result, Err(EnvironmentProvisionError::Failed(_))) {
            if let Some(sockets) = &self.state.environment_sockets {
                sockets.remove(&EnvironmentId::new(name)).await?;
            }
        }
        result
    }

    /// Tears down `environment_ref`'s backing `container_id` and this host's state for it, through
    /// `holder` where the caller knows which provider holds it, else the one its record names.
    async fn destroy_backing(
        &self,
        environment_ref: &str,
        container_id: &str,
        holder: Option<&dyn EnvironmentProvider>,
    ) -> Result<(), String> {
        // A feeder's last lines are read through the vessel's agent, which goes with the vessel.
        if let Some(logs) = self.state.session_logs.get() {
            if tokio::time::timeout(session_logs::CLOSE_BOUND, logs.close_environment(environment_ref)).await.is_err() {
                warn!(environment = environment_ref, "session logs did not close in time; continuing environment teardown");
            }
        }
        let active = {
            let environments = self.state.provisioned_environments.lock().await;
            environments
                .get(container_id)
                .or_else(|| environments.values().find(|active| active.handle.id().as_str() == environment_ref))
                .map(|active| active.handle.clone())
        };
        match active {
            Some(handle) => {
                if let Some(registry) = self
                    .state
                    .agent_material
                    .as_ref()
                    .filter(|registry| !registry.codex_home_is_shared(environment_ref, &handle.provisioned_mounts()))
                {
                    let runner = handle.runner();
                    let capture = tokio::time::timeout(
                        std::time::Duration::from_secs(30),
                        registry.capture_environment_home(environment_ref, runner.as_ref()),
                    )
                    .await;
                    match capture {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => {
                            warn!(environment = environment_ref, %error, "session capture failed; continuing environment teardown")
                        }
                        Err(_) => warn!(environment = environment_ref, "session capture timed out; continuing environment teardown"),
                    }
                }
                handle.destroy().await?
            }
            None => match holder {
                Some(holder) => holder.destroy(container_id).await?,
                None => self.provider_for_environment(environment_ref).await?.destroy(container_id).await?,
            },
        }
        // Recovery addresses Docker by full immutable ID, while adopted handles
        // may still be indexed by container name. Retire all cached handles for
        // the Environment after destruction succeeds. Capture is best effort: a
        // stopped or unreachable agent must never prevent deletion.
        self.state.provisioned_environments.lock().await.retain(|_, active| active.handle.id().as_str() != environment_ref);
        let environment = EnvironmentId::new(environment_ref);
        self.state.forget_agent(&environment);
        let _ = self.state.daemon.remove_provisioned_environment(&environment);
        self.cleanup(environment_ref).await
    }

    pub(super) async fn provider_for_environment(&self, name: &str) -> Result<Arc<dyn EnvironmentProvider>, String> {
        self.state.provider_for_environment(name).await
    }
}

/// A composed image built for registry delivery is pulled as `repository@digest`
/// with the fleet image cache's pull credential, admitted by an `image-pull`
/// host-action grant for this host. The crew's work credentials never carry it.
/// Local builds (an image ID) and images nobody composed return `None`.
pub(super) async fn composed_image_pull_auth(
    daemon: &flotilla_core::in_process::InProcessDaemon,
    namespace: &str,
    host: &str,
    store: &CredentialStore,
    image: &str,
    image_build_ref: Option<&str>,
) -> Result<Option<flotilla_environment::environment::RegistryAuth>, String> {
    let Some(build) = image_build_ref else { return Ok(None) };
    if flotilla_resources::is_image_digest(image) {
        return Ok(None);
    }
    let Some((repository, _)) = image.split_once('@') else {
        return Err(format!("the image composed by {build} is not resolved to its digest (`{image}`), so its pull credential is unknown"));
    };
    let cache = fleet_image_cache(daemon, namespace).await?.ok_or_else(|| format!("composed image {image} needs the fleet image cache"))?;
    if repository != cache.repository {
        return Err(format!("composed image {image} is not in the fleet image cache {}", cache.repository));
    }
    store
        .registry_auth(host, flotilla_resources::HostImageAction::ImagePull, &cache.pull_credential, repository)
        .await
        .map(Some)
        .map_err(|error| format!("pull credential `{}` for composed image: {error}", cache.pull_credential))
}

/// The registry the fleet's composed images are kept in, if it designates one.
async fn fleet_image_cache(
    daemon: &flotilla_core::in_process::InProcessDaemon,
    namespace: &str,
) -> Result<Option<flotilla_resources::ImageCacheBinding>, String> {
    match daemon
        .resource_reads()
        .keyed::<flotilla_resources::FleetDesignation>()
        .get(namespace, flotilla_resources::FLEET_DESIGNATION_NAME)
        .await
    {
        Ok(fleet) => Ok(fleet.spec.image_cache),
        Err(ResourceError::NotFound { .. }) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// The pull credential of a drydock vessel's image. One a kind names itself is pulled as a
/// composed one is when it is in the fleet image cache; from any other registry it is pulled
/// without a credential.
pub(super) async fn drydock_image_pull_auth(
    daemon: &flotilla_core::in_process::InProcessDaemon,
    namespace: &str,
    host: &str,
    store: Option<&CredentialStore>,
    cloud: &flotilla_resources::CloudSandboxEnvironmentSpec,
) -> Result<Option<flotilla_environment::environment::RegistryAuth>, String> {
    let image = cloud.image.as_str();
    if let Some(build) = cloud.image_build_ref.as_deref() {
        let store = store.ok_or_else(|| format!("composed image {image} needs a credential store for its pull credential"))?;
        return composed_image_pull_auth(daemon, namespace, host, store, image, Some(build)).await;
    }
    let (Some(store), Some((repository, _))) = (store, image.split_once('@')) else { return Ok(None) };
    let Some(cache) = fleet_image_cache(daemon, namespace).await?.filter(|cache| cache.repository == repository) else {
        return Ok(None);
    };
    store
        .registry_auth(host, flotilla_resources::HostImageAction::ImagePull, &cache.pull_credential, repository)
        .await
        .map(Some)
        .map_err(|error| format!("pull credential `{}` for image {image}: {error}", cache.pull_credential))
}

pub(super) struct DockerToolContext;

impl EnvironmentToolContext for DockerToolContext {}

impl DockerControllerRuntime {
    async fn provision_contained(
        &self,
        name: &str,
        spec: &flotilla_resources::DockerEnvironmentSpec,
    ) -> Result<EnvironmentProvisioning, EnvironmentProvisionError> {
        let mut environment_spec = match self.state.environment(name).await? {
            Some(environment) => environment.spec,
            None => EnvironmentSpec { cloud_sandbox: None, provider_address: None, host_direct: None, docker: Some(spec.clone()) },
        };
        environment_spec.docker = Some(spec.clone());
        let address = self.state.provider_address(name, &environment_spec, None).await?;
        let provider = self.state.environment_providers().get(&address)?;
        let context = DockerToolContext;
        let mut tools = if provider.receives_host_tools() {
            self.state.environment_tools.prepare(DOCKER_PROVIDER_KIND, name, &context).await?
        } else {
            Vec::new()
        };
        if provider.receives_host_tools() {
            let sockets = self
                .state
                .environment_sockets
                .as_ref()
                .ok_or("EnvironmentSocketUnavailable: contained provisioning requires a crew socket server")?;
            let path = sockets.prepare(EnvironmentId::new(name)).await?;
            let environment_socket = contained_daemon_socket_path(path.as_path());
            for tool in &mut tools {
                for update in &mut tool.environment {
                    if let EnvironmentVariableUpdate::Set { name, value, .. } = update {
                        if name == DAEMON_SOCKET_ENV {
                            *value = environment_socket.to_string_lossy().into_owned();
                        }
                    }
                }
                for asset in &mut tool.assets {
                    if asset.kind == EnvironmentToolAssetKind::UnixSocket {
                        // Mount a dedicated directory containing only this socket.
                        // Keeping the directory stable permits socket replacement on restart.
                        asset.host_path = flotilla_protocol::DaemonHostPath::new(
                            path.as_path().parent().ok_or("EnvironmentSocketInvalid: socket has no host directory")?,
                        );
                        asset.environment_path = flotilla_protocol::ExecutionEnvironmentPath::new(
                            environment_socket.parent().ok_or("EnvironmentSocketInvalid: socket has no contained directory")?,
                        );
                        asset.kind = EnvironmentToolAssetKind::Directory;
                    }
                }
            }
        }
        // Reject parent traversal rather than guessing how a guest's symlinks
        // resolve it. Path component comparisons already ignore redundant `.`.
        for mount in &spec.mounts {
            if Path::new(&mount.target_path).components().any(|part| part == std::path::Component::ParentDir) {
                return Err(format!("mount target {} must not contain parent traversal", mount.target_path).into());
            }
        }
        for tool in &tools {
            for asset in &tool.assets {
                let reserved_path = match asset.kind {
                    EnvironmentToolAssetKind::UnixSocket => asset
                        .environment_path
                        .as_path()
                        .parent()
                        .ok_or_else(|| format!("Unix socket asset {} has no parent directory", asset.environment_path))?,
                    EnvironmentToolAssetKind::File | EnvironmentToolAssetKind::Directory => asset.environment_path.as_path(),
                };
                if spec.mounts.iter().any(|mount| Path::new(&mount.target_path) == reserved_path) {
                    return Err(format!("mount target {} is reserved for {}", reserved_path.display(), asset.purpose).into());
                }
            }
            for update in &tool.environment {
                if let EnvironmentVariableUpdate::Set { name, purpose, .. } = update {
                    if spec.env.contains_key(name) {
                        return Err(format!("environment variable {name} is reserved for {purpose}").into());
                    }
                }
            }
        }
        let credential_refs = credential_refs_from_environment(spec)?;
        let credential_scopes = credential_scopes_from_environment(spec)?;
        let credential_permissions = credential_permissions_from_environment(spec)?;

        let env_id = EnvironmentId::new(name.to_string());
        let mut environment_variables = spec
            .env
            .iter()
            .filter(|(name, _)| !matches!(name.as_str(), CREDENTIAL_REFS_ENV | CREDENTIAL_SCOPES_ENV | CREDENTIAL_PERMISSIONS_ENV))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect::<Vec<_>>();
        let credential_config_fragments = match &self.state.credential_store {
            Some(store) => match store.vessel_config_fragments(&credential_refs, &spec.env).await {
                Ok(fragments) => fragments,
                Err(error) => {
                    return Err(discard_uncreated_environment(
                        self.state.credential_store.as_deref(),
                        self.state.agent_material.as_deref(),
                        name,
                        error,
                    )
                    .await)
                }
            },
            None if credential_refs.is_empty() => Vec::new(),
            None => {
                return Err(discard_uncreated_environment(
                    None,
                    self.state.agent_material.as_deref(),
                    name,
                    "host-local credential store unavailable".to_string(),
                )
                .await)
            }
        };
        let agent_material_fragments = self
            .state
            .agent_material
            .as_deref()
            .map(|registry| registry.fragments(&spec.required_agent_adapters, &spec.env))
            .unwrap_or_default();
        let agent_environment_claims =
            match compose_agent_environment(credential_config_fragments.iter().cloned().chain(agent_material_fragments.iter().cloned())) {
                Ok(composed) => composed,
                Err(error) => {
                    return Err(discard_uncreated_environment(
                        self.state.credential_store.as_deref(),
                        self.state.agent_material.as_deref(),
                        name,
                        error,
                    )
                    .await)
                }
            };
        let creation_agent_environment = compose_agent_environment(agent_material_fragments.iter().cloned())
            .expect("agent material fragments already composed successfully with credential claims");
        for (name, value) in &creation_agent_environment.environment {
            if !environment_variables.iter().any(|(existing, _)| existing == name) {
                environment_variables.push((name.clone(), value.clone()));
            }
        }
        let material_deliveries = match &self.state.agent_material {
            Some(registry) => match registry.prepare(name, &spec.required_agent_adapters, &spec.env).await {
                Ok(deliveries) => deliveries,
                Err(error) => {
                    return Err(discard_uncreated_environment(
                        self.state.credential_store.as_deref(),
                        self.state.agent_material.as_deref(),
                        name,
                        error,
                    )
                    .await)
                }
            },
            None => Vec::new(),
        };
        // Component-wise overlap checks rely on the earlier rejection of `..`
        // mount targets. Keep that validation ahead of reserved-path checks.
        for delivery in &material_deliveries {
            let reserved = delivery.mount.environment_path.as_path();
            for mount in &spec.mounts {
                let target = Path::new(&mount.target_path);
                if target.starts_with(reserved) || reserved.starts_with(target) {
                    return Err(
                        format!("mount target {} overlaps reserved agent material at {}", target.display(), reserved.display()).into()
                    );
                }
            }
        }
        let prepared_auth = match &self.state.credential_store {
            Some(store) => match composed_image_pull_auth(
                &self.state.daemon,
                &self.state.namespace,
                &self.state.local_host_ref,
                store,
                &spec.image,
                spec.image_build_ref.as_deref(),
            )
            .await
            {
                Ok(Some(auth)) => Some(auth),
                Ok(None) => match store.prepare_registry_pull(name, &credential_refs, &spec.image).await {
                    Ok(auth) => auth,
                    Err(error) => {
                        return Err(discard_uncreated_environment(
                            self.state.credential_store.as_deref(),
                            self.state.agent_material.as_deref(),
                            name,
                            error,
                        )
                        .await)
                    }
                },
                Err(error) => {
                    return Err(discard_uncreated_environment(
                        self.state.credential_store.as_deref(),
                        self.state.agent_material.as_deref(),
                        name,
                        error,
                    )
                    .await)
                }
            },
            None if credential_refs.is_empty() => None,
            // Defence in depth: the earlier credential-config step rejects this
            // state today. Keep registry preflight independently fail-closed if
            // the provisioning steps are reordered in a future change.
            None => {
                return Err(discard_uncreated_environment(
                    None,
                    self.state.agent_material.as_deref(),
                    name,
                    "host-local credential store unavailable".to_string(),
                )
                .await)
            }
        };
        let mut provisioned_mounts = Vec::with_capacity(spec.mounts.len() + material_deliveries.len());
        provisioned_mounts.extend(spec.mounts.iter().map(flotilla_environment::environment::ProvisionedMount::from));
        let capabilities = provider.capabilities().ok_or("environment provider has not declared its capabilities")?;
        deliver_agent_material(&capabilities, &material_deliveries, &mut tools, &mut provisioned_mounts).await?;
        let opts = CreateOpts {
            tokens: environment_variables,
            working_directory: None,
            image_pull_policy: spec.pull_policy.into(),
            provisioned_mounts,
            tools,
            prepared_auth,
            cpu_limit: None,
            devices: spec.devices.clone(),
        };
        let prepared = match provider
            .prepare(
                &environment_spec,
                &flotilla_environment::environment::PrepareOpts { prepared_auth: opts.prepared_auth.clone(), ..Default::default() },
            )
            .await
        {
            Ok(prepared) => prepared,
            Err(error) => {
                return Err(discard_uncreated_environment(
                    self.state.credential_store.as_deref(),
                    self.state.agent_material.as_deref(),
                    name,
                    error,
                )
                .await)
            }
        };
        let handle = match provider.provision(env_id.clone(), &prepared, opts.into()).await {
            Ok(handle) => handle,
            // Retained backing may still use staged credentials and harness homes.
            Err(error @ EnvironmentProvisionError::RetryAdoption(_)) => return Err(error),
            Err(error) => {
                let cleanup_errors =
                    forget_environment_state(self.state.credential_store.as_deref(), self.state.agent_material.as_deref(), name).await;
                if !cleanup_errors.is_empty() {
                    return Err(format!("{error}; additionally failed to {}", cleanup_errors.join("; ")).into());
                }
                return Err(error);
            }
        };
        let image_ref = handle.image().as_str().to_string();
        drop(agent_environment_claims);
        let local_image_id = match handle.local_image_id() {
            Some(digest) => digest.to_string(),
            None => {
                return Err(discard_failed_environment(
                    &handle,
                    self.state.credential_store.as_deref(),
                    self.state.agent_material.as_deref(),
                    name,
                    format!("docker environment provider did not report an image digest for {name}"),
                )
                .await)
            }
        };

        let container_id = handle.backing_id().to_string();
        // The vessel's work credentials land aboard now; each crew's launch reads its own.
        let mut delivered = Vec::new();
        if let Some(store) = &self.state.credential_store {
            match store
                .prepare_scoped_with_permissions(name, &credential_refs, &credential_scopes, &credential_permissions, handle.runner())
                .await
            {
                Ok(environment) => delivered = environment,
                Err(error) => {
                    return Err(discard_failed_environment(&handle, Some(store), self.state.agent_material.as_deref(), name, error).await)
                }
            }
        } else if !credential_refs.is_empty() {
            return Err(discard_failed_environment(
                &handle,
                None,
                self.state.agent_material.as_deref(),
                name,
                "host-local credential store unavailable".to_string(),
            )
            .await);
        }
        let resolved_credential_fragments = match &self.state.credential_store {
            Some(store) => match store.vessel_config_fragments_for_runner(&credential_refs, &spec.env, &*handle.runner()).await {
                Ok(fragments) => fragments,
                Err(error) => {
                    return Err(discard_failed_environment(
                        &handle,
                        self.state.credential_store.as_deref(),
                        self.state.agent_material.as_deref(),
                        name,
                        error,
                    )
                    .await)
                }
            },
            None => Vec::new(),
        };
        let resolved_agent_environment = compose_agent_environment(
            resolved_credential_fragments
                .into_iter()
                .chain(agent_material_fragments.iter().cloned())
                .chain(crew_git_identity_fragments(&delivered)),
        )
        .expect("resolved fragments preserve the successfully checked agent environment claims");
        if let Err(error) =
            stage_agent_environment(&*handle.runner(), self.state.config.state_dir().as_path(), &resolved_agent_environment.contents).await
        {
            return Err(discard_failed_environment(
                &handle,
                self.state.credential_store.as_deref(),
                self.state.agent_material.as_deref(),
                name,
                error,
            )
            .await);
        }
        for delivery in &material_deliveries {
            let args = delivery.preflight.args.iter().map(String::as_str).collect::<Vec<_>>();
            if let Err(error) = handle.runner().run(&delivery.preflight.command, &args, Path::new("/"), &ChannelLabel::Default).await {
                return Err(discard_failed_environment(
                    &handle,
                    self.state.credential_store.as_deref(),
                    self.state.agent_material.as_deref(),
                    name,
                    format!("{}: {error}", delivery.preflight.failure_context),
                )
                .await);
            }
        }
        let probed = match probe_provisioned_environment(&self.state, &env_id, &handle).await {
            Ok(probed) => probed,
            Err(error) => {
                return Err(discard_failed_environment(
                    &handle,
                    self.state.credential_store.as_deref(),
                    self.state.agent_material.as_deref(),
                    name,
                    error,
                )
                .await);
            }
        };
        if let Err(error) = verify_declared_agent_adapters(spec, &probed.registry) {
            return Err(discard_failed_environment(
                &handle,
                self.state.credential_store.as_deref(),
                self.state.agent_material.as_deref(),
                name,
                probed.lacking(error),
            )
            .await);
        }
        if let Err(error) = self
            .state
            .daemon
            .register_provisioned_environment(env_id.clone(), Arc::clone(&handle), probed.bag, Some(probed.registry))
            .map_err(|err| format!("failed to register provisioned environment {env_id}: {err}"))
        {
            return Err(discard_failed_environment(
                &handle,
                self.state.credential_store.as_deref(),
                self.state.agent_material.as_deref(),
                name,
                error,
            )
            .await);
        }
        let handle_registry_digest = handle.registry_digest().map(str::to_owned);
        self.state.register_provisioned_environment(container_id.clone(), handle).await;
        Ok(EnvironmentProvisioning::Local(LocalProvisioning {
            backing_id: Some(container_id),
            image_ref: Some(image_ref),
            local_image_id: Some(local_image_id),
            registry_digest: handle_registry_digest,
            configured_limits: Some(ConfiguredResourceLimits {
                cpus: None,
                cpu_shares: Some(flotilla_environment::environment::docker::CREW_CPU_SHARES),
                build_jobs: None,
                linker_threads: None,
            }),
        }))
    }
}

/// The runtime a sweep of `provider`'s inventory reclaims through: a backing it lists is that
/// provider's, whether or not a record still names one.
pub(super) struct SweptProvider {
    pub(super) runtime: DockerControllerRuntime,
    pub(super) provider: Arc<dyn EnvironmentProvider>,
}

#[async_trait]
impl EnvironmentRuntime for SweptProvider {
    async fn provision_environment(
        &self,
        name: &str,
        spec: &EnvironmentSpec,
    ) -> Result<flotilla_provisioning::reconcilers::EnvironmentProvisioning, EnvironmentProvisionError> {
        self.runtime.provision_environment(name, spec).await
    }

    async fn destroy(&self, environment_ref: &str, backing_id: &str) -> Result<(), String> {
        self.runtime.destroy_backing(environment_ref, backing_id, Some(&*self.provider)).await
    }

    async fn cleanup(&self, environment_ref: &str) -> Result<(), String> {
        self.runtime.cleanup(environment_ref).await
    }
}

#[async_trait]
impl EnvironmentRuntime for DockerControllerRuntime {
    async fn provision_environment(
        &self,
        name: &str,
        spec: &EnvironmentSpec,
    ) -> Result<flotilla_provisioning::reconcilers::EnvironmentProvisioning, EnvironmentProvisionError> {
        // A cloud sandbox always takes its own provider's path, which records it
        // as a cloud backing and refuses any other environment input beside it.
        match &spec.docker {
            Some(docker) if spec.cloud_sandbox.is_none() => self.provision_docker(name, docker).await,
            _ => super::provider_path::provision(&self.state, name, spec).await,
        }
    }

    async fn destroy(&self, environment_ref: &str, container_id: &str) -> Result<(), String> {
        self.destroy_backing(environment_ref, container_id, None).await
    }

    async fn destroy_unrecorded(&self, environment_ref: &str) -> Result<(), String> {
        let provider = self.provider_for_environment(environment_ref).await?;
        // The record may predate status persistence, or the daemon may have
        // restarted after Docker creation. Mutable mount labels are irrelevant.
        for backing in provider.list_backings().await? {
            if backing.environment_id.as_str() == environment_ref {
                self.destroy(environment_ref, &backing.backing_id).await?;
            }
        }
        self.cleanup(environment_ref).await
    }

    async fn cleanup(&self, environment_ref: &str) -> Result<(), String> {
        // A captured vessel's client and bindings go once its work is pushed and archived.
        if let Some(purser) = &self.state.purser {
            purser.release(environment_ref).await?;
        }
        // An SSH host's vessel agents go with its Environment (#3792).
        if let (Some(vessels), Some(profile)) = (&self.state.ssh_host_vessels, self.state.ssh_host.get(environment_ref)) {
            vessels.retire_environment(&profile).await;
        }
        if let Some(sockets) = &self.state.environment_sockets {
            sockets.remove(&EnvironmentId::new(environment_ref)).await?;
        }
        let environment = self.state.environment(environment_ref).await?;
        if environment.as_ref().is_some_and(|environment| environment.spec.host_direct.is_some()) {
            self.provider_for_environment(environment_ref).await?.destroy(environment_ref).await?;
        }
        let mut components = Path::new(environment_ref).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_))) || components.next().is_some() {
            // Resource names are not globally constrained to DNS labels. Legacy or
            // malformed identities must not escape the state root or wedge deletion.
            warn!(environment = environment_ref, "skipping environment state cleanup: identity must name one state directory");
            return Ok(());
        }
        let mut cleanup_errors =
            forget_environment_state(self.state.credential_store.as_deref(), self.state.agent_material.as_deref(), environment_ref).await;
        if let Some(registry) = self.state.agent_material.as_deref() {
            let lifecycles = self.state.daemon.lifecycle_reads();
            // Forced deletion may already have removed the resource owners.
            // Admission names environments env-convoy-<32 hex UUID>-<vessel>.
            let mut convoy_ref = environment_ref
                .strip_prefix("env-")
                .filter(|name| {
                    name.starts_with("convoy-")
                        && name.as_bytes().get(39) == Some(&b'-')
                        && name[7..39].bytes().all(|byte| byte.is_ascii_hexdigit())
                })
                .map(|name| name[..39].to_string())
                .unwrap_or_else(|| "unowned".to_string());
            // A failed owner lookup may archive under this fallback rather than
            // the later-resolved convoy. Preserve the logs and continue cleanup.
            // The environment's holder is its vessel, whose convoy archives it.
            if let Some(vessel) = environment.as_ref().and_then(|environment| environment.vessel.as_ref()) {
                match lifecycles.vessels().and_then(|vessels| vessels.find(vessel)) {
                    Ok(Some(vessel)) => convoy_ref = flotilla_resources::account_access::path_component(&vessel.convoy),
                    Ok(None) => {}
                    Err(error) => cleanup_errors.push(error),
                }
            }
            if !matches!(Path::new(&convoy_ref).components().collect::<Vec<_>>().as_slice(), [std::path::Component::Normal(_)]) {
                cleanup_errors.push("archive convoy identity must name one directory".to_string());
                convoy_ref = "unowned".into();
            }
            if let Err(error) = registry.archive_environment_home(&convoy_ref, environment_ref).await {
                cleanup_errors.push(error);
            }
        }
        let cleat_state = self.state.config.state_dir().as_path().join("contained-cleat").join(environment_ref);
        match tokio::fs::remove_dir_all(&cleat_state).await {
            Ok(()) => info!(environment = environment_ref, path = %cleat_state.display(), "removed contained-cleat environment state"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => cleanup_errors.push(format!("remove contained-cleat state {}: {error}", cleat_state.display())),
        }
        if !cleanup_errors.is_empty() {
            return Err(cleanup_errors.join("; "));
        }
        Ok(())
    }
}

pub(super) fn verify_declared_agent_adapters(
    spec: &flotilla_resources::DockerEnvironmentSpec,
    registry: &ProviderRegistry,
) -> Result<(), String> {
    let discovered = registry.agent_adapters.ids().collect::<BTreeSet<_>>();
    let missing =
        spec.declared_agent_adapters.iter().map(String::as_str).filter(|adapter| !discovered.contains(adapter)).collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "image `{}` declares agent adapter{} {}, but interior discovery did not find {}",
        spec.image,
        if missing.len() == 1 { "" } else { "s" },
        missing.iter().map(|adapter| format!("`{adapter}`")).collect::<Vec<_>>().join(", "),
        if missing.len() == 1 { "it" } else { "them" },
    ))
}

pub(super) fn credential_refs_from_environment(spec: &flotilla_resources::DockerEnvironmentSpec) -> Result<BTreeSet<String>, String> {
    spec.env
        .get(CREDENTIAL_REFS_ENV)
        .map(|encoded| serde_json::from_str(encoded).map_err(|error| format!("invalid credential references: {error}")))
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(super) fn credential_scopes_from_environment(
    spec: &flotilla_resources::DockerEnvironmentSpec,
) -> Result<BTreeMap<String, BTreeSet<flotilla_resources::RepositoryKey>>, String> {
    spec.env
        .get(CREDENTIAL_SCOPES_ENV)
        .map(|encoded| serde_json::from_str(encoded).map_err(|error| format!("invalid credential scopes: {error}")))
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(super) fn credential_permissions_from_environment(
    spec: &flotilla_resources::DockerEnvironmentSpec,
) -> Result<BTreeMap<String, BTreeMap<String, String>>, String> {
    spec.env
        .get(CREDENTIAL_PERMISSIONS_ENV)
        .map(|encoded| serde_json::from_str(encoded).map_err(|error| format!("invalid credential permissions: {error}")))
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(super) async fn discard_failed_environment(
    handle: &EnvironmentHandle,
    credential_store: Option<&CredentialStore>,
    agent_material: Option<&AgentMaterialRegistry>,
    environment_ref: &str,
    error: impl Into<String>,
) -> EnvironmentProvisionError {
    let error = error.into();
    if !handle.created_for_setup() {
        return EnvironmentProvisionError::RetryAdoption(error);
    }
    let mut cleanup_errors = Vec::new();
    if let Err(cleanup_error) = handle.destroy().await {
        cleanup_errors.push(format!("destroy rejected environment: {cleanup_error}"));
    }
    cleanup_errors.extend(forget_environment_state(credential_store, agent_material, environment_ref).await);
    if cleanup_errors.is_empty() {
        error.into()
    } else {
        format!("{error}; additionally failed to {}", cleanup_errors.join("; ")).into()
    }
}

pub(super) async fn discard_uncreated_environment(
    credential_store: Option<&CredentialStore>,
    agent_material: Option<&AgentMaterialRegistry>,
    environment_ref: &str,
    error: impl Into<EnvironmentProvisionError>,
) -> EnvironmentProvisionError {
    let error = error.into();
    let cleanup_errors = forget_environment_state(credential_store, agent_material, environment_ref).await;
    if cleanup_errors.is_empty() {
        error
    } else {
        format!("{error}; additionally failed to {}", cleanup_errors.join("; ")).into()
    }
}

pub(super) async fn forget_environment_state(
    credential_store: Option<&CredentialStore>,
    agent_material: Option<&AgentMaterialRegistry>,
    environment_ref: &str,
) -> Vec<String> {
    let mut cleanup_errors = Vec::new();
    if let Some(store) = credential_store {
        if let Err(cleanup_error) = store.forget_environment(environment_ref).await {
            cleanup_errors.push(format!("remove credential cache: {cleanup_error}"));
        }
    }
    if let Some(registry) = agent_material {
        if let Err(cleanup_error) = registry.discard_delivered_credentials(environment_ref).await {
            cleanup_errors.push(format!("discard delivered agent credential: {cleanup_error}"));
        }
    }
    cleanup_errors
}

/// What a probe found inside a provisioned environment.
pub(super) struct ProbedEnvironment {
    pub(super) bag: EnvironmentBag,
    pub(super) registry: Arc<ProviderRegistry>,
    unanswered: Vec<String>,
}

impl ProbedEnvironment {
    /// The probe of a running environment taken up again, which needs only its crew's sessions. A
    /// tool that gave no answer is unknown, and is [asked for again](find_unanswered_tools).
    pub(super) fn with_sessions(self) -> Result<Self, String> {
        if self.unanswered.is_empty() || !self.registry.terminal_pools.is_empty() {
            Ok(self)
        } else {
            Err(format!("detect what runs its sessions: {}", self.unanswered.join("; ")))
        }
    }

    /// As [`lacking`], of what this probe found.
    pub(super) fn lacking(&self, missing: impl Into<VesselError>) -> VesselError {
        match missing.into() {
            VesselError::Refused(missing) => lacking(missing, &self.unanswered),
            unanswered => unanswered,
        }
    }
}

/// `missing`, what a new environment was found to lack where the commands `unanswered` gave no
/// answer: with any, whether it lacks it is not known.
pub(super) fn lacking(missing: String, unanswered: &[String]) -> VesselError {
    if unanswered.is_empty() {
        VesselError::Refused(missing)
    } else {
        VesselError::Unanswered(format!("{missing}; no answer from {}", unanswered.join("; ")))
    }
}

pub(super) async fn probe_provisioned_environment(
    state: &ControllerRuntimeState,
    env_id: &EnvironmentId,
    handle: &EnvironmentHandle,
) -> Result<ProbedEnvironment, VesselError> {
    let env_vars = handle.env_vars().await?;
    let discovery = state.daemon.discovery_runtime();
    let ProvisionedDetection { bag, unanswered } =
        run_provisioned_host_detectors(&discovery.host_detectors, &*handle.runner(), &env_vars).await;
    if !unanswered.is_empty() {
        warn!(environment = %env_id, unanswered = %unanswered.join("; "), "commands gave no answer while its tools were detected");
    }
    let (config, probe_root) = interior_probes(state, env_id, handle);
    let registry = discovery.factories.probe_all(&bag, &config, &probe_root, handle.runner()).await;
    Ok(ProbedEnvironment { bag, registry: Arc::new(registry), unanswered })
}

/// What the providers inside environment `env_id` are configured by, and probed from.
fn interior_probes(
    state: &ControllerRuntimeState,
    env_id: &EnvironmentId,
    handle: &EnvironmentHandle,
) -> (ConfigStore, ExecutionEnvironmentPath) {
    let config = state.config.base_path().as_path().join(format!("env-discovery/{env_id}"));
    (ConfigStore::with_base(config), ExecutionEnvironmentPath::new(handle.capabilities().workspace_root))
}

/// Asks again for the tools of registered environment `env_id` that gave no answer when it was
/// last looked at, and adds those that answer now to what its crew has.
pub(super) async fn find_unanswered_tools(state: &ControllerRuntimeState, env_id: &EnvironmentId) {
    let environments = state.daemon.environment_manager();
    let Ok(known) = environments.provisioned_environment(env_id) else { return };
    let asked = known.env_bag.unanswered().clone();
    if asked.is_empty() {
        return;
    }
    let env_vars = known.env_bag.provisioned_environment().cloned().unwrap_or_default();
    let discovery = state.daemon.discovery_runtime();
    let runner = known.handle.runner();
    let ProvisionedDetection { bag, .. } = rerun_unanswered_detectors(&discovery.host_detectors, &*runner, &env_vars, known.env_bag).await;
    let answered = asked.difference(bag.unanswered()).cloned().collect::<Vec<_>>();
    if answered.is_empty() {
        return;
    }
    let (config, probe_root) = interior_probes(state, env_id, &known.handle);
    let mut registry = known.registry.as_deref().cloned().unwrap_or_default();
    discovery.factories.activate(&mut registry, &bag, &config, &probe_root, &runner).await;
    environments.update_provisioned_environment_discovery(env_id, &known.handle, bag, Some(Arc::new(registry)));
    info!(environment = %env_id, answered = %answered.join("; "), "commands that had given no answer did, and its crew has what they found");
}

// Agent material chooses a transport independently of executable/tool delivery.
pub(super) async fn deliver_agent_material(
    capabilities: &flotilla_protocol::provider::ProviderCapabilities,
    deliveries: &[flotilla_credentials::AgentMaterialDelivery],
    tools: &mut Vec<EnvironmentTool>,
    provisioned_mounts: &mut Vec<flotilla_environment::environment::ProvisionedMount>,
) -> Result<(), String> {
    for delivery in deliveries {
        if !capabilities.material_modes.contains(&flotilla_protocol::provider::MaterialMode::Shared) {
            let metadata =
                tokio::fs::symlink_metadata(delivery.mount.host_path.as_path()).await.map_err(|e| format!("agent material source: {e}"))?;
            let kind = if metadata.is_dir() { EnvironmentToolAssetKind::Directory } else { EnvironmentToolAssetKind::File };
            // Providers without Shared material receive an initial copy after hello.
            // Docker keeps the writable home host-backed for the whole session.
            tools.push(EnvironmentTool::new("agent material", delivery.mount.environment_path.as_path()).with_asset(
                EnvironmentToolAsset::new(
                    delivery.mount.host_path.as_path(),
                    delivery.mount.environment_path.as_path(),
                    kind,
                    EnvironmentToolAssetAccess::ReadOnly,
                    "agent material",
                ),
            ));
        } else {
            provisioned_mounts.push(delivery.mount.clone());
        }
    }
    Ok(())
}
