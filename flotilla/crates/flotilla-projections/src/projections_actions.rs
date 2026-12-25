//! Query conversion, enrichment, and resource watch commands.
//!
//! Handlers read the read models and resource surface the composition root hands them.
use std::collections::HashMap;
use std::sync::Arc;

use flotilla_config::ConfigStore;
use flotilla_protocol::Command;
use flotilla_protocol::CommandAction;
use flotilla_protocol::CommandValue;
use flotilla_protocol::CrewStallsResponse;
use flotilla_protocol::DaemonEvent;
use flotilla_protocol::DispatchQueueResponse;
use flotilla_protocol::NodeId;
use flotilla_protocol::ResourceCursor;
use flotilla_protocol::ResourceRecordType;
use flotilla_resources::Clock;
use flotilla_resources::IssueSourceResolution;
use flotilla_resources::IssueSourceUnavailable;
use flotilla_resources::ProjectSpec;
use flotilla_resources::Repository;
use flotilla_resources::ResourceError;
use flotilla_store::resolve_project_issue_sources;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::read_projections;
use flotilla_protocol::RepoIdentity;
fn empty_repo_identity() -> RepoIdentity {
    RepoIdentity { authority: String::new(), path: String::new() }
}
use crate::resource_explain::resource_read_envelope;
use crate::resource_explain::resource_record;
use crate::resource_explain::run_resource_watch_command;
use crate::resource_explain::ResourceWatchCommandContext;
use flotilla_daemon_api::event_sink::EventSink;

/// The queries answered from the read models alone, and the resource watch. The composition root
/// answers the queries that need its host facts, providers or crew itself.
pub struct ProjectionsActions<'a> {
    /// The read models the queries answer from.
    pub read: read_projections::ReadProjections<'a>,
    /// The provisioning namespace the queries read.
    pub namespace: String,
    /// The open attentions crew stalls read.
    pub attentions: &'a dyn flotilla_resources::attentions::Attentions,
    /// The generic resource read surface the resource verbs and views read.
    pub resource_reads: &'a flotilla_read_surface::ResourceReads,
    /// The ManifestRoots the views read (#3824 layer 2c).
    pub manifest_roots: &'a dyn flotilla_resources::manifest_roots::ManifestRoots,
    pub event_sink: &'a Arc<dyn EventSink>,
    pub node_id: &'a NodeId,
    pub clock: &'a Arc<dyn Clock>,
    pub config: &'a Arc<ConfigStore>,
    pub active_commands: &'a Arc<Mutex<HashMap<u64, CancellationToken>>>,
}

impl ProjectionsActions<'_> {
    pub async fn execute_action_resource_watch(&self, id: u64, command: &Command, command_node_id: &NodeId) -> Result<u64, String> {
        let command_node_id = command_node_id.clone();
        if let CommandAction::ResourceWatch { namespace, kind, name, include_replicas, cursor } = command.action.clone() {
            let repo_identity = empty_repo_identity();
            let description = format!("watch resource {namespace}/{kind}");
            let token = CancellationToken::new();
            {
                let mut guard = self.active_commands.lock().await;
                guard.insert(id, token.clone());
            }
            self.event_sink.emit(DaemonEvent::CommandStarted {
                command_id: id,
                node_id: command_node_id.clone(),
                repo_identity: repo_identity.clone(),
                repo: None,
                description,
            });

            let reads = self.resource_reads.clone();
            let event_sink = self.event_sink.clone();
            let active_ref = Arc::clone(self.active_commands);
            tokio::spawn(async move {
                let result = run_resource_watch_command(
                    ResourceWatchCommandContext::builder()
                        .reads(reads)
                        .namespace(namespace)
                        .kind(kind)
                        .maybe_name(name)
                        .include_replicas(include_replicas)
                        .maybe_cursor(cursor)
                        .command_id(id)
                        .node_id(command_node_id.clone())
                        .repo_identity(repo_identity.clone())
                        .event_sink(event_sink.clone())
                        .token(token)
                        .build(),
                )
                .await;
                active_ref.lock().await.remove(&id);
                event_sink.emit(DaemonEvent::CommandFinished {
                    command_id: id,
                    node_id: command_node_id,
                    repo_identity,
                    repo: None,
                    result,
                    ran_at: None,
                });
            });
            return Ok(id);
        }
        Err("ResourceWatch action selected the wrong handler".to_string())
    }
}

impl ProjectionsActions<'_> {
    /// The cascade project `name` resolves its crew through.
    pub async fn explain_project(&self, name: &str) -> Result<serde_json::Value, String> {
        let project = self
            .resource_reads
            .keyed::<flotilla_resources::Project>()
            .get(&self.namespace, name)
            .await
            .map_err(|error| error.to_string())?;
        let sources = flotilla_store::CascadeSources {
            projects: self.resource_reads.keyed(),
            designations: self.resource_reads.keyed(),
            crew_defaults: self.resource_reads.queried(),
        };
        let cascade = sources.cascade(&self.namespace, name, &project.spec).await.map_err(|error| error.to_string())?;
        Ok(serde_json::json!({ "namespace": self.namespace, "project": name, "cascade": cascade }))
    }

    /// The dispatch queue of `project`, or of every project.
    pub async fn dispatch_queue(&self, project: Option<&str>) -> Result<DispatchQueueResponse, String> {
        let projects = self.resource_reads.listed::<flotilla_resources::Project>();
        read_projections::ReadProjections::dispatch_queue(&*projects, &self.namespace, project, flotilla_resources::clock::now()).await
    }

    /// The fleet's stalled crew work.
    pub async fn crew_stalls(&self, full: bool) -> Result<CrewStallsResponse, String> {
        read_projections::ReadProjections::crew_stalls(
            &self.read.reads,
            self.read.lifecycles,
            self.attentions,
            &self.namespace,
            full,
            self.clock.now(),
        )
        .await
    }

    pub async fn execute_query(&self, command: Command) -> Result<CommandValue, String> {
        use CommandAction;
        match &command.action {
            CommandAction::QueryExplainProject { name } => match self.explain_project(name).await {
                Ok(explanation) => Ok(CommandValue::ProjectExplanation(explanation)),
                Err(message) => Ok(CommandValue::Error { message }),
            },
            CommandAction::QueryProjectList {} => {
                match read_projections::ReadProjections::list_projects(&self.read.reads, &self.namespace, self.clock.now()).await {
                    Ok(v) => Ok(CommandValue::ProjectList(Box::new(v))),
                    Err(message) => Ok(CommandValue::Error { message }),
                }
            }
            CommandAction::QueryDispatchQueue { project } => match self.dispatch_queue(project.as_deref()).await {
                Ok(v) => Ok(CommandValue::DispatchQueue(Box::new(v))),
                Err(message) => Ok(CommandValue::Error { message }),
            },
            CommandAction::QueryFulfilmentList {} => match self.read.fulfilment_list(&self.namespace).await {
                Ok(v) => Ok(CommandValue::FulfilmentList(Box::new(v))),
                Err(message) => Ok(CommandValue::Error { message }),
            },
            CommandAction::QueryFleetList { project, crew_id, convoy } => {
                match self.read.fleet_request(&self.namespace, project.as_deref(), crew_id.as_deref(), convoy.as_deref()).await {
                    Ok(v) => Ok(CommandValue::FleetList(Box::new(v))),
                    Err(message) => Ok(CommandValue::Error { message }),
                }
            }
            CommandAction::QueryCrewStalls { full } => match self.crew_stalls(*full).await {
                Ok(value) => Ok(CommandValue::CrewStalls(Box::new(value))),
                Err(message) => Ok(CommandValue::Error { message }),
            },
            CommandAction::QueryDaemonLogs { query } => {
                let generations = self.config.load_daemon_config()?.logging.generations;
                let state_dir = self.config.state_dir().as_path().to_path_buf();
                let query = query.clone();
                let read_result =
                    tokio::task::spawn_blocking(move || flotilla_config::log_file::read_daemon_logs(&state_dir, generations, &query))
                        .await
                        .map_err(|error| format!("daemon log reader task failed: {error}"))?;
                match read_result {
                    Ok(lines) => Ok(CommandValue::DaemonLogs { lines }),
                    Err(message) => Ok(CommandValue::Error { message }),
                }
            }
            CommandAction::QueryResourceList { namespace, kind, include_replicas } => {
                let listed = if *include_replicas {
                    self.resource_reads.list_including_replicas(namespace, kind).await
                } else {
                    self.resource_reads.list(namespace, kind).await
                };
                match listed {
                    Ok(v) => {
                        let resource_version = v.value["metadata"]["resourceVersion"].as_str().unwrap_or_default().to_string();
                        let generation = v.value["metadata"]["generation"].as_str().map(ToOwned::to_owned);
                        let records = v.value["items"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .cloned()
                            .map(|object| resource_record(ResourceRecordType::Current, object, self.node_id))
                            .collect();
                        Ok(CommandValue::ResourceRead(Box::new(resource_read_envelope(
                            v.kind,
                            v.plural,
                            v.namespace,
                            ResourceCursor::from_position(resource_version, generation),
                            records,
                        ))))
                    }
                    Err(error) => Ok(CommandValue::Error { message: error.to_string() }),
                }
            }
            CommandAction::QueryManifestRoots { namespace } => match self.manifest_roots.roots(namespace).await {
                Ok(roots) => {
                    let records = roots
                        .into_iter()
                        .map(|root| {
                            let object = serde_json::json!({
                                "apiVersion": "flotilla.work/v1",
                                "kind": "ManifestRoot",
                                "metadata": { "name": root.name, "namespace": namespace },
                                "spec": root.spec,
                                "status": root.status,
                            });
                            resource_record(ResourceRecordType::Current, object, self.node_id)
                        })
                        .collect();
                    Ok(CommandValue::ResourceRead(Box::new(resource_read_envelope(
                        "ManifestRoot".into(),
                        "manifestroots".into(),
                        namespace.clone(),
                        ResourceCursor::from_position(String::new(), None),
                        records,
                    ))))
                }
                Err(message) => Ok(CommandValue::Error { message }),
            },
            CommandAction::QueryResourceGet { namespace, kind, name } => {
                // Take the collection cursor before reading the object. A
                // concurrent mutation can then be replayed (at worst as a
                // duplicate) instead of being hidden behind a newer cursor.
                let position = match self.resource_reads.position(kind).await {
                    Ok(position) => position,
                    Err(error) => return Ok(CommandValue::Error { message: error.to_string() }),
                };
                let visible = match self.resource_reads.get_including_replicas(namespace, kind, name).await {
                    Ok(object) => object,
                    Err(ResourceError::NotFound { .. }) => {
                        return Ok(CommandValue::Error { message: format!("resource {kind}/{namespace}/{name} not found") });
                    }
                    Err(error) => return Ok(CommandValue::Error { message: error.to_string() }),
                };
                let (resource_version, generation) = (position, None);
                let mut value = visible.value;
                if visible.kind == "Project" {
                    match serde_json::from_value::<ProjectSpec>(value["spec"].clone()) {
                        Ok(spec) => {
                            match resolve_project_issue_sources(&*self.resource_reads.keyed::<Repository>(), namespace, &spec).await {
                                IssueSourceResolution::Available { bindings } => {
                                    value["resolvedIssueSources"] = serde_json::Value::Array(
                                        bindings
                                            .into_iter()
                                            .map(|binding| {
                                                serde_json::json!({
                                                    "service": binding.source.service,
                                                    "scope": binding.source.scope,
                                                    "alias": binding.alias,
                                                    "creatable": binding.creatable,
                                                })
                                            })
                                            .collect(),
                                    );
                                }
                                IssueSourceResolution::Unavailable(reason) => {
                                    value["resolvedIssueSources"] = serde_json::Value::Array(Vec::new());
                                    let message = match reason {
                                        IssueSourceUnavailable::RepositoryUnavailable { repository, message } => {
                                            format!("repository {repository}: {message}")
                                        }
                                        IssueSourceUnavailable::InvalidBindings { message } => message,
                                        IssueSourceUnavailable::NoIssueSource => format!("project {name} has no issue source"),
                                    };
                                    value["issueSourceResolutionError"] = serde_json::Value::String(message);
                                }
                            }
                        }
                        Err(error) => {
                            warn!(resource_kind = %visible.kind, resource = %name, %error, "failed to decode project spec for resource read");
                        }
                    }
                }
                let record = resource_record(ResourceRecordType::Current, value, self.node_id);
                Ok(CommandValue::ResourceRead(Box::new(resource_read_envelope(
                    visible.kind,
                    visible.plural,
                    visible.namespace,
                    ResourceCursor::from_position(resource_version, generation),
                    vec![record],
                ))))
            }
            other => Err(format!("execute_query not implemented for this command type: {:?}", std::mem::discriminant(other))),
        }
    }
}
