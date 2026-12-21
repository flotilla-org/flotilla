//! Usage windows a running crew reports (#5045), recorded against its account. The account is
//! named by the managed credential the crew's role is bound to, never by a credential value or an
//! email: a reading from a session with no open binding for its harness names no account, so it
//! is not recorded.

use std::sync::Arc;

use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::UsageWindowReport;
use flotilla_resources::account_access::requester_parts;
use tracing::debug;

/// The credential AgentSession `session`'s role is bound to for `item`, the harness adapter that
/// declared the requirement (`claude-code`), if an open binding names one.
pub(crate) async fn bound_credential(
    daemon: &InProcessDaemon,
    namespace: &str,
    session: &str,
    item: &str,
) -> Result<Option<String>, String> {
    let sessions = Arc::clone(daemon.message_primitives().sessions());
    let name = session.to_owned();
    // A store read: off the async workers.
    let record = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || sessions.get(&name)))
        .await
        .map_err(|error| error.to_string())??;
    let Some(record) = record else { return Ok(None) };
    let spec = record.spec();
    let (Some(convoy), Some(role)) = (spec.convoy.as_ref(), spec.role.as_ref()) else { return Ok(None) };
    let bindings = daemon.account_records().convoy_bindings(namespace, convoy.name.as_ref(), true).await?;
    Ok(bindings
        .into_iter()
        .filter(|binding| binding.spec.state.value.is_open() && binding.spec.item == item)
        .find(|binding| requester_parts(&binding.spec.requester).is_some_and(|(_, bound)| bound == role.as_ref()))
        .map(|binding| binding.spec.credential.0.to_string()))
}

/// The AgentSession terminal session `session_name`'s current launch at this home is the terminal
/// of, if it is an agent's.
pub(crate) async fn terminal_agent_session(daemon: &InProcessDaemon, session_name: &str) -> Result<Option<String>, String> {
    let (reads, session) = (daemon.lifecycle_reads(), session_name.to_owned());
    let launch = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        let terminals = reads.terminals()?;
        terminals.get(&session, Some(terminals.home()))
    }))
    .await
    .map_err(|error| error.to_string())??;
    Ok(launch.and_then(|launch| launch.crew_id().map(str::to_owned)))
}

/// Records what AgentSession `session`, running `item`, reported, against the credential its
/// role is bound to; drops it when no binding names one.
pub(crate) async fn record_session_usage(
    daemon: &InProcessDaemon,
    namespace: &str,
    session: &str,
    item: &str,
    usage: &[UsageWindowReport],
) -> Result<(), String> {
    if usage.is_empty() {
        return Ok(());
    }
    match bound_credential(daemon, namespace, session, item).await? {
        Some(credential) => daemon.account_usage().record(&credential, usage, flotilla_resources::clock::now()),
        None => debug!(%session, %item, "usage reported by a session with no bound credential; not recorded"),
    }
    Ok(())
}

/// [`record_session_usage`] for the crew in terminal session `session_name`.
pub(crate) async fn record_terminal_usage(
    daemon: &InProcessDaemon,
    namespace: &str,
    session_name: &str,
    item: &str,
    usage: &[UsageWindowReport],
) -> Result<(), String> {
    if usage.is_empty() {
        return Ok(());
    }
    let Some(session) = terminal_agent_session(daemon, session_name).await? else { return Ok(()) };
    record_session_usage(daemon, namespace, &session, item, usage).await
}
