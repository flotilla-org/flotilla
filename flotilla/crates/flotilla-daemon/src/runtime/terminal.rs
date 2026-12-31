//! Terminal resource runtime and confirmed input delivery.

use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use chrono::Utc;
use flotilla_agent::adapter::restart_notice;
use flotilla_agent::adapter::AgentAdapter;
use flotilla_agent::adapter::AgentAdapterRegistry;
use flotilla_agent::adapter::AgentLaunchRequest;
use flotilla_agent::adapter::AgentRequirement;
use flotilla_agent::adapter::BriefShape;
use flotilla_agent::{attachable::terminal_hook_id, CLAUDE_CODE_HOOK_TOKEN_ENV, CLAUDE_CODE_HOOK_URL_ENV};
use flotilla_agent_connector::TUI_SHAPE;
use flotilla_credentials::crew_git_identity_environment;
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_environment::environment::VesselAgent;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::{AgentHookTerminalRef, TerminalStatus};
use flotilla_provider_runtime::execution_context::BoundLayer;
use flotilla_provider_runtime::{ChannelLabel, CommandRunner};
use flotilla_provisioning::engine::terminal_actuator::{
    AfterFailure, LaunchFailure, ScreenReading, TerminalLaunched, TerminalLiveness, TerminalProvider,
};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    convoy_reads,
    lifecycle_reads::{LifecycleReads, TerminalsOnly},
    terminal_records::{AgentLaunch, TerminalLaunchFacts, TerminalProgram, TerminalRecord, TerminalStart},
    vessel_reads,
    vessel_records::{launched, work_of, VesselRecord},
    FulfilmentKind, Host, ResourceObject, TerminalAttentionSource, TerminalAttentionState, TerminalCrewContext, TerminalOccupancy,
    CREDENTIAL_PERMISSIONS_SESSION_TAG, CREDENTIAL_REF_SESSION_TAG, CREDENTIAL_SCOPES_SESSION_TAG,
};
use flotilla_state_machines::machines::agent_session::Activity;
use flotilla_terminal::{
    drafts::ComposerDrafts, ScreenActivity, SessionListing, TerminalPool, TerminalSession, TerminalSessionLiveness, TerminalSize,
    TerminalSubmission,
};
use flotilla_vcs::vcs::CheckoutVcsResolver as _;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::access_layer::{deliver_access, deliver_host_account, AccessDelivered, AccessLaunch};
use super::account_access::AccountLaunch;
use super::agent_exit::{exited_at_every_launch, gave_up};
use super::crew_launch::{
    added, brief_body, complete_brief, crew_environment, launched_version, place_adapter, place_environment, BriefedCrew,
};
use super::environments::backing_gone_now;
use super::last_output::last_output;
use super::launch_asks::{after_failure, connection, SessionAsk};
use super::restore::{rebuild_home, Launching};
use super::ssh_host_vessels::{compose_session_environment, vessel_base, VesselAccess};
use super::state::{ControllerRuntimeState, OnHost};
use crate::blobs::BlobDigest;
use crate::blobs::BlobStore;
use crate::kind_reads::card_records;
use crate::server::HookLaunch;
use flotilla_agent::adapter::CLAUDE_CODE_SHELL_ENV;
use flotilla_crew::crew_capabilities::{CardRecords, CardSeat};

/// What one turn's typing into a crew's terminal came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalDeliveryOutcome {
    /// It was refused, taking nothing, for this reason.
    Deferred(String),
    Confirmed,
    /// The pool took it; whether the agent does is for its transcript to say.
    Typed,
    Unconfirmed(TerminalDeliveryFailure),
    /// Its feeder's server did not say, for this reason: the agent may have been given it.
    Unanswered(String),
    /// The pool had already accepted the turn's key, at `at_unix_ms` as it reports it, and wrote
    /// nothing: the turn was typed then.
    AlreadyTyped {
        at_unix_ms: u64,
    },
    /// The same, and it was lost, but some of its messages no longer wait: nothing was written, and the
    /// rest are to be typed without them.
    Lost,
}

/// Why a typed turn's submission was not confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalDeliveryFailure {
    /// It was typed, and no stable busy signal followed.
    SubmissionUnconfirmed,
    /// The pool failed the write, which may have been typed or not.
    WriteUnanswered,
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
    let sessions = pool.list_sessions().await?;
    let Some(session) = sessions.iter().find(|session| session.session_name == session_id) else { return Ok(None) };
    Ok(Some(read_terminal_screen(pool, adapter, session, now).await.0))
}

/// The terminal's observation, and the agent activity its adapter read from the
/// screen: only an adapter's reading is the agent's, never the pool's screen motion.
async fn read_terminal_screen(
    pool: &dyn TerminalPool,
    adapter: Option<&dyn AgentAdapter>,
    session: &TerminalSession,
    now: chrono::DateTime<Utc>,
) -> (ScreenReading, Option<TerminalAttentionState>) {
    let session_id = session.session_name.as_str();
    let occupancy = match session.status {
        TerminalStatus::Running => TerminalOccupancy::Occupied,
        TerminalStatus::Disconnected | TerminalStatus::Exited(_) => TerminalOccupancy::Vacant,
    };
    let mut output_digest = None;
    let mut state = None;
    let mut obstruction = None;
    if let Some(adapter) = adapter.filter(|adapter| adapter.reads_screens()) {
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
    (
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
    )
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
    async fn observe_agent_screen(&self, launch: &TerminalRecord, record: &str, activity: Activity, now: chrono::DateTime<Utc>) {
        if activity == Activity::Working {
            self.state.daemon.crew_progress().working(record);
        }
        let sessions = Arc::clone(self.state.daemon.message_primitives().sessions());
        let (reads, name, role, vessel) =
            (self.state.daemon.lifecycle_reads(), record.to_owned(), launch.role.clone(), launch.vessel.clone());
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
    // An abandoned draft is set aside and typed back after the turn.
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
            return Ok(TerminalDeliveryOutcome::Deferred(reason.into()));
        }
        Err(error) => {
            warn!(%session_id, %error, "message write has an ambiguous outcome; holding without resending");
            return Ok(TerminalDeliveryOutcome::Unconfirmed(TerminalDeliveryFailure::WriteUnanswered));
        }
    }
    Ok(TerminalDeliveryOutcome::Typed)
}

/// A terminal context names the Vessel resource, while admission pins use its
/// within-convoy name. Resolve that identity before looking up agent grants.
pub(super) async fn fulfilment_grants_for_terminal(
    cards: &CardRecords,
    reads: &dyn LifecycleReads,
    context: &flotilla_resources::TerminalCrewContext,
) -> Option<BTreeSet<flotilla_resources::FulfilmentGrant>> {
    let vessel = work_of(&context.convoy, launched(&context.vessel_ref));
    placed_kind(cards, reads, &context.namespace, &context.convoy, Some(vessel)).await.map(|kind| kind.spec.grants)
}

/// The fulfilment kind convoy `convoy`'s vessel `vessel`, by its within-convoy name, was placed
/// on: its pin's, else the convoy's.
async fn placed_kind(
    cards: &CardRecords,
    reads: &dyn LifecycleReads,
    namespace: &str,
    convoy: &str,
    vessel: Option<&str>,
) -> Option<ResourceObject<FulfilmentKind>> {
    let convoy = convoy_reads::get(reads, convoy).ok()??;
    let decision = match vessel {
        Some(vessel) => flotilla_resources::vessel_placement_decision(&convoy, vessel),
        None => convoy.launch.placement(),
    };
    cards.fulfilment_kinds.get_read(namespace, &decision?.kind).await.ok().map(|source| source.object)
}

/// The version of `harness` where convoy `convoy`'s vessel `vessel` was placed: the harness
/// facts its fulfilment kind has on that kind's host, the stdlib pin delivered there or what the
/// harness reported. None where they observed none.
pub(super) async fn placed_harness_version(
    reads: &ResourceReads,
    lifecycles: &dyn LifecycleReads,
    namespace: &str,
    convoy: &str,
    vessel: Option<&str>,
    harness: &str,
) -> Option<String> {
    let kind = placed_kind(&card_records(reads), lifecycles, namespace, convoy, vessel).await?;
    let host = reads.keyed::<Host>().get_read(namespace, &kind.spec.host_ref).await.ok()?.object;
    host.status?.fulfilment_facts.remove(&kind.metadata.name)?.harnesses.remove(harness).map(|facts| facts.version)
}

/// What the agent `launch` runs asks of its harness.
fn requirement_of(launch: &TerminalRecord) -> Result<AgentRequirement, String> {
    let selector = launch.selector().ok_or_else(|| format!("terminal launch {} runs no agent", launch.name))?;
    AgentRequirement::of_selector(&selector)
}

pub(super) fn terminal_liveness(agent: bool, liveness: TerminalSessionLiveness) -> TerminalLiveness {
    match liveness {
        TerminalSessionLiveness::Running => TerminalLiveness::Running,
        TerminalSessionLiveness::Stopped => TerminalLiveness::Stopped,
        TerminalSessionLiveness::Absent if agent => TerminalLiveness::Lost("cleat agent session is absent from its daemon".into()),
        TerminalSessionLiveness::Absent => TerminalLiveness::Stopped,
        TerminalSessionLiveness::Lost(reason) => TerminalLiveness::Lost(reason),
    }
}

impl TerminalControllerRuntime {
    /// What `launch` starts with.
    fn start_of(&self, launch: &TerminalRecord) -> Result<TerminalStart, String> {
        let start = self.state.daemon.lifecycle_reads().terminals(TerminalsOnly::LAUNCH)?.start(&launch.name, Some(&launch.home))?;
        start.ok_or_else(|| format!("terminal session {} is not held here", launch.name))
    }

    async fn brief_ready_for(&self, launch: &TerminalRecord) -> Result<bool, String> {
        if !launch.is_agent() {
            return Ok(true);
        }
        let Some(brief) = self.start_of(launch)?.brief else { return Ok(true) };
        let Some(digest) = &brief.artifact_digest else { return Ok(true) };
        let store = self.state.blob_store.as_ref().ok_or("brief blob store unavailable")?;
        Ok(store.get(&BlobDigest::parse(digest)?).await?.is_some())
    }

    /// Starts `launch` with `start`: the crew's id is its launch name (#3108).
    pub(super) async fn ensure_session(
        &self,
        launch: &TerminalRecord,
        start: &TerminalStart,
        tags: &[flotilla_terminal::TerminalSessionTag],
    ) -> Result<TerminalLaunched, String> {
        let name = launch.session_name();
        // #3792: a crew on an SSH host runs in its vessel's own agent:
        // its providers, files and commands all go through that agent.
        let ssh_host = self.state.ssh_host.get(&launch.environment);
        let vessel = self.vessel_for_launch(launch).await?;
        let registry = match &vessel {
            Some(access) => Arc::clone(&access.registry),
            None => self.registry_for_env(&launch.environment)?,
        };
        let pool = registry
            .terminal_pools
            .get(&launch.pool)
            .map(|(_, pool)| Arc::clone(pool))
            .ok_or_else(|| format!("terminal pool {} unavailable for environment {}", launch.pool, launch.environment))?;
        let launch_runner = || match &vessel {
            Some(access) => Ok(access.runner()),
            None => self.runner_for_env(&launch.environment),
        };

        let cwd = ExecutionEnvironmentPath::new(&launch.cwd);
        self.state.start_directory(&launch.environment, vessel.as_deref(), launch.vessel.as_deref(), cwd.as_path()).await?;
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
                    .prepare_scoped_with_permissions(
                        &launch.environment,
                        &credential_refs,
                        &credential_scopes,
                        &credential_permissions,
                        runner,
                    )
                    .await?
            }
            None if credential_refs.is_empty() => Vec::new(),
            None => return Err("host-local credential store unavailable".to_string()),
        };
        let git_identity = crew_git_identity_environment(&credential_env);
        // An SSH host crew's bound layer: what credential delivery and its
        // harness homes produced, with the wrapper directories a declared
        // `PATH` names. No other declared variable joins it.
        let mut bound_material = credential_env.clone();
        bound_material.extend(start.env.get("PATH").map(|path| ("PATH".to_string(), path.clone())));
        let mut declared_env = start.env.clone();
        declared_env.extend(credential_env);
        credential_env = declared_env.into_iter().collect();
        place_environment(&self.state, &launch.environment, vessel.as_deref(), &mut credential_env).await;
        let (command, mut env, crew) = match &launch.program {
            TerminalProgram::Tool { command } => (command.clone(), credential_env.clone(), None),
            TerminalProgram::Agent { .. } => {
                let brief = start.brief.as_ref().ok_or_else(|| format!("agent session {} has no brief", launch.name))?;
                let context = &self.crew_context(launch)?;
                let mut materialized_brief = brief.clone();
                materialized_brief.content = brief_body(&self.state, brief).await?;
                let requirement = requirement_of(launch)?;
                let declarations = self.state.daemon.discovery_runtime().account_declarations();
                let access = declarations.access(&requirement.adapter);
                let vcs = self.state.daemon.vcs_for_env_ref(&launch.environment, cwd.as_path()).await?;
                let account = AccountLaunch {
                    namespace: &context.namespace,
                    convoy: &context.convoy,
                    role: &launch.role,
                    env_ref: &launch.environment,
                    ssh_host: ssh_host.is_some(),
                };
                // #3964: a crew aboard a vessel gets its harness home, skills and account
                // material from the access layer, through its vessel agent, before its
                // harness starts. The daemon host's own sessions have no vessel: a
                // requester there starts only in the home its binding delivers (#3907).
                let delivered = if launch.environment == self.state.host_direct_environment_name {
                    // Its Claude Code is the login user's own install, which a crew never
                    // updates; a vessel's base layer sets this already.
                    credential_env.retain(|(key, _)| key != "DISABLE_AUTOUPDATER");
                    credential_env.push(("DISABLE_AUTOUPDATER".to_string(), "1".to_string()));
                    match access {
                        Some(access) => deliver_host_account(&self.state, &account, access, &*launch_runner()?).await?,
                        None => AccessDelivered::default(),
                    }
                } else {
                    let agent = self.vessel_agent(launch, vessel.as_deref()).await?;
                    let launch = AccessLaunch {
                        account,
                        vessel_ref: &context.vessel_ref,
                        adapter: &requirement.adapter,
                        access,
                        // #3909: a place whose discovery found no harness takes the pinned one.
                        carries_harness: vessel.is_none() && registry.agent_adapters.get(&requirement.adapter).is_some(),
                    };
                    deliver_access(&self.state, &launch, agent).await?
                };
                // #3909: a harness the access layer delivered is the one this launch runs.
                let adapter = match &delivered.harness {
                    Some(harness) => {
                        AgentAdapterRegistry::delivered(&requirement.adapter, &harness.executable, &delivered.environment, launch_runner()?)
                            .ok_or_else(|| format!("agent adapter {} has no built-in harness", requirement.adapter))?
                    }
                    None => self.session_adapter(launch, &requirement.adapter).await?,
                };
                let accessed = delivered.environment;
                credential_env.retain(|(key, _)| !accessed.iter().any(|(name, _)| name == key));
                // #3913: the access layer's home and token file are the crew's bound layer;
                // the prepared context sets them from there.
                bound_material.retain(|(key, _)| !accessed.iter().any(|(name, _)| name == key));
                bound_material.extend(accessed.iter().cloned());
                credential_env.extend(accessed);
                let holder = self.holder(launch)?;
                let shape = BriefShape::of_seat(
                    &vessel_reads::requirement(self.state.daemon.lifecycle_reads().as_ref(), &holder.name)?,
                    &launch.role,
                );
                let briefed = BriefedCrew {
                    session: name,
                    vessel: &holder,
                    seat: CardSeat { role: &launch.role, cwd: &launch.cwd, env_ref: &launch.environment },
                    credential_refs: &credential_refs,
                    shape,
                };
                let assigned = materialized_brief.content.clone();
                complete_brief(&self.state, &briefed, &credential_env, &mut materialized_brief.content).await;
                // Claude Code delivers hooks over HTTP: host-direct while flotillad listens on
                // loopback TCP, and in a vessel with an environment of its own where its agent
                // serves flotillad. SSH host vessels keep command hooks. The token binds the hooks to this terminal.
                if adapter.posts_claude_code_hooks() {
                    declare_claude_shell(&*launch_runner()?, &mut credential_env, name).await;
                    let hooks = if launch.environment == self.state.host_direct_environment_name {
                        self.host_direct_hooks(&context.namespace, name).await
                    } else if vessel.is_none() {
                        super::daemon_http::vessel_hooks(&self.state, &launch.environment, &context.namespace, name).await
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
                        let vcs = self.state.daemon.vcs_for_env_ref(&launch.environment, copy_root.as_path()).await?;
                        adapter.prepare_with_vcs(&copy_root, &materialized_brief, &credential_env, vcs.as_ref()).await?;
                    }
                }
                let reads = self.state.daemon.resource_reads();
                let cards = card_records(&reads);
                let fulfilment_grants = fulfilment_grants_for_terminal(&cards, self.state.daemon.lifecycle_reads().as_ref(), context).await;
                let named = (context.namespace.as_str(), context.convoy.as_str(), context.vessel_ref.as_str(), launch.role.as_str());
                crew_environment(&mut credential_env, &launch.name, git_identity, named);
                let work = (context.convoy.as_str(), work_of(&context.convoy, launched(&context.vessel_ref)));
                let version =
                    launched_version(&self.state, work, &launch.environment, &requirement.adapter, delivered.harness.as_ref()).await;
                let home = self.state.launched_home(&launch.environment, &credential_env, |environment| adapter.harness_home(environment));
                // Its AgentSession is named as the launch, as its earlier launches' were.
                let launching = Launching {
                    launch: &launch.name,
                    vessel: &context.vessel_ref,
                    role: &launch.role,
                    environment: &launch.environment,
                    harness: &requirement.adapter,
                    shape: TUI_SHAPE,
                    version: version.as_deref(),
                    home: home.as_deref(),
                    brief: &assigned,
                    notice: restart_notice(&materialized_brief.path, added(&assigned, &materialized_brief.content)),
                };
                let rebuilt = rebuild_home(&self.state, &launching, self.vessel_agent(launch, vessel.as_deref()).await?).await;
                let plan = adapter.launch(&AgentLaunchRequest {
                    role: launch.role.clone(),
                    model: requirement.model.clone(),
                    brief: materialized_brief,
                    shape,
                    environment: credential_env.clone(),
                    fulfilment_grants,
                    project: rebuilt.project(),
                    resume: rebuilt.resume,
                })?;
                let crew = AgentLaunch { adapter: requirement.adapter, model: requirement.model, stance: plan.stance, home: None, version };
                let mut env = plan.env;
                env.push(("FLOTILLA_TERMINAL_SESSION".to_string(), name.to_string()));
                (flotilla_agent::process::monitored_command(&plan.command, &launch.name), env, Some((crew, adapter)))
            }
        };
        let is_agent_session = launch.is_agent();
        if let (Some(profile), Some(access)) = (ssh_host, &vessel) {
            // Rendered last, so nothing after it adds to PATH or sets a base
            // variable. Every SSH host launch reaches here with its vessel:
            // without one it returned above.
            let bound = BoundLayer::delivered(&bound_material, &vessel_base(&profile, &access.paths)?)?;
            compose_session_environment(&mut env, &access.paths, &profile, bound)?;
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
            home: self.state.launched_home(&launch.environment, &env, |environment| adapter.harness_home(environment)),
            ..crew
        });
        if let Some(crew) = &crew {
            if matches!(crew.adapter.as_str(), "codex" | "claude-code") {
                pool_tags.push(flotilla_terminal::TerminalSessionTag::new("recognizer", &crew.adapter));
            }
        }
        // #4173: flotilla's own launches run with exactly their declared
        // environment; no login shell rebuilds it from a profile.
        let launched = TerminalLaunched {
            session_id: session_id.clone(),
            facts: TerminalLaunchFacts { endpoint: None, agent: crew, build_jobs: None },
        };
        let ask = SessionAsk { launched, recovered_from_lost };
        self.state.session_asks.note(&launch.name, &launch.environment, ask.clone());
        pool.ensure_declared_session(&session_id, &command, &cwd, &env, &pool_tags, initial_size).await?;
        Ok(self.started(launch, &*pool, ask).await)
    }

    /// The session an earlier try of `launch` asked for and heard no more of, where it was started:
    /// it runs, or its agent left its exit's receipt.
    async fn started_unheard(&self, launch: &TerminalRecord) -> Result<Option<TerminalLaunched>, String> {
        let Some(ask) = self.state.session_asks.of(&launch.name) else { return Ok(None) };
        let pool = self.pool_for_launch(launch).await?;
        let listed = pool.list_sessions().await?.iter().any(|session| session.session_name == ask.launched.session_id);
        if !listed && !(launch.is_agent() && self.agent_exit_code(launch).await?.is_some()) {
            self.state.session_asks.forget(&launch.name);
            return Ok(None);
        }
        info!(session = %ask.launched.session_id, "the session's start was not answered; its launch goes on with it");
        Ok(Some(self.started(launch, &*pool, ask).await))
    }

    /// Completes `launch`, whose session `ask` names was started.
    async fn started(&self, launch: &TerminalRecord, pool: &dyn TerminalPool, ask: SessionAsk) -> TerminalLaunched {
        let SessionAsk { mut launched, recovered_from_lost } = ask;
        self.state.session_asks.forget(&launch.name);
        let (name, session_id) = (launch.session_name(), &launched.session_id);
        if recovered_from_lost {
            if let Err(error) = pool.retain_recovered_recording(name).await {
                tracing::warn!(%error, session = name, "retain old cleat recording after recovery failed");
            }
        }
        // The daemon a direct attach connects to, by its name; a pool without one has none.
        launched.facts.endpoint = match pool.cleat_endpoint(session_id).await {
            Ok(endpoint) => endpoint.map(|endpoint| (endpoint.runtime_root, endpoint.daemon)),
            Err(error) => {
                warn!(session = %session_id, %error, "cleat endpoint discovery failed at launch");
                None
            }
        };
        launched
    }

    pub(super) async fn session_liveness(
        &self,
        session_id: &str,
        launch: &TerminalRecord,
        pools: &PoolListings,
    ) -> Result<TerminalLiveness, String> {
        let pool = match self.pool_for_launch(launch).await {
            Ok(pool) => pool,
            Err(message) => return Ok(TerminalLiveness::Unavailable(message)),
        };
        Ok(match pools.of(&pool).await {
            Ok(listing) => terminal_liveness(launch.is_agent(), listing.liveness(session_id)),
            Err(message) => TerminalLiveness::Unavailable(message),
        })
    }

    async fn agent_exit_code(&self, launch: &TerminalRecord) -> Result<Option<i32>, String> {
        let runner = self.runner_for_launch(launch).await?;
        // Receipts are read in batches per runner: an SSH host's
        // vessels each read through their own agent.
        let vessel = self.state.ssh_host.contains_key(&launch.environment).then_some(launch.vessel.as_deref()).flatten();
        let batch = match vessel {
            Some(vessel) => format!("{}/{vessel}", launch.environment),
            None => launch.environment.clone(),
        };
        self.state
            .exit_receipts
            .observe(&batch, &*runner, Path::new(&launch.cwd).join(flotilla_agent::process::exit_receipt(&launch.name)), || async {
                // The batch is every running agent launch in the environment, here.
                let terminals = self.state.daemon.lifecycle_reads();
                let terminals = terminals.terminals(TerminalsOnly::EXIT_RECEIPTS)?;
                Ok(terminals
                    .of_environment(&launch.environment, terminals.home())?
                    .into_iter()
                    .filter(|record| record.is_running() && record.is_agent())
                    .filter(|record| vessel.is_none_or(|vessel| record.vessel.as_deref() == Some(vessel)))
                    .map(|record| Path::new(&record.cwd).join(flotilla_agent::process::exit_receipt(&record.name)))
                    .collect())
            })
            .await
    }

    pub(super) async fn remove_exit_receipt(&self, launch: &TerminalRecord) -> Result<(), String> {
        let runner = self.runner_for_launch(launch).await?;
        flotilla_agent::process::remove_exit_receipt(&*runner, Path::new(&launch.cwd), &launch.name).await
    }

    async fn daemon_reach(&self, launch: &TerminalRecord) -> Result<Option<String>, String> {
        if !self.state.ssh_host.contains_key(&launch.environment) {
            return Ok(None);
        }
        // Also reconnects, or bootstraps, the vessel's agent for sessions
        // that outlived a controller restart. An agent that cannot be reached
        // is a reason, not a log line.
        match self.vessel_for_launch(launch).await {
            Ok(_) => Ok(None),
            Err(error) => Ok(Some(format!("vessel agent unavailable: {error}"))),
        }
    }

    pub(super) async fn observe_attention(
        &self,
        session_id: &str,
        launch: &TerminalRecord,
        pools: &PoolListings,
    ) -> Result<Option<ScreenReading>, String> {
        let pool = self.pool_for_launch(launch).await?;
        if launch.is_agent() {
            let harness = match launch.agent() {
                Some(agent) => agent.adapter.clone(),
                None => requirement_of(launch)?.adapter,
            };
            if matches!(harness.as_str(), "codex" | "claude-code") {
                pool.ensure_recognizer(session_id, &harness)
                    .await
                    .map_err(|error| format!("cannot attach {harness} recognizer to {session_id}: {error}"))?;
            }
        }
        let adapter = self.adapter_for_launch(launch).await?;
        let now = flotilla_resources::clock::now();
        let listing = pools.of(&pool).await?;
        let Some(session) = listing.session(session_id) else { return Ok(None) };
        if session.draft_set_aside {
            self.state.composer_drafts.restore_set_aside(&*pool, session_id).await;
        }
        let (observation, agent) = read_terminal_screen(&*pool, adapter.as_deref(), session, now).await;
        if let (Some(record), Some(activity)) = (launch.agent_session.as_deref(), agent.and_then(screen_activity)) {
            self.observe_agent_screen(launch, record, activity, now).await;
        }
        Ok(Some(observation))
    }

    /// Why the agent of `launch`, which exited with `exit_code`, is not launched again: its harness
    /// says it cannot work, or it exited at every launch (see [`super::agent_exit`]).
    async fn agent_exit_failure(&self, launch: &TerminalRecord, session_id: &str, exit_code: i32) -> Result<Option<String>, String> {
        let gives_up = self.exited_at_every_launch(launch)?;
        if exit_code == 0 && !gives_up {
            return Ok(None);
        }
        if !launch.is_agent() {
            return Ok(None);
        }
        let requirement = requirement_of(launch)?;
        let adapter = self.session_adapter(launch, &requirement.adapter).await?;
        let screen = match self.pool_for_launch(launch).await {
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
            Some(store) => store.ledger_delivery_environment(&launch.environment).await?,
            None => Default::default(),
        };
        let output = last_output(&screen, usize::from(CREW_SESSION_SIZE.columns), delivered.values().map(String::as_str));
        Ok(Some(gave_up(&requirement.adapter, &format!("exited with code {exit_code}"), output)))
    }

    /// Makes the AgentSession of an agent's `launch` before its harness starts, as a feeder's is
    /// made with its request: a harness that exits before message delivery sees its launch running
    /// has one too, so [`Self::exited_at_every_launch`] can tell it did nothing.
    async fn make_agent_session(&self, launch: &TerminalRecord) -> Result<(), String> {
        let (Some(name), Some(vessel)) = (launch.agent_session.clone(), launch.vessel.clone()) else { return Ok(()) };
        let sessions = Arc::clone(self.state.daemon.message_primitives().sessions());
        let (reads, role) = (self.state.daemon.lifecycle_reads(), launch.role.clone());
        let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
        // A SQLite write: off the async workers.
        let make = move || sessions.ensure_crew(&name, reads.as_ref(), Some(&vessel), &role, now);
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(make)).await.map_err(|error| error.to_string())?
    }

    /// Whether `launch`, which exited, and the launches of its session before it each exited before
    /// their harness did anything: before any activity was read of it.
    fn exited_at_every_launch(&self, launch: &TerminalRecord) -> Result<bool, String> {
        let Some(vessel) = &launch.vessel else { return Ok(false) };
        let reads = self.state.daemon.lifecycle_reads();
        let sessions = reads.agent_sessions()?;
        let launches = reads
            .terminals(TerminalsOnly::LAUNCH)?
            .of_vessel(vessel)?
            .into_iter()
            .filter(|record| record.home == launch.home && record.session_name() == launch.session_name())
            .filter(|record| record.launch_number() <= launch.launch_number())
            .map(|record| (record.launch_number(), record))
            .collect();
        exited_at_every_launch(launches, |record| {
            let session = record.crew_id().map(|crew| sessions.read(crew, None)).transpose()?.flatten();
            let exited = record.name == launch.name || record.exited();
            Ok(session.map(|session| exited && session.reading.activity.is_none()))
        })
    }

    pub(super) async fn observe_failure(
        &self,
        session_id: &str,
        launch: &TerminalRecord,
        pools: &PoolListings,
    ) -> Result<Option<String>, String> {
        if !launch.is_agent() {
            return Ok(None);
        }
        let requirement = requirement_of(launch)?;
        let adapter = self.session_adapter(launch, &requirement.adapter).await?;
        if !adapter.reads_screens() {
            return Ok(None);
        }
        let pool = self.pool_for_launch(launch).await?;
        let listing = pools.of(&pool).await?;
        let stable = listing.session(session_id).and_then(|session| session.screen_activity) == Some(ScreenActivity::Stable);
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
            requirement.adapter, launch.environment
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

    pub(super) async fn kill_session(&self, session_id: &str, launch: &TerminalRecord) -> Result<(), String> {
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
        let pool = self.pool_for_launch(launch).await?;
        if pool.tracks_session_liveness() {
            match pool.list_sessions().await {
                Ok(sessions) => {
                    let Some(session) = sessions.iter().find(|session| session.session_name == session_id) else {
                        return Ok(());
                    };
                    // Every convoy's end kills its still-running sessions: routine, not a warning.
                    if session.status == TerminalStatus::Running {
                        debug!(%session_id, vessel = launch.vessel.as_deref(), "teardown is ending a running terminal session");
                    }
                }
                Err(error) => warn!(%session_id, %error, "could not inspect terminal session before teardown; attempting kill"),
            }
        }
        pool.kill_session(session_id).await
    }

    pub(super) async fn cleanup_session_artifacts(&self, launch: &TerminalRecord, start: &TerminalStart) -> Result<(), String> {
        let Some(brief) = &start.brief else { return Ok(()) };
        let requirement = requirement_of(launch)?;
        let adapter = self.session_adapter(launch, &requirement.adapter).await?;

        let mut roots = BTreeSet::from([launch.cwd.clone()]);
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
            return Ok(self.state.current_local_registry());
        }
        self.state
            .daemon
            .resolve_environment_ref(env_ref)
            .and_then(|environment| self.state.daemon.environment_registry_for_environment(&environment.id))
            .ok_or_else(|| format!("provider registry unavailable for environment {env_ref}"))
    }

    /// Why a launch in environment `env_ref` waits, while that environment is not registered here
    /// (after a restart its registration returns only with its adoption) or its agent is silent.
    fn environment_missing(&self, env_ref: &str) -> Option<String> {
        if !self.state.ssh_host.contains_key(env_ref) && self.registry_for_env(env_ref).is_err() {
            return Some(format!("environment {env_ref} is not registered on this host yet"));
        }
        self.state.waits_for_agent(env_ref)
    }

    /// The Claude Code hook launch for a host-direct session, while flotillad listens on
    /// loopback TCP; `None` keeps command hooks.
    async fn host_direct_hooks(&self, namespace: &str, session_name: &str) -> Option<HookLaunch> {
        let endpoint = self.state.hook_endpoint.as_ref()?;
        endpoint.claude_code_launch(self.state.daemon.lifecycle_reads().as_ref(), namespace, session_name).await
    }

    /// #3792: the prepared vessel a session on an SSH host runs in, and
    /// `None` on every other environment. Both agent and tool crews name a vessel.
    pub(super) async fn vessel_for_launch(&self, launch: &TerminalRecord) -> Result<Option<Arc<VesselAccess>>, String> {
        let Some(profile) = self.state.ssh_host.get(&launch.environment) else { return Ok(None) };
        let vessel =
            launch.vessel.as_deref().ok_or_else(|| format!("SSH host {} requires a session vessel identity", launch.environment))?;
        self.state.vessel_access(&profile, vessel).await.map(Some)
    }

    /// The vessel agent a session's access layer runs through: the SSH host's
    /// vessel agent, or the provisioned environment's.
    async fn vessel_agent(&self, launch: &TerminalRecord, vessel: Option<&VesselAccess>) -> Result<Arc<dyn VesselAgent>, String> {
        self.state.vessel_agent(&launch.environment, vessel).await
    }

    pub(super) async fn runner_for_launch(&self, launch: &TerminalRecord) -> Result<Arc<dyn CommandRunner>, String> {
        match self.vessel_for_launch(launch).await? {
            Some(access) => Ok(access.runner()),
            None => self.runner_for_env(&launch.environment),
        }
    }

    pub(super) async fn registry_for_launch(&self, launch: &TerminalRecord) -> Result<Arc<ProviderRegistry>, String> {
        match self.vessel_for_launch(launch).await? {
            Some(access) => Ok(Arc::clone(&access.registry)),
            None => self.registry_for_env(&launch.environment),
        }
    }

    pub(super) async fn adapter_for_launch(&self, launch: &TerminalRecord) -> Result<Option<Arc<dyn AgentAdapter>>, String> {
        if !launch.is_agent() {
            return Ok(None);
        }
        let requirement = requirement_of(launch)?;
        self.session_adapter(launch, &requirement.adapter).await.map(Some)
    }

    /// The adapter a session's harness runs under: the place's discovered one, or, where the
    /// access layer delivers the pinned harness (#3909: an SSH host vessel, or a provisioned
    /// place whose discovery found none), the built-in adapter for it. Observation and
    /// cleanup never run its binary; launch uses the executable delivery returns.
    async fn session_adapter(&self, launch: &TerminalRecord, adapter: &str) -> Result<Arc<dyn AgentAdapter>, String> {
        let vessel = self.vessel_for_launch(launch).await?;
        place_adapter(&self.state, &launch.environment, vessel.as_deref(), adapter)
            .await?
            .ok_or_else(|| format!("agent adapter {adapter} unavailable for environment {}", launch.environment))
    }

    pub(super) async fn pool_for_launch(&self, launch: &TerminalRecord) -> Result<Arc<dyn TerminalPool>, String> {
        let registry = self.registry_for_launch(launch).await?;
        registry
            .terminal_pools
            .get(&launch.pool)
            .map(|(_, pool)| Arc::clone(pool))
            .ok_or_else(|| format!("terminal pool {} unavailable for environment {}", launch.pool, launch.environment))
    }
}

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
    /// The vessel launch `launch`'s crew is aboard.
    fn holder(&self, launch: &TerminalRecord) -> Result<VesselRecord, String> {
        let vessel = launch.vessel.as_deref().ok_or_else(|| format!("agent launch {} is held for no vessel", launch.name))?;
        let reads = self.state.daemon.lifecycle_reads();
        reads.vessels()?.find(vessel)?.ok_or_else(|| format!("no vessel launch {vessel} is held here"))
    }

    /// Whom `launch`'s crew works for: its vessel launch and that launch's convoy.
    fn crew_context(&self, launch: &TerminalRecord) -> Result<TerminalCrewContext, String> {
        let holder = self.holder(launch)?;
        Ok(TerminalCrewContext { namespace: self.state.namespace.clone(), convoy: holder.convoy, vessel_ref: holder.name })
    }

    /// The pool tags `launch` starts with: its convoy and vessel, and its vessel's credential
    /// grants from its convoy's frozen requirement.
    fn launch_tags(&self, launch: &TerminalRecord) -> Result<Vec<flotilla_terminal::TerminalSessionTag>, String> {
        use flotilla_terminal::TerminalSessionTag;
        let Some(vessel) = &launch.vessel else { return Ok(Vec::new()) };
        let reads = self.state.daemon.lifecycle_reads();
        let convoy = reads.vessels()?.find(vessel)?.map(|holder| TerminalSessionTag::new("convoy", &holder.convoy));
        let mut tags: Vec<_> = convoy.into_iter().chain([TerminalSessionTag::new("vessel", vessel)]).collect();
        let requirement = vessel_reads::requirement(reads.as_ref(), vessel)?;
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

type Listed = Result<Arc<SessionListing>, String>;

/// What each terminal pool answered when it was first asked for its sessions, a refusal included.
#[derive(Default)]
pub(super) struct PoolListings(tokio::sync::Mutex<Vec<(Arc<dyn TerminalPool>, Listed)>>);

impl PoolListings {
    async fn of(&self, pool: &Arc<dyn TerminalPool>) -> Listed {
        let mut listed = self.0.lock().await;
        if let Some((_, listing)) = listed.iter().find(|(held, _)| Arc::ptr_eq(held, pool)) {
            return listing.clone();
        }
        let listing = pool.listing().await.map(Arc::new);
        listed.push((Arc::clone(pool), listing.clone()));
        listing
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
    type Listings = PoolListings;

    async fn launch_waits_for(&self, launch: &TerminalRecord) -> Result<Option<String>, String> {
        let launch: &TerminalRecord = launch;
        if !self.brief_ready_for(launch).await? {
            return Ok(Some("its brief artifact is not in this host's blob store yet".into()));
        }
        if let Some(missing) = self.environment_missing(&launch.environment) {
            return Ok(Some(missing));
        }
        if launch.environment != self.state.host_direct_environment_name {
            return Ok(None);
        }
        // A tool runs no harness, and a missing harness is refused as it launches.
        let Ok(requirement) = requirement_of(launch) else { return Ok(None) };
        match self.state.host_adapter(&requirement.adapter)? {
            OnHost::Unknown(why) => Ok(Some(why)),
            OnHost::Found(_) | OnHost::Missing(_) => Ok(None),
        }
    }

    /// A session never starts in an environment whose backing is gone, and one that cannot start
    /// because it is gone does not fail: the environment is judged lost, which ends this launch
    /// with it, and its vessel's next launch replaces both. One whose environment stopped answering
    /// waits until its provider says which it is, and one cut off by a link that is back is tried
    /// again, taking up the session where the cut lost only its answer.
    async fn launch(&self, launch: &TerminalRecord) -> Result<TerminalLaunched, LaunchFailure> {
        let launch: &TerminalRecord = launch;
        if let Some(gone) = backing_gone_now(&self.state, &launch.environment).await {
            return Err(LaunchFailure::waits(gone));
        }
        self.make_agent_session(launch).await.map_err(LaunchFailure::failed)?;
        let vessel = self.vessel_for_launch(launch).await.ok().flatten();
        let before = connection(&self.state, &launch.environment, vessel.as_deref()).await;
        let started = async {
            if let Some(started) = self.started_unheard(launch).await? {
                return Ok(started);
            }
            let tags = self.launch_tags(launch)?;
            self.ensure_session(launch, &self.start_of(launch)?, &tags).await
        };
        let message = match started.await {
            Ok(launched) => return Ok(launched),
            Err(message) => message,
        };
        let failure = after_failure(&self.state, &launch.environment, vessel.as_deref(), before, LaunchFailure::refused(message)).await;
        let failure = match self.environment_missing(&launch.environment) {
            Some(missing) if failure.next != AfterFailure::Wait => LaunchFailure::waits(missing),
            _ => failure,
        };
        if failure.next == AfterFailure::GiveUp {
            self.state.session_asks.forget(&launch.name);
        }
        Err(failure)
    }

    /// A session that stopped or disappeared with its environment's backing is not judged: the
    /// environment is judged lost, which ends the session with it and relaunches its vessel.
    async fn liveness(&self, launch: &TerminalRecord, session_id: &str, pools: &PoolListings) -> Result<TerminalLiveness, String> {
        let launch: &TerminalRecord = launch;
        // A suspended vessel's sessions cannot be asked, and are kept for its resume.
        if self.suspended(&launch.environment).await {
            return Ok(TerminalLiveness::Unavailable(format!("environment {} is suspended", launch.environment)));
        }
        let liveness = self.session_liveness(session_id, launch, pools).await?;
        if matches!(liveness, TerminalLiveness::Stopped | TerminalLiveness::Lost(_)) {
            if let Some(gone) = backing_gone_now(&self.state, &launch.environment).await {
                return Ok(TerminalLiveness::Unavailable(gone));
            }
        }
        Ok(liveness)
    }

    async fn exit_code(&self, launch: &TerminalRecord) -> Result<Option<i32>, String> {
        self.agent_exit_code(launch).await
    }

    async fn exit_failure(&self, launch: &TerminalRecord, session_id: &str, code: i32) -> Result<Option<String>, String> {
        self.agent_exit_failure(launch, session_id, code).await
    }

    async fn screen_failure(&self, launch: &TerminalRecord, session_id: &str, pools: &PoolListings) -> Result<Option<String>, String> {
        self.observe_failure(session_id, launch, pools).await
    }

    async fn daemon_reach(&self, launch: &TerminalRecord) -> Result<Option<String>, String> {
        TerminalControllerRuntime::daemon_reach(self, launch).await
    }

    async fn read_screen(&self, launch: &TerminalRecord, session_id: &str, pools: &PoolListings) -> Result<Option<ScreenReading>, String> {
        self.observe_attention(session_id, launch, pools).await
    }

    async fn settle_turn(&self, session_id: &str) {
        // Bounded by the runtime: a typed turn that outlasts its settle bound is aborted at the kill.
        while self.teardown_pending(session_id).await {
            tokio::time::sleep(DELIVERY_CONFIRMATION_POLL).await;
        }
    }

    async fn kill(&self, launch: &TerminalRecord, session_id: &str) -> Result<(), String> {
        self.kill_session(session_id, launch).await
    }

    async fn remove_exit_receipt(&self, launch: &TerminalRecord) -> Result<(), String> {
        TerminalControllerRuntime::remove_exit_receipt(self, launch).await
    }

    async fn cleanup_artifacts(&self, launch: &TerminalRecord) -> Result<(), String> {
        self.cleanup_session_artifacts(launch, &self.start_of(launch)?).await
    }

    fn forget(&self, name: &str) {
        self.state.session_asks.forget(name);
        let terminal = AgentHookTerminalRef { namespace: self.state.namespace.clone(), session_name: launched(name).to_owned() };
        let agent = terminal_hook_id(None, Some(&terminal));
        let mut agents = self.state.daemon.agent_state_store().lock().unwrap_or_else(PoisonError::into_inner);
        if agents.get(&agent).is_none() {
            return;
        }
        agents.remove(&agent);
        if let Err(error) = agents.save() {
            warn!(session = name, %error, "an ended session's agent state could not be dropped from the file");
        }
    }

    async fn pool_sessions(&self, launch: &TerminalRecord) -> Result<Vec<String>, String> {
        let pool = self.pool_for_launch(launch).await?;
        Ok(pool.list_sessions().await?.into_iter().map(|session| session.session_name).collect())
    }
}
