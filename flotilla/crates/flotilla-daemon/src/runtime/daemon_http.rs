//! flotillad's HTTP inside a vessel with an environment of its own, whichever provider made it: the
//! route Claude Code's hooks post over. The vessel's agent serves it, at an origin it answers.

use flotilla_environment::environment::VesselAgent;
use flotilla_protocol::EnvironmentId;
use tracing::warn;

use super::state::ControllerRuntimeState;

/// Serve flotillad inside `id`'s vessel through its agent, for clients that cannot dial the
/// vessel's own daemon socket, and answer the origin they reach it at; `None` where the vessel has
/// no network of its own. The host end is the vessel's own forwarded environment socket. Every step
/// is idempotent.
pub(super) async fn serve_daemon_http(
    state: &ControllerRuntimeState,
    id: &EnvironmentId,
    agent: &dyn VesselAgent,
) -> Result<Option<String>, String> {
    let sockets =
        state.environment_sockets.as_ref().ok_or("EnvironmentSocketUnavailable: a daemon forward requires a crew socket server")?;
    let host = sockets.prepare_agent_forward(id.clone()).await?;
    agent.serve_controller_http(host.as_path()).await.map_err(|error| format!("forward flotillad into {id}: {error}"))
}

/// The Claude Code hook launch for a session in a vessel with an environment of its own, posting to
/// flotillad where the vessel's agent serves it; `None` keeps command hooks.
pub(super) async fn vessel_hooks(
    state: &ControllerRuntimeState,
    env_ref: &str,
    namespace: &str,
    session_name: &str,
) -> Option<crate::server::HookLaunch> {
    let endpoint = state.hook_endpoint.as_ref()?;
    let sessions = state.daemon.resource_reads().keyed::<flotilla_resources::TerminalSession>();
    match state.environment(env_ref).await {
        Ok(Some(environment)) if environment.spec.docker.is_some() || environment.spec.cloud_sandbox.is_some() => {}
        Ok(_) => return None,
        Err(error) => {
            warn!(environment = %env_ref, %error, "cannot read the vessel's environment; Claude Code keeps command hooks");
            return None;
        }
    }
    let served = match state.vessel_agent(env_ref, None).await {
        Ok(agent) => serve_daemon_http(state, &EnvironmentId::new(env_ref), agent.as_ref()).await,
        Err(error) => Err(error),
    };
    match served {
        Ok(origin) => endpoint.vessel_claude_code_launch(&origin?, &*sessions, namespace, session_name).await,
        Err(error) => {
            warn!(environment = %env_ref, session = %session_name, %error, "no daemon forward in the vessel; Claude Code keeps command hooks");
            None
        }
    }
}
