//! Terminal resource runtime and confirmed input delivery.

use std::{collections::BTreeSet, path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use chrono::Utc;
use flotilla_agent::adapter::AgentAdapter;
use flotilla_agent::adapter::AgentAdapterRegistry;
use flotilla_agent::adapter::AgentLaunchRequest;
use flotilla_agent::adapter::AgentRequirement;
use flotilla_agent::{CLAUDE_CODE_HOOK_TOKEN_ENV, CLAUDE_CODE_HOOK_URL_ENV};
use flotilla_agent_connector::TUI_SHAPE;
use flotilla_capability_contract::SessionCapabilitySource;
use flotilla_credentials::crew_git_identity_environment;
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_environment::environment::VesselAgent;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::TerminalStatus;
use flotilla_provider_runtime::execution_context::BoundLayer;
use flotilla_provider_runtime::{ChannelLabel, CommandRunner};
use flotilla_provisioning::engine::terminal_actuator::{
    LaunchFailure, ScreenReading, TerminalLaunched, TerminalLiveness, TerminalProvider,
};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    terminal_records::{AgentLaunch, TerminalLaunchFacts, TerminalRecord},
    Convoy, FulfilmentKind, Host, ResourceObject, TerminalAttentionSource, TerminalAttentionState, TerminalOccupancy, TerminalSession,
    TerminalSessionSource, TerminalSessionTarget, Vessel, CONVOY_LABEL, CREDENTIAL_PERMISSIONS_SESSION_TAG, CREDENTIAL_REF_SESSION_TAG,
    CREDENTIAL_SCOPES_SESSION_TAG, VESSEL_REF_LABEL,
};
use flotilla_state_machines::machines::agent_session::Activity;
use flotilla_store::{kind_ports::KindKeyed, TerminalViews};
use flotilla_terminal::{drafts::ComposerDrafts, ScreenActivity, TerminalPool, TerminalSessionLiveness, TerminalSize, TerminalSubmission};
use flotilla_vcs::vcs::CheckoutVcsResolver as _;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::access_layer::{deliver_access, deliver_host_account, AccessDelivered, AccessLaunch};
use super::account_access::AccountLaunch;
use super::credentials::RuntimeSessionCapabilities;
use super::environments::backing_gone_now;
use super::last_output::last_output;
use super::restore::{rebuild_home, Launching};
use super::ssh_host_vessels::{apply_reach_environment, compose_session_environment, vessel_base, VesselAccess};
use super::state::ControllerRuntimeState;
use crate::blobs::BlobDigest;
use crate::blobs::BlobStore;
use crate::kind_reads::card_records;
use crate::server::HookLaunch;
use flotilla_agent::adapter::{CLAUDE_CODE_SHELL_ENV, FLOTILLA_ENVIRONMENT_ID_ENV};
use flotilla_crew::crew_capabilities::CardRecords;

/// What one turn's typing into a crew's terminal came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalDeliveryOutcome {
    Deferred(&'static str),
    Confirmed,
    /// The pool took it; whether the agent does is for its transcript to say.
    Typed,
    Unconfirmed(TerminalDeliveryFailure),
    /// The pool had already accepted the turn's key, at `at_unix_ms` as it reports it, and wrote
    /// nothing: the turn was typed then.
    AlreadyTyped {
        at_unix_ms: u64,
    },
}

/// Why a typed turn's submission was not confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalDeliveryFailure {
    SubmissionUnconfirmed,
}

/// An engine turn reserved in a crew's terminal, which owns its receipt (#3894).
pub(super) struct PendingTerminalDelivery {
    pub(super) task: JoinHandle<Result<TerminalDeliveryOutcome, String>>,
    pub(super) engine_turn: EngineTurn,
}

/// An engine turn's teardown state: teardown stops a turn not yet typed, and
/// lets a typed one settle, reserved, so the delivery adapter records its receipt.
pub(super) struct EngineTurn {
    /// Cancelled by teardown; the turn stops if it has not yet been typed.
    pub(super) stop: tokio_util::sync::CancellationToken,
    /// When teardown first waited on this turn.
    pub(super) teardown_since: Option<tokio::time::Instant>,
}

impl EngineTurn {
    pub(super) fn new(stop: tokio_util::sync::CancellationToken) -> Self {
        Self { stop, teardown_since: None }
    }
}

pub(super) struct TerminalControllerRuntime {
    pub(super) state: Arc<ControllerRuntimeState>,
}

// The dummy fleet (`crate::dummy_fleet`) warns when its turn delay is below
// STABLE_FOR + POLL; keep that warning in mind when changing either.
pub(crate) const DELIVERY_CONFIRMATION_POLL: Duration = Duration::from_millis(200);

pub(super) const DELIVERY_CONFIRMATION_GRACE: Duration = Duration::from_secs(4);
/// How long teardown lets a typed engine turn settle before aborting it (#3894):
/// derived from the confirmation grace, with room for the submission itself.
/// The finalizer rechecks without blocking, so other sessions' teardown proceeds.
const ENGINE_TURN_SETTLE_FOR: Duration = Duration::from_secs(2 * DELIVERY_CONFIRMATION_GRACE.as_secs() + 2);

pub(crate) const DELIVERY_CONFIRMATION_STABLE_FOR: Duration = Duration::from_secs(1);

// Adapter classification supplies attention and acceptance evidence. Cleat owns
// the composer judgement that gates all writes.
pub(super) async fn observe_terminal_screen(
    pool: &dyn TerminalPool,
    adapter: Option<&dyn AgentAdapter>,
    session_id: &str,
    now: chrono::DateTime<Utc>,
) -> Result<Option<ScreenReading>, String> {
    Ok(read_terminal_screen(pool, adapter, session_id, now).await?.map(|(observation, _)| observation))
}

/// The terminal's observation, and the agent activity its adapter read from the
/// screen: only an adapter's reading is the agent's, never the pool's screen motion.
async fn read_terminal_screen(
    pool: &dyn TerminalPool,
    adapter: Option<&dyn AgentAdapter>,
    session_id: &str,
    now: chrono::DateTime<Utc>,
) -> Result<Option<(ScreenReading, Option<TerminalAttentionState>)>, String> {
    let Some(session) = pool.list_sessions().await?.into_iter().find(|session| session.session_name == session_id) else {
        return Ok(None);
    };
    let occupancy = match session.status {
        TerminalStatus::Running => TerminalOccupancy::Occupied,
        TerminalStatus::Disconnected | TerminalStatus::Exited(_) => TerminalOccupancy::Vacant,
    };
    let mut output_digest = None;
    let mut state = None;
    let mut obstruction = None;
    if let Some(adapter) = adapter {
        match pool.capture_screen(session_id).await {
            Ok(Some(screen)) => {
                output_digest = adapter.screen_output_digest(&screen);
                state = adapter.classify_screen_attention(&screen);
                obstruction = adapter.classify_screen_obstruction(&screen);
            }
            Ok(None) => {}
            Err(error) => tracing::debug!(%session_id, %error, "could not capture terminal screen for attention observation"),
        }
    }
    let agent = state;
    let state = state.or_else(|| {
        session.screen_activity.map(|activity| match activity {
            ScreenActivity::Active => TerminalAttentionState::Working,
            ScreenActivity::Stable => TerminalAttentionState::Idle,
        })
    });
    Ok(Some((
        ScreenReading {
            output_digest,
            obstruction,
            attention: state.map(|state| flotilla_resources::TerminalAttention {
                state,
                as_of: now,
                source: TerminalAttentionSource::Screen,
            }),
            occupancy,
        },
        agent,
    )))
}

/// The agent activity an adapter's screen reading shows; an unreadable screen shows none.
fn screen_activity(state: TerminalAttentionState) -> Option<Activity> {
    match state {
        TerminalAttentionState::Working => Some(Activity::Working),
        TerminalAttentionState::NeedsInput => Some(Activity::NeedsInput),
        TerminalAttentionState::Idle => Some(Activity::Idle),
        TerminalAttentionState::Unobservable => None,
    }
}

impl TerminalControllerRuntime {
    /// Records the agent's screen-read activity on its AgentSession, created
    /// for its role aboard its vessel if need be. Another observer: its errors
    /// are logged and never fail the terminal's own observation.
    async fn observe_agent_screen(&self, spec: TerminalSessionTarget<'_>, record: &str, activity: Activity, now: chrono::DateTime<Utc>) {
        let sessions = Arc::clone(self.state.daemon.message_primitives().sessions());
        let (reads, name, role, vessel) =
            (self.state.daemon.lifecycle_reads(), record.to_owned(), spec.role.clone(), spec.vessel_ref.map(str::to_owned));
        let now = flotilla_schema::Timestamp::from_datetime(&now);
        let observe = move || {
            sessions.ensure_crew(&name, reads.as_ref(), vessel.as_deref(), &role, now)?;
            sessions.observe_screen(&name, activity, now)
        };
        match tokio::task::spawn_blocking(flotilla_schema::reads::carry(observe)).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => warn!(session = %record, %error, "failed to record agent session activity from its screen"),
            Err(error) => warn!(session = %record, %error, "agent session screen observation did not finish"),
        }
    }
}

pub(super) async fn session_busy_after_delivery_grace(
    pool: &dyn TerminalPool,
    adapter: Option<&dyn AgentAdapter>,
    session_id: &str,
) -> Result<bool, String> {
    // Require one second of consecutive positive observations within the
    // confirmation window. A redraw's isolated Working/Idle sample cannot
    // establish whether the harness accepted a queued turn.
    let mut positive_since = None;
    let deadline = tokio::time::Instant::now() + DELIVERY_CONFIRMATION_GRACE;
    loop {
        let observation = observe_terminal_screen(pool, adapter, session_id, flotilla_resources::clock::now())
            .await?
            .ok_or_else(|| format!("terminal session {session_id} disappeared after message delivery"))?;
        // Pools without attention evidence retain legacy best-effort behavior,
        // but only after the same stability window.
        let positive = observation
            .attention
            .is_none_or(|attention| matches!(attention.state, TerminalAttentionState::Working | TerminalAttentionState::NeedsInput));
        let now = tokio::time::Instant::now();
        if positive {
            let since = positive_since.get_or_insert(now);
            if now.duration_since(*since) >= DELIVERY_CONFIRMATION_STABLE_FOR {
                return Ok(true);
            }
        } else {
            positive_since = None;
        }
        if now >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(DELIVERY_CONFIRMATION_POLL).await;
    }
}

pub(super) async fn submit_and_confirm(
    pool: &dyn TerminalPool,
    drafts: &ComposerDrafts,
    adapter: Option<&dyn AgentAdapter>,
    session_id: &str,
    message: &str,
    key: &str,
) -> Result<TerminalDeliveryOutcome, String> {
    let submitted = submit(pool, drafts, session_id, message, key).await?;
    if submitted != TerminalDeliveryOutcome::Typed {
        return Ok(submitted);
    }
    match session_busy_after_delivery_grace(pool, adapter, session_id).await {
        Ok(true) => Ok(TerminalDeliveryOutcome::Confirmed),
        result => {
            warn!(%session_id, ?result, "message submission lacks stable evidence; holding without resending");
            Ok(TerminalDeliveryOutcome::Unconfirmed(TerminalDeliveryFailure::SubmissionUnconfirmed))
        }
    }
}

/// Types `message` under `key`: never confirmed by what the screen then shows.
pub(super) async fn submit(
    pool: &dyn TerminalPool,
    drafts: &ComposerDrafts,
    session_id: &str,
    message: &str,
    key: &str,
) -> Result<TerminalDeliveryOutcome, String> {
    // An abandoned draft is set aside in memory and typed back after the turn.
    let submission = drafts.guarded_deliver(pool, session_id, message, key).await;
    match submission {
        // Logged at info, as a keyed repeat is (run 5 R5-3): whether the pool took the turn as new,
        // and under its key, tells a repeat after a crash that it typed from one it held.
        Ok(TerminalSubmission::Submitted { keyed: true }) => {
            info!(%session_id, %key, "the pool took the turn as a new submission under its key");
        }
        Ok(TerminalSubmission::Submitted { keyed: false }) => {
            info!(%session_id, %key, "the pool took the turn unkeyed: it could not record the key, so a retype of it may duplicate it");
        }
        Ok(TerminalSubmission::AlreadySubmitted { at_unix_ms }) => {
            return Ok(TerminalDeliveryOutcome::AlreadyTyped { at_unix_ms });
        }
        Ok(TerminalSubmission::Refused(reason)) => {
            debug!(%session_id, %reason, "cleat refused atomic submission; keeping delivery queued");
            // Keep the in-flight batch at the FIFO head. A refusal consumes
            // neither a receipt nor the bounded transport-failure budget.
            let reason = match reason.split_once(':').map(|(code, _)| code) {
                Some("not-matched") => "cleat composer selector did not match; no input sent",
                Some("role-absent") => "cleat composer role is absent; no input sent",
                Some("unsupported") => "cleat composer recognizer is unsupported; no input sent",
                Some("draft-changed") => "composer changed before guarded clear; no input sent",
                Some("draft-unavailable") => "composer preparation unavailable; no input sent",
                _ => "cleat controller is active; no input sent",
            };
            return Ok(TerminalDeliveryOutcome::Deferred(reason));
        }
        Err(error) => {
            warn!(%session_id, %error, "message write has an ambiguous outcome; holding without resending");
            return Ok(TerminalDeliveryOutcome::Unconfirmed(TerminalDeliveryFailure::SubmissionUnconfirmed));
        }
    }
    Ok(TerminalDeliveryOutcome::Typed)
}

/// A terminal context names the Vessel resource, while admission pins use its
/// within-convoy name. Resolve that identity before looking up agent grants.
pub(super) async fn fulfilment_grants_for_terminal(
    cards: &CardRecords,
    context: &flotilla_resources::TerminalCrewContext,
) -> Option<BTreeSet<flotilla_resources::FulfilmentGrant>> {
    let vessel = vessel_name_of(&*cards.vessels, context).await;
    placed_kind(cards, &context.namespace, &context.convoy, vessel.as_deref()).await.map(|kind| kind.spec.grants)
}

/// The fulfilment kind convoy `convoy`'s vessel `vessel`, by its within-convoy name, was placed
/// on: its pin's, else the convoy's.
async fn placed_kind(cards: &CardRecords, namespace: &str, convoy: &str, vessel: Option<&str>) -> Option<ResourceObject<FulfilmentKind>> {
    let convoy = cards.convoys.get_read(namespace, convoy).await.ok()?.object;
    let decision = match vessel {
        Some(vessel) => flotilla_resources::vessel_placement_decision(&convoy, vessel),
        None => convoy.status.and_then(|status| status.placement_decision),
    };
    cards.fulfilment_kinds.get_read(namespace, &decision?.kind).await.ok().map(|source| source.object)
}

/// The version of `harness` where convoy `convoy`'s vessel `vessel` was placed: the harness
/// facts its fulfilment kind has on that kind's host, the stdlib pin delivered there or what the
/// harness reported. None where they observed none.
pub(super) async fn placed_harness_version(
    reads: &ResourceReads,
    namespace: &str,
    convoy: &str,
    vessel: Option<&str>,
    harness: &str,
) -> Option<String> {
    let kind = placed_kind(&card_records(reads), namespace, convoy, vessel).await?;
    let host = reads.keyed::<Host>().get_read(namespace, &kind.spec.host_ref).await.ok()?.object;
    host.status?.fulfilment_facts.remove(&kind.metadata.name)?.harnesses.remove(harness).map(|facts| facts.version)
}

/// The within-convoy name of the vessel a terminal context names by its Vessel resource.
async fn vessel_name_of(vessels: &dyn KindKeyed<Vessel>, context: &flotilla_resources::TerminalCrewContext) -> Option<String> {
    vessels
        .get_read(&context.namespace, &context.vessel_ref)
        .await
        .ok()
        .map(|source| source.object.spec.vessel_name)
        .or_else(|| context.vessel_ref.strip_prefix(&format!("{}-", context.convoy)).map(str::to_string))
}

pub(super) fn terminal_liveness_for_source(source: &TerminalSessionSource, liveness: TerminalSessionLiveness) -> TerminalLiveness {
    match liveness {
        TerminalSessionLiveness::Running => TerminalLiveness::Running,
        TerminalSessionLiveness::Stopped => TerminalLiveness::Stopped,
        TerminalSessionLiveness::Absent if matches!(source, TerminalSessionSource::Agent { .. }) => {
            TerminalLiveness::Lost("cleat agent session is absent from its daemon".into())
        }
        TerminalSessionLiveness::Absent => TerminalLiveness::Stopped,
        TerminalSessionLiveness::Lost(reason) => TerminalLiveness::Lost(reason),
    }
}

impl TerminalControllerRuntime {
    async fn brief_ready_for(&self, spec: TerminalSessionTarget<'_>) -> Result<bool, String> {
        let TerminalSessionSource::Agent { brief, .. } = &spec.source else { return Ok(true) };
        let Some(digest) = &brief.artifact_digest else { return Ok(true) };
        let store = self.state.blob_store.as_ref().ok_or("brief blob store unavailable")?;
        Ok(store.get(&BlobDigest::parse(digest)?).await?.is_some())
    }

    /// Starts launch `launch` of session `name`: the crew's id is its launch name (#3108).
    pub(super) async fn ensure_session(
        &self,
        name: &str,
        launch: &str,
        spec: TerminalSessionTarget<'_>,
        tags: &[flotilla_terminal::TerminalSessionTag],
    ) -> Result<TerminalLaunched, String> {
        // #3792: a crew on an SSH host runs in its vessel's own agent:
        // its providers, files and commands all go through that agent.
        let ssh_host = self.state.ssh_host.get(&spec.env_ref);
        let vessel = self.vessel_for_spec(spec).await?;
        let registry = match &vessel {
            Some(access) => Arc::clone(&access.registry),
            None => self.registry_for_env(&spec.env_ref)?,
        };
        let pool = registry
            .terminal_pools
            .get(&spec.pool)
            .map(|(_, pool)| Arc::clone(pool))
            .ok_or_else(|| format!("terminal pool {} unavailable for environment {}", spec.pool, spec.env_ref))?;
        let launch_runner = || match &vessel {
            Some(access) => Ok(access.runner()),
            None => self.runner_for_env(&spec.env_ref),
        };

        let cwd = ExecutionEnvironmentPath::new(&spec.cwd);
        if spec.env_ref == self.state.host_direct_environment_name {
            // cleat starts a session whose directory is missing in its own directory instead.
            flotilla_provider_runtime::check_working_directory(cwd.as_path())?;
        }
        let credential_refs =
            tags.iter().filter(|tag| tag.key == CREDENTIAL_REF_SESSION_TAG).map(|tag| tag.value.clone()).collect::<BTreeSet<_>>();
        let credential_scopes = tags
            .iter()
            .find(|tag| tag.key == CREDENTIAL_SCOPES_SESSION_TAG)
            .map(|tag| serde_json::from_str(&tag.value).map_err(|error| format!("invalid credential scopes: {error}")))
            .transpose()?
            .unwrap_or_default();
        let credential_permissions = tags
            .iter()
            .find(|tag| tag.key == CREDENTIAL_PERMISSIONS_SESSION_TAG)
            .map(|tag| serde_json::from_str(&tag.value).map_err(|error| format!("invalid credential permissions: {error}")))
            .transpose()?
            .unwrap_or_default();
        let mut pool_tags = tags
            .iter()
            .filter(|tag| {
                tag.key != CREDENTIAL_REF_SESSION_TAG
                    && tag.key != CREDENTIAL_SCOPES_SESSION_TAG
                    && tag.key != CREDENTIAL_PERMISSIONS_SESSION_TAG
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut credential_env = match &self.state.credential_store {
            Some(store) => {
                let runner = launch_runner()?;
                store
                    .prepare_scoped_with_permissions(&spec.env_ref, &credential_refs, &credential_scopes, &credential_permissions, runner)
                    .await?
            }
            None if credential_refs.is_empty() => Vec::new(),
            None => return Err("host-local credential store unavailable".to_string()),
        };
        // An SSH host crew's bound layer: what credential delivery and its
        // harness homes produced, with the wrapper directories a declared
        // `PATH` names. No other declared variable joins it.
        let mut bound_material = credential_env.clone();
        bound_material.extend(spec.env.get("PATH").map(|path| ("PATH".to_string(), path.clone())));
        let mut declared_env = spec.env.clone();
        declared_env.extend(credential_env);
        if spec.env_ref == self.state.host_direct_environment_name {
            if let Some(socket) = self.state.daemon.daemon_socket_path().await {
                declared_env.insert("FLOTILLA_DAEMON_SOCKET".into(), socket.display().to_string());
            }
        }
        credential_env = declared_env.into_iter().collect();
        // #3655: containment is a property of the session. A session in a
        // flotilla environment names it, and its harness takes the contained
        // path; the daemon host's own host-direct session does not.
        if let Some(access) = &vessel {
            // #3618, #3792: an SSH host's crews reach the daemon through
            // their vessel agent's forward, with the generation's CLI on PATH.
            apply_reach_environment(&mut credential_env, &spec.env_ref, &access.paths);
        } else if spec.env_ref != self.state.host_direct_environment_name {
            // A provisioned vessel's container already names its environment;
            // the session states it too, so the harness sees what it runs in.
            credential_env.retain(|(key, _)| key != FLOTILLA_ENVIRONMENT_ID_ENV);
            credential_env.push((FLOTILLA_ENVIRONMENT_ID_ENV.to_string(), spec.env_ref.clone()));
        } else {
            // The daemon host's own session is never contained, whatever a
            // declared or delivered environment claims.
            credential_env.retain(|(key, _)| key != FLOTILLA_ENVIRONMENT_ID_ENV);
        }
        let (command, mut env, crew) = match &spec.source {
            TerminalSessionSource::Tool { command } => (command.clone(), credential_env.clone(), None),
            TerminalSessionSource::Agent { selector, brief, context, .. } => {
                let mut materialized_brief = brief.clone();
                if let Some(digest) = &brief.artifact_digest {
                    let store = self.state.blob_store.as_ref().ok_or("brief blob store unavailable")?;
                    let digest = BlobDigest::parse(digest)?;
                    let body =
                        store.get(&digest).await?.ok_or_else(|| format!("brief artifact blob {} is unavailable", digest.as_str()))?;
                    materialized_brief.content =
                        String::from_utf8(body).map_err(|error| format!("brief artifact is not UTF-8: {error}"))?;
                }
                let requirement = AgentRequirement::of_selector(selector)?;
                let declarations = self.state.daemon.discovery_runtime().account_declarations();
                let access = declarations.access(&requirement.adapter);
                let vcs = self.state.daemon.vcs_for_env_ref(&spec.env_ref, cwd.as_path()).await?;
                let account = AccountLaunch {
                    namespace: &context.namespace,
                    convoy: &context.convoy,
                    role: &spec.role,
                    env_ref: &spec.env_ref,
                    ssh_host: ssh_host.is_some(),
                };
                // #3964: a crew aboard a vessel gets its harness home, skills and account
                // material from the access layer, through its vessel agent, before its
                // harness starts. The daemon host's own sessions have no vessel: a
                // requester there starts only in the home its binding delivers (#3907).
                let delivered = if spec.env_ref == self.state.host_direct_environment_name {
                    // Its Claude Code is the login user's own install, which a crew never
                    // updates; a vessel's base layer sets this already.
                    credential_env.retain(|(key, _)| key != "DISABLE_AUTOUPDATER");
                    credential_env.push(("DISABLE_AUTOUPDATER".to_string(), "1".to_string()));
                    match access {
                        Some(access) => deliver_host_account(&self.state, &account, access, &*launch_runner()?).await?,
                        None => AccessDelivered::default(),
                    }
                } else {
                    let agent = self.vessel_agent(spec, vessel.as_deref()).await?;
                    let launch = AccessLaunch {
                        account,
                        vessel_ref: &context.vessel_ref,
                        adapter: &requirement.adapter,
                        access,
                        // #3909: a place whose discovery found no harness takes the pinned one.
                        carries_harness: vessel.is_none() && registry.agent_adapters.get(&requirement.adapter).is_some(),
                    };
                    deliver_access(&self.state, &launch, agent, &credential_env).await?
                };
                // #3909: a harness the access layer delivered is the one this launch runs.
                let adapter = match &delivered.executable {
                    Some(executable) => {
                        AgentAdapterRegistry::delivered(&requirement.adapter, executable, &delivered.environment, launch_runner()?)
                            .ok_or_else(|| format!("agent adapter {} has no built-in harness", requirement.adapter))?
                    }
                    None => self.session_adapter(spec, &requirement.adapter).await?,
                };
                let accessed = delivered.environment;
                credential_env.retain(|(key, _)| !accessed.iter().any(|(name, _)| name == key));
                // #3913: the access layer's home and token file are the crew's bound layer;
                // the prepared context sets them from there.
                bound_material.retain(|(key, _)| !accessed.iter().any(|(name, _)| name == key));
                bound_material.extend(accessed.iter().cloned());
                credential_env.extend(accessed);
                if let Some(store) = &self.state.credential_store {
                    store.record_capability_endpoints(&spec.env_ref, name, &credential_env).await;
                    let card = async {
                        let credentials = store.credentials(&spec.env_ref, &credential_refs).await?;
                        flotilla_crew::crew_capabilities::session_card(
                            &card_records(&self.state.daemon.resource_reads()),
                            &context.namespace,
                            &context.convoy,
                            spec.spec,
                            &credentials,
                            &RuntimeSessionCapabilities { state: Arc::downgrade(&self.state) }.endpoints(&spec.env_ref, name).await?,
                            self.state.daemon.lifecycle_reads(),
                            &*self.state.daemon.account_records(),
                        )
                        .await
                    }
                    .await;
                    let card = match card {
                        Ok(card) => card,
                        Err(error) => {
                            warn!(session = %name, %error, "failed to construct advisory launch capability card");
                            self.state.daemon.retry_capability_card(&context.namespace, name);
                            format!("{}\n\nCapabilities are currently unavailable. Run `flotilla crew capabilities` when unsure or after the service recovers.\n", flotilla_agent::adapter::CAPABILITIES_HEADING.trim_start())
                        }
                    };
                    if let Err(error) = self.state.daemon.observe_launch_capability_card(&context.namespace, name, &card).await {
                        warn!(session = %name, %error, "failed to persist launch capability observation");
                    }
                    materialized_brief.content.push_str("\n\n");
                    materialized_brief.content.push_str(&card);
                }
                // A crew relaunched into a role that has kept promises is told what it delivered,
                // so it does not deliver them again.
                let kept = flotilla_crew::crew_capabilities::kept_promises(
                    &card_records(&self.state.daemon.resource_reads()),
                    &self.state.daemon.convoy_engine_path(),
                    &context.namespace,
                    &context.convoy,
                    &context.vessel_ref,
                    &spec.role,
                )
                .await;
                match kept {
                    Ok(Some(kept)) => {
                        materialized_brief.content.push_str("\n\n");
                        materialized_brief.content.push_str(&kept);
                    }
                    Ok(None) => {}
                    Err(error) => warn!(session = %name, %error, "failed to read the promises this crew's role has kept"),
                }
                // Claude Code delivers hooks over HTTP: host-direct while flotillad listens on
                // loopback TCP, and in a vessel with an environment of its own where its agent
                // serves flotillad. SSH host vessels keep command hooks. The token binds the hooks to this terminal.
                if adapter.posts_claude_code_hooks() {
                    declare_claude_shell(&*launch_runner()?, &mut credential_env, name).await;
                    let hooks = if spec.env_ref == self.state.host_direct_environment_name {
                        self.host_direct_hooks(&context.namespace, name).await
                    } else if vessel.is_none() {
                        super::daemon_http::vessel_hooks(&self.state, &spec.env_ref, &context.namespace, name).await
                    } else {
                        None
                    };
                    if let Some(hooks) = hooks {
                        info!(session = %name, url = %hooks.base_url, "Claude Code hooks post over HTTP");
                        credential_env.retain(|(key, _)| key != CLAUDE_CODE_HOOK_URL_ENV && key != CLAUDE_CODE_HOOK_TOKEN_ENV);
                        credential_env.extend([
                            (CLAUDE_CODE_HOOK_URL_ENV.to_string(), hooks.base_url),
                            (CLAUDE_CODE_HOOK_TOKEN_ENV.to_string(), hooks.token),
                        ]);
                    }
                }
                adapter.prepare_with_vcs(&cwd, &materialized_brief, &credential_env, vcs.as_ref()).await?;
                for copy_root in &brief.copies {
                    let copy_root = ExecutionEnvironmentPath::new(copy_root);
                    if copy_root != cwd {
                        let vcs = self.state.daemon.vcs_for_env_ref(&spec.env_ref, copy_root.as_path()).await?;
                        adapter.prepare_with_vcs(&copy_root, &materialized_brief, &credential_env, vcs.as_ref()).await?;
                    }
                }
                let reads = self.state.daemon.resource_reads();
                let cards = card_records(&reads);
                let fulfilment_grants = fulfilment_grants_for_terminal(&cards, context).await;
                // A crew's id is its launch name, unique and ordered within this home; a lookup
                // of the crew by it also takes the home (owner's ruling, #3108).
                let crew_id = launch.to_owned();
                credential_env.retain(|(key, _)| key != "FLOTILLA_CREW_ID");
                credential_env.push(("FLOTILLA_CREW_ID".to_string(), crew_id));
                let vessel_name = vessel_name_of(&*cards.vessels, context).await;
                let version =
                    placed_harness_version(&reads, &context.namespace, &context.convoy, vessel_name.as_deref(), &requirement.adapter).await;
                let home = self.state.launched_home(&spec.env_ref, &credential_env, |environment| adapter.harness_home(environment));
                // Its AgentSession is named as the launch, as its earlier launches' were.
                let launching = Launching {
                    launch,
                    vessel: &context.vessel_ref,
                    role: &spec.role,
                    environment: &spec.env_ref,
                    harness: &requirement.adapter,
                    shape: TUI_SHAPE,
                    version: version.as_deref(),
                    home: home.as_deref(),
                };
                let rebuilt = rebuild_home(&self.state, &launching, self.vessel_agent(spec, vessel.as_deref()).await?).await;
                let plan = adapter.launch(&AgentLaunchRequest {
                    role: spec.role.clone(),
                    model: requirement.model.clone(),
                    brief: materialized_brief,
                    environment: credential_env.clone(),
                    fulfilment_grants,
                    project: rebuilt.project(),
                    resume: rebuilt.resume,
                })?;
                let crew = AgentLaunch { adapter: requirement.adapter, model: requirement.model, stance: plan.stance, home: None, version };
                let mut env = plan.env;
                let git_identity = crew_git_identity_environment();
                env.retain(|(key, _)| !git_identity.iter().any(|(identity_key, _)| identity_key == key));
                env.extend(git_identity);
                env.extend([
                    ("FLOTILLA_CONVOY".to_string(), context.convoy.clone()),
                    ("FLOTILLA_VESSEL".to_string(), context.vessel_ref.clone()),
                    ("FLOTILLA_CREW_ROLE".to_string(), spec.role.clone()),
                    ("FLOTILLA_NAMESPACE".to_string(), context.namespace.clone()),
                    ("FLOTILLA_TERMINAL_SESSION".to_string(), name.to_string()),
                ]);
                (flotilla_agent::process::monitored_command(&plan.command, launch), env, Some((crew, adapter)))
            }
        };
        // Crews rebuild one checkout across edits, rebases and review fixes. Set this explicitly: Cargo turns
        // incremental compilation off by default when `CI` is set, and harness shells may set it.
        env.push(("CARGO_INCREMENTAL".to_string(), "1".to_string()));

        let is_agent_session = matches!(spec.source, TerminalSessionSource::Agent { .. });
        let host_ref = if spec.env_ref == self.state.host_direct_environment_name {
            Some(self.state.local_host_ref.as_str())
        } else {
            self.state.ssh_host.get(&spec.env_ref).map(|profile| profile.provisioning.host_id.as_str())
        };
        let mut build_jobs = None;
        if let Some(host_ref) = host_ref {
            let vessel_runner = vessel.as_ref().map(|access| access.runner());
            let jobs = self.state.rust_build_jobs_through(host_ref, vessel_runner.as_deref()).await?;
            build_jobs = Some(jobs as u64);
            let wrapper = self.state.rustc_wrapper_for_environment(&spec.env_ref, vessel_runner.as_deref()).await?;
            // The fulfilment cap owns the workspace wrapper for host-direct
            // terminals, including Tool sessions that can run Cargo. It
            // replaces any wrapper supplied in the terminal environment.
            env.retain(|(name, _)| !matches!(name.as_str(), "CARGO_BUILD_JOBS" | "FLOTILLA_LINKER_THREADS" | "RUSTC_WORKSPACE_WRAPPER"));
            env.extend([
                ("CARGO_BUILD_JOBS".to_string(), jobs.to_string()),
                ("FLOTILLA_LINKER_THREADS".to_string(), jobs.to_string()),
                ("RUSTC_WORKSPACE_WRAPPER".to_string(), wrapper.display().to_string()),
            ]);
        }
        if let (Some(profile), Some(access)) = (ssh_host, &vessel) {
            // Rendered last, so nothing after it adds to PATH or sets a base
            // variable. Every SSH host launch reaches here with its vessel:
            // without one it returned above.
            let bound = BoundLayer::delivered(&bound_material, &vessel_base(profile, &access.paths)?)?;
            compose_session_environment(&mut env, &access.paths, profile, bound)?;
        }
        // A dead generation may retain a recording with the old ID. Launch
        // under a fresh ID so cleat cannot resolve the name ambiguously, then
        // mark the old recording for retention after the launch succeeds.
        let recovered_from_lost = matches!(pool.session_liveness(name).await?, TerminalSessionLiveness::Lost(_));
        let session_id = if recovered_from_lost { format!("{name}-{}", uuid::Uuid::new_v4()) } else { name.to_string() };
        if is_agent_session && pool.list_sessions().await?.iter().any(|session| session.session_name == session_id) {
            pool.kill_session(&session_id).await?;
        }
        let initial_size = is_agent_session.then_some(CREW_SESSION_SIZE);
        let crew = crew.map(|(crew, adapter)| AgentLaunch {
            home: self.state.launched_home(&spec.env_ref, &env, |environment| adapter.harness_home(environment)),
            ..crew
        });
        if let Some(crew) = &crew {
            if matches!(crew.adapter.as_str(), "codex" | "claude-code") {
                pool_tags.push(flotilla_terminal::TerminalSessionTag::new("recognizer", &crew.adapter));
            }
        }
        // #4173: flotilla's own launches run with exactly their declared
        // environment; no login shell rebuilds it from a profile.
        pool.ensure_declared_session(&session_id, &command, &cwd, &env, &pool_tags, initial_size).await?;
        if recovered_from_lost {
            if let Err(error) = pool.retain_recovered_recording(name).await {
                tracing::warn!(%error, session = name, "retain old cleat recording after recovery failed");
            }
        }
        // Where a direct attach connects, fixed for the launch; a pool without one has none.
        let endpoint = match pool.cleat_endpoint(&session_id).await {
            Ok(endpoint) => endpoint.map(|endpoint| (endpoint.runtime_root, endpoint.daemon)),
            Err(error) => {
                warn!(session = %session_id, %error, "cleat endpoint discovery failed at launch");
                None
            }
        };
        Ok(TerminalLaunched { session_id, facts: TerminalLaunchFacts { endpoint, agent: crew, build_jobs } })
    }

    pub(super) async fn session_liveness(&self, session_id: &str, spec: TerminalSessionTarget<'_>) -> Result<TerminalLiveness, String> {
        let pool = match self.pool_for_spec(spec).await {
            Ok(pool) => pool,
            Err(message) => return Ok(TerminalLiveness::Unavailable(message)),
        };
        Ok(match pool.session_liveness(session_id).await {
            Ok(liveness) => terminal_liveness_for_source(&spec.source, liveness),
            Err(message) => TerminalLiveness::Unavailable(message),
        })
    }

    async fn agent_exit_code(&self, spec: TerminalSessionTarget<'_>, launch: &str) -> Result<Option<i32>, String> {
        let runner = self.runner_for_spec(spec).await?;
        // Receipts are read in batches per runner: an SSH host's
        // vessels each read through their own agent.
        let vessel = self.state.ssh_host.contains_key(&spec.env_ref).then_some(spec.vessel_ref).flatten();
        let batch = match vessel {
            Some(vessel) => format!("{}/{vessel}", spec.env_ref),
            None => spec.env_ref.clone(),
        };
        self.state
            .exit_receipts
            .observe(&batch, &*runner, Path::new(&spec.cwd).join(flotilla_agent::process::exit_receipt(launch)), || async {
                // The batch is every running agent launch in the environment, here.
                let terminals = self.state.daemon.lifecycle_reads();
                let terminals = terminals.terminals()?;
                Ok(terminals
                    .of_environment(&spec.env_ref, terminals.home())?
                    .into_iter()
                    .filter(|record| record.is_running() && record.is_agent())
                    .filter(|record| vessel.is_none_or(|vessel| record.vessel.as_deref() == Some(vessel)))
                    .map(|record| Path::new(&record.cwd).join(flotilla_agent::process::exit_receipt(&record.name)))
                    .collect())
            })
            .await
    }

    pub(super) async fn remove_exit_receipt(&self, spec: TerminalSessionTarget<'_>, launch_id: &str) -> Result<(), String> {
        let runner = self.runner_for_spec(spec).await?;
        flotilla_agent::process::remove_exit_receipt(&*runner, Path::new(&spec.cwd), launch_id).await
    }

    async fn daemon_reach(&self, spec: TerminalSessionTarget<'_>) -> Result<Option<String>, String> {
        if !self.state.ssh_host.contains_key(&spec.env_ref) {
            return Ok(None);
        }
        // Also reconnects, or bootstraps, the vessel's agent for sessions
        // that outlived a controller restart. An agent that cannot be reached
        // is a reason, not a log line.
        match self.vessel_for_spec(spec).await {
            Ok(_) => Ok(None),
            Err(error) => Ok(Some(format!("vessel agent unavailable: {error}"))),
        }
    }

    pub(super) async fn observe_attention(
        &self,
        session_id: &str,
        spec: TerminalSessionTarget<'_>,
    ) -> Result<Option<ScreenReading>, String> {
        let pool = self.pool_for_spec(spec).await?;
        if let TerminalSessionSource::Agent { selector, .. } = &spec.source {
            let harness = match spec.harness {
                Some(harness) => harness.to_owned(),
                None => AgentRequirement::of_selector(selector)?.adapter,
            };
            if matches!(harness.as_str(), "codex" | "claude-code") {
                pool.ensure_recognizer(session_id, &harness)
                    .await
                    .map_err(|error| format!("cannot attach {harness} recognizer to {session_id}: {error}"))?;
            }
        }
        let adapter = self.adapter_for_spec(spec).await?;
        let now = flotilla_resources::clock::now();
        let Some((observation, agent)) = read_terminal_screen(&*pool, adapter.as_deref(), session_id, now).await? else { return Ok(None) };
        if let (Some(record), Some(activity)) = (spec.agent_session, agent.and_then(screen_activity)) {
            self.observe_agent_screen(spec, record, activity, now).await;
        }
        Ok(Some(observation))
    }

    /// Why the agent of `launch`, which exited with `exit_code`, is not launched again: its harness
    /// says it cannot work, or it is the last of [`LAUNCH_EXIT_LIMIT`] launches in a row whose
    /// harness exited before it did anything.
    async fn agent_exit_failure(
        &self,
        launch: &TerminalRecord,
        session_id: &str,
        spec: TerminalSessionTarget<'_>,
        exit_code: i32,
    ) -> Result<Option<String>, String> {
        let gives_up = self.exited_at_every_launch(launch)?;
        if exit_code == 0 && !gives_up {
            return Ok(None);
        }
        let TerminalSessionSource::Agent { selector, .. } = &spec.source else { return Ok(None) };
        let requirement = AgentRequirement::of_selector(selector)?;
        let adapter = self.session_adapter(spec, &requirement.adapter).await?;
        let screen = match self.pool_for_spec(spec).await {
            Ok(pool) => match pool.capture_screen(session_id).await {
                Ok(screen) => screen.unwrap_or_default(),
                Err(error) => {
                    debug!(%error, %session_id, exit_code, "cannot capture exited agent diagnostic");
                    String::new()
                }
            },
            Err(error) => {
                debug!(%error, %session_id, exit_code, "cannot resolve exited agent terminal pool");
                String::new()
            }
        };
        if let Some(reason) = adapter.classify_exit_failure(exit_code, &screen) {
            return Ok(Some(reason));
        }
        if !gives_up {
            return Ok(None);
        }
        let delivered = match &self.state.credential_store {
            Some(store) => store.ledger_delivery_environment(&spec.env_ref).await?,
            None => Default::default(),
        };
        let output = last_output(&screen, usize::from(CREW_SESSION_SIZE.columns), delivered.values().map(String::as_str))
            .map_or_else(|| "it left no output".to_owned(), |output| format!("its last output:\n{output}"));
        Ok(Some(format!(
            "{} exited with code {exit_code} at launch, {LAUNCH_EXIT_LIMIT} times in a row, and is not launched again; {output}",
            requirement.adapter
        )))
    }

    /// Whether `launch`, which exited, and the launches of its session before it each exited before
    /// their harness did anything, [`LAUNCH_EXIT_LIMIT`] in a row.
    fn exited_at_every_launch(&self, launch: &TerminalRecord) -> Result<bool, String> {
        let Some(vessel) = &launch.vessel else { return Ok(false) };
        let reads = self.state.daemon.lifecycle_reads();
        let sessions = reads.agent_sessions()?;
        let mut launches: Vec<TerminalRecord> = reads
            .terminals()?
            .of_vessel(vessel)?
            .into_iter()
            .filter(|record| record.home == launch.home && record.session_name() == launch.session_name())
            .filter(|record| record.launch_number() <= launch.launch_number())
            .collect();
        launches.sort_by_key(|record| std::cmp::Reverse(record.launch_number()));
        launches.truncate(LAUNCH_EXIT_LIMIT);
        if launches.len() < LAUNCH_EXIT_LIMIT {
            return Ok(false);
        }
        for record in &launches {
            let session = record.crew_id().map(|crew| sessions.read(crew, None)).transpose()?.flatten();
            let did_nothing = session.is_some_and(|session| session.reading.activity.is_none());
            if !did_nothing || (record.name != launch.name && !record.exited()) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) async fn observe_failure(&self, session_id: &str, spec: TerminalSessionTarget<'_>) -> Result<Option<String>, String> {
        let TerminalSessionSource::Agent { selector, .. } = &spec.source else { return Ok(None) };
        let requirement = AgentRequirement::of_selector(selector)?;
        let adapter = self.session_adapter(spec, &requirement.adapter).await?;
        let pool = self.pool_for_spec(spec).await?;
        let stable = pool
            .list_sessions()
            .await?
            .into_iter()
            .find(|session| session.session_name == session_id)
            .and_then(|session| session.screen_activity)
            == Some(ScreenActivity::Stable);
        if !stable {
            return Ok(None);
        }
        let screen = match pool.capture_screen(session_id).await {
            Ok(Some(screen)) => screen,
            Ok(None) => return Ok(None),
            Err(error) => {
                tracing::debug!(%session_id, %error, "could not capture terminal screen for failure observation");
                return Ok(None);
            }
        };
        let Some(reason) = adapter.classify_screen_failure(&screen) else { return Ok(None) };

        Ok(Some(format!(
            "{} authentication failed for the selected credential in environment {}: {reason}",
            requirement.adapter, spec.env_ref
        )))
    }

    pub(super) async fn teardown_pending(&self, session_id: &str) -> bool {
        let mut deliveries = self.state.terminal_deliveries.lock().expect("terminal deliveries lock poisoned");
        let Some(delivery) = deliveries.get_mut(session_id) else { return false };
        let finished = delivery.task.is_finished();
        let turn = &mut delivery.engine_turn;
        turn.stop.cancel();
        if finished {
            return false;
        }
        let since = *turn.teardown_since.get_or_insert_with(tokio::time::Instant::now);
        since.elapsed() < ENGINE_TURN_SETTLE_FOR
    }

    pub(super) async fn kill_session(&self, session_id: &str, spec: TerminalSessionTarget<'_>) -> Result<(), String> {
        {
            // A settled engine turn stays reserved: the delivery adapter records its
            // receipt. A turn that outlasted its settle bound is aborted.
            let mut deliveries = self.state.terminal_deliveries.lock().expect("terminal deliveries lock poisoned");
            if deliveries.get(session_id).is_some_and(|delivery| !delivery.task.is_finished()) {
                let delivery = deliveries.remove(session_id).expect("reserved delivery");
                warn!(%session_id, "an engine turn did not settle before teardown; aborting it");
                delivery.task.abort();
            }
        }
        let pool = self.pool_for_spec(spec).await?;
        if pool.tracks_session_liveness() {
            match pool.list_sessions().await {
                Ok(sessions) => {
                    let Some(session) = sessions.iter().find(|session| session.session_name == session_id) else {
                        return Ok(());
                    };
                    // Every convoy's end kills its still-running sessions: routine, not a warning.
                    if session.status == TerminalStatus::Running {
                        if let TerminalSessionSource::Agent { context, .. } = &spec.source {
                            debug!(%session_id, convoy = %context.convoy, vessel = %context.vessel_ref, "teardown is ending a running terminal session");
                        } else {
                            debug!(%session_id, "teardown is ending a running terminal session");
                        }
                    }
                }
                Err(error) => warn!(%session_id, %error, "could not inspect terminal session before teardown; attempting kill"),
            }
        }
        pool.kill_session(session_id).await
    }

    pub(super) async fn cleanup_session_artifacts(&self, spec: TerminalSessionTarget<'_>) -> Result<(), String> {
        let TerminalSessionSource::Agent { selector, brief, .. } = &spec.source else {
            return Ok(());
        };
        let requirement = AgentRequirement::of_selector(selector)?;
        let adapter = self.session_adapter(spec, &requirement.adapter).await?;

        let mut roots = BTreeSet::from([spec.cwd.clone()]);
        roots.extend(brief.copies.iter().cloned());
        for root in roots {
            adapter.cleanup(&ExecutionEnvironmentPath::new(root), brief).await?;
        }
        Ok(())
    }
}

impl TerminalControllerRuntime {
    pub(super) fn runner_for_env(&self, env_ref: &str) -> Result<Arc<dyn CommandRunner>, String> {
        self.state
            .daemon
            .command_runner_for_environment_ref(env_ref)
            .ok_or_else(|| format!("command runner unavailable for environment {env_ref}"))
    }

    pub(super) fn registry_for_env(&self, env_ref: &str) -> Result<Arc<ProviderRegistry>, String> {
        if env_ref == self.state.host_direct_environment_name {
            return Ok(Arc::clone(&self.state.local_registry));
        }
        self.state
            .daemon
            .resolve_environment_ref(env_ref)
            .and_then(|environment| self.state.daemon.environment_registry_for_environment(&environment.id))
            .ok_or_else(|| format!("provider registry unavailable for environment {env_ref}"))
    }

    /// Why a launch in environment `env_ref` waits, while that environment is not registered here:
    /// after a restart its registration returns only with its adoption.
    fn unregistered(&self, env_ref: &str) -> Option<String> {
        (!self.state.ssh_host.contains_key(env_ref) && self.registry_for_env(env_ref).is_err())
            .then(|| format!("environment {env_ref} is not registered on this host yet"))
    }

    /// The Claude Code hook launch for a host-direct session, while flotillad listens on
    /// loopback TCP; `None` keeps command hooks.
    async fn host_direct_hooks(&self, namespace: &str, session_name: &str) -> Option<HookLaunch> {
        let endpoint = self.state.hook_endpoint.as_ref()?;
        endpoint.claude_code_launch(&*self.state.daemon.resource_reads().keyed(), namespace, session_name).await
    }

    /// #3792: the prepared vessel a session on an SSH host runs in, and
    /// `None` on every other environment. Both agent and tool crews name a vessel.
    pub(super) async fn vessel_for_spec(&self, spec: TerminalSessionTarget<'_>) -> Result<Option<Arc<VesselAccess>>, String> {
        let Some(profile) = self.state.ssh_host.get(&spec.env_ref) else { return Ok(None) };
        let vessel = spec.vessel_ref.ok_or_else(|| format!("SSH host {} requires a session vessel identity", spec.env_ref))?;
        self.state.vessel_access(profile, vessel).await.map(Some)
    }

    /// The vessel agent a session's access layer runs through: the SSH host's
    /// vessel agent, or the provisioned environment's.
    async fn vessel_agent(&self, spec: TerminalSessionTarget<'_>, vessel: Option<&VesselAccess>) -> Result<Arc<dyn VesselAgent>, String> {
        self.state.vessel_agent(&spec.env_ref, vessel).await
    }

    pub(super) async fn runner_for_spec(&self, spec: TerminalSessionTarget<'_>) -> Result<Arc<dyn CommandRunner>, String> {
        match self.vessel_for_spec(spec).await? {
            Some(access) => Ok(access.runner()),
            None => self.runner_for_env(&spec.env_ref),
        }
    }

    pub(super) async fn registry_for_spec(&self, spec: TerminalSessionTarget<'_>) -> Result<Arc<ProviderRegistry>, String> {
        match self.vessel_for_spec(spec).await? {
            Some(access) => Ok(Arc::clone(&access.registry)),
            None => self.registry_for_env(&spec.env_ref),
        }
    }

    pub(super) async fn adapter_for_spec(&self, spec: TerminalSessionTarget<'_>) -> Result<Option<Arc<dyn AgentAdapter>>, String> {
        let TerminalSessionSource::Agent { selector, .. } = &spec.source else { return Ok(None) };
        let requirement = AgentRequirement::of_selector(selector)?;
        self.session_adapter(spec, &requirement.adapter).await.map(Some)
    }

    /// The adapter a session's harness runs under: the place's discovered one, or, where the
    /// access layer delivers the pinned harness (#3909: an SSH host vessel, or a provisioned
    /// place whose discovery found none), the built-in adapter for it. Observation and
    /// cleanup never run its binary; launch uses the executable delivery returns.
    async fn session_adapter(&self, spec: TerminalSessionTarget<'_>, adapter: &str) -> Result<Arc<dyn AgentAdapter>, String> {
        let unavailable = || format!("agent adapter {adapter} unavailable for environment {}", spec.env_ref);
        if let Some(found) = self.registry_for_spec(spec).await?.agent_adapters.get(adapter) {
            return Ok(Arc::clone(found));
        }
        // A provisioned place without one ran the harness the access layer delivered too.
        let runner = match self.vessel_for_spec(spec).await? {
            Some(vessel) => vessel.runner(),
            None if spec.env_ref != self.state.host_direct_environment_name => self.runner_for_env(&spec.env_ref)?,
            None => return Err(unavailable()),
        };
        let name = flotilla_agent::adapter::harness_binary(adapter).ok_or_else(unavailable)?;
        AgentAdapterRegistry::delivered(adapter, Path::new(name), &[], runner).ok_or_else(unavailable)
    }

    pub(super) async fn pool_for_spec(&self, spec: TerminalSessionTarget<'_>) -> Result<Arc<dyn TerminalPool>, String> {
        let registry = self.registry_for_spec(spec).await?;
        registry
            .terminal_pools
            .get(&spec.pool)
            .map(|(_, pool)| Arc::clone(pool))
            .ok_or_else(|| format!("terminal pool {} unavailable for environment {}", spec.pool, spec.env_ref))
    }
}

/// How many launches in a row an agent's harness may exit from before it does anything.
const LAUNCH_EXIT_LIMIT: usize = 3;

pub(super) const CREW_SESSION_SIZE: TerminalSize = TerminalSize::new(200, 50);

/// #4173: Claude Code's Bash tool runs in a declared shell, never one it picks from a
/// `SHELL` the place may not declare or from passwd. A shell the session already
/// declares is kept; otherwise it is the bash the session's `PATH` finds. Every kind
/// takes it, host-direct included. Without one, Claude Code detects a shell itself.
pub(super) async fn declare_claude_shell(runner: &dyn CommandRunner, environment: &mut Vec<(String, String)>, session: &str) {
    if environment.iter().any(|(key, value)| key == CLAUDE_CODE_SHELL_ENV && !value.is_empty()) {
        return;
    }
    match place_bash(runner, environment).await {
        Some(bash) => {
            environment.retain(|(key, _)| key != CLAUDE_CODE_SHELL_ENV);
            environment.push((CLAUDE_CODE_SHELL_ENV.to_string(), bash));
        }
        None => warn!(%session, "no bash on the session's PATH; Claude Code chooses its own shell"),
    }
}

/// The absolute path of the bash the session's `PATH`, or the place's own where the
/// session declares none, finds; none where it finds no bash.
async fn place_bash(runner: &dyn CommandRunner, environment: &[(String, String)]) -> Option<String> {
    let path = environment.iter().find(|(key, _)| key == "PATH").map_or("", |(_, path)| path.as_str());
    let script = r#"if [ -n "$1" ]; then PATH=$1; fi; command -v bash"#;
    let found = runner.run("sh", &["-c", script, "sh", path], Path::new("/"), &ChannelLabel::Default).await.ok()?;
    let found = found.trim();
    found.starts_with('/').then(|| found.to_string())
}

impl TerminalControllerRuntime {
    /// Launch `launch` in the old session shape the runtime reads: named as its session, with its
    /// holder's convoy.
    async fn session_view(&self, launch: &TerminalRecord) -> Result<ResourceObject<TerminalSession>, String> {
        let views = TerminalViews::new(&self.state.namespace, self.state.daemon.lifecycle_reads());
        views
            .compose(vec![launch.clone()])
            .await
            .map_err(|error| error.to_string())?
            .pop()
            .map(|source| source.object)
            .ok_or_else(|| format!("terminal launch {} has no session view", launch.name))
    }

    /// The pool tags `launch` starts with: its convoy and vessel, and its vessel's credential
    /// grants from its convoy's frozen requirement.
    async fn launch_tags(
        &self,
        view: &ResourceObject<TerminalSession>,
        launch: &TerminalRecord,
    ) -> Result<Vec<flotilla_terminal::TerminalSessionTag>, String> {
        use flotilla_terminal::TerminalSessionTag;
        let mut tags = [
            view.metadata.labels.get(CONVOY_LABEL).map(|value| TerminalSessionTag::new("convoy", value)),
            view.metadata.labels.get(VESSEL_REF_LABEL).map(|value| TerminalSessionTag::new("vessel", value)),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let Some(vessel) = &launch.vessel else { return Ok(tags) };
        let reads = self.state.daemon.resource_reads();
        let requirement = flotilla_crew::reconcilers::vessel::vessel_requirement(
            &*reads.keyed::<Vessel>(),
            &*reads.keyed::<Convoy>(),
            &self.state.namespace,
            vessel,
        )
        .await?;
        tags.extend(requirement.credential_refs.iter().map(|credential| TerminalSessionTag::new(CREDENTIAL_REF_SESSION_TAG, credential)));
        if !requirement.credential_scopes.is_empty() {
            let scopes = serde_json::to_string(&requirement.credential_scopes).map_err(|error| error.to_string())?;
            tags.push(TerminalSessionTag::new(CREDENTIAL_SCOPES_SESSION_TAG, scopes));
        }
        if !requirement.credential_permissions.is_empty() {
            let permissions = serde_json::to_string(&requirement.credential_permissions).map_err(|error| error.to_string())?;
            tags.push(TerminalSessionTag::new(CREDENTIAL_PERMISSIONS_SESSION_TAG, permissions));
        }
        Ok(tags)
    }
}

impl TerminalControllerRuntime {
    /// Whether environment `env_ref` is recorded suspended.
    async fn suspended(&self, env_ref: &str) -> bool {
        let power = self.state.environment(env_ref).await.ok().flatten().and_then(|environment| environment.power);
        power.is_some_and(|power| power.state == flotilla_resources::VesselPowerState::Suspended)
    }
}

#[async_trait]
impl TerminalProvider for TerminalControllerRuntime {
    async fn launch_waits_for(&self, launch: &TerminalRecord) -> Result<Option<String>, String> {
        let view = self.session_view(launch).await?;
        let spec: TerminalSessionTarget<'_> = (&view).into();
        if !self.brief_ready_for(spec).await? {
            return Ok(Some("its brief artifact is not in this host's blob store yet".into()));
        }
        Ok(self.unregistered(&spec.env_ref))
    }

    /// A session never starts in an environment whose backing is gone, and one that cannot start
    /// because it is gone does not fail: the environment is judged lost, which ends this launch
    /// with it, and its vessel's next launch replaces both.
    async fn launch(&self, launch: &TerminalRecord) -> Result<TerminalLaunched, LaunchFailure> {
        let view = self.session_view(launch).await?;
        let spec: TerminalSessionTarget<'_> = (&view).into();
        if let Some(gone) = backing_gone_now(&self.state, &spec.env_ref).await {
            return Err(LaunchFailure::waits(gone));
        }
        let started = async {
            let tags = self.launch_tags(&view, launch).await?;
            self.ensure_session(launch.session_name(), &launch.name, spec, &tags).await
        };
        match started.await {
            Ok(launched) => Ok(launched),
            Err(message) => match backing_gone_now(&self.state, &spec.env_ref).await {
                Some(gone) => Err(LaunchFailure::waits(gone)),
                None => Err(self.unregistered(&spec.env_ref).map_or_else(|| LaunchFailure::refused(message), LaunchFailure::waits)),
            },
        }
    }

    /// A session that stopped or disappeared with its environment's backing is not judged: the
    /// environment is judged lost, which ends the session with it and relaunches its vessel.
    async fn liveness(&self, launch: &TerminalRecord, session_id: &str) -> Result<TerminalLiveness, String> {
        let view = self.session_view(launch).await?;
        let spec: TerminalSessionTarget<'_> = (&view).into();
        // A suspended vessel's sessions cannot be asked, and are kept for its resume.
        if self.suspended(&spec.env_ref).await {
            return Ok(TerminalLiveness::Unavailable(format!("environment {} is suspended", spec.env_ref)));
        }
        let liveness = self.session_liveness(session_id, spec).await?;
        if matches!(liveness, TerminalLiveness::Stopped | TerminalLiveness::Lost(_)) {
            if let Some(gone) = backing_gone_now(&self.state, &spec.env_ref).await {
                return Ok(TerminalLiveness::Unavailable(gone));
            }
        }
        Ok(liveness)
    }

    async fn exit_code(&self, launch: &TerminalRecord) -> Result<Option<i32>, String> {
        let view = self.session_view(launch).await?;
        self.agent_exit_code((&view).into(), &launch.name).await
    }

    async fn exit_failure(&self, launch: &TerminalRecord, session_id: &str, code: i32) -> Result<Option<String>, String> {
        let view = self.session_view(launch).await?;
        self.agent_exit_failure(launch, session_id, (&view).into(), code).await
    }

    async fn screen_failure(&self, launch: &TerminalRecord, session_id: &str) -> Result<Option<String>, String> {
        let view = self.session_view(launch).await?;
        self.observe_failure(session_id, (&view).into()).await
    }

    async fn daemon_reach(&self, launch: &TerminalRecord) -> Result<Option<String>, String> {
        let view = self.session_view(launch).await?;
        TerminalControllerRuntime::daemon_reach(self, (&view).into()).await
    }

    async fn read_screen(&self, launch: &TerminalRecord, session_id: &str) -> Result<Option<ScreenReading>, String> {
        let view = self.session_view(launch).await?;
        self.observe_attention(session_id, (&view).into()).await
    }

    async fn settle_turn(&self, session_id: &str) {
        // Bounded by the runtime: a typed turn that outlasts its settle bound is aborted at the kill.
        while self.teardown_pending(session_id).await {
            tokio::time::sleep(DELIVERY_CONFIRMATION_POLL).await;
        }
    }

    async fn kill(&self, launch: &TerminalRecord, session_id: &str) -> Result<(), String> {
        let view = self.session_view(launch).await?;
        self.kill_session(session_id, (&view).into()).await
    }

    async fn remove_exit_receipt(&self, launch: &TerminalRecord) -> Result<(), String> {
        let view = self.session_view(launch).await?;
        TerminalControllerRuntime::remove_exit_receipt(self, (&view).into(), &launch.name).await
    }

    async fn cleanup_artifacts(&self, launch: &TerminalRecord) -> Result<(), String> {
        let view = self.session_view(launch).await?;
        self.cleanup_session_artifacts((&view).into()).await
    }

    async fn pool_sessions(&self, launch: &TerminalRecord) -> Result<Vec<String>, String> {
        let view = self.session_view(launch).await?;
        let pool = self.pool_for_spec((&view).into()).await?;
        Ok(pool.list_sessions().await?.into_iter().map(|session| session.session_name).collect())
    }
}
