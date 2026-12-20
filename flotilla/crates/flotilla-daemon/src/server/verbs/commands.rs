//! A verb's command, and the way to a subject's home. The verb route runs a verb at the home
//! holding its subject, so a verb's command runs here, authorized for a crew as the command route
//! authorizes one, and answers with the value it came to. A verb about a subject homed elsewhere
//! is called at that home through its front door, as a command is.
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_core::{in_process::InProcessDaemon, owner_calls::Called};
use flotilla_crew::verbs::ConvoyCommands;
use flotilla_protocol::{
    call::CommandCall,
    verbs::{Invocation, Invoked},
    Command, CommandAction, CommandCaller, CommandValue, Request,
};

use super::invoke::{Homes, NotRun};
use crate::server::{environment_supervision, remote_commands::RemoteCommandRouter};

/// Convoy commands run here, where the verb route runs the verb: a command whose record is
/// homed elsewhere is refused naming that home, not passed on.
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
        self.router.run_here(command, caller.clone()).await
    }
}

/// Other homes, called through their front doors as a command's home is, on behalf of the caller.
pub(crate) struct HomeCalls {
    pub daemon: Arc<InProcessDaemon>,
}

#[async_trait]
impl Homes for HomeCalls {
    async fn invoke(
        &self,
        home: &str,
        caller: &CommandCaller,
        namespace: &str,
        verb: &str,
        request: Invocation,
    ) -> Result<Invoked, NotRun> {
        let calls = self.daemon.owner_calls().map_err(NotRun::Unreached)?;
        let action = CommandAction::InvokeVerb { namespace: namespace.to_owned(), verb: verb.to_owned(), invocation: request };
        // The home does not hold the crew's session: its starter is read here (#4959).
        let on_behalf_of = self.daemon.on_behalf_of(caller).await;
        let call = CommandCall { command: Command::builder().action(action).build(), on_behalf_of: Some(on_behalf_of) };
        match calls.call(home, call, &mut |_| {}).await {
            Called::Answered(value) => match *value {
                CommandValue::VerbInvoked { invoked } => Ok(invoked),
                CommandValue::Error { message } => Err(NotRun::Refused(message)),
                value => Err(NotRun::Refused(format!("the home answered with no outcome: {value:?}"))),
            },
            Called::Refused(reason) => Err(NotRun::Refused(reason)),
            Called::Unreachable(reason) | Called::Incompatible(reason) | Called::Lost(reason) => Err(NotRun::Unreached(reason)),
        }
    }

    async fn name(&self, home: &str) -> String {
        self.daemon.home_named(home).await
    }
}

/// No other home: a router over bare stores reaches none.
pub(crate) struct NoHomes;

#[async_trait]
impl Homes for NoHomes {
    async fn invoke(&self, home: &str, _: &CommandCaller, _: &str, _: &str, _: Invocation) -> Result<Invoked, NotRun> {
        Err(NotRun::Unreached(format!("no way to home {home} is installed")))
    }

    async fn name(&self, home: &str) -> String {
        home.to_owned()
    }
}
