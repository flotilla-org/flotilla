//! What this daemon asked a vessel to start for a crew's launch and has no answer to yet. A vessel's
//! link that breaks during the ask loses only the answer: the launch's next try looks for what the
//! ask named before it asks again, so its crew is started once (#5956). It is this daemon's memory
//! alone: one that restarts meanwhile starts the launch anew.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use flotilla_provisioning::engine::terminal_actuator::{AfterFailure, LaunchFailure, TerminalLaunched};
use flotilla_resources::{attentions::Attention, terminal_records::AgentLaunch};

use super::{environments::gone_or_silent, ssh_host_vessels::VesselAccess, state::ControllerRuntimeState};

/// The asks of one kind, by launch.
pub(super) struct LaunchAsks<T>(Mutex<HashMap<String, (String, T)>>);

impl<T> Default for LaunchAsks<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Clone> LaunchAsks<T> {
    fn asks(&self) -> std::sync::MutexGuard<'_, HashMap<String, (String, T)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes what `launch` is about to ask of `environment`.
    pub(super) fn note(&self, launch: &str, environment: &str, ask: T) {
        self.asks().insert(launch.to_owned(), (environment.to_owned(), ask));
    }

    pub(super) fn of(&self, launch: &str) -> Option<T> {
        self.asks().get(launch).map(|(_, ask)| ask.clone())
    }

    /// Whether a launch in `environment` other than `launch` has an ask that is `alike`.
    pub(super) fn another(&self, launch: &str, environment: &str, alike: impl Fn(&T) -> bool) -> bool {
        self.asks().iter().any(|(name, (place, ask))| name != launch && place == environment && alike(ask))
    }

    /// `launch` was answered, or ended.
    pub(super) fn forget(&self, launch: &str) {
        self.asks().remove(launch);
    }

    /// `environment` is gone, with all it was asked to start.
    pub(super) fn forget_environment(&self, environment: &str) {
        self.asks().retain(|_, (place, _)| place != environment);
    }
}

/// A terminal session asked of its pool.
#[derive(Clone)]
pub(super) struct SessionAsk {
    pub launched: TerminalLaunched,
    /// Whether it replaces a session its pool lost, whose recording is then kept.
    pub recovered_from_lost: bool,
    /// What a person is told once it starts: that its conversation is a new one.
    pub anew: Option<Attention>,
}

/// A feeder asked of its vessel's Fearnought server.
#[derive(Clone)]
pub(super) struct FeederAsk {
    /// The last feeder its server had started before.
    pub after: u64,
    pub argv: Vec<String>,
    /// The thread planned for it, where its harness lets one be.
    pub thread: Option<String>,
    pub resumed: bool,
    pub prompt: String,
    pub agent: AgentLaunch,
    /// What a person is told once it starts: that its conversation is a new one.
    pub anew: Option<Attention>,
}

/// The connection to the agent of `environment`, or of `vessel` there, which a launch goes through:
/// see [`flotilla_environment::environment::VesselAgent::connection`].
pub(super) async fn connection(state: &ControllerRuntimeState, environment: &str, vessel: Option<&VesselAccess>) -> Option<u64> {
    Some(state.vessel_agent(environment, vessel).await.ok()?.connection())
}

/// What follows `failure` of a launch in `environment` that began on connection `before`. One
/// whose environment is gone, or whose agent is silent, waits for it. One during which the
/// connection was made anew was cut off, whatever it says, and is tried again: a cause that is not
/// the link's then shows itself. Any other stands.
pub(super) async fn after_failure(
    state: &Arc<ControllerRuntimeState>,
    environment: &str,
    vessel: Option<&VesselAccess>,
    before: Option<u64>,
    failure: LaunchFailure,
) -> LaunchFailure {
    if failure.next != AfterFailure::GiveUp {
        return failure;
    }
    // This asks the agent, which connects again where the link broke.
    if let Some(gone) = gone_or_silent(state, environment).await {
        return LaunchFailure::waits(gone);
    }
    if let Some(vessel) = vessel {
        // One that does not answer keeps its connection's number.
        let _ = vessel.handle.agent().ready().await;
    }
    match (before, connection(state, environment, vessel).await) {
        (Some(before), Some(now)) if before != now => LaunchFailure::failed(failure.message),
        _ => failure,
    }
}
