//! Domain decision for the host on which a command executes.

use flotilla_protocol::{qualified_path::HostId, CommandAction, NodeId};
use flotilla_store::off_frame;

use crate::in_process::{ExistingConvoyTarget, InProcessDaemon};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetReason {
    /// A new Convoy is admitted, and homed, at its project's home.
    Admission,
    /// An existing Convoy or resource is changed at its authoritative home.
    RecordHome,
    /// A session operation is executed where that session is stored.
    CrewSessionHome,
    /// The caller selected a node for an action without an inferred home.
    Explicit,
    /// A read uses the dispatching daemon's query view.
    LocalRead,
    /// An action without a known remote home executes on the dispatching daemon.
    LocalMutation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetHost {
    /// Execute on the dispatching daemon.
    Local,
    /// Execute on an addressed node or known resource origin.
    Node(NodeId),
    /// Resolve a placement host identity to its connected node for delivery.
    Placement(HostId),
    /// Execute at a Convoy's home, retaining its last-seen context for errors.
    ConvoyHome(ExistingConvoyTarget),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandTarget {
    pub host: TargetHost,
    pub reason: TargetReason,
}

#[derive(Debug)]
pub enum TargetError {
    Admission(String),
    RecordHome(String),
    CrewSessionHome(String),
    /// Produced by delivery when the resolved host has no usable route.
    Unreachable(String),
}

impl std::fmt::Display for TargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Admission(message) | Self::RecordHome(message) | Self::CrewSessionHome(message) | Self::Unreachable(message) => {
                formatter.write_str(message)
            }
        }
    }
}

impl std::error::Error for TargetError {}

impl InProcessDaemon {
    pub async fn resolve_command_target(
        &self,
        action: &CommandAction,
        requested_node: Option<&NodeId>,
    ) -> Result<CommandTarget, TargetError> {
        use CommandAction as A;
        if matches!(action, A::FleetPostInstall { .. }) && requested_node.is_some_and(|node| node != self.node_id()) {
            return Err(TargetError::RecordHome("fleet post-install must run on the installing host".to_string()));
        }
        if matches!(action, A::FleetForgetHome { .. }) && requested_node.is_some_and(|node| node != self.node_id()) {
            return Err(TargetError::RecordHome("fleet forget-home forgets a home on the host it runs on".to_string()));
        }

        // Keep this exhaustive: adding a command requires choosing its execution
        // semantics here, before the transport sees it.
        let mut reason = match action {
            A::FleetPostInstall { .. } | A::FleetForgetHome { .. } => TargetReason::LocalMutation,
            // Any daemon may ask for a composed image: the check reads the
            // project's repository and demands the image build at this home,
            // which its builder launches.
            A::ImageCheck { .. } => TargetReason::LocalMutation,
            // A build's launches are written only at its builder's home.
            A::ImageBuildRetry { .. } => TargetReason::RecordHome,
            A::ConvoyStart { .. } | A::ConvoyPreview { .. } | A::ConvoyCreate { .. } => TargetReason::Admission,
            A::ConvoyLink { .. }
            | A::ConvoyUnlink { .. }
            | A::ConvoyRename { .. }
            | A::ConvoyAbandon { .. }
            | A::ConvoyEnd { .. }
            | A::ConvoyRebind { .. }
            | A::ConvoyResume { .. }
            | A::ConvoyWithdrawPendingBrief { .. }
            | A::ConvoyWorkForceComplete { .. }
            | A::ConvoyPromiseVerdict { .. }
            | A::CrewPromise { .. }
            | A::CrewComplete { .. }
            | A::CrewFail { .. }
            | A::CrewStall { .. }
            | A::CrewHandoff { .. }
            | A::CrewSupervise { .. }
            | A::ResourceApply { .. }
            | A::ResourceManifestResolve { .. }
            | A::ConvoyEnsureRoll { .. }
            | A::ResourceReconcileNow { .. }
            | A::PersonAcknowledge { .. }
            | A::PersonAnswer { .. }
            | A::ResourceStatusPatch { .. }
            | A::ResourceDelete { .. }
            | A::ProjectRefresh { .. }
            | A::RepositoryRemoteRemove { .. } => TargetReason::RecordHome,
            // The verb route finds its subjects' home and calls that home with it.
            A::InvokeVerb { .. } => TargetReason::LocalMutation,
            A::QueryCrewCapabilities { .. } => TargetReason::CrewSessionHome,
            A::ArchiveSession { .. } => TargetReason::CrewSessionHome,
            A::QueryHostList { .. }
            | A::QueryExplainProject { .. }
            | A::QueryProjectList { .. }
            | A::QueryCliList { .. }
            | A::QueryDispatchBoard { .. }
            | A::QueryDispatchQueue { .. }
            | A::QueryHostStatus { .. }
            | A::QueryHostProviders { .. }
            | A::QueryFleetHealth { .. }
            | A::QueryFulfilmentList { .. }
            | A::QueryImageBuild { .. }
            | A::QueryFleetList { .. }
            | A::QueryCrewStalls { .. }
            | A::QueryBlob { .. }
            | A::QueryMessageContacts { .. }
            | A::QueryCrewList { .. }
            | A::PersonInbox { .. }
            | A::QueryDaemonLogs { .. }
            | A::QuerySessionLogs { .. }
            | A::QuerySessionLog { .. }
            | A::QueryExplainConvoy { .. }
            | A::QueryDecisionDocument { .. }
            | A::QueryResourceList { .. }
            | A::QueryManifestRoots { .. }
            | A::QueryResourceGet { .. }
            | A::QueryResolveRepository { .. }
            | A::QueryRepoProviders { .. }
            | A::QueryIssues { .. }
            | A::QueryIssueFetchByIds { .. }
            | A::QueryIssueOpenInBrowser { .. }
            | A::ResourceWatch { .. } => TargetReason::LocalRead,
            A::Checkout { .. }
            | A::RemoveCheckout { .. }
            | A::FetchCheckoutStatus { .. }
            | A::OpenChangeRequest { .. }
            | A::CloseChangeRequest { .. }
            | A::MergeChangeRequest { .. }
            | A::OpenIssue { .. }
            | A::LinkIssuesToChangeRequest { .. }
            | A::GenerateBranchName { .. }
            | A::WorkflowTemplateApply { .. }
            | A::ProjectAdd { .. }
            | A::ProjectApply { .. }
            | A::ProjectRegister { .. }
            | A::TrackRepoPath { .. }
            | A::UntrackRepo { .. }
            | A::Refresh { .. }
            | A::EnvironmentShell { .. } => TargetReason::LocalMutation,
        };

        let host = match action {
            // It names no project, so the daemon asked answers for its fleet's own.
            A::ConvoyPreview { intent } if intent.project_ref.is_empty() => TargetHost::Local,
            A::ConvoyStart { intent } | A::ConvoyPreview { intent } => {
                let namespace = intent.namespace.clone().unwrap_or(self.provisioning_namespace().await);
                off_frame(|| self.project_home_target(&namespace, &intent.project_ref)).await.map_err(TargetError::Admission)?
            }
            A::ConvoyCreate { project_ref, adopted_checkout, .. } => {
                let namespace = self.provisioning_namespace().await;
                let home = off_frame(|| self.project_home_target(&namespace, project_ref)).await.map_err(TargetError::Admission)?;
                // The checkout is inspected where the create runs, so it must be at the project's home.
                if let (Some(path), TargetHost::Node(home)) = (adopted_checkout, &home) {
                    return Err(TargetError::Admission(format!(
                        "project {project_ref} admits at its home {home}, which cannot adopt checkout {}: create the convoy on that host",
                        path.display()
                    )));
                }
                home
            }
            A::QueryCrewCapabilities { context } => {
                let routing = off_frame(|| self.resolve_crew_routing_context(context)).await.map_err(TargetError::CrewSessionHome)?;
                let session_name =
                    routing.session_name.ok_or_else(|| TargetError::CrewSessionHome("capabilities requires a live crew session".into()))?;
                let session_action = A::ResourceReconcileNow {
                    namespace: routing.command_context.namespace.expect("resolved namespace"),
                    kind: "TerminalSession".into(),
                    name: session_name,
                };
                off_frame(|| self.resource_mutation_origin(&session_action))
                    .await
                    .map_err(TargetError::CrewSessionHome)?
                    .map_or(TargetHost::Local, TargetHost::Node)
            }
            A::ArchiveSession { session_id } => {
                let session_action = A::ResourceReconcileNow {
                    namespace: self.provisioning_namespace().await,
                    kind: "TerminalSession".into(),
                    name: session_id.clone(),
                };
                if let Some(origin) =
                    off_frame(|| self.resource_mutation_origin(&session_action)).await.map_err(TargetError::CrewSessionHome)?
                {
                    TargetHost::Node(origin)
                } else if let Some(node) = requested_node {
                    reason = TargetReason::Explicit;
                    TargetHost::Node(node.clone())
                } else {
                    reason = TargetReason::LocalMutation;
                    TargetHost::Local
                }
            }
            A::ImageBuildRetry { name } => {
                let (reads, owned) = (self.lifecycle_reads(), name.clone());
                let builder = off_frame(move || async move {
                    tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.image_builds()?.builder_home(&owned)))
                        .await
                        .map_err(|error| format!("find the builder of {name}: {error}"))?
                })
                .await
                .map_err(TargetError::RecordHome)?
                .ok_or_else(|| TargetError::RecordHome(format!("image build `{name}` is demanded at no home this daemon follows")))?;
                if builder == self.node_id().as_str() {
                    TargetHost::Local
                } else {
                    TargetHost::Node(NodeId::new(builder))
                }
            }
            // A person's receipt is written at the message's home (#3938).
            // The message is found by its name in each person role's inbox.
            A::PersonAcknowledge { namespace, message, .. } | A::PersonAnswer { namespace, message, .. } => {
                let engine = self.message_primitives();
                let namespace = match namespace {
                    Some(namespace) => namespace.clone(),
                    None => self.provisioning_namespace().await,
                };
                let located = off_frame(|| engine.locate_for_person(&namespace, message)).await.map_err(TargetError::RecordHome)?;
                match located {
                    Some((_, home)) if home != self.node_id().as_str() => TargetHost::Node(NodeId::new(home)),
                    _ => {
                        reason = TargetReason::LocalMutation;
                        TargetHost::Local
                    }
                }
            }
            _ => {
                if let Some(convoy) = off_frame(|| self.resolve_existing_convoy_target(action)).await.map_err(TargetError::RecordHome)? {
                    reason = TargetReason::RecordHome;
                    TargetHost::ConvoyHome(convoy)
                } else if let Some(origin) = off_frame(|| self.resource_mutation_origin(action)).await.map_err(TargetError::RecordHome)? {
                    reason = TargetReason::RecordHome;
                    TargetHost::Node(origin)
                } else if let Some(node) = requested_node {
                    reason = TargetReason::Explicit;
                    TargetHost::Node(node.clone())
                } else {
                    if reason == TargetReason::RecordHome {
                        reason = TargetReason::LocalMutation;
                    }
                    TargetHost::Local
                }
            }
        };
        Ok(CommandTarget { host, reason })
    }
}
