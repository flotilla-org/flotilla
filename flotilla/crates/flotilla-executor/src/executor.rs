//! Daemon-side command executor.
//!
//! Takes a `Command`, the repo context, and returns a `CommandValue`.
//! No UI state mutation — all results are carried in the return value.

pub mod checkout;
mod session_actions;

use std::sync::Arc;

use flotilla_protocol::{
    qualified_path::{PathQualifier, QualifiedPath},
    CheckoutTarget, Command, CommandAction, CommandValue, HostName,
};
use tracing::{debug, error, info};

use self::{
    checkout::{checkout_is_local, checkout_is_local_owned, resolve_checkout_branch, CheckoutIntent, CheckoutService},
    session_actions::ReadOnlySessionActionService,
};
use crate::data;
use crate::provider_data::ProviderData;
use crate::step::Step;
use crate::step::StepAction;
use crate::step::StepOutcome;
use crate::step::StepPlan;
use crate::step::StepResolver;
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_issue_tracker::forge_issue_source;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_provider_runtime::CommandRunner;
use flotilla_resources::discovered_checkouts::DiscoveredCheckouts;
use flotilla_vcs::providers::write_branch_issue_links;

#[derive(Clone)]
pub struct RepoExecutionContext {
    pub identity: flotilla_protocol::RepoIdentity,
    pub root: ExecutionEnvironmentPath,
}

struct CheckoutFlow<'a> {
    branch: &'a str,
    create_branch: bool,
    intent: CheckoutIntent,
    repo_root: &'a ExecutionEnvironmentPath,
    vcs: &'a dyn flotilla_vcs::vcs::Vcs,
    providers_data: &'a ProviderData,
    local_host: &'a HostName,
    new_checkout_qualifier: PathQualifier,
}

impl<'a> CheckoutFlow<'a> {
    fn existing_checkout_path(&self) -> Option<QualifiedPath> {
        self.providers_data.checkouts.iter().find_map(|(hp, co)| {
            if checkout_is_local_owned(hp, self.local_host) && co.branch == self.branch {
                Some(hp.clone())
            } else {
                None
            }
        })
    }

    async fn checkout_created_result(&self) -> Result<CommandValue, String> {
        let checkout_service = CheckoutService::new(self.vcs);

        if let Some(path) = self.existing_checkout_path() {
            if matches!(self.intent, CheckoutIntent::FreshBranch) {
                return Err(format!("branch already exists: {}", self.branch));
            }
            return Ok(CommandValue::CheckoutCreated { branch: self.branch.to_string(), path });
        }

        checkout_service.validate_target(self.repo_root, self.branch, self.intent).await?;

        let path = checkout_service.create_checkout(self.repo_root, self.branch, self.create_branch).await?;
        Ok(CommandValue::CheckoutCreated {
            branch: self.branch.to_string(),
            path: QualifiedPath { qualifier: self.new_checkout_qualifier.clone(), path: path.into_path_buf() },
        })
    }
}

#[derive(Debug)]
pub struct PlannerRefusal {
    message: String,
}

impl PlannerRefusal {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }

    pub fn into_command_value(self) -> CommandValue {
        CommandValue::Error { message: self.message }
    }

    #[cfg(test)]
    fn message(&self) -> &str {
        &self.message
    }
}

/// Build a step plan for a command, every step of which runs here.
///
/// Returns `Ok(StepPlan)` for all per-repo commands, or `Err(PlannerRefusal)`
/// for daemon-level commands that should never reach this function and for
/// checkout resolution errors.
pub async fn build_plan(cmd: Command, providers_data: Arc<ProviderData>, local_host: HostName) -> Result<StepPlan, PlannerRefusal> {
    match cmd.action {
        CommandAction::QueryResourceList { .. }
        | CommandAction::QueryManifestRoots { .. }
        | CommandAction::QueryResourceGet { .. }
        | CommandAction::QueryExplainConvoy { .. }
        | CommandAction::QueryDecisionDocument { .. }
        | CommandAction::ResourceApply { .. }
        | CommandAction::ResourceManifestResolve { .. }
        | CommandAction::ConvoyRoll { .. }
        | CommandAction::StandingRolesDeclare { .. }
        | CommandAction::ResourceReconcileNow { .. }
        | CommandAction::PersonInbox { .. }
        | CommandAction::PersonAcknowledge { .. }
        | CommandAction::PersonAnswer { .. }
        | CommandAction::ResourceStatusPatch { .. }
        | CommandAction::ResourceDelete { .. }
        | CommandAction::ResourceWatch { .. } => {
            Err(PlannerRefusal::new("resource commands should be handled by the daemon resource dispatcher"))
        }
        CommandAction::InvokeVerb { .. } => Err(PlannerRefusal::new("a verb runs through the verb route at its subjects' home")),
        CommandAction::Checkout { target, issue_ids, .. } => {
            let (branch, create_branch, intent) = match target {
                CheckoutTarget::Branch(branch) => (branch, false, CheckoutIntent::ExistingBranch),
                CheckoutTarget::FreshBranch(branch) => (branch, true, CheckoutIntent::FreshBranch),
            };
            Ok(build_create_checkout_plan(branch, create_branch, intent, issue_ids))
        }

        CommandAction::RemoveCheckout { checkout } => {
            debug!(
                ?checkout, %local_host,
                checkout_hosts = ?providers_data.checkouts.keys().map(|qp| (qp.host_name(), &qp.path)).collect::<Vec<_>>(),
                "resolving checkout for removal"
            );
            match resolve_checkout_branch(&checkout, &providers_data, &local_host) {
                Ok(branch) => {
                    info!(%branch, "built remove checkout plan");
                    Ok(build_remove_checkout_plan(branch))
                }
                Err(message) => {
                    error!(%message, %local_host, "checkout resolution failed");
                    Err(PlannerRefusal::new(message))
                }
            }
        }

        CommandAction::ArchiveSession { session_id } => Ok(build_archive_session_plan(session_id)),

        CommandAction::GenerateBranchName { issue_keys } => Ok(build_generate_branch_name_plan(issue_keys)),

        CommandAction::FetchCheckoutStatus { branch, checkout_path, change_request_id } => Ok(StepPlan::new(vec![Step {
            description: format!("Fetch checkout status for {branch}"),
            action: StepAction::FetchCheckoutStatus {
                branch,
                checkout_path: checkout_path.map(ExecutionEnvironmentPath::new),
                change_request_id,
            },
        }])),

        // Daemon-level commands should not reach build_plan.
        CommandAction::OpenChangeRequest { .. }
        | CommandAction::CloseChangeRequest { .. }
        | CommandAction::MergeChangeRequest { .. }
        | CommandAction::OpenIssue { .. }
        | CommandAction::LinkIssuesToChangeRequest { .. }
        | CommandAction::ConvoyWorkForceComplete { .. }
        | CommandAction::ConvoySettlePromise { .. }
        | CommandAction::ConvoyLink { .. }
        | CommandAction::ConvoyUnlink { .. }
        | CommandAction::ConvoyRename { .. }
        | CommandAction::ConvoyAbandon { .. }
        | CommandAction::ConvoyEnd { .. }
        | CommandAction::ConvoyRebind { .. }
        | CommandAction::ConvoyResume { .. }
        | CommandAction::ConvoyWithdrawPendingBrief { .. }
        | CommandAction::CrewPromise { .. }
        | CommandAction::CrewComplete { .. }
        | CommandAction::CrewFail { .. }
        | CommandAction::CrewStall { .. }
        | CommandAction::ConvoyResolveStall { .. }
        | CommandAction::CrewHandoff { .. }
        | CommandAction::CrewStart { .. }
        | CommandAction::ConvoyCreate { .. }
        | CommandAction::ConvoyStart { .. }
        | CommandAction::ConvoyPreview { .. }
        | CommandAction::WorkflowTemplateApply { .. }
        | CommandAction::ProjectAdd { .. }
        | CommandAction::ProjectApply { .. }
        | CommandAction::ProjectRegister { .. }
        | CommandAction::ProjectRefresh { .. }
        | CommandAction::ProjectRolesRead { .. }
        | CommandAction::TrackRepoPath { .. }
        | CommandAction::UntrackRepo { .. }
        | CommandAction::RepositoryRemoteRemove { .. }
        | CommandAction::Refresh { .. }
        | CommandAction::QueryResolveRepository { .. }
        | CommandAction::QueryRepoProviders { .. }
        | CommandAction::QueryHostList {}
        | CommandAction::QueryExplainProject { .. }
        | CommandAction::QueryProjectList {}
        | CommandAction::QueryCliList { .. }
        | CommandAction::QueryFleetHealth {}
        | CommandAction::FleetPostInstall { .. }
        | CommandAction::FleetForgetHome { .. }
        | CommandAction::QueryOldNames {}
        | CommandAction::QueryFulfilmentList {}
        | CommandAction::QueryImageBuild { .. }
        | CommandAction::ImageCheck { .. }
        | CommandAction::ImageBuildRetry { .. }
        | CommandAction::HostAcceptAdapters {}
        | CommandAction::EnvironmentShell { .. }
        | CommandAction::QueryFleetList { .. }
        | CommandAction::QueryCrewStalls { .. }
        | CommandAction::QueryBlob { .. }
        | CommandAction::QueryCrewCapabilities { .. }
        | CommandAction::QuerySessionHanded { .. }
        | CommandAction::QueryDrydockRoom { .. }
        | CommandAction::QueryMessageContacts { .. }
        | CommandAction::QueryCrewList { .. }
        | CommandAction::QueryDaemonLogs { .. }
        | CommandAction::QuerySessionLogs { .. }
        | CommandAction::QuerySessionLog { .. }
        | CommandAction::QueryHostStatus { .. }
        | CommandAction::QueryHostProviders { .. }
        | CommandAction::QueryIssues { .. }
        | CommandAction::QueryIssueFetchByIds { .. }
        | CommandAction::QueryIssueOpenInBrowser { .. } => Err(PlannerRefusal::new("bug: daemon-level command reached per-repo executor")),
    }
}

/// Build a step plan for `CreateCheckout`.
///
/// Steps:
/// 1. Create the checkout (skipped if it already exists on the local host)
/// 2. Link issues to the branch (skipped if no issue_ids)
///
/// All steps are symbolic — the `ExecutorStepResolver` provides infrastructure
/// (registry, providers_data, runner, local_host) at execution time.
fn build_create_checkout_plan(branch: String, create_branch: bool, intent: CheckoutIntent, issue_ids: Vec<(String, String)>) -> StepPlan {
    let mut steps = vec![Step {
        description: format!("Create checkout for branch {branch}"),
        action: StepAction::CreateCheckout { branch: branch.clone(), create_branch, intent, issue_ids: issue_ids.clone() },
    }];
    if !issue_ids.is_empty() {
        steps.push(Step { description: "Link issues to branch".to_string(), action: StepAction::LinkIssuesToBranch { branch, issue_ids } });
    }
    StepPlan::new(steps)
}

/// Build a step plan for `RemoveCheckout`.
///
/// Steps:
/// 1. Remove the checkout via the checkout manager
fn build_remove_checkout_plan(branch: String) -> StepPlan {
    StepPlan::new(vec![Step { description: format!("Remove checkout for branch {branch}"), action: StepAction::RemoveCheckout { branch } }])
}

/// Resolves symbolic `StepAction` variants using executor infrastructure.
pub struct ExecutorStepResolver {
    pub repo: RepoExecutionContext,
    pub registry: Arc<ProviderRegistry>,
    pub providers_data: Arc<ProviderData>,
    pub runner: Arc<dyn CommandRunner>,
    /// The runner of the repository's `gh` reads, or why there is none.
    pub github_runner: Result<Arc<dyn CommandRunner>, String>,
    pub local_host: HostName,
    /// This host's id, which qualifies the checkouts it creates.
    pub local_host_id: flotilla_protocol::qualified_path::HostId,
    pub vcs_resolver: Arc<dyn flotilla_vcs::vcs::CheckoutVcsResolver>,
    /// This host's discovered checkouts, which a checkout removed here leaves.
    pub discovered_checkouts: DiscoveredCheckouts,
}

#[async_trait::async_trait]
impl StepResolver for ExecutorStepResolver {
    async fn resolve(&self, _description: &str, action: StepAction, _prior: &[StepOutcome]) -> Result<StepOutcome, String> {
        let issue_source = forge_issue_source(&self.repo.identity);
        match action {
            StepAction::CreateCheckout { branch, create_branch, intent, .. } => {
                let vcs = self.vcs_resolver.vcs_for(None, self.repo.root.as_path()).await?;
                let checkout_flow = CheckoutFlow {
                    branch: &branch,
                    create_branch,
                    intent,
                    repo_root: &self.repo.root,
                    vcs: vcs.as_ref(),
                    providers_data: self.providers_data.as_ref(),
                    local_host: &self.local_host,
                    new_checkout_qualifier: PathQualifier::Host(self.local_host_id.clone()),
                };
                let result = checkout_flow.checkout_created_result().await?;
                if let CommandValue::CheckoutCreated { ref path, .. } = result {
                    info!(checkout_path = %path, "created checkout");
                }
                Ok(StepOutcome::CompletedWith(result))
            }
            StepAction::LinkIssuesToBranch { branch, issue_ids } => {
                write_branch_issue_links(self.repo.root.as_path(), &branch, &issue_ids, &*self.runner).await?;
                Ok(StepOutcome::Completed)
            }
            StepAction::RemoveCheckout { branch } => {
                let vcs = self.vcs_resolver.vcs_for(None, self.repo.root.as_path()).await?;
                let checkout_service = CheckoutService::new(vcs.as_ref());
                checkout_service.remove_checkout(&self.repo.root, &branch).await?;
                for (path, checkout) in &self.providers_data.checkouts {
                    if checkout.branch == branch && checkout_is_local(path, checkout, &self.local_host) {
                        self.discovered_checkouts.forget_removed(&path.path);
                    }
                }
                Ok(StepOutcome::CompletedWith(CommandValue::CheckoutRemoved { branch }))
            }
            StepAction::ArchiveSession { session_id } => {
                let session_actions =
                    ReadOnlySessionActionService::new(issue_source.clone(), self.registry.as_ref(), self.providers_data.as_ref());
                match session_actions.archive_session_result(&session_id).await {
                    CommandValue::Error { message } => Err(message),
                    result => Ok(StepOutcome::CompletedWith(result)),
                }
            }
            StepAction::GenerateBranchName { issue_keys } => {
                let session_actions =
                    ReadOnlySessionActionService::new(issue_source.clone(), self.registry.as_ref(), self.providers_data.as_ref());
                Ok(StepOutcome::CompletedWith(session_actions.generate_branch_name_result(&issue_keys).await))
            }
            StepAction::FetchCheckoutStatus { branch, checkout_path, change_request_id } => {
                let vcs_path = checkout_path.as_ref().map_or(self.repo.root.as_path(), |path| path.as_path());
                let vcs = self.vcs_resolver.vcs_for(None, vcs_path).await?;
                let info = data::fetch_checkout_status(
                    &branch,
                    checkout_path.as_ref().map(|p| p.as_path()),
                    change_request_id.as_deref(),
                    self.repo.root.as_path(),
                    vcs.as_ref(),
                    self.github_runner.as_ref().map(AsRef::as_ref).map_err(String::as_str),
                )
                .await;
                Ok(StepOutcome::CompletedWith(CommandValue::CheckoutStatus(Box::new(info))))
            }
        }
    }
}

fn build_archive_session_plan(session_id: String) -> StepPlan {
    StepPlan::new(vec![Step { description: format!("Archive session {session_id}"), action: StepAction::ArchiveSession { session_id } }])
}

fn build_generate_branch_name_plan(issue_keys: Vec<String>) -> StepPlan {
    StepPlan::new(vec![Step { description: "Generate branch name".to_string(), action: StepAction::GenerateBranchName { issue_keys } }])
}

#[cfg(test)]
mod tests;
