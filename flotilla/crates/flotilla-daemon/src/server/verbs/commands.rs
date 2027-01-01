//! What the crew and convoy verbs run on here, and the way to a subject's home. The verb route
//! runs a verb at the home holding its subject, so its operation runs here as the caller, whom the
//! route checked against the subject (#4967). A verb about a subject homed elsewhere is called at
//! that home through its front door, as a command is.
use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_address::Address;
use flotilla_core::{command_target::TargetHost, in_process::InProcessDaemon, owner_calls::Called};
use flotilla_crew::{
    crew_operations::CrewOperations,
    verbs::{ConvoyCommands, MessageCall},
};
use flotilla_protocol::{
    call::CommandCall,
    verbs::{Invocation, Invoked},
    versions::Interface,
    Command, CommandAction, CommandCaller, CommandValue, ConvoyStartIntent, CrewCommandContext, CrewStallsResponse, FleetListResponse,
    Message, NodeId, Request, Response, ResponseResult, SessionLogListing, SessionLogPage, SessionLogUnsaved,
};
use flotilla_verbs::{Failure, VerbDeclaration};
use futures::future::BoxFuture;
use serde_json::{Map, Value};

use super::invoke::{Homes, NotRun};
use crate::server::tables::login::cleared;
use crate::server::{remote_commands::RemoteCommandRouter, request_dispatch::RequestDispatcher};

/// This host's crew operations and reads, where the verb route runs the verb. Two verbs may still
/// run elsewhere, by a command to that home's front door: a convoy start, whose project is held
/// everywhere, at the project's home, and a capability card at its session's home.
pub(crate) struct RoutedCommands {
    pub router: RemoteCommandRouter,
    pub daemon: Arc<InProcessDaemon>,
}

impl RoutedCommands {
    /// The home `intent`'s convoy is admitted at, when that is not this host.
    async fn project_home(&self, intent: &ConvoyStartIntent) -> Result<Option<NodeId>, String> {
        let namespace = match &intent.namespace {
            Some(namespace) => namespace.clone(),
            None => self.daemon.provisioning_namespace().await,
        };
        Ok(match self.daemon.project_home_target(&namespace, &intent.project_ref).await? {
            TargetHost::Node(home) => Some(home),
            _ => None,
        })
    }
}

/// `fleet` as a crew is served it: a URL's login is in none of its texts, as in no table's.
fn without_logins(fleet: &FleetListResponse) -> Result<FleetListResponse, String> {
    let fleet = serde_json::to_value(fleet).map_err(|error| error.to_string())?;
    serde_json::from_value(cleared(&fleet)).map_err(|error| error.to_string())
}

#[async_trait]
impl ConvoyCommands for RoutedCommands {
    fn operations(&self) -> Result<CrewOperations, String> {
        Ok(self.daemon.crew_operations())
    }

    async fn to_its_end(&self, work: BoxFuture<'static, Result<CommandValue, String>>) -> Result<CommandValue, Failure> {
        match self.daemon.spawn_crew_work(work).await {
            Ok(ran) => ran.map_err(Failure::Refused),
            Err(_) => Err(Failure::Failed("the daemon stopped before the command finished".into())),
        }
    }

    /// A start's subject is its project, a definition every host holds, so the route runs it
    /// where it was called; its convoy is admitted at the project's home, which need not be this
    /// host (#5078). It is called there as the command route calls it.
    async fn start(&self, caller: &CommandCaller, intent: ConvoyStartIntent) -> Result<CommandValue, String> {
        if let Some(home) = self.project_home(&intent).await.transpose() {
            return match home {
                Ok(_) => {
                    let command = Command::builder().action(CommandAction::ConvoyStart { intent: Box::new(intent) }).build();
                    self.router.run_at_home(command, caller.clone()).await
                }
                Err(message) => Ok(CommandValue::Error { message }),
            };
        }
        Ok(self.daemon.start_convoy(intent).await)
    }

    async fn preview(&self, intent: ConvoyStartIntent) -> Result<Value, String> {
        // One that names no project previews a start in the fleet's own, which any host answers.
        if !intent.project_ref.is_empty() {
            if let Some(home) = self.project_home(&intent).await? {
                return Err(self.router.runs_at("Previewing convoy start", &home).await);
            }
        }
        self.daemon.preview_convoy(&intent).await
    }

    /// A capability card is its session's delivery, read where the session runs, which need not be
    /// the convoy's home where the route runs the verb (#5116). The session's home is asked for it
    /// on the caller's behalf, as the command route does.
    async fn capabilities(&self, caller: &CommandCaller, context: CrewCommandContext) -> Result<CommandValue, String> {
        let card = match self.daemon.crew_session_home(&context).await {
            Ok(TargetHost::Local) => self.daemon.crew_operations().crew.query_capabilities(&context).await,
            Ok(_) => {
                let command = Command::builder().action(CommandAction::QueryCrewCapabilities { context }).build();
                return self.router.run_at_home(command, caller.clone()).await;
            }
            Err(message) => Err(message),
        };
        Ok(card.map_or_else(|message| CommandValue::Error { message }, |card| CommandValue::CrewCapabilities { card }))
    }

    async fn explain_project(&self, name: &str) -> Result<Value, String> {
        self.daemon.projections_actions().await.explain_project(name).await
    }

    async fn fleet(&self, project: &str, convoy: Option<&str>) -> Result<FleetListResponse, String> {
        let projections = self.daemon.projections_actions().await;
        projections.read.fleet_request(&projections.namespace, Some(project), None, convoy).await
    }

    async fn every_convoy(&self) -> Result<FleetListResponse, String> {
        let projections = self.daemon.projections_actions().await;
        without_logins(&projections.read.every_convoy(&projections.namespace).await?)
    }

    async fn stalls(&self, project: &str, full: bool) -> Result<CrewStallsResponse, String> {
        self.router.crew_stalls(Some(project), full).await
    }

    async fn session_logs(&self, convoy: &str) -> Result<(Vec<SessionLogListing>, Vec<SessionLogUnsaved>), String> {
        self.daemon.session_logs()?.list(Some(convoy)).await
    }

    async fn session_log(&self, convoy: &str, harness: &str, thread: &str, from: Option<&str>) -> Result<SessionLogPage, String> {
        self.daemon.session_logs()?.read(harness, thread, from, Some(convoy)).await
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
            convoys: self.daemon.lifecycle_reads(),
            artifacts: reads.queried(),
            bodies: self.daemon.artifact_bodies().await,
            questions: self.daemon.question_messages(),
        })
    }

    /// `convoy.wait` at the convoys' home, whose call is held open until it answers, by its
    /// own deadline.
    async fn wait_at(
        &self,
        caller: &CommandCaller,
        home: &str,
        namespace: &str,
        convoys: &[Address],
        timeout: Duration,
    ) -> Result<Vec<Value>, String> {
        let request = Invocation {
            invocation: uuid::Uuid::new_v4().to_string(),
            subjects: convoys.iter().map(ToString::to_string).collect(),
            params: Map::from_iter([("timeout".to_owned(), Value::String(timeout.as_secs().to_string()))]),
        };
        let homes = HomeCalls { daemon: Arc::clone(&self.daemon) };
        let invoked = homes.invoke(home, caller, namespace, &flotilla_crew::verbs::wait_declaration(), request).await.map_err(
            |not_run| match not_run {
                NotRun::Refused(reason) | NotRun::Unreached(reason) | NotRun::Lost(reason) => reason,
            },
        )?;
        let outcome = invoked.outcomes.into_iter().next().ok_or("its home answered with no outcome")?;
        match outcome.result {
            Some(mut result) => match result["convoys"].take() {
                Value::Array(convoys) => Ok(convoys),
                _ => Err("its home answered no convoys".into()),
            },
            None => Err(outcome.reason.or(outcome.error).unwrap_or_else(|| "its home answered nothing".into())),
        }
    }

    async fn session_wait(&self, session: &Address, received: Vec<Address>, timeout: Duration) -> Result<Value, String> {
        self.daemon.session_wait(session, &received, timeout).await
    }

    /// A message verb, run here as the caller (#5002).
    async fn message(&self, caller: &CommandCaller, call: MessageCall) -> Result<Value, String> {
        match call {
            MessageCall::Send(send) => {
                let namespace = match &send.namespace {
                    Some(namespace) => namespace.clone(),
                    None => self.daemon.provisioning_namespace().await,
                };
                let message = self.daemon.message_send(caller, &namespace, &send).await?;
                Ok(flotilla_crew::verbs::sent(&message))
            }
            MessageCall::SendSession(send) => {
                self.daemon.session_send(caller, &send).await.map(|message| flotilla_crew::verbs::sent(&message))
            }
            MessageCall::Acknowledge { message } => self.daemon.message_acknowledge(caller, &message).await.map(|()| Value::Null),
            MessageCall::Answer { message, text } => {
                self.daemon.message_answer(caller, &message, &text).await.map(|reply| flotilla_crew::verbs::answered(&reply))
            }
            MessageCall::Relaunch { message } => {
                let (daemon, caller) = (Arc::clone(&self.daemon), caller.clone());
                // Carried to its end though its caller hangs up: a crew is not left half relaunched.
                let done = self.daemon.spawn_crew_work(async move { daemon.message_relaunch(&caller, &message).await }).await;
                let done = done.map_err(|_| "the daemon stopped before the role was relaunched".to_owned())??;
                Ok(flotilla_crew::verbs::relaunched(&done))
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
        verb: &VerbDeclaration,
        request: Invocation,
    ) -> Result<Invoked, NotRun> {
        let calls = self.daemon.owner_calls().map_err(NotRun::Unreached)?;
        let version = self.daemon.hosts_version_spoken_to(home).await;
        let (verb, params) = verb.spoken_to(Interface::Hosts.name(), version, request.params);
        let request = Invocation { params, ..request };
        let action = CommandAction::InvokeVerb { namespace: namespace.to_owned(), verb: verb.to_owned(), invocation: request.into() };
        let call = CommandCall { command: Command::builder().action(action).build(), on_behalf_of: caller.clone().forwarded() };
        match calls.call(home, call, &mut |_| {}).await {
            Called::Answered(value, _) => match *value {
                CommandValue::VerbInvoked { invoked } => Ok(invoked.into()),
                CommandValue::Error { message } => Err(NotRun::Refused(message)),
                value => Err(NotRun::Refused(format!("the home answered with no outcome: {value:?}"))),
            },
            Called::Refused(reason) => Err(NotRun::Refused(reason)),
            Called::Unreachable(reason) | Called::Incompatible(reason) => Err(NotRun::Unreached(reason)),
            Called::Unheard(reason) | Called::Lost(reason) => Err(NotRun::Lost(reason)),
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
    async fn invoke(&self, home: &str, _: &CommandCaller, _: &str, _: &VerbDeclaration, _: Invocation) -> Result<Invoked, NotRun> {
        Err(NotRun::Unreached(format!("no way to home {home} is installed")))
    }

    async fn name(&self, home: &str) -> String {
        home.to_owned()
    }
}
