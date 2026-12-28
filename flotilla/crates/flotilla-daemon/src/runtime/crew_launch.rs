//! What a crew's launch gives its agent whichever way it runs: in a terminal, or fed to its vessel's
//! Fearnought server. Both launches take it from here, so a crew's environment, brief and harness
//! are the same in either. What only a terminal needs, its hooks and its command, is its own.

use std::{collections::BTreeSet, path::Path, sync::Arc};

use flotilla_agent::adapter::{AgentAdapter, AgentAdapterRegistry, CAPABILITIES_HEADING, FLOTILLA_ENVIRONMENT_ID_ENV};
use flotilla_capability_contract::SessionCapabilitySource as _;
use flotilla_crew::crew_capabilities::{kept_promises, seat_card, CardSeat};
use flotilla_provider_runtime::CommandRunner;
use flotilla_resources::{vessel_records::VesselRecord, TerminalBrief};
use tracing::warn;

use super::{
    access_layer::{delivered_executable, DeliveredHarness},
    credentials::RuntimeSessionCapabilities,
    discovery::BagEnvVars,
    ssh_host_vessels::{apply_reach_environment, VesselAccess},
    state::ControllerRuntimeState,
    terminal::placed_harness_version,
};
use crate::{
    blobs::{BlobDigest, BlobStore as _},
    fulfilment_probe::reported_harness_version,
    kind_reads::card_records,
};

/// The brief's body: its artifact's, from this host's blob store, where it names one.
pub(super) async fn brief_body(state: &ControllerRuntimeState, brief: &TerminalBrief) -> Result<String, String> {
    let Some(digest) = &brief.artifact_digest else { return Ok(brief.content.clone()) };
    let store = state.blob_store.as_ref().ok_or("brief blob store unavailable")?;
    let digest = BlobDigest::parse(digest)?;
    let body = store.get(&digest).await?.ok_or_else(|| format!("brief artifact blob {} is unavailable", digest.as_str()))?;
    String::from_utf8(body).map_err(|error| format!("brief artifact is not UTF-8: {error}"))
}

/// Names where a session in `environment` runs and how it reaches this daemon.
///
/// Containment is a property of the session (#3655): one in a flotilla environment names it, and
/// its harness takes the contained path; the daemon host's own never does, whatever its declared or
/// delivered environment claims. An SSH host's crews reach the daemon through their vessel agent's
/// forward, with the generation's CLI on `PATH` (#3618, #3792).
pub(super) async fn place_environment(
    state: &ControllerRuntimeState,
    environment: &str,
    vessel: Option<&VesselAccess>,
    env: &mut Vec<(String, String)>,
) {
    if let Some(access) = vessel {
        apply_reach_environment(env, environment, &access.paths);
        return;
    }
    env.retain(|(key, _)| key != FLOTILLA_ENVIRONMENT_ID_ENV);
    if environment != state.host_direct_environment_name {
        env.push((FLOTILLA_ENVIRONMENT_ID_ENV.to_owned(), environment.to_owned()));
    } else if let Some(socket) = state.daemon.daemon_socket_path().await {
        env.retain(|(key, _)| key != "FLOTILLA_DAEMON_SOCKET");
        env.push(("FLOTILLA_DAEMON_SOCKET".to_owned(), socket.display().to_string()));
    }
}

/// Names the crew of launch `launch`, and the identity its commits carry: `git_identity`, from what its
/// credentials delivered. A crew's id is its launch name, unique and ordered within this home; a
/// lookup of the crew by it also takes the home (owner's ruling, #3108).
pub(super) fn crew_environment(
    env: &mut Vec<(String, String)>,
    launch: &str,
    git_identity: Vec<(String, String)>,
    (namespace, convoy, vessel, role): (&str, &str, &str, &str),
) {
    let mut named = git_identity;
    named.extend(
        [
            ("FLOTILLA_CREW_ID", launch),
            ("FLOTILLA_CONVOY", convoy),
            ("FLOTILLA_VESSEL", vessel),
            ("FLOTILLA_CREW_ROLE", role),
            ("FLOTILLA_NAMESPACE", namespace),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned())),
    );
    env.retain(|(key, _)| !named.iter().any(|(name, _)| name == key));
    env.extend(named);
}

/// Sets what a session's Cargo builds with, and returns the jobs it is held to where its host caps
/// them. The cap owns the workspace wrapper: it replaces any the session's environment supplies.
pub(super) async fn build_environment(
    state: &ControllerRuntimeState,
    environment: &str,
    vessel: Option<&dyn CommandRunner>,
    env: &mut Vec<(String, String)>,
) -> Result<Option<u64>, String> {
    // Crews rebuild one checkout across edits, rebases and review fixes. Set this explicitly: Cargo turns
    // incremental compilation off by default when `CI` is set, and harness shells may set it.
    env.push(("CARGO_INCREMENTAL".to_owned(), "1".to_owned()));
    let host_ref = if environment == state.host_direct_environment_name {
        Some(state.local_host_ref.clone())
    } else {
        state.ssh_host.get(environment).map(|profile| profile.provisioning.host_id.clone())
    };
    let Some(host_ref) = host_ref else { return Ok(None) };
    let jobs = state.rust_build_jobs_through(&host_ref, vessel).await?;
    let wrapper = state.rustc_wrapper_for_environment(environment, vessel).await?;
    env.retain(|(name, _)| !matches!(name.as_str(), "CARGO_BUILD_JOBS" | "FLOTILLA_LINKER_THREADS" | "RUSTC_WORKSPACE_WRAPPER"));
    env.extend([
        ("CARGO_BUILD_JOBS".to_owned(), jobs.to_string()),
        ("FLOTILLA_LINKER_THREADS".to_owned(), jobs.to_string()),
        ("RUSTC_WORKSPACE_WRAPPER".to_owned(), wrapper.display().to_string()),
    ]);
    Ok(Some(jobs as u64))
}

/// The adapter harness `adapter` runs under in `environment`: the place's discovered one, or, where
/// the access layer delivers the pinned harness (#3909: an SSH host vessel, or a provisioned place
/// whose discovery found none), the built-in one for it. None for a harness with neither.
pub(super) async fn place_adapter(
    state: &Arc<ControllerRuntimeState>,
    environment: &str,
    vessel: Option<&VesselAccess>,
    adapter: &str,
) -> Result<Option<Arc<dyn AgentAdapter>>, String> {
    let runtime = super::terminal::TerminalControllerRuntime { state: Arc::clone(state) };
    let registry = match vessel {
        Some(access) => Arc::clone(&access.registry),
        None => runtime.registry_for_env(environment)?,
    };
    if let Some(found) = registry.agent_adapters.get(adapter) {
        return Ok(Some(Arc::clone(found)));
    }
    let runner = match vessel {
        Some(access) => access.runner(),
        None if environment != state.host_direct_environment_name => runtime.runner_for_env(environment)?,
        None => return Ok(None),
    };
    let Some(binary) = flotilla_agent::adapter::harness_binary(adapter) else { return Ok(None) };
    Ok(AgentAdapterRegistry::delivered(adapter, Path::new(binary), &[], runner))
}

/// The version of `harness` a launch aboard vessel `work` of `convoy` runs in `environment`: the pin
/// the access layer `delivered`, else what the facts of its fulfilment kind report. A kind whose
/// vessels carry harnesses no host can probe before they exist, as a drydock's do, has no such
/// facts: the harness in the vessel is asked.
pub(super) async fn launched_version(
    state: &ControllerRuntimeState,
    (convoy, work): (&str, &str),
    environment: &str,
    harness: &str,
    delivered: Option<&DeliveredHarness>,
) -> Option<String> {
    if let Some(delivered) = delivered {
        return Some(delivered.version.clone());
    }
    let (reads, lifecycles) = (state.daemon.resource_reads(), state.daemon.lifecycle_reads());
    let placed = placed_harness_version(&reads, lifecycles.as_ref(), &state.namespace, convoy, Some(work), harness).await;
    if placed.is_some() || environment == state.host_direct_environment_name || state.ssh_host.contains_key(environment) {
        return placed;
    }
    match vessel_harness_version(state, environment, harness, None).await {
        Ok(version) => Some(version),
        Err(error) => {
            warn!(%environment, %harness, %error, "the vessel's harness did not say its version as its crew launched");
            None
        }
    }
}

/// The version the harness `harness` in vessel `environment` reports: the one its discovery found,
/// else the pinned one the access layer left in `home`, the harness home a launch ran with, else the
/// one on its path. No crew's
/// harness updates itself, so it is the version a crew running there runs.
pub(super) async fn vessel_harness_version(
    state: &ControllerRuntimeState,
    environment: &str,
    harness: &str,
    home: Option<&Path>,
) -> Result<String, String> {
    let vessel = state.daemon.resolve_environment_ref(environment).ok_or("its vessel is not taken up here yet")?;
    let bag = state.daemon.environment_manager().environment_bag(&vessel.id).unwrap_or_default();
    let harnesses = state.daemon.discovery_runtime().factories.harnesses(&BagEnvVars(&bag));
    let name = harnesses.iter().find(|known| known.adapter == harness).ok_or("its harness is not known here")?.binary;
    if let Some(found) = bag.find_binary(name) {
        return reported_harness_version(&*vessel.runner, &found.as_path().display().to_string()).await;
    }
    if let Some(home) = home {
        let delivered = delivered_executable(home, name).display().to_string();
        if let Ok(version) = reported_harness_version(&*vessel.runner, &delivered).await {
            return Ok(version);
        }
    }
    reported_harness_version(&*vessel.runner, name).await
}

/// The crew a brief is completed for.
pub(super) struct BriefedCrew<'a> {
    /// Its session's name, which its capability card is tracked by.
    pub session: &'a str,
    pub vessel: &'a VesselRecord,
    pub seat: CardSeat<'a>,
    pub credential_refs: &'a BTreeSet<String>,
}

/// Adds to a brief what its crew's launch knows: the crew's capabilities, read with the endpoints
/// `env` names, and what its role already delivered, so a crew launched again does not deliver it
/// again.
pub(super) async fn complete_brief(
    state: &Arc<ControllerRuntimeState>,
    crew: &BriefedCrew<'_>,
    env: &[(String, String)],
    brief: &mut String,
) {
    let (name, namespace) = (crew.session, state.namespace.as_str());
    let (convoy, environment) = (crew.vessel.convoy.as_str(), crew.seat.env_ref);
    let cards = card_records(&state.daemon.resource_reads());
    if let Some(store) = &state.credential_store {
        store.record_capability_endpoints(environment, name, env).await;
        let card = async {
            let credentials = store.credentials(environment, crew.credential_refs).await?;
            let endpoints = RuntimeSessionCapabilities { state: Arc::downgrade(state) }.endpoints(environment, name).await?;
            let (reads, accounts) = (state.daemon.lifecycle_reads(), state.daemon.account_records());
            seat_card(&cards, namespace, convoy, crew.vessel.work(), &crew.seat, &credentials, &endpoints, reads, &*accounts).await
        }
        .await;
        let card = match card {
            Ok(card) => card,
            Err(error) => {
                warn!(session = %name, %error, "failed to construct advisory launch capability card");
                state.daemon.retry_capability_card(namespace, name);
                format!("{}\n\nCapabilities are currently unavailable. Run `flotilla crew capabilities` when unsure or after the service recovers.\n", CAPABILITIES_HEADING.trim_start())
            }
        };
        if let Err(error) = state.daemon.observe_launch_capability_card(namespace, name, &card).await {
            warn!(session = %name, %error, "failed to persist launch capability observation");
        }
        brief.push_str("\n\n");
        brief.push_str(&card);
    }
    let (engine, reads) = (state.daemon.convoy_engine_path(), state.daemon.lifecycle_reads());
    match kept_promises(&engine, reads.as_ref(), convoy, &crew.vessel.name, crew.seat.role) {
        Ok(Some(kept)) => {
            brief.push_str("\n\n");
            brief.push_str(&kept);
        }
        Ok(None) => {}
        Err(error) => warn!(session = %name, %error, "failed to read the promises this crew's role has kept"),
    }
}
