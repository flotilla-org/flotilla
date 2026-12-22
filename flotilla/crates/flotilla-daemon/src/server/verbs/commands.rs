//! A verb's command, and the way to a subject's home. The verb route runs a verb at the home
//! holding its subject, so a verb's command runs here as the caller, whom the route checked
//! against the subject (#4967), and answers with the value it came to. A verb about a subject homed elsewhere
//! is called at that home through its front door, as a command is.
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_core::{in_process::InProcessDaemon, owner_calls::Called};
use flotilla_crew::verbs::{ConvoyCommands, MessageCall};
use flotilla_protocol::{
    call::CommandCall,
    verbs::{Invocation, Invoked},
    Command, CommandAction, CommandCaller, CommandValue, Message, Request, Response, ResponseResult,
};

use super::invoke::{Homes, NotRun};
use crate::server::{remote_commands::RemoteCommandRouter, request_dispatch::RequestDispatcher};

/// Convoy commands run here, where the verb route runs the verb: a command whose record is
/// homed elsewhere is refused naming that home, not passed on. A convoy start, whose project is
/// held everywhere, runs at the project's home, and a capabilities query at its session's home.
pub(crate) struct RoutedCommands {
    pub router: RemoteCommandRouter,
    pub daemon: Arc<InProcessDaemon>,
}

#[async_trait]
impl ConvoyCommands for RoutedCommands {
    async fn run(&self, caller: &CommandCaller, action: CommandAction) -> Result<CommandValue, String> {
        let command = Command { node_id: None, provisioning_target: None, context_repo: None, action };
        if matches!(command.action, CommandAction::ConvoyStart { .. }) {
            // A start's subject is its project, a definition every host holds, so the route runs
            // it where it was called; its convoy is admitted at the project's home, which need
            // not be this host (#5078). It is called there as the command route calls it, with
            // the caller's starter stamped here, where the caller's session is read.
            let command = self.daemon.with_starter(command, Some(caller)).await;
            return self.router.run_at_home(command, caller.clone()).await;
        }
        if matches!(command.action, CommandAction::QueryCrewCapabilities { .. }) {
            // A capability card is its session's delivery, read where the session runs, which
            // need not be the convoy's home where the route runs the verb (#5116). The home asks
            // the session's home for it on the caller's behalf, as the command route does.
            return self.router.run_at_home(command, caller.clone()).await;
        }
        self.router.run_here(command, caller.clone()).await
    }

    /// An artifact's put or listing, served as the request route serves a client's: a crew's
    /// file is read where the crew runs.
    async fn artifact(&self, caller: &CommandCaller, call: flotilla_crew::verbs::ArtifactCall) -> Result<Response, String> {
        let request = Request::from(call);
        let dispatcher = RequestDispatcher::new_with_caller(
            &self.daemon,
            &self.router,
            self.daemon.agent_state_store(),
            uuid::Uuid::new_v4(),
            Default::default(),
            caller.clone(),
        );
        match dispatcher.dispatch(0, request).await {
            Message::Response { response, .. } => match *response {
                ResponseResult::Ok { response } => Ok(*response),
                ResponseResult::Err { message, .. } => Err(message),
            },
            _ => Err("the request answered with no response".into()),
        }
    }

    /// The convoys and artifacts this host reads, its own and those replicated here, with the
    /// bodies its blob tiers hold.
    async fn wait_reads(&self) -> Result<flotilla_crew::verbs::WaitReads, String> {
        let reads = self.daemon.resource_reads();
        Ok(flotilla_crew::verbs::WaitReads {
            convoys: reads.queried(),
            artifacts: reads.queried(),
            bodies: self.daemon.artifact_bodies().await,
            questions: self.daemon.question_messages(),
        })
    }

    /// A message verb, run here as the caller (#5002).
    async fn message(&self, caller: &CommandCaller, call: MessageCall) -> Result<serde_json::Value, String> {
        match call {
            MessageCall::Send(send) => {
                let namespace = match &send.namespace {
                    Some(namespace) => namespace.clone(),
                    None => self.daemon.provisioning_namespace().await,
                };
                let message = self.daemon.message_send(caller, &namespace, &send).await?;
                Ok(flotilla_crew::verbs::sent(&message))
            }
            MessageCall::Acknowledge { message } => {
                self.daemon.message_acknowledge(caller, &message).await.map(|()| serde_json::Value::Null)
            }
            MessageCall::Answer { message, text } => {
                self.daemon.message_answer(caller, &message, &text).await.map(|reply| flotilla_crew::verbs::answered(&reply))
            }
        }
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
            Called::Answered(value, _) => match *value {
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
