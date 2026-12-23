//! Work-credential delivery, refresh, and agent-environment composition.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Weak,
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_capability_contract::CredentialCapability;
use flotilla_capability_contract::SessionCapabilitySource;
use flotilla_credentials::{compose_agent_environment, AgentMaterialRegistry, CredentialRefreshError, GithubAppScope};
use flotilla_crew::ports::WorkCredentialReconciler;
use flotilla_provider_runtime::CommandRunner;
use flotilla_resources::attentions::{Attention, Attentions, Sender, Subject};
use flotilla_resources::{
    lifecycle_reads::LifecycleReads,
    unreadable::{self, UnreadableRecord},
    vessel_reads, Convoy, RepositoryTrust, ResourceError,
};
use flotilla_store::kind_ports::KindKeyed;
use tracing::{info, warn};

use super::state::ControllerRuntimeState;

/// Staging and launch resolve the same adapter defaults, delivered values, and
/// explicit home overrides. Selection metadata is carried only for staging.
pub(super) fn agent_material_environment(
    material: &AgentMaterialRegistry,
    required_adapters: &BTreeSet<String>,
    declared: &BTreeMap<String, String>,
    delivered: impl IntoIterator<Item = (String, String)>,
) -> Result<Vec<(String, String)>, String> {
    let mut environment = compose_agent_environment(material.fragments(required_adapters, declared))?.environment;
    for (key, value) in delivered {
        environment.retain(|(existing, _)| existing != &key);
        environment.push((key, value));
    }
    for key in ["CODEX_HOME", "CLAUDE_CONFIG_DIR"] {
        if let Some(value) = declared.get(key) {
            environment.retain(|(existing, _)| existing != key);
            environment.push((key.into(), value.clone()));
        }
    }
    Ok(environment)
}

pub(super) async fn stage_agent_environment(runner: &dyn CommandRunner, fallback: &Path, contents: &str) -> Result<PathBuf, String> {
    let config_base =
        runner.writable_config_base(None, fallback).await.map_err(|error| format!("resolve agent environment path: {error}"))?;
    let path = config_base.join("agent-environment");
    runner.write_file(&path, contents).await.map_err(|error| format!("stage composed agent environment: {error}"))?;
    Ok(path)
}

pub(super) struct RuntimeSessionCapabilities {
    pub(super) state: Weak<ControllerRuntimeState>,
}

#[async_trait]
impl SessionCapabilitySource for RuntimeSessionCapabilities {
    async fn credentials(&self, environment: &str, references: &BTreeSet<String>) -> Result<Vec<CredentialCapability>, String> {
        let state = self.state.upgrade().ok_or("session capability runtime unavailable")?;
        match &state.credential_store {
            Some(store) => store.credentials(environment, references).await,
            None if references.is_empty() => Ok(Vec::new()),
            None => Err("credential delivery observations unavailable".into()),
        }
    }

    async fn endpoints(&self, environment: &str, session: &str) -> Result<BTreeMap<String, String>, String> {
        let state = self.state.upgrade().ok_or("session capability runtime unavailable")?;
        let mut endpoints = match &state.credential_store {
            Some(store) => store.endpoints(environment, session).await?,
            None => BTreeMap::new(),
        };
        if environment == state.host_direct_environment_name {
            if let Some(socket) = state.daemon.daemon_socket_path().await {
                endpoints.insert("Flotilla daemon".into(), socket.display().to_string());
            }
        } else {
            let record = state.environment(environment).await?.ok_or_else(|| format!("environment {environment} not found"))?;
            let env = record.spec.docker.map(|docker| docker.env).or_else(|| record.spec.cloud_sandbox.map(|sandbox| sandbox.env));
            for (key, value) in env.iter().flatten() {
                if let Some((destination, address)) = flotilla_capability_contract::endpoint_for_env(key, value) {
                    endpoints.insert(destination, address);
                }
            }
        }
        Ok(endpoints)
    }
}

pub(super) struct RuntimeWorkCredentialReconciler {
    pub(super) state: Weak<ControllerRuntimeState>,
}

#[async_trait]
impl WorkCredentialReconciler for RuntimeWorkCredentialReconciler {
    async fn reconcile(&self, _namespace: &str, environment_ref: &str) -> Result<(), String> {
        let state = self.state.upgrade().ok_or_else(|| "credential controller is unavailable".to_string())?;
        if state.credential_store.is_none() {
            return Ok(());
        }
        state.credential_events.deliver(environment_ref).await
    }

    async fn ledger_delivery_environment(&self, namespace: &str, environment_ref: &str) -> Result<BTreeMap<String, String>, String> {
        self.reconcile(namespace, environment_ref).await?;
        let state = self.state.upgrade().ok_or_else(|| "credential controller is unavailable".to_string())?;
        let store = state.credential_store.as_ref().ok_or("credential store is unavailable")?;
        store.ledger_delivery_environment(environment_ref).await
    }
}

/// The credential grants held: those that read, and those that do not.
#[derive(Clone, Copy)]
pub(super) struct Grants<'a> {
    pub(super) read: &'a [flotilla_resources::CredentialGrantSpec],
    pub(super) unread: &'a [UnreadableRecord],
}

pub(super) fn github_app_scope_from_grants(
    credential: &str,
    repositories: &BTreeSet<flotilla_resources::RepositoryKey>,
    project: Option<&str>,
    roles: &BTreeSet<String>,
    repository_trust: &BTreeMap<flotilla_resources::RepositoryKey, RepositoryTrust>,
    vessel_repositories_pinned: bool,
    grants: Grants<'_>,
) -> Result<GithubAppScope, String> {
    let mut scope = GithubAppScope::default();
    let mut matched = false;
    for grant in grants.read {
        let selected = repositories.iter().filter_map(|key| repository_trust.get(key).map(|trust| (key.clone(), *trust))).collect();
        let matches = (roles.is_empty() && grant.selector.roles.is_empty() && grant.selector.matches(project, &selected, ""))
            || roles.iter().any(|role| grant.selector.matches(project, &selected, role));
        if !grant.credentials.contains(credential) || !matches {
            continue;
        }
        matched = true;
        if !grant.selector.projects.is_empty()
            && grant.selector.repositories.is_empty()
            && grant.selector.repository_trust.is_none()
            && !vessel_repositories_pinned
        {
            if let Some(project) = project {
                scope.projects.insert(project.to_string());
            }
        } else if grant.selector.repositories.is_empty() {
            scope.fixed_repositories.extend(repositories.iter().cloned());
        } else {
            scope.fixed_repositories.extend(grant.selector.repositories.intersection(repositories).cloned());
        }
    }
    // A grant that does not read (#5339) could only add what the others leave out, or limit what
    // is given where none matches.
    let whole = matched && (!scope.projects.is_empty() || repositories.is_subset(&scope.fixed_repositories));
    if !whole {
        let concerns = |grant: &&UnreadableRecord| {
            grant.may_select("credentials", credential) && project.is_none_or(|project| grant.may_select("projects", project))
        };
        unreadable::none(grants.unread.iter().filter(concerns).cloned())?;
    }
    if !matched {
        scope.fixed_repositories.extend(repositories.iter().cloned());
    }
    Ok(scope)
}

/// The credentials an open attention names, one per line of its reason.
fn told(reason: &str) -> BTreeSet<String> {
    reason.lines().filter_map(|line| line.split_once(": ")).map(|(credential, _)| credential.to_owned()).collect()
}

/// Each vessel's attention names the credentials that keep failing. It is raised when that set
/// changes, cleared when none fails, and a person's acknowledgement stands for its episode: from
/// the earliest failure of the vessel's failing credentials until a full fix ends it. A credential that starts failing while the
/// attention is acknowledged begins a new episode, so the person is told again.
pub(super) async fn reconcile_credential_refresh_attention_in(
    attentions: &dyn Attentions,
    lifecycles: &dyn LifecycleReads,
    convoy_records: &dyn KindKeyed<Convoy>,
    namespace: &str,
    errors: &[CredentialRefreshError],
) -> Result<(), String> {
    let open: BTreeMap<Subject, BTreeSet<String>> = attentions
        .open(namespace, Some(Sender::Capabilities), None)
        .await?
        .into_iter()
        .map(|open| (open.subject, told(&open.reason)))
        .collect();
    // The vessels homed here standing on an environment a credential failed in: a shared
    // environment, a host's host-direct one, is stood on by every vessel placed there.
    let failed: BTreeSet<String> = errors.iter().map(|error| error.environment_ref.clone()).collect();
    let failing: Vec<_> = if failed.is_empty() {
        Vec::new()
    } else {
        let mut held = vessel_reads::of_launches(lifecycles, vessel_reads::listed_launches_here(lifecycles)?)?;
        held.retain(|vessel| vessel.environment_name().is_some_and(|environment| failed.contains(environment)));
        held
    };
    // Only a convoy with a vessel whose environment a credential failed in, or with an attention
    // open, has one to raise or clear: each is read by its name, and a terminal one is passed over.
    let mut named: BTreeSet<String> = failing.iter().map(|vessel| vessel.launch.convoy.clone()).collect();
    named.extend(open.keys().filter_map(|subject| match subject {
        Subject::Vessel { convoy, .. } => Some(convoy.clone()),
        _ => None,
    }));
    let mut convoys = BTreeMap::new();
    for name in named {
        match convoy_records.get(namespace, &name).await {
            Ok(convoy) if !convoy.status.as_ref().is_some_and(|status| status.phase.is_terminal()) => {
                convoys.insert(name, convoy);
            }
            Ok(_) | Err(ResourceError::NotFound { .. }) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let holds_credentials = |convoy: &str, vessel: &str| {
        convoys
            .get(convoy)
            .and_then(|convoy| convoy.status.as_ref())
            .and_then(|status| status.workflow_snapshot.as_ref())
            .and_then(|snapshot| snapshot.vessels.iter().find(|requirement| requirement.name == vessel))
            .filter(|requirement| !requirement.credential_refs.is_empty())
    };
    // Every vessel that holds a credential, with its failing ones: why, and whether persistent enough to tell a person.
    let mut held: BTreeMap<(String, String), BTreeMap<String, (String, bool)>> = BTreeMap::new();
    // When each vessel's credentials began failing: the episode its attention tells.
    let mut since: BTreeMap<(String, String), DateTime<Utc>> = BTreeMap::new();
    for vessel in &failing {
        let Some(requirement) = holds_credentials(&vessel.launch.convoy, vessel.work()) else { continue };
        let key = (vessel.launch.convoy.clone(), vessel.work().to_owned());
        let failing = held.entry(key.clone()).or_default();
        for error in errors {
            let Some(credential) = error.credential_name.as_ref() else { continue };
            if vessel.environment_name() == Some(error.environment_ref.as_str()) && requirement.credential_refs.contains(credential) {
                failing.insert(credential.clone(), (error.message.clone(), error.should_surface));
                // The episode began with the vessel's earliest failing credential.
                if let Some(began) = error.first_failure_at {
                    since.entry(key.clone()).and_modify(|since| *since = (*since).min(began)).or_insert(began);
                }
            }
        }
    }
    // An open attention's vessel that still holds credentials and is no longer failing has none
    // to tell; one of a vessel that does not read stays as it is.
    let unread = if open.is_empty() { Vec::new() } else { lifecycles.unreadable(&lifecycles.vessels()?.codes())? };
    for subject in open.keys() {
        let Subject::Vessel { convoy, vessel } = subject else { continue };
        if unread.iter().any(|unread| unread.may_hold("convoy", convoy)) {
            continue;
        }
        if holds_credentials(convoy, vessel).is_some() {
            held.entry((convoy.clone(), vessel.clone())).or_default();
        }
    }
    for ((convoy, vessel), credentials) in held {
        let began_at = since.get(&(convoy.clone(), vessel.clone())).copied().unwrap_or_else(flotilla_resources::clock::now);
        let subject = Subject::Vessel { convoy: convoy.clone(), vessel: vessel.clone() };
        let before = open.get(&subject);
        // A credential already told stays told while it keeps failing, persistent or not.
        let told: BTreeMap<String, String> = credentials
            .into_iter()
            .filter(|(credential, (_, surface))| *surface || before.is_some_and(|before| before.contains(credential)))
            .map(|(credential, (why, _))| (credential, why))
            .collect();
        if told.is_empty() {
            attentions.clear(namespace, Sender::Capabilities, &subject).await?;
            continue;
        }
        if before.is_some_and(|before| told.keys().eq(before.iter())) {
            continue;
        }
        let began_at = match before {
            Some(_) => began_at,
            // None open: one a person acknowledged answers only the credentials it named.
            None => match attentions.acknowledged(namespace, Sender::Capabilities, &subject, began_at).await? {
                Some(seen) if told.keys().all(|credential| self::told(&seen).contains(credential)) => continue,
                Some(_) => flotilla_resources::clock::now(),
                None => began_at,
            },
        };
        attentions.raise(namespace, &Attention::credential_refresh(&convoy, &vessel, told, began_at)).await?;
    }
    Ok(())
}

/// Copies the central Codex login into every ready Docker environment whose crews read it
/// from a delivered `auth.json`: a vessel can outlive the access token it was provisioned with,
/// and a crew holding a read-only copy cannot refresh for itself (flotilla-org/flotilla#1906).
/// Runs after each rotation; fails when any environment's copy could not be replaced, so the
/// caller retries.
pub(super) async fn redeliver_codex_credentials(state: &ControllerRuntimeState) -> Result<(), String> {
    let Some(registry) = state.agent_material.as_deref() else {
        return Ok(());
    };
    let mut failed = Vec::new();
    // One this build cannot read keeps the copy it has: what it takes is not known.
    for environment in state.readable_environments().await?.0 {
        let Some(spec) = environment.spec.docker.as_ref() else {
            continue;
        };
        if !spec.required_agent_adapters.contains("codex") || spec.env.contains_key("CODEX_HOME") || !environment.reading.is_ready() {
            continue;
        }
        // A redelivery failure is never fatal to the environment: the crew keeps
        // the copy it already has until the retry replaces it.
        let mounts = state
            .daemon
            .environment_manager()
            .provisioned_mounts(&flotilla_protocol::EnvironmentId::new(environment.name.as_str()))
            .unwrap_or_else(|| {
                tracing::warn!(environment = %environment.name,
                    "provisioned environment mounts unavailable; falling back to pushed Codex credential delivery");
                Vec::new()
            });
        // The fallback writes only auth.json through the guest runner. If the
        // home is actually Shared, this reaches the same RW host mount and
        // preserves its session files while rotating the credential.
        let result = if registry.codex_home_is_shared(&environment.name, &mounts) {
            registry.refresh_delivered_credentials(&environment.name).await
        } else {
            match state.daemon.command_runner_for_environment_ref(&environment.name) {
                Some(runner) => registry.refresh_delivered_credentials_through(&environment.name, runner.as_ref()).await,
                None => Err("agent runner unavailable for Codex auth rotation".into()),
            }
        };
        match result {
            Ok(true) => info!(environment = %environment.name, "redelivered the central Codex credential"),
            Ok(false) => {}
            Err(error) => {
                warn!(environment = %environment.name, %error, "failed to redeliver the central Codex credential");
                failed.push(format!("{}: {error}", environment.name));
            }
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}
