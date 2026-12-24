//! Repository-scoped provider discovery supplied by core.
use super::*;
use flotilla_discovery_api::{EnvironmentBag, UnmetRequirement};
use flotilla_forge_forgejo::FORGEJO_AUTH_PROVIDER;
use flotilla_observation::forge_observation::ForgeReads;
use flotilla_vcs::{
    forge_credentials::{GitHttpCredential, GitHttpCredentials, GitHttpIdentity, GitHttpRefusal},
    providers::detection::remote_assertion,
};
/// What a repository's provider bag reads: the declared forges, and the credential the daemon
/// signs in to a Forgejo forge with.
#[derive(Clone)]
pub struct ProviderBagReads {
    pub forges: Arc<dyn KindListed<Forge>>,
    pub credentials: Arc<dyn KindKeyed<CredentialSpec>>,
}

impl ProviderBagReads {
    pub fn of(reads: &flotilla_read_surface::ResourceReads) -> Self {
        Self { forges: reads.listed::<Forge>(), credentials: reads.keyed::<CredentialSpec>() }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn discover_repository_change_request_with(
    forge_reads: &ForgeReads,
    bag_reads: &ProviderBagReads,
    config: &ConfigStore,
    discovery: &DiscoveryRuntime,
    environment_manager: &EnvironmentManager,
    local_environment_id: &EnvironmentId,
    namespace: &str,
    repository: &RepositorySpec,
) -> Result<Arc<dyn ChangeRequestTracker>, String> {
    let identity = repository.forge().ok_or("no forge identity")?;
    let bag = repository_provider_bag(bag_reads, config, environment_manager, local_environment_id, namespace, repository).await?;
    let reader = discovery.observation_credentials.require_for_bag(discovery.runner.as_ref(), namespace, &bag).await?;
    let (bag, runner) = (reader.assert_in(bag), reader.runner(&discovery.runner));
    let probe_root = ExecutionEnvironmentPath::new(config.base_path().as_ref());
    let mut unmet = Vec::new();
    for factory in &discovery.factories.change_requests {
        match factory.probe(&bag, config, &probe_root, Arc::clone(&runner)).await {
            Ok(provider) => {
                return Ok(Arc::new(flotilla_observation::forge_observation::ObservedChangeRequestTracker {
                    inner: provider,
                    reads: {
                        let mut reads = forge_reads.clone();
                        reads.namespace = namespace.into();
                        reads.credential = reader.credential().map(str::to_owned);
                        reads
                    },
                    source: flotilla_protocol::IssueSource { service: identity.service_url.clone(), scope: identity.repository.clone() },
                }))
            }
            Err(requirements) => unmet.extend(requirements.into_iter().map(|requirement| match requirement {
                UnmetRequirement::Unanswered(_) => requirement.to_string(),
                known => format!("{known:?}"),
            })),
        }
    }
    Err(format!("change request provider unavailable for {} ({})", identity.service_url, unmet.join(", ")))
}

pub(super) async fn repository_provider_bag(
    reads: &ProviderBagReads,
    config: &ConfigStore,
    environment_manager: &EnvironmentManager,
    local_environment_id: &EnvironmentId,
    namespace: &str,
    repository: &RepositorySpec,
) -> Result<EnvironmentBag, String> {
    let host_bag = environment_manager.environment_bag(local_environment_id).ok_or("local discovery environment unavailable")?;
    // Host capabilities cannot contribute an ambient checkout's forge target.
    let host_bag = host_bag
        .assertions()
        .iter()
        .filter(|assertion| {
            !matches!(
                assertion,
                EnvironmentAssertion::AuthFileExists { provider, .. } if provider == FORGEJO_AUTH_PROVIDER
            ) && !matches!(
                assertion,
                EnvironmentAssertion::RemoteHost { .. }
                    | EnvironmentAssertion::OriginForge { .. }
                    | EnvironmentAssertion::ForgeOverride { .. }
                    | EnvironmentAssertion::GithubReader { .. }
                    | EnvironmentAssertion::VcsCheckoutDetected { .. }
            )
        })
        .fold(EnvironmentBag::new(), |bag, assertion| bag.with(assertion.clone()));
    let Some(identity) = repository.forge() else {
        return Ok(host_bag);
    };
    let remote = format!("{}/{}", identity.service_url.trim_end_matches('/'), identity.repository);
    let forge = match repository.identity() {
        RepositoryIdentity::Forge { forge_ref, .. } => {
            Some(reads.forges.get_read(namespace, forge_ref).await.map_err(|error| format!("Forge {forge_ref}: {error}"))?.object.spec)
        }
        _ => forge_for_remote(&*reads.forges, namespace, &remote).await?,
    };
    let remote_assertion = remote_assertion(&remote, "origin").ok_or_else(|| format!("invalid repository remote {remote}"))?;
    let mut bag = host_bag.with(remote_assertion);
    if let Some(forge) = &forge {
        bag = bag.with(EnvironmentAssertion::origin_forge(forge.clone()));
    }
    // Resolve execution independently of the logical Forge, including builtin GitHub.
    let daemon = config.load_daemon_config()?;
    if let Some(binding) = daemon.forge_overrides.get(identity.service_url.trim_end_matches('/')) {
        binding.validate()?;
        return Ok(bag.with(EnvironmentAssertion::ForgeOverride { binding: binding.clone() }));
    }
    if let Some(forge) = &forge {
        // Read current intent on each request: provider leases compare the
        // resolved bag so a changed identity cannot reuse a stale credential.
        if let Some(identity) = daemon_forgejo_identity(&*reads.credentials, &daemon, namespace, forge).await? {
            bag = bag.with(EnvironmentAssertion::auth_file(FORGEJO_AUTH_PROVIDER, &identity.token_file));
        }
    }
    Ok(bag)
}

/// The daemon's own identity on a Forgejo `forge`: the file-sourced credential `[credentials.forgejo]`
/// maps the forge to. GitHub forges and unmapped Forgejo forges have none.
async fn daemon_forgejo_identity(
    credentials: &dyn KindKeyed<CredentialSpec>,
    daemon: &flotilla_config::DaemonConfig,
    namespace: &str,
    forge: &flotilla_resources::ForgeSpec,
) -> Result<Option<GitHttpCredential>, String> {
    if forge.kind != ForgeKind::Forgejo {
        return Ok(None);
    }
    let Some(name) = daemon.credentials.forgejo.get(&forge.forge_id) else {
        return Ok(None);
    };
    let credential = credentials.get(namespace, name).await.map_err(|error| format!("daemon Forgejo credential {name}: {error}"))?;
    match (&credential.spec.consumer, &credential.spec.source) {
        (CredentialConsumer::Forgejo { forge_ref, username }, CredentialSource::File { path }) if forge_ref == &forge.forge_id => {
            Ok(Some(GitHttpCredential { url: forge.https_url.clone(), username: username.to_string(), token_file: path.to_string() }))
        }
        _ => Err(format!("daemon Forgejo credential {name} must use a file source and target Forge {}", forge.forge_id)),
    }
}

/// The daemon's identities on the forges `[credentials.forgejo]` maps, which every Git
/// invocation of the local environment's checkout providers carries. A mapping whose Forge is
/// not declared yet contributes nothing; host health reports it.
pub(super) struct DaemonForgeCredentials {
    pub(super) reads: ProviderBagReads,
    pub(super) config: Arc<ConfigStore>,
    pub(super) provisioning_namespace: Arc<std::sync::RwLock<String>>,
}

#[async_trait::async_trait]
impl GitHttpCredentials for DaemonForgeCredentials {
    async fn current(&self) -> Result<Vec<GitHttpIdentity>, String> {
        let daemon = self.config.load_daemon_config()?;
        if daemon.credentials.forgejo.is_empty() {
            return Ok(Vec::new());
        }
        let namespace = self.provisioning_namespace.read().expect("provisioning namespace lock poisoned").clone();
        let mut identities = Vec::new();
        for forge_id in daemon.credentials.forgejo.keys() {
            let forge = match self.reads.forges.get_read(&namespace, forge_id).await {
                Ok(forge) => forge.object.spec,
                Err(ResourceError::NotFound { .. }) => continue,
                Err(error) => return Err(format!("Forge {forge_id}: {error}")),
            };
            // A bad mapping fails only its own forge's Git, with the reason; it never runs without
            // the identity it is mapped to. Git elsewhere goes on.
            match daemon_forgejo_identity(&*self.reads.credentials, &daemon, &namespace, &forge).await {
                Ok(identity) => identities.extend(identity.map(GitHttpIdentity::Usable)),
                Err(error) => {
                    let reason = format!("forge {forge_id}: {error}");
                    tracing::warn!(forge = %forge_id, %error, "daemon forge identity unusable; its Git is refused");
                    identities.push(GitHttpIdentity::Unusable(GitHttpRefusal { url: forge.https_url.clone(), reason }));
                }
            }
        }
        Ok(identities)
    }
}
