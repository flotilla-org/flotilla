use flotilla_protocol::{commands::project_refresh_words, Command, CommandAction, CommandValue, ConvoyAutoAttach};
use tokio::sync::mpsc;
use tracing::info;

use super::{
    ui_state::{PendingActionContext, PendingActionTarget, PendingStatus},
    App,
};
use crate::event::Event;

/// Dispatch a single protocol command through the daemon.
///
/// When `pending_ctx` is provided, row-level progress is recorded before the
/// request starts so the renderer can show an indicator while acknowledgement
/// is outstanding.
pub fn dispatch(cmd: Command, app: &mut App, pending_ctx: Option<PendingActionContext>, event_tx: mpsc::UnboundedSender<Event>) {
    let project_issue_start = pending_ctx.as_ref().is_some_and(|ctx| matches!(ctx.target, PendingActionTarget::ProjectIssueStart(_)));
    if !project_issue_start {
        app.set_status_message(None);
    }

    if matches!(&cmd.action, CommandAction::QueryProjectList {}) {
        let daemon = app.daemon.clone();
        let session_id = app.session_id;
        tokio::spawn(async move {
            let result = tokio::spawn(async move { daemon.execute_query(cmd, session_id).await })
                .await
                .unwrap_or_else(|error| Err(format!("Project list query task exited: {error}")));
            let _ = event_tx.send(Event::ProjectAddressesLoaded { session_id, result });
        });
        return;
    }

    if let Some(ctx) = &pending_ctx {
        match &ctx.target {
            PendingActionTarget::ProjectIssueStart(project_ctx) => {
                app.set_project_issue_start_pending(project_ctx, PendingStatus::Submitting, ctx.description.clone());
            }
            PendingActionTarget::TableRow(row_ctx) => {
                if let Err(message) = app.views.begin_pending_row(row_ctx, ctx.description.clone()) {
                    app.set_error_message(message);
                    return;
                }
            }
        }
        app.pending_dispatch_acks += 1;
    }

    let attach = match &cmd.action {
        CommandAction::ConvoyStart { intent } => match intent.auto_attach {
            ConvoyAutoAttach::Always => true,
            ConvoyAutoAttach::Never => false,
            ConvoyAutoAttach::Default => app.config.load_config().convoy.auto_attach.unwrap_or(true),
        },
        _ => false,
    };
    app.local_attach_effects.begin();
    let daemon = app.daemon.clone();
    let session_id = app.session_id;
    tokio::spawn(async move {
        let result = daemon.execute(cmd).await;
        let _ = event_tx.send(Event::CommandDispatchCompleted { session_id, result, pending_ctx, attach });
    });
}
pub fn handle_dispatch_completion(
    session_id: uuid::Uuid,
    result: Result<u64, String>,
    pending_ctx: Option<PendingActionContext>,
    attach: bool,
    app: &mut App,
) {
    if session_id != app.session_id {
        return;
    }
    if let Some(convoy) = app.local_attach_effects.acknowledge(&result, attach) {
        app.pending_attach = Some(super::PendingAttach::started_convoy(convoy));
    }
    if pending_ctx.is_some() {
        debug_assert!(app.pending_dispatch_acks > 0, "pending-action acknowledgement without a tracked dispatch");
        app.pending_dispatch_acks = app.pending_dispatch_acks.saturating_sub(1);
    }

    match result {
        Ok(command_id) => {
            let finished = app.recent_command_finishes.remove(&command_id);
            if let Some(finished) = finished {
                if let Some(ctx) = pending_ctx {
                    match ctx.target {
                        PendingActionTarget::ProjectIssueStart(project_ctx) => match finished.row_error_message {
                            Some(message) => app.record_project_issue_start_result(project_ctx, Err(message)),
                            None => app.record_project_issue_start_result(project_ctx, Ok(None)),
                        },
                        PendingActionTarget::TableRow(row_ctx) => match finished.row_error_message {
                            Some(message) => app.views.mark_pending_row_failed(&row_ctx, message),
                            None => app.views.mark_pending_row(&row_ctx, command_id),
                        },
                    }
                }
            } else if let Some(ctx) = pending_ctx {
                app.acknowledged_dispatches.insert(command_id);
                match &ctx.target {
                    PendingActionTarget::ProjectIssueStart(project_ctx) => {
                        app.command_project_issue_starts.insert(command_id, project_ctx.clone());
                        app.set_project_issue_start_pending(project_ctx, PendingStatus::InFlight { command_id }, ctx.description.clone());
                    }
                    PendingActionTarget::TableRow(row_ctx) => app.views.mark_pending_row(row_ctx, command_id),
                }
            }
        }
        Err(message) => {
            let mut handled_by_project_batch = false;
            if let Some(ctx) = pending_ctx {
                match ctx.target {
                    PendingActionTarget::ProjectIssueStart(project_ctx) => {
                        app.record_project_issue_start_result(project_ctx, Err(message.clone()));
                        handled_by_project_batch = true;
                    }
                    PendingActionTarget::TableRow(row_ctx) => app.views.mark_pending_row_failed(&row_ctx, message.clone()),
                }
            }
            if !handled_by_project_batch {
                app.set_error_message(message);
            }
        }
    }

    if app.pending_dispatch_acks == 0 {
        app.recent_command_finishes.clear();
    }
}

/// Interpret a CommandValue into UI state changes.
///
/// Called when a `CommandFinished` event arrives from the daemon.
pub fn handle_result(result: CommandValue, app: &mut App) {
    match result {
        CommandValue::Ok
        | CommandValue::ResourceReconciled { .. }
        | CommandValue::VerbInvoked { .. }
        | CommandValue::ConvoyBriefDelivered { .. }
        | CommandValue::ConvoyBriefInformational { .. }
        | CommandValue::ConvoyBriefQueued { .. }
        | CommandValue::ConvoyBriefWithdrawn { .. } => {}
        CommandValue::CrewEscalated { receiver } => {
            app.set_status_message(Some(format!("escalated to {receiver}")));
        }
        CommandValue::CrewEscalationRefused { rung, reason } => {
            app.set_error_message(format!("escalation refused at {rung} rung: {reason}"));
        }
        CommandValue::CrewFollowUpDelivered => {
            app.set_status_message(Some(flotilla_protocol::commands::CREW_FOLLOW_UP_INSTRUCTION.to_string()));
        }
        CommandValue::Unreached { record, host, reason } => {
            app.set_error_message(format!("{record} runs at its home {host}, which is unreachable ({reason}); nothing was sent"));
        }
        CommandValue::RepoTracked { path, .. } => {
            info!(path = %path.display(), "tracked repo");
        }
        CommandValue::RepoUntracked { path } => {
            info!(path = %path.display(), "untracked repo");
        }
        CommandValue::Refreshed { repos, .. } => {
            info!(count = repos.len(), "refresh completed");
        }
        CommandValue::HostAdaptersAccepted { host, dropped, .. } => {
            info!(%host, ?dropped, "accepted the host's agent adapters");
        }
        CommandValue::CheckoutCreated { branch, .. } => {
            info!(%branch, "created checkout");
        }
        CommandValue::CheckoutRemoved { branch } => {
            info!(%branch, "removed checkout");
        }
        CommandValue::BranchNameGenerated { .. } => tracing::warn!("unexpected branch-name result reached UI handler"),
        CommandValue::Error { message } => {
            app.set_error_message(message);
        }
        CommandValue::Cancelled => {
            app.set_status_message(Some("Command cancelled".into()));
        }
        CommandValue::CheckoutStatus(_) => {
            tracing::warn!("unexpected internal step result reached UI handler");
        }
        CommandValue::RepositoryResolved { .. }
        | CommandValue::RepoProviders(_)
        | CommandValue::HostList(_)
        | CommandValue::ProjectList(_)
        | CommandValue::CliList(_)
        | CommandValue::HostStatus(_)
        | CommandValue::HostProviders(_)
        | CommandValue::FleetHealth(_)
        | CommandValue::FleetPostInstall { .. }
        | CommandValue::OldNames(_)
        | CommandValue::FulfilmentList(_)
        | CommandValue::ImageCheck(_)
        | CommandValue::ImageBuild(_)
        | CommandValue::ImageBuildRetried { .. }
        | CommandValue::FleetList(_)
        | CommandValue::CrewStalls(_)
        | CommandValue::Blob { .. }
        | CommandValue::CrewCapabilities { .. }
        | CommandValue::MessageContacts { .. }
        | CommandValue::CrewList(_)
        | CommandValue::PersonInbox(_)
        | CommandValue::DrydockRoom { .. }
        | CommandValue::StandingRolesDeclared { .. }
        | CommandValue::DaemonLogs { .. }
        | CommandValue::SessionLogs { .. }
        | CommandValue::SessionLog(_)
        | CommandValue::ProjectExplanation(_)
        | CommandValue::ConvoyExplanation(_)
        | CommandValue::Decisions(_)
        | CommandValue::ResourceRead(_)
        | CommandValue::ResourceObject(_)
        | CommandValue::ResourceDeleted(_)
        | CommandValue::ResourceAlreadyDeleted(_)
        | CommandValue::ResourceWatchEvent(_) => {
            tracing::warn!("query result reached TUI handler — should be handled by CLI");
        }
        CommandValue::IssuePage(_) | CommandValue::IssuesByIds { .. } => {}
        CommandValue::TerminalStarted { address } => {
            info!(%address, "terminal started");
            app.set_status_message(Some(format!("Terminal started: {address}")));
        }
        CommandValue::ConvoyCreated { name } => {
            info!(%name, "convoy created");
            app.set_status_message(Some(format!("Convoy created: {name}")));
        }
        CommandValue::AccountRebound { convoy, role, credential, .. } => {
            info!(%convoy, %role, %credential, "account rebound");
            app.set_status_message(Some(format!("Account rebound: {convoy} {role} -> {credential}")));
        }
        CommandValue::ConvoyAbandoned { name } => {
            info!(%name, "convoy abandoned");
            app.set_status_message(Some(format!("Convoy abandoned: {name}")));
        }
        CommandValue::ConvoyStarted { name, .. } => {
            info!(%name, "convoy started");
            app.set_status_message(Some(format!("Convoy started: {name}")));
        }
        // The TUI asks for no preview.
        CommandValue::ConvoyPreviewed { .. } => {}
        CommandValue::WorkflowTemplateApplied { name } => {
            info!(%name, "workflow template applied");
            app.set_status_message(Some(format!("Workflow template applied: {name}")));
        }
        CommandValue::ProjectAdded { name } => {
            info!(%name, "project created");
            app.set_status_message(Some(format!("Project created: {name}")));
        }
        CommandValue::ProjectApplied { name } => {
            info!(%name, "project applied");
            app.set_status_message(Some(format!("Project applied: {name}")));
        }
        CommandValue::ProjectRegistered { name, members, moved_from } => {
            info!(%name, %members, ?moved_from, "project registered from declaration");
            let moved = moved_from.map(|from| format!("; moved from {from}")).unwrap_or_default();
            app.set_status_message(Some(format!("Project registered: {name} ({members} members){moved}")));
        }
        CommandValue::ProjectRefreshed { name, members, converged, changes, operational_entries, roles_unapplied } => {
            info!(%name, %members, %converged, ?changes, ?operational_entries, "project declaration refreshed");
            let (outcome, lines) = project_refresh_words(converged, &changes, &operational_entries, roles_unapplied.as_deref());
            let entries: String = lines.iter().map(|line| format!("; {line}")).collect();
            app.set_status_message(Some(format!("Project refreshed: {name} ({members} members, {outcome}){entries}")));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use flotilla_protocol::{IssueRef, IssueSource, QueryId, RepoSelector, ViewAddress};
    use tokio::sync::Semaphore;

    use super::*;
    use crate::{
        app::{
            test_support::{stub_app_with_daemon, ExecuteCalls, StubDaemon},
            ui_state::ProjectIssueStartContext,
        },
        table_view::{PendingRowContext, RowId, RowState},
    };

    fn dispatch_channels() -> (mpsc::UnboundedSender<Event>, mpsc::UnboundedReceiver<Event>) {
        mpsc::unbounded_channel()
    }

    #[tokio::test(start_paused = true)]
    async fn project_address_query_panic_recovers_first_load_and_refresh() {
        for cached in [None, Some("project/flotilla/roadmap".parse::<ViewAddress>().expect("project address"))] {
            let daemon = Arc::new(StubDaemon::builder().query_panics(true).build());
            let mut app = stub_app_with_daemon(daemon, vec![]);
            if let Some(address) = &cached {
                app.model.project_address_state = super::super::ProjectAddressState::Loaded(vec![address.clone()]);
            }
            app.process_app_actions(vec![crate::widgets::AppAction::LoadProjectAddresses]);
            let (command, _) = app.proto_commands.take_next().expect("project query");
            let (event_tx, mut event_rx) = dispatch_channels();
            dispatch(command, &mut app, None, event_tx);
            let event = tokio::time::timeout(std::time::Duration::from_secs(2), event_rx.recv())
                .await
                .expect("query completion should be observed")
                .expect("completion event");
            let Event::ProjectAddressesLoaded { session_id, result } = event else { panic!("expected project completion") };
            app.handle_project_addresses_loaded(session_id, result);
            match cached {
                None => assert_eq!(app.model.project_address_state, super::super::ProjectAddressState::Failed),
                Some(address) => assert_eq!(app.model.project_address_state, super::super::ProjectAddressState::Loaded(vec![address])),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn dispatch_executes_regular_commands_and_forwards_the_command_id() {
        let execute_calls: ExecuteCalls = Arc::new(Mutex::new(Vec::new()));
        let daemon = Arc::new(StubDaemon::builder().execute_result(Ok(42)).execute_calls(execute_calls.clone()).build());
        let mut app = stub_app_with_daemon(daemon, vec![]);
        let command = app.command(CommandAction::Refresh { repo: None });
        let (event_tx, mut event_rx) = dispatch_channels();

        dispatch(command.clone(), &mut app, None, event_tx);

        let event = event_rx.recv().await.expect("dispatch completion event");
        assert!(
            matches!(event, Event::CommandDispatchCompleted { session_id, result: Ok(42), pending_ctx: None, .. } if session_id == app.session_id)
        );
        assert_eq!(*execute_calls.lock().expect("execute calls lock"), vec![command]);
    }

    #[tokio::test(start_paused = true)]
    async fn successful_dispatch_acknowledges_pending_action() {
        let daemon = Arc::new(StubDaemon::builder().execute_result(Ok(73)).build());
        let mut app = stub_app_with_daemon(daemon, vec![]);
        let pending_ctx = PendingActionContext::project_issue_start(
            ProjectIssueStartContext {
                address: ViewAddress::Project { namespace: "default".into(), name: "project".into() },
                row_id: RowId::new("issue-9"),
                issue: IssueRef { source: IssueSource { service: "github".into(), scope: "org/repo".into() }, id: "9".into() },
                batch_id: 1,
            },
            "Start convoy".into(),
        );
        let command = app.command(CommandAction::QueryIssueFetchByIds { repo: RepoSelector::Path("/repo".into()), ids: vec!["9".into()] });
        let (event_tx, mut event_rx) = dispatch_channels();

        dispatch(command, &mut app, Some(pending_ctx), event_tx);
        assert_eq!(app.pending_dispatch_acks, 1);

        let Event::CommandDispatchCompleted { session_id, result, pending_ctx, attach } =
            event_rx.recv().await.expect("dispatch completion event")
        else {
            panic!("expected command dispatch completion");
        };
        handle_dispatch_completion(session_id, result, pending_ctx, attach, &mut app);

        assert_eq!(app.pending_dispatch_acks, 0);
        assert!(app.acknowledged_dispatches.contains(&73));
        assert!(app.command_project_issue_starts.contains_key(&73));
    }

    #[tokio::test(start_paused = true)]
    async fn failed_dispatch_sets_status_message() {
        let daemon = Arc::new(StubDaemon::builder().execute_result(Err("dispatch failed".into())).build());
        let mut app = stub_app_with_daemon(daemon, vec![]);
        let command = app.command(CommandAction::Refresh { repo: None });
        let (event_tx, mut event_rx) = dispatch_channels();

        dispatch(command, &mut app, None, event_tx);
        let Event::CommandDispatchCompleted { session_id, result, pending_ctx, attach } =
            event_rx.recv().await.expect("dispatch completion event")
        else {
            panic!("expected command dispatch completion");
        };
        handle_dispatch_completion(session_id, result, pending_ctx, attach, &mut app);

        assert_eq!(app.model.status_message.as_deref(), Some("dispatch failed"));
    }

    #[tokio::test(start_paused = true)]
    async fn reconnect_ignores_old_completion_before_new_pending_row_and_attach_acknowledgement() {
        let old_gate = Arc::new(Semaphore::new(0));
        let old_daemon = Arc::new(StubDaemon::builder().execute_gate(old_gate.clone()).execute_result(Ok(41)).build());
        let mut app = stub_app_with_daemon(old_daemon, vec![]);
        app.views.open_or_focus(ViewAddress::Convoys { namespace: "default".into(), scope: None });
        let (event_tx, mut event_rx) = dispatch_channels();
        let row = |id| PendingRowContext {
            address: ViewAddress::Convoys { namespace: "default".into(), scope: None },
            panel: None,
            query: QueryId::Convoys { scope: None },
            row_id: RowId::new(id),
        };
        let old_row = row("old");
        let new_row = row("new");

        let old_command = app.command(CommandAction::Refresh { repo: None });
        dispatch(old_command, &mut app, Some(PendingActionContext::table_row(old_row, "old command".into())), event_tx.clone());

        let new_gate = Arc::new(Semaphore::new(0));
        let new_daemon = Arc::new(StubDaemon::builder().execute_gate(new_gate.clone()).execute_result(Ok(42)).build());
        app.reconnect_daemon(new_daemon, vec![]);
        let new_command = app.command(CommandAction::Refresh { repo: None });
        dispatch(new_command, &mut app, Some(PendingActionContext::table_row(new_row.clone(), "new command".into())), event_tx);
        assert_eq!(app.pending_dispatch_acks, 1);

        old_gate.add_permits(1);
        let Event::CommandDispatchCompleted { session_id, result, pending_ctx, attach } = event_rx.recv().await.expect("old completion")
        else {
            panic!("expected old completion");
        };
        handle_dispatch_completion(session_id, result, pending_ctx, attach, &mut app);
        assert_eq!(app.pending_dispatch_acks, 1, "old completion must not acknowledge new dispatch");
        assert!(matches!(app.views.active_table_state().row_state(&new_row.row_id), Some(RowState::Submitting { .. })));

        new_gate.add_permits(1);
        let Event::CommandDispatchCompleted { session_id, result, pending_ctx, attach } = event_rx.recv().await.expect("new completion")
        else {
            panic!("expected new completion");
        };
        handle_dispatch_completion(session_id, result, pending_ctx, attach, &mut app);
        assert_eq!(app.pending_dispatch_acks, 0);
        assert!(matches!(app.views.active_table_state().row_state(&new_row.row_id), Some(RowState::Pending { command_id: 42, .. })));
        assert_eq!(app.local_attach_effects.finish(42, Some("new@project".into())), None, "a refresh asked for no attach");
    }
}
