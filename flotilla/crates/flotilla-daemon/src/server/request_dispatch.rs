use std::{collections::BTreeSet, path::Path, sync::Arc, time::Duration};

use flotilla_agent::{AgentEntry, SharedAgentStateStore};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_engine_messages::outside::Connection;
use flotilla_protocol::{
    AgentHookEvent, By, Command, CommandAction, CommandCaller, CommandValue, DaemonEvent, DispatcherError, DispatcherErrorClass, Message,
    RepoSelector, Request, Response, SessionOpen,
};
use flotilla_resources::{convoy_reads, Artifact};
use flotilla_schema::by::asking;
use flotilla_store::load_metrics::{attributed, caller as reads_caller, inherit_or};
use tracing::{debug, warn, Instrument};

use super::{
    caller::{agent_caller, missing_crew_message},
    client_connection::QuerySubscriptions,
    remote_commands::RemoteCommandRouter,
};
use crate::artifact::{ArtifactBody, ArtifactPutInput, ArtifactService};
use crate::runtime::archive;

const INTERACTIVE_REQUEST_DEADLINE: Duration = Duration::from_secs(5);

/// The caller a client request's reads and store holds count for, unless the request names its
/// own: its route, or the command it executes.
fn client_route(request: &Request) -> &'static str {
    match request {
        Request::Shutdown => "client Shutdown",
        Request::ListRepos => "client ListRepos",
        Request::ArtifactPut { .. } => "client ArtifactPut",
        Request::ArtifactGet { .. } => "client ArtifactGet",
        Request::ArtifactList { .. } => "client ArtifactList",
        Request::ArchiveRead { .. } => "client ArchiveRead",
        Request::Execute { command, .. } => command.action.operation(),
        Request::Cancel { .. } => "client Cancel",
        Request::Refresh { .. } => "client Refresh",
        Request::AddRepo { .. } => "client AddRepo",
        Request::RemoveRepo { .. } => "client RemoveRepo",
        Request::ReplaySince { .. } => "client ReplaySince",
        Request::RecoverQueries { .. } => "client RecoverQueries",
        Request::SubscribeQueries { .. } => "client SubscribeQueries",
        Request::FetchMore { .. } => "client FetchMore",
        Request::SubscribeWait { .. } => "client SubscribeWait",
        Request::GetStatus => "client GetStatus",
        Request::AgentHook { .. } => "client AgentHook",
    }
}

fn is_interactive_request(request: &Request) -> bool {
    // SubscribeQueries registers interest before awaiting result sets, so a
    // cancelled setup could leave a live subscription after an error response.
    // FetchMore performs its side effect only after its last await.
    matches!(request, Request::Execute { command, .. } if command.action.is_query())
        || matches!(request, Request::ListRepos | Request::GetStatus | Request::FetchMore { .. } | Request::RecoverQueries { .. })
}

/// Whether `request` may change a record.
fn changes(request: &Request) -> bool {
    match request {
        Request::Execute { command, .. } => !command.action.is_query(),
        Request::Refresh { .. } | Request::AddRepo { .. } | Request::RemoveRepo { .. } => true,
        // A put is a crew's, known by its own session; a hook's is its terminal's.
        _ => false,
    }
}

fn absolute_crew_path(path: &Path, cwd: &str) -> std::path::PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        Path::new(cwd).join(path)
    }
}

/// What a caller is told when `request` outlives [`INTERACTIVE_REQUEST_DEADLINE`]: what was slow.
fn deadline_exceeded(request: &Request) -> String {
    match request {
        Request::Execute { command, .. } if matches!(command.action, CommandAction::QueryDaemonLogs { .. }) => format!(
            "reading the daemon's log took longer than {}s; a shorter --since reads less of it",
            INTERACTIVE_REQUEST_DEADLINE.as_secs()
        ),
        _ => format!(
            "{}{} took longer than {}s",
            flotilla_protocol::OUT_OF_TIME_PREFIX,
            client_route(request),
            INTERACTIVE_REQUEST_DEADLINE.as_secs()
        ),
    }
}

/// How a hook event's attachable identity is chosen.
#[derive(Clone, Copy)]
pub(super) enum HookIdentityPolicy {
    /// A native session ID already on record keeps its attachable.
    NativeSession,
    /// A transport that binds the caller to a terminal derives the attachable from it.
    PlacedTerminal,
}

pub(super) struct RequestDispatcher<'a> {
    daemon: &'a Arc<InProcessDaemon>,
    remote_command_router: &'a RemoteCommandRouter,
    agent_state_store: &'a SharedAgentStateStore,
    session_id: uuid::Uuid,
    query_subscriptions: QuerySubscriptions,
    caller: CommandCaller,
    hook_identity_policy: HookIdentityPolicy,
    /// The agent the client says it runs in, and who that makes its caller, once it changes
    /// something: a client that only reads leaves no session.
    agent: Option<SessionOpen>,
    agent_caller: tokio::sync::OnceCell<(CommandCaller, Option<Connection>)>,
    /// What this session's commands wrote: its queries read at least that far.
    written: flotilla_schema::reads::Written,
}

impl<'a> RequestDispatcher<'a> {
    #[cfg(test)]
    pub(super) fn new(
        daemon: &'a Arc<InProcessDaemon>,
        remote_command_router: &'a RemoteCommandRouter,
        agent_state_store: &'a SharedAgentStateStore,
        session_id: uuid::Uuid,
        query_subscriptions: QuerySubscriptions,
    ) -> Self {
        Self::new_with_caller(
            daemon,
            remote_command_router,
            agent_state_store,
            session_id,
            query_subscriptions,
            CommandCaller { by: By::NotKnown, ..CommandCaller::default() },
        )
    }

    pub(super) fn new_with_caller(
        daemon: &'a Arc<InProcessDaemon>,
        remote_command_router: &'a RemoteCommandRouter,
        agent_state_store: &'a SharedAgentStateStore,
        session_id: uuid::Uuid,
        query_subscriptions: QuerySubscriptions,
        caller: CommandCaller,
    ) -> Self {
        Self {
            daemon,
            remote_command_router,
            agent_state_store,
            session_id,
            query_subscriptions,
            caller,
            hook_identity_policy: HookIdentityPolicy::NativeSession,
            agent: None,
            agent_caller: tokio::sync::OnceCell::new(),
            written: flotilla_schema::reads::Written::new(),
        }
    }

    /// The client runs in the agent `agent` names, where its harness gives one.
    pub(super) fn run_by(mut self, agent: Option<SessionOpen>) -> Self {
        self.agent = agent;
        self
    }

    /// Who asks for `request`: the agent the client runs in, where it changes something.
    async fn asker(&self, request: &Request) -> Result<By, String> {
        let Some(agent) = self.agent.as_ref().filter(|_| changes(request)) else { return Ok(self.caller.by.clone()) };
        let connect = || agent_caller(self.daemon, &self.caller, agent.clone());
        Ok(self.agent_caller.get_or_try_init(connect).await?.0.by.clone())
    }

    /// The caller, as whoever asks for the request being served.
    fn asking_caller(&self) -> CommandCaller {
        CommandCaller { by: By::current(), ..self.caller.clone() }
    }

    /// Environment transport hooks cannot alias another native agent session.
    pub(super) fn with_placed_terminal_hooks(mut self) -> Self {
        self.hook_identity_policy = HookIdentityPolicy::PlacedTerminal;
        self
    }

    /// Its future is proved `Send` here, once: a caller's proof that went on into every request's
    /// future would pass the compiler's recursion limit.
    pub(super) fn dispatch(&self, id: u64, request: Request) -> futures::future::BoxFuture<'_, Message> {
        Box::pin(inherit_or(
            client_route(&request),
            self.written.collecting(async move {
                let by = match self.asker(&request).await {
                    Ok(by) => by,
                    Err(error) => return Message::error_response(id, error),
                };
                if is_interactive_request(&request) {
                    let exceeded = deadline_exceeded(&request);
                    // Attach queries resolve a plan; terminal creation happens after
                    // the client receives that plan, so cancellation cannot leave
                    // a half-created local terminal or session.
                    match tokio::time::timeout(INTERACTIVE_REQUEST_DEADLINE, asking(by, self.dispatch_inner(id, request))).await {
                        Ok(response) => response,
                        Err(_) => Message::error_response(id, exceeded),
                    }
                } else {
                    asking(by, self.dispatch_inner(id, request)).await
                }
            }),
        ))
    }

    async fn dispatch_request_shutdown(&self, id: u64, request: Request) -> Message {
        let Request::Shutdown = request else { return Message::error_response(id, "Shutdown request selected the wrong handler") };
        Message::ok_response(id, Response::Shutdown)
    }

    async fn dispatch_request_list_repos(&self, id: u64, request: Request) -> Message {
        let Request::ListRepos = request else { return Message::error_response(id, "ListRepos request selected the wrong handler") };
        match self.daemon.list_repos().await {
            Ok(repos) => Message::ok_response(id, Response::ListRepos(repos)),
            Err(e) => Message::error_response(id, e),
        }
    }

    async fn artifact_home_action(&self, node_id: &flotilla_protocol::NodeId, action: CommandAction) -> Result<CommandValue, String> {
        let finished = self.daemon.capture_completion();
        let command_id = self
            .remote_command_router
            .dispatch_execute_for_caller(
                Command { node_id: Some(node_id.clone()), provisioning_target: None, context_repo: None, action },
                Some(self.asking_caller()),
            )
            .await?;
        match finished.finished(command_id).await {
            Some(DaemonEvent::CommandFinished { result, .. }) => Ok(result),
            _ => Err("the daemon stopped before the artifact home command finished".into()),
        }
    }

    /// Which of the convoys `named` are of the calling crew's project, which its artifact reads
    /// are limited to; no other project's artifact is readable by a crew until principals exist
    /// (#3457). Each is read by name, wherever it is homed: a convoy that ended and retired is in
    /// no listing, and its artifacts are read after it has landed (#5151). An artifact whose
    /// convoy record is gone is in no project.
    async fn in_crew_project(
        &self,
        caller: &flotilla_protocol::CallerCrew,
        named: BTreeSet<String>,
    ) -> Result<BTreeSet<String>, DispatcherError> {
        let reads = self.daemon.lifecycle_reads();
        let project = convoy_reads::project_of(reads.as_ref(), &caller.convoy)?.ok_or("the calling crew's convoy is not readable")?;
        let mut within = BTreeSet::new();
        for name in named {
            if convoy_reads::project_of(reads.as_ref(), &name)?.as_ref() == Some(&project) {
                within.insert(name);
            }
        }
        Ok(within)
    }

    async fn dispatch_request_artifact_put(&self, id: u64, request: Request) -> Message {
        let Request::ArtifactPut { kind, subject, summary, media_type, source_path } = request else {
            return Message::error_response(id, "ArtifactPut request selected the wrong handler");
        };
        let result = Box::pin(async {
            let caller = self
                .caller
                .crew
                .as_ref()
                .ok_or_else(|| DispatcherError::new(DispatcherErrorClass::Forbidden, missing_crew_message("artifact put")))?;
            let subject = if kind == "decision-ledger" && subject.is_empty() { caller.convoy.clone() } else { subject };
            let settings = self.daemon.config_store().load_daemon_config()?;
            let blobs = self.remote_command_router.blob_store()?;
            let reads = self.daemon.resource_reads();
            let (artifacts, crews) = (reads.listed::<Artifact>(), self.daemon.lifecycle_reads());
            let namespace = self.daemon.provisioning_namespace().await;
            let service = ArtifactService { artifacts: &*artifacts, blobs: blobs.as_ref(), namespace: &namespace };
            let session = service.caller_session(crews.as_ref(), caller)?;
            // A crew's files are read where it runs: through its vessel's
            // agent on an SSH host (#3792).
            let runner = self
                .daemon
                .command_runner_for_session(&session)
                .await
                .ok_or_else(|| format!("artifact environment {} is unavailable", session.environment()))?
                .map_err(|error| format!("artifact environment {}: {error}", session.environment()))?;
            let source_path = absolute_crew_path(&source_path, session.cwd());
            let temporary = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
            runner.read_file_to(&source_path, temporary.path()).await?;
            if kind == "decision-ledger" && !summary.is_empty() {
                return Err(DispatcherError::new(DispatcherErrorClass::InvalidInput, "decision ledger summary is daemon-owned"));
            }
            let input = ArtifactPutInput::builder()
                .kind(kind)
                .subject(subject)
                .summary(summary)
                .media_type(media_type)
                .body(ArtifactBody::File(temporary.path().to_path_buf()))
                .build();
            // Validation and storage are the complete submission; settlement needs no forge write.
            let (name, spec) = service.prepare_put(crews.as_ref(), caller, input, &settings.artifact_retention_days).await?;
            let store = async {
                let target = self
                    .daemon
                    .resolve_existing_convoy_target(&CommandAction::QueryExplainConvoy {
                        namespace: Some(namespace.clone()),
                        name: caller.convoy.clone(),
                    })
                    .await?;
                let node_id = match target {
                    Some(target) => target.node_id,
                    None if self.daemon.has_authoritative_convoy(&caller.convoy).await? => self.daemon.node_id().clone(),
                    None => return Err("convoy home is unavailable for artifact put".to_string()),
                };
                let document = serde_json::json!({
                    "apiVersion": "flotilla.work/v1", "kind": "Artifact",
                    "metadata": { "name": name }, "spec": spec,
                });
                match self.artifact_home_action(&node_id, CommandAction::ResourceApply { namespace: namespace.clone(), document }).await? {
                    CommandValue::ResourceObject(_) => Ok(()),
                    CommandValue::Error { message } => Err(format!("artifact storage failed: {message}")),
                    other => Err(format!("unexpected artifact home result: {other:?}")),
                }
            };
            service.written(&spec, store.await)?;
            Ok::<_, DispatcherError>(Response::ArtifactPut {
                address: format!("artifact/{name}"),
                view_url: flotilla_config::artifact_view_url(&spec, &settings.blob_stores),
                digest: spec.digest,
            })
        })
        .await;
        match result {
            Ok(response) => Message::ok_response(id, response),
            Err(error) => Message::error_response(id, error),
        }
    }

    async fn dispatch_request_artifact_get(&self, id: u64, request: Request) -> Message {
        let Request::ArtifactGet { reference, destination_path } = request else {
            return Message::error_response(id, "ArtifactGet request selected the wrong handler");
        };
        let result = Box::pin(async {
            if let Some(caller) = self.caller.crew.as_ref() {
                let name = reference.strip_prefix("artifact/").unwrap_or(&reference);
                if name.split_once('/').is_some_and(|(namespace, _)| namespace != caller.namespace) {
                    return Err(DispatcherError::new(DispatcherErrorClass::Forbidden, "crew artifact reads cannot cross namespaces"));
                }
            } else if self.caller.via.is_some() {
                return Err(DispatcherError::new(
                    DispatcherErrorClass::Forbidden,
                    "a path names a file on this home, not on the caller's machine; read the artifact's content instead",
                ));
            }
            let blobs = self.remote_command_router.blob_store()?;
            let reads = self.daemon.resource_reads();
            let (artifacts, crews) = (reads.listed::<Artifact>(), self.daemon.lifecycle_reads());
            let namespace = self.daemon.provisioning_namespace().await;
            let service = ArtifactService { artifacts: &*artifacts, blobs: blobs.as_ref(), namespace: &namespace };
            let stores = self.daemon.config_store().load_daemon_config()?.blob_stores;
            let artifact = service.artifact_for_reference(&reference).await?;
            if let Some(caller) = self.caller.crew.as_ref() {
                // A crew reads an artifact of its own project, named by its address. A body named
                // by its digest is as before: the digest is the capability, and the artifact that
                // holds it may not have reached this home yet.
                if let Some(artifact) = artifact.as_ref() {
                    if self.in_crew_project(caller, BTreeSet::from([artifact.spec.convoy.clone()])).await?.is_empty() {
                        return Err(DispatcherError::new(
                            DispatcherErrorClass::Forbidden,
                            format!("artifact `{reference}` is outside this crew's project"),
                        ));
                    }
                }
            }
            let view_url = service.view_url(artifact.as_ref(), &reference, &stores);
            let (runner, destination_path) = if let Some(caller) = self.caller.crew.as_ref() {
                let session = service.caller_session(crews.as_ref(), caller)?;
                let runner = self
                    .daemon
                    .command_runner_for_session(&session)
                    .await
                    .ok_or_else(|| format!("artifact environment {} is unavailable", session.environment()))?
                    .map_err(|error| format!("artifact environment {}: {error}", session.environment()))?;
                (runner, absolute_crew_path(&destination_path, session.cwd()))
            } else {
                if !destination_path.is_absolute() {
                    return Err(DispatcherError::new(DispatcherErrorClass::InvalidInput, "operator artifact destination must be absolute"));
                }
                let runner = self.daemon.local_command_runner().ok_or("local artifact environment is unavailable")?;
                (runner, destination_path)
            };
            let temporary = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
            let size = service.get_to_file(&reference, temporary.path()).await?;
            runner.write_file_from(temporary.path(), &destination_path).await?;
            Ok::<_, DispatcherError>(Response::ArtifactGet { size, view_url })
        })
        .await;
        match result {
            Ok(response) => Message::ok_response(id, response),
            Err(error) => Message::error_response(id, error),
        }
    }

    async fn dispatch_request_artifact_list(&self, id: u64, request: Request) -> Message {
        let Request::ArtifactList { convoy, kind, subject } = request else {
            return Message::error_response(id, "ArtifactList request selected the wrong handler");
        };
        let result = Box::pin(async {
            let blobs = self.remote_command_router.blob_store()?;
            let reads = self.daemon.resource_reads();
            let artifacts = reads.listed::<Artifact>();
            let namespace = self.daemon.provisioning_namespace().await;
            let service = ArtifactService { artifacts: &*artifacts, blobs: blobs.as_ref(), namespace: &namespace };
            // A convoy is named here as to `convoy explain`, and one that is not found is refused:
            // an empty listing says it stored nothing (#5864).
            let convoy = match convoy {
                Some(name) => {
                    let typed = flotilla_store::ConvoyName::parse(&name);
                    let found = typed.lookup(self.daemon.lifecycle_reads().as_ref())?;
                    let missing = || DispatcherError::new(DispatcherErrorClass::Missing, format!("no convoy matches `{typed}`"));
                    Some(found.ok_or_else(missing)?.launch.name)
                }
                None => None,
            };
            let mut items = service.list(convoy.as_deref(), kind.as_deref(), subject.as_deref()).await?;
            if let Some(caller) = self.caller.crew.as_ref() {
                if let Some(convoy) = &convoy {
                    if self.in_crew_project(caller, BTreeSet::from([convoy.clone()])).await?.is_empty() {
                        let message = format!("convoy `{convoy}` is outside this crew's project");
                        return Err(DispatcherError::new(DispatcherErrorClass::Forbidden, message));
                    }
                }
                let project = self.in_crew_project(caller, items.iter().map(|item| item.spec.convoy.clone()).collect()).await?;
                items.retain(|item| project.contains(&item.spec.convoy));
            }
            let stores = self.daemon.config_store().load_daemon_config()?.blob_stores;
            let items = items
                .into_iter()
                .map(|item| {
                    let mut value = serde_json::to_value(item.to_k8s_object()).map_err(|error| error.to_string())?;
                    if let Some(url) = flotilla_config::artifact_view_url(&item.spec, &stores) {
                        value["view_url"] = serde_json::Value::String(url);
                    }
                    Ok::<_, String>(value)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<_, DispatcherError>(Response::ArtifactList { items })
        })
        .await;
        match result {
            Ok(response) => Message::ok_response(id, response),
            Err(error) => Message::error_response(id, error),
        }
    }

    async fn dispatch_request_archive_read(&self, id: u64, request: Request) -> Message {
        let Request::ArchiveRead { kind, name, home } = request else {
            return Message::error_response(id, "ArchiveRead request selected the wrong handler");
        };
        let result = Box::pin(async {
            if self.caller.crew.is_some() {
                return Err(DispatcherError::new(DispatcherErrorClass::Forbidden, "archive reads are for operators"));
            }
            let registry = crate::runtime::decided_registry().map_err(|error| format!("decided store registry: {error:?}"))?;
            let targets = archive::targets(crate::blobs::FleetStore::connect_all(&self.daemon.config_store().load_daemon_config()?)?);
            let home = home.unwrap_or_else(|| self.daemon.node_id().as_str().to_owned());
            match archive::read_by_name(&targets, &registry, &kind, &name, &home).await {
                Ok(Some(resource)) => Ok(Response::ArchiveRead { resource }),
                Ok(None) => Err(DispatcherError::new(DispatcherErrorClass::Missing, format!("no archived {kind} {name} homed at {home}"))),
                Err(error) => Err(DispatcherError::from(error)),
            }
        })
        .await;
        match result {
            Ok(response) => Message::ok_response(id, response),
            Err(error) => Message::error_response(id, error),
        }
    }

    async fn dispatch_request_execute(&self, id: u64, request: Request) -> Message {
        let Request::Execute { command, request_key, trace_context } = request else {
            return Message::error_response(id, "Execute request selected the wrong handler");
        };
        self.execute_traced(id, command, request_key).instrument(flotilla_tracing::receive(&trace_context)).await
    }

    async fn execute_traced(&self, id: u64, command: Command, request_key: Option<String>) -> Message {
        if command.action.is_query() {
            // Query commands: execute synchronously (local or remote)
            // and return the result directly as a QueryResult.
            self.daemon.reached().at_least(&self.written.tokens()).await;
            match self.remote_command_router.dispatch_query(command, self.session_id).await {
                Ok(value) => Message::ok_response(id, Response::QueryResult { command_id: 0, value }),
                Err(e) => Message::error_response(id, e),
            }
        } else {
            // Non-query commands: existing dispatch path
            let caller = self.asking_caller();
            let start = matches!(command.action, CommandAction::ConvoyStart { .. } | CommandAction::ConvoyCreate { .. });
            let execute = self.remote_command_router.dispatch_execute_for_caller_typed(command, Some(caller.clone()));
            match self.daemon.execute_keyed(request_key.as_deref(), Some(&caller), execute).await {
                Ok(command_id) => {
                    if start {
                        self.daemon.start_for_session(self.session_id, command_id);
                    }
                    Message::ok_response(id, Response::Execute { command_id })
                }
                Err(e) => Message::error_response(id, e),
            }
        }
    }

    async fn dispatch_request_cancel(&self, id: u64, request: Request) -> Message {
        let Request::Cancel { command_id } = request else {
            return Message::error_response(id, "Cancel request selected the wrong handler");
        };
        match self.remote_command_router.dispatch_cancel_typed(command_id).await {
            Ok(()) => Message::ok_response(id, Response::Cancel),
            Err(e) => Message::error_response(id, e),
        }
    }

    async fn dispatch_request_refresh(&self, id: u64, request: Request) -> Message {
        let Request::Refresh { repo } = request else { return Message::error_response(id, "Refresh request selected the wrong handler") };
        let command = Command {
            node_id: None,
            provisioning_target: None,
            context_repo: None,
            action: CommandAction::Refresh { repo: Some(RepoSelector::Path(repo)) },
        };
        match self.daemon.execute_for_caller_typed(command, None).await {
            Ok(_) => Message::ok_response(id, Response::Refresh),
            Err(e) => Message::error_response(id, e),
        }
    }

    async fn dispatch_request_add_repo(&self, id: u64, request: Request) -> Message {
        let Request::AddRepo { path } = request else { return Message::error_response(id, "AddRepo request selected the wrong handler") };
        let command =
            Command { node_id: None, provisioning_target: None, context_repo: None, action: CommandAction::TrackRepoPath { path } };
        match self.daemon.execute_for_caller_typed(command, None).await {
            Ok(_) => Message::ok_response(id, Response::AddRepo),
            Err(e) => Message::error_response(id, e),
        }
    }

    async fn dispatch_request_remove_repo(&self, id: u64, request: Request) -> Message {
        let Request::RemoveRepo { path } = request else {
            return Message::error_response(id, "RemoveRepo request selected the wrong handler");
        };
        let command = Command {
            node_id: None,
            provisioning_target: None,
            context_repo: None,
            action: CommandAction::UntrackRepo { repo: RepoSelector::Path(path) },
        };
        match self.daemon.execute_for_caller_typed(command, None).await {
            Ok(_) => Message::ok_response(id, Response::RemoveRepo),
            Err(e) => Message::error_response(id, e),
        }
    }

    async fn dispatch_request_replay_since(&self, id: u64, request: Request) -> Message {
        let Request::ReplaySince { last_seen } = request else {
            return Message::error_response(id, "ReplaySince request selected the wrong handler");
        };
        let last_seen = last_seen.into_iter().map(|entry| (entry.stream, entry.seq)).collect();
        match self.daemon.replay_since(&last_seen).await {
            Ok(events) => Message::ok_response(id, Response::ReplaySince(events)),
            Err(e) => Message::error_response(id, e),
        }
    }

    async fn dispatch_request_subscribe_queries(&self, id: u64, request: Request) -> Message {
        let Request::SubscribeQueries { queries } = request else {
            return Message::error_response(id, "SubscribeQueries request selected the wrong handler");
        };
        // Register interest before computing the replay so no event
        // between the two is dropped; the client ignores any stale
        // delta that races ahead of the replayed result set.
        {
            let mut subscriptions = self.query_subscriptions.write().expect("query subscriptions lock poisoned");
            *subscriptions = queries.iter().map(|cursor| cursor.query.clone()).collect();
        }
        match self.daemon.subscribe_queries(self.session_id, &queries).await {
            Ok(events) => Message::ok_response(id, Response::SubscribeQueries(events)),
            Err(e) => Message::error_response(id, e),
        }
    }

    async fn dispatch_request_recover_queries(&self, id: u64, queries: &[flotilla_protocol::QueryCursor]) -> Message {
        let subscribed = {
            let subscriptions = self.query_subscriptions.read().expect("query subscriptions lock poisoned");
            queries.iter().all(|cursor| subscriptions.contains(&cursor.query))
        };
        if !subscribed {
            return Message::error_response(
                id,
                DispatcherError::new(DispatcherErrorClass::InvalidInput, "query is not subscribed on this connection"),
            );
        }
        match self.daemon.recover_queries(queries).await {
            Ok(events) => Message::ok_response(id, Response::RecoverQueries(events)),
            Err(error) => Message::error_response(id, error),
        }
    }

    async fn dispatch_request_fetch_more(&self, id: u64, request: Request) -> Message {
        let Request::FetchMore { query } = request else {
            return Message::error_response(id, "FetchMore request selected the wrong handler");
        };
        let subscribed = self.query_subscriptions.read().expect("query subscriptions lock poisoned").contains(&query);
        if !subscribed {
            Message::error_response(
                id,
                DispatcherError::new(DispatcherErrorClass::InvalidInput, format!("query is not subscribed on this connection: {query}")),
            )
        } else {
            match self.daemon.fetch_more(&query).await {
                Ok(()) => Message::ok_response(id, Response::FetchMore),
                Err(e) => Message::error_response(id, e),
            }
        }
    }

    async fn dispatch_request_subscribe_wait(&self, id: u64, request: Request) -> Message {
        let Request::SubscribeWait { subscription } = request else {
            return Message::error_response(id, "SubscribeWait request selected the wrong handler");
        };
        match self.daemon.subscribe_wait(self.session_id, subscription).await {
            Ok(subscription_id) => Message::ok_response(id, Response::WaitSubscribed { subscription_id }),
            Err(error) => Message::error_response(id, error),
        }
    }

    async fn dispatch_request_get_status(&self, id: u64, request: Request) -> Message {
        let Request::GetStatus = request else { return Message::error_response(id, "GetStatus request selected the wrong handler") };
        match self.daemon.get_status().await {
            Ok(status) => Message::ok_response(id, Response::GetStatus(status)),
            Err(e) => Message::error_response(id, e),
        }
    }

    async fn dispatch_request_agent_hook(&self, id: u64, request: Request) -> Message {
        let Request::AgentHook { event } = request else {
            return Message::error_response(id, "AgentHook request selected the wrong handler");
        };
        match handle_agent_hook(self.agent_state_store, self.hook_identity_policy, Some(Arc::clone(self.daemon)), event).await {
            Ok(()) => Message::ok_response(id, Response::AgentHook),
            Err(e) => {
                warn!(err = %e, "failed to process agent hook event");
                Message::error_response(id, e)
            }
        }
    }

    async fn dispatch_inner(&self, id: u64, request: Request) -> Message {
        match request {
            request @ Request::Shutdown => Box::pin(self.dispatch_request_shutdown(id, request)).await,
            request @ Request::ListRepos => Box::pin(self.dispatch_request_list_repos(id, request)).await,
            request @ Request::ArtifactPut { .. } => Box::pin(self.dispatch_request_artifact_put(id, request)).await,
            request @ Request::ArtifactGet { .. } => Box::pin(self.dispatch_request_artifact_get(id, request)).await,
            request @ Request::ArtifactList { .. } => Box::pin(self.dispatch_request_artifact_list(id, request)).await,
            request @ Request::ArchiveRead { .. } => Box::pin(self.dispatch_request_archive_read(id, request)).await,
            request @ Request::Execute { .. } => Box::pin(self.dispatch_request_execute(id, request)).await,
            request @ Request::Cancel { .. } => Box::pin(self.dispatch_request_cancel(id, request)).await,
            request @ Request::Refresh { .. } => Box::pin(self.dispatch_request_refresh(id, request)).await,
            request @ Request::AddRepo { .. } => Box::pin(self.dispatch_request_add_repo(id, request)).await,
            request @ Request::RemoveRepo { .. } => Box::pin(self.dispatch_request_remove_repo(id, request)).await,
            request @ Request::ReplaySince { .. } => Box::pin(self.dispatch_request_replay_since(id, request)).await,
            Request::RecoverQueries { queries } => Box::pin(self.dispatch_request_recover_queries(id, &queries)).await,
            request @ Request::SubscribeQueries { .. } => Box::pin(self.dispatch_request_subscribe_queries(id, request)).await,
            request @ Request::FetchMore { .. } => Box::pin(self.dispatch_request_fetch_more(id, request)).await,
            request @ Request::SubscribeWait { .. } => Box::pin(self.dispatch_request_subscribe_wait(id, request)).await,
            request @ Request::GetStatus => Box::pin(self.dispatch_request_get_status(id, request)).await,
            request @ Request::AgentHook { .. } => Box::pin(self.dispatch_request_agent_hook(id, request)).await,
        }
    }
}

/// Record one agent hook event: the agent state store entry and, for a managed terminal,
/// its attention. The framed `AgentHook` request and the router's hook routes share it.
pub(super) async fn handle_agent_hook(
    agent_state_store: &SharedAgentStateStore,
    hook_identity_policy: HookIdentityPolicy,
    daemon: Option<std::sync::Arc<InProcessDaemon>>,
    event: AgentHookEvent,
) -> Result<(), String> {
    let hook = agent_hook(agent_state_store, hook_identity_policy, daemon, event);
    attributed(reads_caller(crate::agent_attention::AGENT_HOOKS), hook).await
}

async fn agent_hook(
    agent_state_store: &SharedAgentStateStore,
    hook_identity_policy: HookIdentityPolicy,
    daemon: Option<std::sync::Arc<InProcessDaemon>>,
    mut event: AgentHookEvent,
) -> Result<(), String> {
    // The usage windows the harness reported (#5045) are telemetry about the crew's account, held
    // in memory for `/metrics`; a status line reports nothing else, and runs far more often than
    // any hook, so it takes no other path.
    if let Some((daemon, terminal)) = daemon.as_ref().zip(event.terminal.as_ref()).filter(|_| !event.usage.is_empty()) {
        let item = flotilla_agent::hooks::hook_harness_name(&event.harness);
        let recorded = crate::account_usage::record_terminal_usage(daemon, &terminal.namespace, &terminal.session_name, item, &event.usage);
        if let Err(error) = recorded.await {
            debug!(session = %terminal.session_name, %error, "failed to record reported usage");
        }
    }
    if event.hook_event.as_deref() == Some(flotilla_agent::hooks::CLAUDE_CODE_STATUS_LINE) {
        return Ok(());
    }
    let primitives = daemon.as_ref().map(|daemon| daemon.message_primitives());
    use flotilla_protocol::AgentEventType;

    // Older notify clients allocate a candidate UUID on every invocation.
    // The managed TerminalSession, rather than that candidate or a legacy
    // native-session index entry, owns Codex hook attribution.
    let managed_codex = event.harness == flotilla_protocol::AgentHarness::Codex && event.terminal.is_some();
    if managed_codex {
        event.attachable_id = flotilla_agent::attachable::terminal_hook_id(None, event.terminal.as_ref());
    }

    tracing::info!(
        harness = ?event.harness,
        event_type = ?event.event_type,
        attachable_id = %event.attachable_id,
        session_id = ?event.session_id,
        "received agent hook event"
    );

    {
        let mut store = agent_state_store.lock().map_err(|_| "agent state store lock poisoned".to_string())?;

        let attachable_id = if matches!(hook_identity_policy, HookIdentityPolicy::PlacedTerminal) && event.terminal.is_some() {
            // A transport-bound crew hook cannot alias another agent through
            // a caller-supplied native session ID or attachable ID.
            flotilla_agent::attachable::terminal_hook_id(None, event.terminal.as_ref())
        } else if let Some(ref sid) = event.session_id {
            if managed_codex {
                // Fold a pre-fix unmanaged candidate into the managed shim.
                // Unknown notifications are NoChange and must leave the registry intact.
                if event.event_type != AgentEventType::NoChange {
                    if let Some(existing) = store.lookup_by_session_id(sid).cloned().filter(|id| id != &event.attachable_id) {
                        store.remove(&existing);
                    }
                }
                event.attachable_id.clone()
            } else if let Some(existing) = store.lookup_by_session_id(sid) {
                existing.clone()
            } else {
                event.attachable_id.clone()
            }
        } else {
            event.attachable_id.clone()
        };

        let changed = if event.event_type == AgentEventType::Ended {
            store.remove(&attachable_id);
            true
        } else if let Some(status) = event.event_type.to_status() {
            let now = u64::try_from(flotilla_resources::clock::now().timestamp()).unwrap_or_default();
            let existing = store.get(&attachable_id);
            // TODO(#393): persist event.cwd for CliAgentProvider correlation
            let entry = AgentEntry {
                harness: event.harness.clone(),
                status,
                model: event.model.clone().or_else(|| existing.and_then(|e| e.model.clone())),
                transcript_path: event
                    .transcript_path
                    .clone()
                    .or_else(|| existing.filter(|e| e.session_id == event.session_id).and_then(|e| e.transcript_path.clone())),
                session_title: existing.and_then(|e| e.session_title.clone()),
                session_id: event.session_id.clone(),
                last_event_epoch_secs: now,
            };
            store.upsert(attachable_id, entry);
            true
        } else if let Some(existing) = store.get(&attachable_id).cloned() {
            if let Some(path) = event.transcript_path.clone() {
                store.upsert(attachable_id, AgentEntry { transcript_path: Some(path), ..existing });
                true
            } else {
                false
            }
        } else {
            false
        };

        if changed {
            store.save()?;
        } else {
            // Keep the legacy observer path a no-op when it has no control-plane identity.
        }
    }

    let Some(terminal) = event.terminal.clone() else { return Ok(()) };
    // A hook names its session; what it reports is of the launch running there (#5189).
    let now = daemon.as_ref().map(|daemon| daemon.clock().now());
    let launch = match daemon.as_ref() {
        Some(daemon) => crate::agent_attention::current_launch(daemon.lifecycle_reads(), &terminal.session_name).await,
        None => Ok(None),
    };
    // What the agent's AgentSession does not record of its progress, this daemon keeps in memory
    // for its stall check and delivery confirmation (#3108).
    // A notification that reports no change is not evidence the hooks are wired.
    let crew = launch.as_ref().ok().and_then(|launch| launch.as_ref()?.crew_id());
    if let Some(((daemon, now), crew)) = daemon.as_ref().zip(now).zip(crew).filter(|_| event.event_type != AgentEventType::NoChange) {
        let progress = daemon.crew_progress();
        progress.hook(crew, now);
        if event.event_type == AgentEventType::ToolActive {
            progress.tool(crew, now);
        }
        if event.hook_event.as_deref() == Some("UserPromptSubmit") {
            progress.prompt_submit(crew, now, event.prompt.as_deref());
        }
    }
    // Its asks and what they leave the crew doing are one step: agents side by side report side by side.
    let _turn = match daemon.as_ref().zip(crew) {
        Some((daemon, crew)) => Some(daemon.crew_progress().hook_turn(crew).await),
        None => None,
    };
    let ended = event.prompt_id.as_deref().filter(|_| matches!(event.event_type, AgentEventType::Idle | AgentEventType::Interrupted));
    if let Some(((daemon, crew), prompt)) = daemon.as_ref().zip(crew).zip(ended) {
        daemon.crew_progress().turn_ended(crew, prompt);
    }
    // A turn's end (the Stop hook) inspects the checkouts it worked in (#3108).
    if event.event_type == AgentEventType::Idle && event.hook_event.as_deref() == Some("Stop") {
        if let Some(daemon) = daemon.as_ref() {
            daemon.inspect_after_turn(&terminal.namespace, &terminal.session_name);
        }
    }
    let mut answered = false;
    if let Some((daemon, launch)) = daemon.as_ref().zip(launch.as_ref().ok().and_then(Option::as_ref)) {
        let terminals = daemon.lifecycle_reads();
        let terminals = terminals.terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::HOOKS)?;
        crate::agent_attention::observe_own_runs(terminals, &launch.name, &event);
        answered = crate::agent_attention::observe_asks(terminals, &launch.name, &mut event);
    }
    if let Some((daemon, primitives)) = daemon.as_ref().zip(primitives) {
        let recorded = match launch {
            Ok(launch) => record_hook_observation(daemon.lifecycle_reads(), &primitives, launch.as_ref(), &event).await,
            Err(error) => Err(error),
        };
        if let Err(error) = recorded {
            // Activity is an additional observer. Its store/join errors must not
            // suppress the established agent registry and terminal attention path.
            tracing::warn!(session = %terminal.session_name, %error, "failed to record agent session activity");
        }
    }
    let state = match event.event_type {
        AgentEventType::Active | AgentEventType::ToolActive => flotilla_resources::TerminalAttentionState::Working,
        AgentEventType::Idle | AgentEventType::Started => flotilla_resources::TerminalAttentionState::Idle,
        AgentEventType::WaitingForPermission => flotilla_resources::TerminalAttentionState::NeedsInput,
        // The turn that waited at the prompt is over, and nothing else says so.
        AgentEventType::Interrupted if answered => flotilla_resources::TerminalAttentionState::Idle,
        // Interrupted changes only the gated AgentSession observation; preserve legacy terminal attention.
        AgentEventType::Ended | AgentEventType::NoChange | AgentEventType::Interrupted => return Ok(()),
    };
    // What this home observes of its launches is its own: a daemon with no engine has none.
    let Some(daemon) = daemon.as_ref() else { return Ok(()) };
    let reads = daemon.lifecycle_reads();
    crate::agent_attention::observe_hook_attention(
        reads.terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::HOOKS)?,
        &terminal.session_name,
        state,
    )
}

/// Records what a hook reports of the AgentSession of `launch`, its session's current launch here, change-only, keeping duplicate hooks
/// off the store and blocking pool: its activity, and the harness and thread the harness names in
/// its session id, unless the hook is of a session's end. The machine's gate remains authoritative across races.
pub(super) async fn record_hook_observation(
    reads: std::sync::Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
    primitives: &flotilla_engine_messages::MessagePrimitives,
    launch: Option<&flotilla_resources::terminal_records::TerminalRecord>,
    event: &AgentHookEvent,
) -> Result<(), String> {
    use flotilla_protocol::AgentEventType;
    use flotilla_state_machines::machines::agent_session::Activity;
    let activity = match event.event_type {
        AgentEventType::Active | AgentEventType::ToolActive => Some(Activity::Working),
        AgentEventType::WaitingForPermission => Some(Activity::NeedsInput),
        AgentEventType::Idle => Some(Activity::Idle),
        AgentEventType::Interrupted => Some(Activity::Interrupted),
        AgentEventType::Started | AgentEventType::Ended | AgentEventType::NoChange => None,
    };
    let activity = activity.zip(event.hook_event.as_deref());
    // An ending names no thread: a session that ran was named by its start and by each prompt. A
    // harness stopped before it loaded the thread it was resuming ends a session that never was,
    // under an id with no transcript, which must not replace the crew's thread (#5473).
    let named = event.session_id.as_deref().filter(|_| event.event_type != AgentEventType::Ended);
    let identity = flotilla_agent::hooks::hook_harness_name(&event.harness).zip(named);
    let Some(terminal) = event.terminal.as_ref() else { return Ok(()) };
    if activity.is_none() && identity.is_none() {
        return Ok(());
    }
    // A hook token can outlive its launch, so an observation never creates an orphan record for a
    // session with no launch here.
    let launch = launch.ok_or_else(|| format!("terminal session {} has no launch here", terminal.session_name))?;
    crate::agent_attention::record_agent_session(reads, primitives, launch, activity, observed_stop(event), identity).await
}

/// The harness's stop notice a hook carried (#4906), with the reset time the notice states, read
/// against this daemon's clock: a notice states its reset as a time of day, or a date without a
/// year.
fn observed_stop(event: &AgentHookEvent) -> Option<flotilla_state_machines::machines::agent_session::ObservedStop> {
    let notice = event.stop_notice.as_deref()?;
    let resets_at = flotilla_agent::hooks::stop_notice_resets_at(notice, flotilla_resources::clock::now());
    Some(flotilla_state_machines::machines::agent_session::ObservedStop {
        notice: notice.to_owned(),
        resets_at: resets_at.map(|at| flotilla_schema::Timestamp::from_datetime(&at)),
    })
}
