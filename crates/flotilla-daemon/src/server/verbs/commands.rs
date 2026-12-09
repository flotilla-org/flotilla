//! A verb's command, run as the CLI's runs: routed to its record's home, authorized for a crew
//! as the command route authorizes one, and answered with the value it came to.
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_crew::verbs::ConvoyCommands;
use flotilla_protocol::{Command, CommandAction, CommandCaller, CommandValue, DaemonEvent, Request};

use crate::server::{environment_supervision, remote_commands::RemoteCommandRouter};

/// Convoy commands through this daemon's command routing.
pub(crate) struct RoutedCommands {
    pub router: RemoteCommandRouter,
    pub daemon: Arc<InProcessDaemon>,
}

#[async_trait]
impl ConvoyCommands for RoutedCommands {
    async fn run(&self, caller: &CommandCaller, action: CommandAction) -> Result<CommandValue, String> {
        let command = Command { node_id: None, provisioning_target: None, context_repo: None, action };
        let command = match &caller.crew {
            // A crew may act only within its supervision, as on the command route.
            Some(crew) => {
                let mut request = Request::Execute { command, request_key: None, trace_context: flotilla_tracing::inject() };
                if let Err(message) = environment_supervision::authorize(&self.daemon, &mut request, crew).await {
                    return Ok(CommandValue::Error { message });
                }
                let Request::Execute { command, .. } = request else { unreachable!("authorization keeps the request an Execute") };
                command
            }
            None => command,
        };
        // Captured before dispatch: the command may finish before its id is known.
        let completion = self.daemon.capture_completion();
        let id = self.router.dispatch_execute_for_caller(command, Some(caller.clone())).await?;
        match completion.finished(id).await {
            Some(DaemonEvent::CommandFinished { result, .. }) => Ok(result),
            _ => Err("the daemon stopped before the command finished".into()),
        }
    }
}
