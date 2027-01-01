//! Where a command runs: here, or at its home through that home's front door. A command that runs
//! elsewhere is followed here under a command id of this daemon's, from the call's stream of its
//! progress; cancelling it ends the call, which cancels it there.

use base64::Engine as _;
use std::sync::{Arc, OnceLock};

use flotilla_core::{
    command_target::{CommandTarget, TargetError, TargetHost, TargetReason},
    in_process::{InProcessDaemon, START_HOME_WAIT},
    owner_calls::Called,
};
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_protocol::{
    call::{CallEvent, CommandCall},
    Command, CommandAction, CommandCaller, CommandValue, CrewStallsResponse, DaemonEvent, DispatcherError, DispatcherErrorClass, NodeId,
    RanAt, RepoIdentity, RepoSelector,
};
use flotilla_resources::reached::Reached;
use flotilla_schema::Tokens;
use flotilla_store::{
    load_metrics::{carry_task, inherit_or},
    off_frame,
};
use futures::future::BoxFuture;
use tokio::sync::{broadcast::error::RecvError, mpsc};
use tracing::info;

use super::old_names::Served;
use crate::blobs::TieredBlobStore;

/// How long the other homes have, together, to answer a listing of the fleet: one that is down does
/// not hold it up.
const HOMES_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);

fn command_subject(action: &CommandAction) -> String {
    match action {
        CommandAction::ConvoyLink { namespace, name, .. }
        | CommandAction::ConvoyUnlink { namespace, name, .. }
        | CommandAction::ConvoyRename { namespace, name, .. }
        | CommandAction::ConvoyAbandon { namespace, name, .. }
        | CommandAction::ConvoyEnd { namespace, name, .. }
        | CommandAction::ConvoyRebind { namespace, name, .. }
        | CommandAction::ConvoyResume { namespace, name, .. } => {
            format!("convoy:{}/{}", namespace.as_deref().unwrap_or("default"), name)
        }
        CommandAction::ConvoyResolveStall { namespace, convoy, .. } => {
            format!("convoy:{}/{}", namespace.as_deref().unwrap_or("default"), convoy)
        }
        CommandAction::CrewComplete { context, .. }
        | CommandAction::CrewPromise { context, .. }
        | CommandAction::CrewFail { context, .. }
        | CommandAction::CrewStall { context, .. }
        | CommandAction::CrewStart { context }
        | CommandAction::CrewHandoff { context, .. } => format!(
            "crew:{}/{}/{}/{}",
            context.namespace.as_deref().unwrap_or("default"),
            context.convoy.as_deref().unwrap_or("unknown"),
            context.vessel_ref.as_deref().unwrap_or("unknown"),
            context.role.as_deref().unwrap_or("unknown")
        ),
        CommandAction::ResourceApply { namespace, document } => {
            let kind = document.get("kind").and_then(serde_json::Value::as_str).unwrap_or("resource");
            let name = document.pointer("/metadata/name").and_then(serde_json::Value::as_str).unwrap_or("unknown");
            format!("{}:{}/{}", kind.to_lowercase(), namespace, name)
        }
        CommandAction::ResourceDelete { namespace, kind, name, .. } | CommandAction::ResourceStatusPatch { namespace, kind, name, .. } => {
            format!("{kind}:{namespace}/{name}")
        }
        _ => "unspecified".to_string(),
    }
}

#[derive(Clone)]
pub struct RemoteCommandRouter {
    inner: Arc<RemoteCommandRouterInner>,
}

pub struct RemoteCommandRouterInner {
    daemon: Arc<InProcessDaemon>,
    blob_store: Arc<OnceLock<Arc<TieredBlobStore>>>,
    /// The old names its verbs and tables read, once a router serves them.
    served_old_names: OnceLock<Served>,
}

impl std::ops::Deref for RemoteCommandRouter {
    type Target = RemoteCommandRouterInner;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

/// Why a call to a command's home did not run it there.
enum NotRun {
    /// The home answered, refusing the call.
    Refused(String),
    /// The home was not called.
    Unreached(String),
    /// The call ended before the home answered: it may have run the command.
    Lost(String),
    /// The home was not reached: nothing was sent to it.
    Unsent(String),
}

impl From<NotRun> for String {
    fn from(not_run: NotRun) -> Self {
        match not_run {
            NotRun::Refused(reason) | NotRun::Unreached(reason) | NotRun::Lost(reason) | NotRun::Unsent(reason) => reason,
        }
    }
}

/// Where a command runs, and why: its target names the home when it cannot be reached.
struct Route {
    home: NodeId,
    target: CommandTarget,
}

impl RemoteCommandRouter {
    pub(super) fn new(daemon: Arc<InProcessDaemon>) -> Self {
        Self {
            inner: Arc::new(RemoteCommandRouterInner { daemon, blob_store: Arc::new(OnceLock::new()), served_old_names: OnceLock::new() }),
        }
    }

    /// Installs this host's blob store, which reads a blob its tiers miss from the homes this host
    /// links.
    pub fn install_blob_store(&self, store: Arc<TieredBlobStore>) -> Result<(), String> {
        store.install_peers(Arc::new(LinkedHomes(Arc::downgrade(&self.daemon))));
        self.daemon.install_held_blobs(Arc::clone(&store) as _);
        self.blob_store.set(store).map_err(|_| "blob store already installed".to_string())
    }

    pub(super) fn daemon(&self) -> &Arc<InProcessDaemon> {
        &self.inner.daemon
    }

    /// Says how to read the old names of what is served beside these commands. Every router over
    /// one daemon serves the same, so the first stands.
    pub(super) fn serves(&self, old_names: Served) {
        let _ = self.served_old_names.set(old_names);
    }

    pub(super) fn served_old_names(&self) -> Option<Served> {
        self.served_old_names.get().cloned()
    }

    /// The bytes of blob `digest` this host's tiers hold, for another host's read.
    async fn held_blob(&self, digest: &str) -> CommandValue {
        match self.daemon.held_blob(digest).await {
            Ok(bytes) => CommandValue::Blob { content: bytes.map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes)) },
            Err(message) => CommandValue::Error { message },
        }
    }

    pub(super) fn blob_store(&self) -> Result<Arc<TieredBlobStore>, String> {
        self.blob_store.get().cloned().ok_or_else(|| "blob store is not running".to_string())
    }

    pub(super) async fn target_node_id(&self, target: &TargetHost) -> Result<NodeId, TargetError> {
        match target {
            TargetHost::Local => Ok(self.daemon.node_id().clone()),
            TargetHost::Node(node) => Ok(node.clone()),
            TargetHost::ConvoyHome(home) => Ok(home.node_id.clone()),
            TargetHost::Placement(host_id) => self
                .daemon
                .home_of_host(host_id)
                .await
                .map_err(TargetError::Unreachable)?
                .ok_or_else(|| TargetError::Unreachable(format!("no Host record of placement host {host_id} is held here"))),
        }
    }

    /// Where `command` runs, recorded on it: its node is its home's, or none when that is here.
    async fn route(&self, command: &mut Command) -> Result<Route, String> {
        self.resolve_crew_command_routing(&mut command.action).await?;
        let target = off_frame(|| self.daemon.resolve_command_target(&command.action, command.node_id.as_ref()))
            .await
            .map_err(|error| error.to_string())?;
        let home = self.target_node_id(&target.host).await.map_err(|error| error.to_string())?;
        command.node_id = (home != *self.daemon.node_id()).then(|| home.clone());
        Ok(Route { home, target })
    }

    pub(super) async fn dispatch_execute_for_caller(&self, command: Command, caller: Option<CommandCaller>) -> Result<u64, String> {
        self.dispatch_execute_for_caller_typed(command, caller).await.map_err(String::from)
    }

    pub(super) async fn dispatch_execute_for_caller_typed(
        &self,
        mut command: Command,
        caller: Option<CommandCaller>,
    ) -> Result<u64, DispatcherError> {
        let route = self.route(&mut command).await?;
        let local = self.daemon.node_id();
        let desc = command.description();
        let action = command.action.operation();
        let subject = command_subject(&command.action);
        let caller_label = caller.as_ref().map(ToString::to_string).unwrap_or_else(|| "unattributed".to_string());
        info!(home = %route.home, %local, %caller_label, %action, %subject, %desc, reason = ?route.target.reason, "dispatch_execute");
        if route.home == *local {
            return Box::pin(self.daemon.execute_for_caller_typed(command, caller)).await;
        }
        Ok(Box::pin(self.follow_at_home(command, caller, route)).await)
    }

    /// Runs `command` at its home, following it here under a command id of this daemon's: its
    /// start now, each step as the home reports it, and its outcome. Cancelling it here ends the
    /// call, which cancels it there.
    async fn follow_at_home(&self, command: Command, caller: Option<CommandCaller>, route: Route) -> u64 {
        let (command_id, cancelled) = self.daemon.start_followed_command().await;
        let local = self.daemon.node_id().clone();
        let repo_identity =
            extract_command_repo_identity(&command).unwrap_or_else(flotilla_daemon_api::action_support::empty_repo_identity);
        self.daemon.send_event(DaemonEvent::CommandStarted {
            command_id,
            node_id: route.home.clone(),
            repo_identity: repo_identity.clone(),
            repo: None,
            description: command.description().to_owned(),
        });
        let router = self.clone();
        tokio::spawn(carry_task(async move {
            let daemon = Arc::clone(&router.daemon);
            let home = route.home.clone();
            let (step_daemon, step_home) = (Arc::clone(&daemon), home.clone());
            let mut progress = move |event: CallEvent| {
                if let CallEvent::Step { repo_identity, repo, step_index, step_count, description, status } = event {
                    step_daemon.send_event(DaemonEvent::CommandStepUpdate {
                        command_id,
                        node_id: step_home.clone(),
                        repo_identity,
                        repo,
                        step_index,
                        step_count,
                        description,
                        status,
                    });
                }
            };
            let about = command.about_record();
            let called = tokio::select! {
                called = router.call_until_reached(&route, command, caller, &mut progress) => Some(called),
                () = cancelled.cancelled() => None,
            };
            daemon.end_followed_command(command_id).await;
            let host = daemon.home_named(home.as_str()).await;
            let (node_id, result, ran_at) = match called {
                None => (local, CommandValue::Cancelled, None),
                Some(Ok(value)) => (home, value, Some(RanAt { host, home_of: about.map(|about| about.record()) })),
                Some(Err(NotRun::Refused(message))) => (local, CommandValue::Error { message }, None),
                Some(Err(NotRun::Lost(reason))) => {
                    let asked = about.map_or_else(|| "the command".to_owned(), |about| format!("`{}`", about.typed()));
                    let message = format!("{asked} got no answer from its home {host} ({reason}): it may have been carried out");
                    (local, CommandValue::Error { message }, None)
                }
                Some(Err(NotRun::Unreached(reason) | NotRun::Unsent(reason))) => match about {
                    Some(about) => (local, CommandValue::Unreached { record: about.record(), host, reason }, None),
                    None => (local, CommandValue::Error { message: reason }, None),
                },
            };
            daemon.send_event(DaemonEvent::CommandFinished { command_id, node_id, repo_identity, repo: None, result, ran_at });
        }));
        command_id
    }

    /// [`Self::call`], except that an admission its project's home does not reach waits for that
    /// home to be linked again, or heard from through the link it kept, and calls it then: no other
    /// home decides in its place, and the admission is not failed for the home being down. A home
    /// not reached within [`START_HOME_WAIT`] refuses it, saying nothing was started.
    async fn call_until_reached(
        &self,
        route: &Route,
        command: Command,
        caller: Option<CommandCaller>,
        progress: &mut (dyn FnMut(CallEvent) + Send),
    ) -> Result<CommandValue, NotRun> {
        if route.target.reason != TargetReason::Admission {
            return self.call(route, command, caller, progress).await.map(|(value, _)| value);
        }
        let deadline = tokio::time::Instant::now() + START_HOME_WAIT;
        loop {
            // Watched before the call, so a link or a hearing landing while the call fails is not
            // missed.
            let mut linked = self.daemon.linked_homes();
            linked.mark_unchanged();
            let heard = self.daemon.heard_from(&route.home);
            match self.call(route, command.clone(), caller.clone(), progress).await {
                Err(NotRun::Unsent(reason)) => {
                    info!(home = %route.home, %reason, "admission waits for its project's home");
                    let relinked = async {
                        loop {
                            linked.changed().await.ok()?;
                            if linked.borrow_and_update().contains(&route.home) {
                                return Some(());
                            }
                        }
                    };
                    let relinked = async {
                        tokio::select! {
                            relinked = relinked => relinked,
                            () = heard => Some(()),
                        }
                    };
                    match tokio::time::timeout_at(deadline, relinked).await {
                        Ok(Some(())) => {}
                        Ok(None) => return Err(NotRun::Unsent(reason)),
                        Err(_) => {
                            let home = self.daemon.home_named(route.home.as_str()).await;
                            let waited = format!("{} minutes", START_HOME_WAIT.as_secs() / 60);
                            return Err(NotRun::Refused(format!(
                                "the project's home on {home} was not reached within {waited}, so nothing was started: {reason}"
                            )));
                        }
                    }
                }
                outcome => return outcome.map(|(value, _)| value),
            }
        }
    }

    /// Calls `route`'s home to run `command` for `caller`: its outcome with the position its commits
    /// moved each home to, or why the home gave none, as the route's target names it.
    async fn call(
        &self,
        route: &Route,
        command: Command,
        caller: Option<CommandCaller>,
        progress: &mut (dyn FnMut(CallEvent) + Send),
    ) -> Result<(CommandValue, Tokens), NotRun> {
        let calls = self.daemon.owner_calls().map_err(NotRun::Unreached)?;
        // A command about a record is refused as unreached by the record's host, which names it.
        let about_record = command.about_record().is_some();
        let call = CommandCall { command, on_behalf_of: caller.and_then(CommandCaller::forwarded) };
        match calls.call(route.home.as_str(), call, progress).await {
            Called::Answered(value, written) => Ok((*value, written)),
            Called::Refused(message) => Err(NotRun::Refused(message)),
            Called::Incompatible(reason) => Err(NotRun::Unreached(reason)),
            Called::Lost(reason) => Err(NotRun::Lost(reason)),
            Called::Unheard(reason) if about_record => Err(NotRun::Lost(reason)),
            Called::Unreachable(reason) if about_record => Err(NotRun::Unsent(reason)),
            Called::Unreachable(reason) | Called::Unheard(reason) => Err(NotRun::Unsent(match &route.target.host {
                TargetHost::ConvoyHome(home) => home.unreachable_message(&reason),
                TargetHost::Node(origin) if route.target.reason == TargetReason::RecordHome => {
                    format!("resource origin {origin} is unreachable: {reason}")
                }
                TargetHost::Node(origin) if route.target.reason == TargetReason::CrewSessionHome => {
                    format!("session origin {origin} is unreachable: {reason}")
                }
                _ => reason,
            })),
        }
    }

    /// The answer to a query, from where it runs.
    pub(super) async fn dispatch_query(&self, command: Command, session_id: uuid::Uuid) -> Result<CommandValue, String> {
        off_frame(|| self.answer(command, session_id)).await
    }

    /// Runs a query where it runs and awaits its answer. Each step is its
    /// own function run off this frame: a debug build's poll frame holds every local of its
    /// function, and resource intents route deep from crew turn delivery.
    #[tracing::instrument(skip_all, fields(operation = command.action.operation()))]
    async fn answer(&self, mut command: Command, session_id: uuid::Uuid) -> Result<CommandValue, String> {
        let route = off_frame(|| self.route(&mut command)).await?;
        if route.home == *self.daemon.node_id() {
            if let CommandAction::QueryCrewStalls { full } = command.action {
                return self.crew_stalls(None, full).await.map(|stalls| CommandValue::CrewStalls(Box::new(stalls)));
            }
            if let CommandAction::QueryOldNames {} = command.action {
                return off_frame(|| self.old_names()).await.map(|names| CommandValue::OldNames(Box::new(names)));
            }
            return off_frame(|| self.daemon.execute_query(command, session_id)).await;
        }
        off_frame(|| async { self.call(&route, command, None, &mut |_| {}).await.map(|(value, _)| value).map_err(String::from) }).await
    }

    /// The fleet's stalled crew work, or `project`'s alone. A stall is whole only in its home's
    /// notes, so each other home with one listed here is asked for its own, all at once and within
    /// one limit; the stalls of one that gives no answer are what replicated here, saying so.
    pub(super) async fn crew_stalls(&self, project: Option<&str>, full: bool) -> Result<CrewStallsResponse, String> {
        let mut listing = off_frame(|| async { self.daemon.projections_actions().await.crew_stalls(full).await }).await?;
        if let Some(project) = project {
            listing.of_project(project);
        }
        let read = |value| match value {
            CommandValue::CrewStalls(stalls) => Ok(stalls.rows),
            value => Err(value),
        };
        for (home, answer) in self.ask_homes(listing.other_homes(), &CommandAction::QueryCrewStalls { full }, read).await {
            match answer {
                Ok(rows) => listing.answered(&home, rows),
                Err((host, why)) => listing.unanswered(&home, &format!("{host} {why}")),
            }
        }
        Ok(listing.response())
    }

    /// What each of `homes` answers the query `action`, as `read` takes it, all asked at once and
    /// within one limit. For one that gives no such answer: its host's name, and what it did instead.
    pub(super) async fn ask_homes<T>(
        &self,
        homes: impl IntoIterator<Item = String>,
        action: &CommandAction,
        read: impl Fn(CommandValue) -> Result<T, CommandValue> + Copy,
    ) -> Vec<(String, Result<T, (String, String)>)> {
        let deadline = tokio::time::Instant::now() + HOMES_WITHIN;
        let asked = homes.into_iter().map(|home| async move {
            // The host's name may be Tender's to say, so it is asked for within the limit too.
            let (answer, host) = tokio::join!(
                tokio::time::timeout_at(deadline, self.ask_home(&home, action.clone())),
                tokio::time::timeout_at(deadline, self.daemon.home_named(&home)),
            );
            let late = |_| Err(format!("did not answer: nothing came within {} seconds", HOMES_WITHIN.as_secs()));
            let answer = answer.unwrap_or_else(late).and_then(|value| {
                read(value).map_err(|other| match other {
                    CommandValue::Error { message } => format!("could not say: {message}"),
                    other => format!("answered something else: {other:?}"),
                })
            });
            let answer = answer.map_err(|why| (host.unwrap_or_else(|_| home.clone()), why));
            (home, answer)
        });
        futures::future::join_all(asked).await
    }

    async fn ask_home(&self, home: &str, action: CommandAction) -> Result<CommandValue, String> {
        let command = Command::builder().action(action).build();
        let calls = self.daemon.owner_calls().map_err(|error| format!("was not asked: {error}"))?;
        match calls.call(home, CommandCall { command, on_behalf_of: None }, &mut |_| {}).await {
            Called::Answered(value, _) => Ok(*value),
            Called::Refused(reason) => Err(format!("refused to answer: {reason}")),
            Called::Incompatible(reason) | Called::Unreachable(reason) | Called::Unheard(reason) | Called::Lost(reason) => {
                Err(format!("did not answer: {reason}"))
            }
        }
    }

    /// The stalls of the convoys homed here, for another home's listing: no other home is asked.
    async fn own_stalls(&self, full: bool) -> CommandValue {
        match off_frame(|| async { self.daemon.projections_actions().await.crew_stalls(full).await }).await {
            Ok(listing) => CommandValue::CrewStalls(Box::new(listing.own().response())),
            Err(message) => CommandValue::Error { message },
        }
    }

    /// Runs `command` here for a call, streaming its progress until its outcome. A command whose
    /// home is elsewhere is refused, naming that home: a call is not forwarded. Dropping the
    /// stream cancels the command.
    pub(super) async fn run_called(&self, command: Command, caller: CommandCaller) -> Result<mpsc::Receiver<CallEvent>, DispatcherError> {
        inherit_or(command.action.operation(), self.start_called(command, caller)).await
    }

    async fn start_called(&self, mut command: Command, caller: CommandCaller) -> Result<mpsc::Receiver<CallEvent>, DispatcherError> {
        self.here(&mut command).await?;
        let (events, receiver) = mpsc::channel(64);
        if let CommandAction::QueryBlob { digest } = &command.action {
            let result = self.held_blob(digest).await;
            let _ = events.send(CallEvent::finished(result)).await;
            return Ok(receiver);
        }
        if let CommandAction::QueryCrewStalls { full } = command.action {
            let result = self.own_stalls(full).await;
            let _ = events.send(CallEvent::finished(result)).await;
            return Ok(receiver);
        }
        if let CommandAction::QueryOldNames {} = command.action {
            let _ = events.send(CallEvent::finished(off_frame(|| self.own_old_names()).await)).await;
            return Ok(receiver);
        }
        if command.action.is_query() {
            let router = self.clone();
            tokio::spawn(carry_task(async move {
                let result =
                    router.daemon.execute_query(command, uuid::Uuid::nil()).await.unwrap_or_else(|message| CommandValue::Error { message });
                let _ = events.send(CallEvent::finished(result)).await;
            }));
            return Ok(receiver);
        }
        let finished = self.daemon.capture_completion();
        let mut progress = self.daemon.subscribe();
        // What the command commits, here or in the work it spawns, is named in its outcome, so
        // the calling host can hold it before it answers its own caller (#5113).
        let written = flotilla_schema::reads::Written::new();
        let command_id = written.collecting(self.daemon.execute_for_caller_typed(command, Some(caller))).await?;
        let daemon = Arc::clone(&self.daemon);
        tokio::spawn(carry_task(async move {
            let finished = finished.finished(command_id);
            tokio::pin!(finished);
            let mut following = true;
            loop {
                // Progress already broadcast goes before the outcome; a closed stream cancels.
                let event = tokio::select! {
                    biased;
                    () = events.closed() => {
                        let _ = daemon.cancel_typed(command_id).await;
                        return;
                    }
                    event = progress.recv(), if following => match event {
                        Ok(DaemonEvent::CommandStarted { command_id: id, repo_identity, repo, description, .. }) if id == command_id => {
                            CallEvent::Started { repo_identity, repo, description }
                        }
                        Ok(DaemonEvent::CommandStepUpdate {
                            command_id: id, repo_identity, repo, step_index, step_count, description, status, ..
                        }) if id == command_id => CallEvent::Step { repo_identity, repo, step_index, step_count, description, status },
                        Ok(_) | Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => {
                            following = false;
                            continue;
                        }
                    },
                    event = &mut finished => match event {
                        Some(DaemonEvent::CommandFinished { result, .. }) => {
                            CallEvent::Finished { result, written: written.tokens().iter().map(|token| (token.home, token.position)).collect() }
                        }
                        _ => CallEvent::finished(CommandValue::Error { message: "the daemon stopped before the command finished".into() }),
                    },
                };
                let last = matches!(event, CallEvent::Finished { .. });
                if events.send(event).await.is_err() || last {
                    return;
                }
            }
        }));
        Ok(receiver)
    }

    /// Routes `command` here, or refuses it naming the home it runs at.
    async fn here(&self, command: &mut Command) -> Result<(), DispatcherError> {
        let route = self.route(command).await?;
        if route.home == *self.daemon.node_id() {
            return Ok(());
        }
        Err(DispatcherError::new(DispatcherErrorClass::Conflict, self.runs_at(command.description(), &route.home).await))
    }

    /// Why what `description` names is refused here: it runs at `home`.
    pub(super) async fn runs_at(&self, description: &str, home: &NodeId) -> String {
        let named = self.daemon.home_named(home.as_str()).await;
        let description = description.trim_end_matches("...");
        format!("{description} runs at its home on {named} (home {home}), not here: call that home's front door")
    }

    /// Runs `command` for `caller` at its home, here or through that home's front door, and awaits
    /// its outcome. Run elsewhere, it answers once this host holds what it wrote there, so the
    /// caller's next call here reads it: a convoy a crew away from its home just started is held
    /// where the crew calls next (#5113). `Err` is why it came to no outcome.
    pub(super) fn run_at_home(&self, command: Command, caller: CommandCaller) -> BoxFuture<'_, Result<CommandValue, String>> {
        // Boxed, so its future is proved `Send` once, here.
        Box::pin(inherit_or(command.action.operation(), self.awaited_at_home(command, caller)))
    }

    async fn awaited_at_home(&self, mut command: Command, caller: CommandCaller) -> Result<CommandValue, String> {
        let route = match self.route(&mut command).await {
            Ok(route) => route,
            Err(message) => return Ok(CommandValue::Error { message }),
        };
        if route.home == *self.daemon.node_id() {
            return self.run_here(command, caller).await;
        }
        let (value, written) = self.call(&route, command, Some(caller), &mut |_| {}).await.map_err(String::from)?;
        held(self.daemon.reached().as_ref(), route.home.as_str(), written).await;
        Ok(value)
    }

    /// Runs `command` here for `caller` and awaits its outcome. A command whose home is elsewhere
    /// is refused, naming that home: it is not passed on. `Err` is why it came to no outcome.
    pub(super) async fn run_here(&self, mut command: Command, caller: CommandCaller) -> Result<CommandValue, String> {
        if let Err(refused) = self.here(&mut command).await {
            return Ok(CommandValue::Error { message: refused.message });
        }
        // A query answers at once, as the request route answers one; it records nothing of its
        // caller, whom the verb route checked against its subject.
        if command.action.is_query() {
            return self.daemon.execute_query(command, uuid::Uuid::new_v4()).await;
        }
        // Captured before dispatch: the command may finish before its id is known.
        let completion = self.daemon.capture_completion();
        let id = match self.daemon.execute_for_caller_typed(command, Some(caller)).await {
            Ok(id) => id,
            Err(refused) => return Ok(CommandValue::Error { message: refused.message }),
        };
        match completion.finished(id).await {
            Some(DaemonEvent::CommandFinished { result, .. }) => Ok(result),
            _ => Err("the daemon stopped before the command finished".into()),
        }
    }

    /// Cancels command `command_id`, here or, for one followed here, at its home.
    #[tracing::instrument(skip_all)]
    pub(super) async fn dispatch_cancel_typed(&self, command_id: u64) -> Result<(), DispatcherError> {
        self.daemon.cancel_typed(command_id).await
    }

    /// Resolves a crew command's context to its routing context, so the command reaches the
    /// crew's convoy home.
    async fn resolve_crew_command_routing(&self, action: &mut CommandAction) -> Result<(), String> {
        let context = match action {
            CommandAction::CrewComplete { context, .. }
            | CommandAction::CrewPromise { context, .. }
            | CommandAction::CrewFail { context, .. }
            | CommandAction::CrewStall { context, .. }
            | CommandAction::CrewHandoff { context, .. }
            | CommandAction::QueryMessageContacts { context, .. }
            | CommandAction::QueryCrewList { context }
            | CommandAction::QueryCrewCapabilities { context } => context,
            _ => return Ok(()),
        };
        *context = self.daemon.resolve_crew_routing_context(context).await?.command_context;
        Ok(())
    }
}

pub(super) fn extract_command_repo_identity(command: &Command) -> Option<RepoIdentity> {
    if let Some(RepoSelector::Identity(identity)) = command.context_repo.as_ref() {
        return Some(identity.clone());
    }
    match &command.action {
        CommandAction::Checkout { repo: RepoSelector::Identity(identity), .. } => Some(identity.clone()),
        CommandAction::UntrackRepo { repo: RepoSelector::Identity(identity) } => Some(identity.clone()),
        CommandAction::Refresh { repo: Some(RepoSelector::Identity(identity)) } => Some(identity.clone()),
        _ => None,
    }
}

/// The homes this host links, each asked through its front door for a blob this host's tiers miss.
struct LinkedHomes(std::sync::Weak<InProcessDaemon>);

#[async_trait::async_trait]
impl crate::blobs::BlobPeers for LinkedHomes {
    async fn read(&self, digest: &crate::blobs::BlobDigest) -> Result<Option<Vec<u8>>, String> {
        let Some(daemon) = self.0.upgrade() else { return Ok(None) };
        let calls = daemon.owner_calls()?;
        let homes: Vec<NodeId> = daemon.linked_homes().borrow().iter().filter(|home| *home != daemon.node_id()).cloned().collect();
        let mut failure = None;
        for home in homes {
            let action = CommandAction::QueryBlob { digest: digest.as_str().to_owned() };
            let call = CommandCall { command: Command::builder().action(action).build(), on_behalf_of: None };
            match calls.call(home.as_str(), call, &mut |_| {}).await {
                Called::Answered(value, _) => match *value {
                    CommandValue::Blob { content: Some(content) } => {
                        let bytes = base64::engine::general_purpose::STANDARD.decode(content).map_err(|error| error.to_string())?;
                        return Ok(Some(bytes));
                    }
                    CommandValue::Blob { content: None } => {}
                    other => failure = Some(format!("{home} answered a blob read with {other:?}")),
                },
                Called::Refused(reason)
                | Called::Incompatible(reason)
                | Called::Lost(reason)
                | Called::Unheard(reason)
                | Called::Unreachable(reason) => failure = Some(format!("{home}: {reason}")),
            }
        }
        match failure {
            Some(failure) => Err(failure),
            None => Ok(None),
        }
    }
}

/// How long a forwarded command's answer waits for this host's copies to hold what it wrote: a
/// followed home whose log stops arriving answers without them past this, rather than holding
/// the caller for good.
const HELD_BOUND: std::time::Duration = std::time::Duration::from_secs(30);

/// Resolves once this host's reads hold every write `written` names at a home they hold (#5113).
/// A home this host does not follow is not waited for, and copies that do not arrive within
/// [`HELD_BOUND`] are not either.
async fn held(reached: &dyn Reached, home: &str, written: Tokens) {
    let tokens: Tokens = written.iter().filter(|token| reached.holds(&token.home)).collect();
    if tokens.is_empty() {
        return;
    }
    if tokio::time::timeout(HELD_BOUND, reached.at_least(&tokens)).await.is_err() {
        tracing::warn!(%home, ?tokens, "answering a forwarded command before this host holds what it wrote at its home");
    }
}
