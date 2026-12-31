//! Where a crew works, read as its vessel is placed: what its vessel is, and how it reaches each of
//! its repositories. A [`flotilla_agent::adapter::BriefShape::Whole`] prompt says it.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_agent::adapter::{ForgejoAccess, PushAccess, RepositoryStanding, SeatPlace, VesselNature};
use flotilla_resources::{
    environment_records::EnvironmentRecord, forge_records::ForgeRecords, remote_host, CredentialConsumer,
    CredentialSpec, ForgeKind, ForgeSpec, Repository, RepositoryKey, RepositorySpec, ResourceError, VesselRequirement,
    ISSUE_TRACKER_CREDENTIAL_SUFFIX,
};
use flotilla_store::kind_ports::KindKeyed;

/// The records that say how a crew reaches a repository.
#[derive(Clone)]
pub struct PlaceReads {
    pub credentials: Arc<dyn KindKeyed<CredentialSpec>>,
    pub forges: Arc<dyn ForgeRecords>,
}

/// A credential delivered for a repository.
struct Delivered<'a> {
    name: &'a str,
    /// None where its declaration is not read here, so what it reaches is not known.
    consumer: Option<CredentialConsumer>,
}

impl PlaceReads {
    /// The place of a crew aboard a vessel of `requirement` in `environment`, with `repositories`.
    pub(crate) async fn place(
        &self,
        namespace: &str,
        environment: &EnvironmentRecord,
        requirement: &VesselRequirement,
        repositories: &dyn KindKeyed<Repository>,
        keys: &[RepositoryKey],
    ) -> Result<SeatPlace, String> {
        let vessel = vessel_nature(environment);
        let mut standings = BTreeMap::new();
        for key in keys {
            let repository = repositories.get_read(namespace, &key.to_string()).await;
            let repository = repository.map_err(|error| format!("repository {key}: {error}"))?.object.spec;
            let forge = match repository.forge() {
                Some(forge) => self.forges.at_service_url(&forge.service_url).await?,
                None => None,
            };
            let delivered = self.delivered(namespace, requirement, key).await?;
            let push = match vessel {
                // What the host's own logins reach is not flotilla's to say.
                VesselNature::Host => PushAccess::Unrefused,
                _ => push_access(&repository, forge.as_ref(), requirement, &delivered),
            };
            let forgejo = forge.filter(|forge| forge.kind == ForgeKind::Forgejo).map(|forge| {
                let token = delivered.iter().any(
                    |credential| matches!(&credential.consumer, Some(CredentialConsumer::Forgejo { forge_ref, .. }) if **forge_ref == *forge.forge_id),
                );
                // A vessel whose egress a purser carries is given no file: the purser holds the token.
                let captured = environment.spec.cloud_sandbox.as_ref().is_some_and(|sandbox| sandbox.capture.is_some());
                match (token, captured) {
                    (false, _) => ForgejoAccess::NoToken,
                    (true, true) => ForgejoAccess::Token,
                    (true, false) => ForgejoAccess::TokenFile,
                }
            });
            let fork_of = repository.upstream().filter(|_| repository.is_fork()).map(|upstream| upstream.url.clone());
            standings.insert(key.clone(), RepositoryStanding { push, fork_of, forgejo });
        }
        Ok(SeatPlace { vessel, repositories: standings })
    }

    /// What `requirement` delivers for repository `key`, but for a token that reaches only issues.
    async fn delivered<'a>(
        &self,
        namespace: &str,
        requirement: &'a VesselRequirement,
        key: &RepositoryKey,
    ) -> Result<Vec<Delivered<'a>>, String> {
        let mut delivered = Vec::new();
        let scoped = requirement.credential_scopes.iter().filter(|(_, repositories)| repositories.contains(key));
        for (name, _) in scoped.filter(|(name, _)| !name.ends_with(ISSUE_TRACKER_CREDENTIAL_SUFFIX)) {
            let consumer = match self.credentials.get_read(namespace, name).await {
                Ok(credential) => Some(credential.object.spec.consumer),
                Err(ResourceError::NotFound { .. }) => None,
                Err(error) => return Err(format!("credential {name}: {error}")),
            };
            delivered.push(Delivered { name, consumer });
        }
        Ok(delivered)
    }
}

/// What `environment` is, by the provider that realised it.
fn vessel_nature(environment: &EnvironmentRecord) -> VesselNature {
    let descriptor = environment.launch.as_ref().and_then(|launch| launch.provider_descriptor.as_ref());
    if environment.spec.host_direct.is_some() || descriptor.is_some_and(|provider| provider.capabilities.host_filesystem) {
        VesselNature::Host
    } else if environment.spec.docker.is_some() {
        VesselNature::Container
    } else {
        VesselNature::Sandbox
    }
}

/// Whether what a vessel was `delivered` for `repository`, on `forge`, may write to it.
fn push_access(
    repository: &RepositorySpec,
    forge: Option<&ForgeSpec>,
    requirement: &VesselRequirement,
    delivered: &[Delivered<'_>],
) -> PushAccess {
    let Some(own) = repository.forge().and_then(|forge| remote_host(&forge.url())) else { return PushAccess::Unrefused };
    let on = |host: &str| own.eq_ignore_ascii_case(host);
    let may_write = |credential: &Delivered<'_>| match &credential.consumer {
        None => true,
        Some(CredentialConsumer::Gh) => on("github.com"),
        Some(CredentialConsumer::GithubApp { permissions, .. }) => {
            let permissions = requirement.credential_permissions.get(credential.name).or(permissions.as_ref());
            on("github.com") && permissions.is_none_or(|granted| granted.get("contents").is_some_and(|level| level != "read"))
        }
        Some(CredentialConsumer::Forgejo { forge_ref, .. }) => forge.is_some_and(|forge| *forge.forge_id == **forge_ref),
        Some(CredentialConsumer::GitHttpToken { host, .. }) => on(host.split(':').next().unwrap_or(host)),
        Some(
            CredentialConsumer::Claude
            | CredentialConsumer::ClaudeOauth { .. }
            | CredentialConsumer::AgentServiceKey { .. }
            | CredentialConsumer::Codex
            | CredentialConsumer::CodexOauth { .. }
            | CredentialConsumer::DockerRegistry { .. }
            | CredentialConsumer::ReviewBundleStore { .. },
        ) => false,
    };
    if delivered.iter().any(may_write) {
        PushAccess::Unrefused
    } else {
        PushAccess::Refused
    }
}
