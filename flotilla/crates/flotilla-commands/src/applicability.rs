//! Command applicability for interactive surfaces. This belongs beside the
//! command registry so serialized protocol actions carry no UI policy.

use flotilla_protocol::CommandAction;

use crate::Resolved;

/// Whether a registry noun can produce a command with a TUI-visible effect.
/// Names are the canonical clap subcommand names from `NounCommand`.
pub fn tui_actionable_noun(name: &str) -> bool {
    !matches!(name, "dispatch" | "fulfilment")
}

/// Whether a resolved command can be dispatched from a TUI palette.
pub fn tui_actionable_resolved(resolved: &Resolved) -> bool {
    match resolved {
        Resolved::HostQuery { .. } => false,
        Resolved::Ready(command) | Resolved::NeedsContext { command, .. } => tui_actionable_action(&command.action),
    }
}

/// Whether the TUI can present the effect of this typed action. Keep this
/// match exhaustive: adding an action requires an explicit applicability
/// decision, including for newly introduced query actions.
pub fn tui_actionable_action(action: &CommandAction) -> bool {
    match action {
        CommandAction::FetchCheckoutStatus { .. }
        | CommandAction::GenerateBranchName { .. }
        | CommandAction::QueryIssues { .. }
        | CommandAction::QueryIssueFetchByIds { .. }
        | CommandAction::QueryResolveRepository { .. }
        | CommandAction::QueryRepoProviders { .. }
        | CommandAction::QueryHostList {}
        | CommandAction::QueryExplainProject { .. }
        | CommandAction::QueryProjectList {}
        | CommandAction::QueryCliList { .. }
        | CommandAction::QueryHostStatus { .. }
        | CommandAction::QueryHostProviders { .. }
        | CommandAction::QueryFleetHealth {}
        | CommandAction::FleetPostInstall { .. }
        | CommandAction::FleetForgetHome { .. }
        | CommandAction::QueryOldNames {}
        | CommandAction::QueryFulfilmentList {}
        | CommandAction::QueryImageBuild { .. }
        // A check's report is a CLI wait loop with no TUI effect.
        | CommandAction::ImageCheck { .. }
        | CommandAction::ImageBuildRetry { .. }
        // What it drops is told by the CLI.
        | CommandAction::HostAcceptAdapters {}
        | CommandAction::QueryFleetList { .. }
        | CommandAction::QueryCrewStalls { .. }
        | CommandAction::QueryBlob { .. }
        | CommandAction::QueryCrewCapabilities { .. }
        | CommandAction::QueryMessageContacts { .. }
        | CommandAction::QueryCrewList { .. }
        | CommandAction::QueryDaemonLogs { .. }
        | CommandAction::QuerySessionLogs { .. }
        | CommandAction::QuerySessionLog { .. }
        | CommandAction::QueryExplainConvoy { .. }
        | CommandAction::QueryDecisionDocument { .. }
        | CommandAction::QueryResourceList { .. }
        | CommandAction::QueryManifestRoots { .. }
        | CommandAction::QueryResourceGet { .. }
        // A person's inbox listing is a CLI report.
        | CommandAction::PersonInbox { .. }
        | CommandAction::QuerySessionHanded { .. }
        | CommandAction::QueryDrydockRoom { .. }
        // A shell is viewed by the CLI that started it, never from a palette.
        | CommandAction::EnvironmentShell { .. }
        | CommandAction::ResourceWatch { .. } => false,

        // A verb's call between homes; surfaces invoke verbs through the verb route.
        CommandAction::InvokeVerb { .. } => false,
        // A convoy's home asks it of a vessel's; a person hands work over instead.
        CommandAction::CrewStart { .. } => false,

        // Controller transport commands are unavailable to interactive surfaces.
        CommandAction::Checkout { .. }
        | CommandAction::RemoveCheckout { .. }
        | CommandAction::OpenChangeRequest { .. }
        | CommandAction::CloseChangeRequest { .. }
        | CommandAction::MergeChangeRequest { .. }
        | CommandAction::OpenIssue { .. }
        | CommandAction::LinkIssuesToChangeRequest { .. }
        | CommandAction::ArchiveSession { .. }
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
        | CommandAction::CrewHandoff { .. }
        | CommandAction::CrewPromise { .. }
        | CommandAction::CrewComplete { .. }
        | CommandAction::CrewFail { .. }
        | CommandAction::CrewStall { .. }
        | CommandAction::ConvoyResolveStall { .. }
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
        | CommandAction::QueryIssueOpenInBrowser { .. }
        | CommandAction::ResourceApply { .. }
        | CommandAction::ResourceManifestResolve { .. }
        | CommandAction::ConvoyRoll { .. }
        | CommandAction::StandingRolesDeclare { .. }
        | CommandAction::ResourceReconcileNow { .. }
        | CommandAction::PersonAcknowledge { .. }
        | CommandAction::PersonAnswer { .. }
        | CommandAction::ResourceStatusPatch { .. }
        | CommandAction::ResourceDelete { .. } => true,
    }
}
