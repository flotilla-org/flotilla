//! Crew attention reported by harness hooks, held in memory as what this home observes of the
//! crew's terminal launch, and its activity on the crew's AgentSession. Shared by the agent-hook
//! socket request and by in-process harnesses (the dummy fleet's crews) that report the same
//! events.

use std::sync::Arc;

use flotilla_resources::{
    lifecycle_reads::LifecycleReads, terminal_records::TerminalRecords, TerminalAttention, TerminalAttentionSource, TerminalAttentionState,
};

/// The caller harness hooks' reads count for.
pub(crate) const AGENT_HOOKS: &str = "agent hooks";

/// Records a hook's attention on session `session_name`'s newest launch here, when it adds to
/// what is held. A native Codex hook also records that the harness reports native hooks. A tool
/// call is progress the daemon keeps in memory, not attention (#3108).
pub(crate) fn observe_hook_attention(
    terminals: &dyn TerminalRecords,
    session_name: &str,
    state: TerminalAttentionState,
    native_codex: bool,
) -> Result<(), String> {
    let launch = terminals
        .get(session_name, Some(terminals.home()))?
        .ok_or_else(|| format!("terminal session {session_name} has no launch here"))?;
    let adapter = launch.agent().map(|agent| agent.adapter.clone());
    let attention = TerminalAttention { state, as_of: flotilla_resources::clock::now(), source: TerminalAttentionSource::Hook };
    terminals.observations().update(&launch.name, |observation| {
        observation.codex_native_hooks |= native_codex;
        observation.observe_attention(attention, adapter.as_deref());
    });
    Ok(())
}

/// Terminal session `session_name`'s current launch at this home, if it has one.
pub(crate) async fn current_launch(
    reads: Arc<dyn LifecycleReads>,
    session_name: &str,
) -> Result<Option<flotilla_resources::terminal_records::TerminalRecord>, String> {
    let session = session_name.to_owned();
    // A store read: off the async workers.
    tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        let terminals = reads.terminals()?;
        terminals.get(&session, Some(terminals.home()))
    }))
    .await
    .map_err(|error| error.to_string())?
}

/// Record what a hook reports of the crew's AgentSession, the one session `session_name`'s newest
/// launch here declares: its activity, with the harness's stop notice when it carried one, and the
/// harness and thread the harness names. Each is
/// written only when it changes: duplicate hooks stay off the store's writer. The machine's gate
/// remains authoritative across races.
pub(crate) async fn record_agent_session(
    reads: Arc<dyn LifecycleReads>,
    primitives: &flotilla_engine_messages::MessagePrimitives,
    session_name: &str,
    activity: Option<(flotilla_state_machines::machines::agent_session::Activity, &str)>,
    stop: Option<flotilla_state_machines::machines::agent_session::ObservedStop>,
    identity: Option<(&str, &str)>,
) -> Result<(), String> {
    // A hook token can outlive its launch, so the launch is read rather than assumed: an
    // observation never creates an orphan record for a session with no launch here.
    let launch = current_launch(Arc::clone(&reads), session_name)
        .await?
        .ok_or_else(|| format!("terminal session {session_name} has no launch here"))?;
    let name = launch.crew_id().ok_or_else(|| format!("terminal launch {} is no agent's", launch.name))?.to_owned();
    let sessions = Arc::clone(primitives.sessions());
    let mut observe = None;
    if let Some((activity, cause)) = activity {
        // A stop notice can arrive with the activity already held (a screen read saw the agent
        // idle first): the machine's gate judges whether it is new.
        if stop.is_some() || sessions.needs_observation(&name, activity)? {
            observe = Some((activity, cause.to_owned(), stop));
        }
    }
    let mut identify = None;
    if let Some((harness, thread)) = identity {
        if sessions.needs_identity(&name, harness, thread)? {
            identify = Some((harness.to_owned(), thread.to_owned()));
        }
    }
    if observe.is_none() && identify.is_none() {
        return Ok(());
    }
    let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
    tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        sessions.ensure_crew(&name, reads.as_ref(), launch.vessel.as_deref(), &launch.role, now)?;
        if let Some((harness, thread)) = identify {
            sessions.identify(&name, &harness, &thread, now)?;
        }
        if let Some((activity, cause, stop)) = observe {
            sessions.observe_stop(&name, activity, cause, stop, now)?;
        }
        Ok::<_, String>(())
    }))
    .await
    .map_err(|error| error.to_string())??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use flotilla_provisioning_testkit::TerminalsFixture;
    use flotilla_resources::{
        terminal_records::{TerminalObservation, TerminalRecords as _},
        TerminalAttention, TerminalAttentionSource, TerminalAttentionState,
    };

    use super::observe_hook_attention;

    /// A running crew session whose observed hook attention is newer than any incoming hook.
    fn session_with_newer_attention(terminals: &TerminalsFixture) -> (String, Option<TerminalObservation>) {
        let launch = terminals.request(&TerminalsFixture::agent("crew-vessel", "coder", "env"));
        terminals.ready(&launch, "crew-session", &Default::default());
        terminals.terminals.observations().update(&launch, |observation| {
            observation.attention = Some(TerminalAttention {
                state: TerminalAttentionState::Working,
                as_of: flotilla_resources::clock::now() + Duration::hours(1),
                source: TerminalAttentionSource::Hook,
            });
        });
        let before = terminals.terminals.observations().get(&launch);
        (launch, before)
    }

    // Behaviour (kept from the socket handler it was extracted from): a plain
    // hook state change the session would not record changes nothing it observes.
    #[tokio::test(start_paused = true)]
    async fn a_rejected_state_change_leaves_the_session_untouched() {
        let terminals = TerminalsFixture::default();
        let (launch, before) = session_with_newer_attention(&terminals);
        let session = terminals.record(&launch).session_name().to_owned();
        observe_hook_attention(terminals.terminals.as_ref(), &session, TerminalAttentionState::Idle, false).expect("observe");
        assert_eq!(terminals.terminals.observations().get(&launch), before);
    }
}
