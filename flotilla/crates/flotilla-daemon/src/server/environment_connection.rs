//! Framed crew transport. No HTTP, peer traffic, global subscriptions or
//! unscoped administrative requests cross this interface.
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon_api::action_support::empty_repo_identity;
use flotilla_daemon_api::event_sink::CompletionCapture;
use flotilla_protocol::{
    versions::{Interface, VersionRange},
    CallerCrew, CommandAction, CommandCaller, CrewCommandContext, DaemonEvent, EnvironmentId, Message, PrincipalRef, Request, Response,
    ResponseResult,
};
use flotilla_resources::{terminal_records::launch_of, TerminalSession, TerminalSessionPhase, TerminalSessionSource, Vessel};
use flotilla_store::StoreQuery;
use flotilla_transport::message::MessageSession;

use super::{remote_commands::RemoteCommandRouter, request_dispatch::RequestDispatcher};

/// The crews placed in `environment`: each agent session there whose launch has not ended. A
/// crew's identity is its launch's request, committed before the launch starts its process, so a
/// crew that calls as soon as it starts is placed; its realise, committed after the process
/// starts, adds only what the start gave it.
pub(super) async fn environment_crews(daemon: &InProcessDaemon, environment: &EnvironmentId) -> Result<Vec<CallerCrew>, String> {
    let namespace = daemon.provisioning_namespace().await;
    let reads = daemon.resource_reads();
    let vessels = reads.keyed::<Vessel>();
    let sessions = reads
        .listed::<TerminalSession>()
        .query(
            &namespace,
            &StoreQuery { fields: BTreeMap::from([("spec.env_ref".into(), environment.as_str().into())]), ..Default::default() },
        )
        .await
        .map_err(|error| error.to_string())?;
    let mut crews = Vec::new();
    for session in sessions {
        let session = session.object;
        let TerminalSessionSource::Agent { context, .. } = &session.spec.source else { continue };
        let Some(status) = session.status.as_ref() else { continue };
        // A launch that has ended places no crew.
        if matches!(status.phase, TerminalSessionPhase::Stopped | TerminalSessionPhase::Failed | TerminalSessionPhase::Lost) {
            continue;
        }
        // The crew id is its launch's name, which the request committed.
        let Some(crew_id) = status.crew.as_ref().map(|crew| crew.id.clone()).or_else(|| launch_of(&session).map(str::to_owned)) else {
            continue;
        };
        let vessel = vessels.get(&namespace, &context.vessel_ref).await.map_err(|error| error.to_string())?;
        if vessel.spec.convoy_ref != context.convoy || context.namespace != namespace {
            return Err("EnvironmentIdentityInvalid: session ownership disagrees".into());
        }
        crews.push(
            CallerCrew::builder()
                .namespace(namespace.clone())
                .convoy(context.convoy.clone())
                .vessel(context.vessel_ref.clone())
                .role(session.spec.role)
                .crew_id(crew_id)
                .terminal_session(session.metadata.name)
                .build(),
        );
    }
    Ok(crews)
}

fn authorize_context(context: &mut CrewCommandContext, crew: &CallerCrew) -> Result<(), String> {
    if context.namespace.as_ref().is_some_and(|value| value != &crew.namespace)
        || context.convoy.as_ref().is_some_and(|value| value != &crew.convoy)
        || context.vessel_ref.as_ref().is_some_and(|value| value != &crew.vessel)
        || context.role.as_ref().is_some_and(|value| value != &crew.role)
        || context.crew_id.as_ref().is_some_and(|value| value != &crew.crew_id)
    {
        return Err("EnvironmentIdentityMismatch: command names another crew".into());
    }
    *context = CrewCommandContext { crew_id: Some(crew.crew_id.clone()), ..Default::default() };
    Ok(())
}

pub(super) fn authorize(request: &mut Request, crew: &CallerCrew) -> Result<(), String> {
    // New crew operations are denied until explicitly added to this allowlist
    // with validation against the transport-bound identity.
    match request {
        Request::Execute { command, .. } => {
            if command.node_id.is_some() || command.provisioning_target.is_some() || command.context_repo.is_some() {
                return Err("EnvironmentCommandDenied: explicit routing is forbidden".into());
            }
            match &mut command.action {
                CommandAction::CrewStall { context, .. }
                | CommandAction::CrewPromise { context, .. }
                | CommandAction::QueryCrewCapabilities { context }
                | CommandAction::QueryCrewList { context }
                | CommandAction::QueryMessageContacts { context, .. } => authorize_context(context, crew),
                CommandAction::CrewHandoff { context, target, .. } => {
                    // Short forms are qualified using the caller's convoy by handoff_with,
                    // which independently rejects a resolved foreign convoy.
                    let parts = target.split('/').collect::<Vec<_>>();
                    if parts.iter().any(|part| part.is_empty())
                        || (parts.len() > 2 && !(parts.len() == 4 && parts[0] == crew.namespace && parts[1] == crew.convoy))
                    {
                        return Err("EnvironmentIdentityMismatch: handoff names another convoy".into());
                    }
                    authorize_context(context, crew)
                }
                CommandAction::QueryExplainConvoy { namespace, name }
                    if name == &crew.convoy && namespace.as_ref().is_none_or(|value| value == &crew.namespace) =>
                {
                    Ok(())
                }
                // A crew reads its own convoy's session logs (#4960): named or not, the read is
                // pinned to it.
                CommandAction::QuerySessionLogs { convoy } | CommandAction::QuerySessionLog { convoy, .. }
                    if convoy.as_ref().is_none_or(|value| value == &crew.convoy) =>
                {
                    *convoy = Some(crew.convoy.clone());
                    Ok(())
                }
                // A crew may retitle its own convoy (#4959).
                CommandAction::ConvoyRename { namespace, name, .. }
                    if name == &crew.convoy && namespace.as_ref().is_none_or(|value| value == &crew.namespace) =>
                {
                    Ok(())
                }
                _ => Err("EnvironmentCommandDenied: command is outside the crew allowlist".into()),
            }
        }
        // The dispatcher resolves caller_session and reads source_path through
        // that session's environment runner, never the host filesystem. Subject is
        // descriptive (e.g. a commit), not ownership: prepare_put stamps both
        // spec.convoy and owner reference from the caller for every artifact kind.
        Request::ArtifactPut { .. } => Ok(()),
        Request::ArtifactList { convoy, .. } if convoy.as_ref().is_none_or(|value| value == &crew.convoy) => {
            *convoy = Some(crew.convoy.clone());
            Ok(())
        }
        Request::AgentHook { event }
            if event.terminal.as_ref().is_some_and(|terminal| {
                terminal.namespace == crew.namespace && Some(&terminal.session_name) == crew.terminal_session.as_ref()
            }) =>
        {
            event.attachable_id = flotilla_agent::attachable::terminal_hook_id(None, event.terminal.as_ref());
            Ok(())
        }
        _ => Err("EnvironmentCommandDenied: request is outside the crew allowlist".into()),
    }
}

/// One command is in flight per environment connection. Crew clients are serial;
/// the capture is sent this command's completion only, never the host's event
/// stream, so other traffic can neither crowd out its outcome nor queue behind it.
pub(super) async fn command_completion(completion: CompletionCapture, command_id: u64) -> Result<DaemonEvent, String> {
    completion.finished(command_id).await.ok_or_else(|| {
        format!("EnvironmentCompletionLost: command {command_id} outcome unavailable (daemon events closed); it may have completed, do not retry blindly")
    })
}

pub(super) async fn serve(
    session: MessageSession,
    daemon: Arc<InProcessDaemon>,
    router: RemoteCommandRouter,
    environment: EnvironmentId,
    claims: Option<HashMap<String, String>>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let first = tokio::select! {
        result = tokio::time::timeout(super::HELLO_HANDSHAKE_TIMEOUT, session.read()) => result,
        _ = shutdown.changed() => return,
    };
    let (versions, display_name, crew_claims) = match first {
        Ok(Ok(Some(Message::Hello {
            protocol_version,
            oldest_version,
            display_name,
            connection_role: Some(flotilla_protocol::ConnectionRole::Client),
            crew_claims,
            ..
        }))) => (VersionRange::from_hello(protocol_version, oldest_version), display_name, crew_claims),
        Ok(Ok(Some(other))) => {
            let refusal = "an environment socket serves only a client's Hello";
            tracing::warn!(msg = ?other, environment = %environment, "{refusal}");
            let _ = session.write(Message::error_response(0, refusal)).await;
            return;
        }
        Ok(Ok(None)) => return,
        Ok(Err(error)) => {
            tracing::warn!(%error, environment = %environment, "environment client's Hello unreadable");
            return;
        }
        Err(_) => {
            tracing::warn!(environment = %environment, "environment client did not send Hello in time");
            return;
        }
    };
    let range = Interface::Vessel.range();
    if session
        .write(Message::Hello {
            protocol_version: range.current,
            oldest_version: Some(range.oldest),
            node_id: daemon.node_id().clone(),
            display_name: flotilla_protocol::hello_display_name(daemon.host_name().as_str(), flotilla_daemon_api::build_info::build_id()),
            session_id: daemon.session_id(),
            connection_role: Some(flotilla_protocol::ConnectionRole::Client),
            surface: None,
            crew_claims: Default::default(),
        })
        .await
        .is_err()
    {
        return;
    }
    let client = format!("vessel client (build {})", flotilla_protocol::hello_build_id(&display_name).unwrap_or("unknown"));
    match Interface::Vessel.agree(versions, "this daemon", &client) {
        Ok(version) => tracing::debug!(version, environment = %environment, "agreed vessel version"),
        Err(refusal) => {
            tracing::warn!(%refusal, environment = %environment, "refusing vessel client");
            return;
        }
    }
    loop {
        let message = tokio::select! {
            result = session.read() => result,
            _ = shutdown.changed() => return,
        };
        let Ok(Some(Message::Request { id, mut request })) = message else { return };
        // Re-resolve for every request: a retired session cannot retain authority.
        let identity = async {
            let crews = environment_crews(&daemon, &environment).await?;
            let claims = super::caller::combine_claims(claims.clone().unwrap_or_default(), &crew_claims)?;
            let crew = super::caller::check_claims(crews, &claims)?;
            let scope = super::environment_supervision::authorize(&daemon, &mut request, &crew).await?;
            Ok::<_, String>((crew, scope))
        }
        .await;
        let (crew, scope) = match identity {
            Ok(crew) => crew,
            Err(error) => {
                tracing::warn!(%error, environment = %environment, "environment caller refused");
                if session.write(Message::error_response(id, error)).await.is_err() {
                    return;
                }
                continue;
            }
        };
        let caller_namespace = crew.namespace.clone();
        let caller = CommandCaller {
            principal_ref: PrincipalRef::implicit_for_namespace(&crew.namespace),
            process: None,
            crew: Some(crew),
            host: None,
            via: None,
        };
        let completion = daemon.capture_completion();
        let dispatcher = RequestDispatcher::new_with_caller(
            &daemon,
            &router,
            daemon.agent_state_store(),
            uuid::Uuid::new_v4(),
            Default::default(),
            caller,
        )
        .with_placed_terminal_hooks();
        // One span per served request: its dispatch and, for a command, the wait for its outcome.
        let span = tracing::info_span!("environment_connection.serve", environment = %environment, request = id);
        let mut response = tracing::Instrument::instrument(dispatcher.dispatch(id, request), span.clone()).await;
        if let Some(project) = &scope {
            super::environment_supervision::scope_response(&mut response, &caller_namespace, project);
        }
        let command_id = match &response {
            Message::Response { response, .. } => match response.as_ref() {
                ResponseResult::Ok { response } => match response.as_ref() {
                    Response::Execute { command_id } => Some(*command_id),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        if session.write(response).await.is_err() {
            return;
        }
        // Relay only this request's completion, never the host's event stream.
        if let Some(command_id) = command_id {
            let completion = tokio::select! {
                result = tracing::Instrument::instrument(
                    command_completion(completion, command_id),
                    tracing::info_span!(parent: &span, "environment_connection.completion_wait", command_id),
                ) => result,
                _ = shutdown.changed() => return,
            };
            let lost = completion.is_err();
            let mut event = completion.unwrap_or_else(|message| {
                tracing::warn!(%environment, %command_id, %message, "environment command completion unavailable");
                DaemonEvent::CommandFinished {
                    command_id,
                    node_id: daemon.node_id().clone(),
                    // Match normal context-free crew completions, including
                    // the client's repository-free display convention.
                    repo_identity: empty_repo_identity(),
                    repo: None,
                    result: flotilla_protocol::CommandValue::Error { message },
                    ran_at: None,
                }
            });
            if let Some(project) = &scope {
                super::environment_supervision::scope_completion(&mut event, &caller_namespace, project);
            }
            if session.write(Message::Event { event: Box::new(event) }).await.is_err() || lost {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;

    fn placed() -> CallerCrew {
        CallerCrew::builder()
            .namespace("flotilla".into())
            .convoy("own-convoy".into())
            .vessel("vessel-resource".into())
            .role("coder".into())
            .crew_id("own-crew".into())
            .terminal_session("own-terminal".into())
            .build()
    }

    // #3270: every explicit identity dimension must agree with the placement.
    // Generate each dimension, absent/matching/forged, including empty claims.
    #[hegel::test]
    fn explicit_context_cannot_widen_placement(tc: hegel::TestCase) {
        let placed = placed();
        let sampled_dimension = tc.draw(gs::integers::<usize>().min_value(0).max_value(4));
        let sampled_claim = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
        // Pin the complete finite domain as well as drawing cases: the development
        // profile must exercise each refusal even with a small case budget.
        for (dimension, claim) in (0..5)
            .flat_map(|dimension| (0..4).map(move |claim| (dimension, claim)))
            .chain(std::iter::once((sampled_dimension, sampled_claim)))
        {
            let mut context = CrewCommandContext::default();
            let (slot, expected) = match dimension {
                0 => (&mut context.namespace, &placed.namespace),
                1 => (&mut context.convoy, &placed.convoy),
                2 => (&mut context.vessel_ref, &placed.vessel),
                3 => (&mut context.role, &placed.role),
                _ => (&mut context.crew_id, &placed.crew_id),
            };
            *slot = match claim {
                0 => None,
                1 => Some(expected.clone()),
                2 => Some("forged".into()),
                _ => Some(String::new()),
            };
            assert_eq!(authorize_context(&mut context, &placed).is_ok(), claim < 2);
            if claim < 2 {
                assert_eq!(context.crew_id.as_deref(), Some("own-crew"));
            }
        }
    }

    // #3270: host administration, global reads and forced settlement are refused.
    #[test]
    fn administrative_requests_and_other_convoys_are_refused() {
        let placed = placed();
        for mut request in [
            Request::Shutdown,
            Request::GetStatus,
            Request::ListRepos,
            Request::Execute {
                request_key: None,
                command: flotilla_protocol::Command::builder()
                    .action(CommandAction::CrewComplete { context: CrewCommandContext::default(), message: None, disposition: None })
                    .build(),
                trace_context: Default::default(),
            },
            Request::Execute {
                request_key: None,
                command: flotilla_protocol::Command::builder()
                    .action(CommandAction::CrewHandoff {
                        context: CrewCommandContext::default(),
                        target: "flotilla/foreign/work/coder".into(),
                        message: "handoff".into(),
                        carries: Vec::new(),
                        reassign: Vec::new(),
                    })
                    .build(),
                trace_context: Default::default(),
            },
            Request::ArtifactList { convoy: Some("other-convoy".into()), kind: None, subject: None },
            Request::Execute {
                request_key: None,
                command: flotilla_protocol::Command::builder()
                    .action(CommandAction::QuerySessionLogs { convoy: Some("other-convoy".into()) })
                    .build(),
                trace_context: Default::default(),
            },
            Request::Execute {
                request_key: None,
                command: flotilla_protocol::Command::builder()
                    .action(CommandAction::QuerySessionLog {
                        harness: "claude-code".into(),
                        thread: "t".into(),
                        from: None,
                        convoy: Some("other-convoy".into()),
                    })
                    .build(),
                trace_context: Default::default(),
            },
            Request::Execute {
                request_key: None,
                command: flotilla_protocol::Command::builder()
                    .action(CommandAction::QueryExplainConvoy { namespace: None, name: "other-convoy".into() })
                    .build(),
                trace_context: Default::default(),
            },
        ] {
            assert!(authorize(&mut request, &placed).is_err());
        }
        // One/two-segment handoff forms stay within the caller's convoy after
        // the core handler qualifies the address.
        for target in ["reviewer", "work/reviewer"] {
            let mut request = Request::Execute {
                request_key: None,
                command: flotilla_protocol::Command::builder()
                    .action(CommandAction::CrewHandoff {
                        context: CrewCommandContext::default(),
                        target: target.into(),
                        message: "handoff".into(),
                        carries: Vec::new(),
                        reassign: Vec::new(),
                    })
                    .build(),
                trace_context: Default::default(),
            };
            assert!(authorize(&mut request, &placed).is_ok());
        }
        for target in ["own-convoy/work/coder", "", "work/", "/coder", "flotilla/own-convoy/work/", "flotilla//work/coder"] {
            let mut request = Request::Execute {
                request_key: None,
                command: flotilla_protocol::Command::builder()
                    .action(CommandAction::CrewHandoff {
                        context: CrewCommandContext::default(),
                        target: target.into(),
                        message: "handoff".into(),
                        carries: Vec::new(),
                        reassign: Vec::new(),
                    })
                    .build(),
                trace_context: Default::default(),
            };
            assert!(authorize(&mut request, &placed).is_err(), "malformed handoff {target}");
        }
        let mut request = Request::ArtifactList { convoy: None, kind: None, subject: None };
        authorize(&mut request, &placed).expect("own artifact list");
        assert!(matches!(request, Request::ArtifactList { convoy: Some(convoy), .. } if convoy == "own-convoy"));
        // A crew's session-log reads are its own convoy's, whether it names it or not.
        for action in [
            CommandAction::QuerySessionLogs { convoy: None },
            CommandAction::QuerySessionLog { harness: "claude-code".into(), thread: "t".into(), from: None, convoy: None },
            CommandAction::QuerySessionLog {
                harness: "claude-code".into(),
                thread: "t".into(),
                from: None,
                convoy: Some("own-convoy".into()),
            },
        ] {
            let mut request = Request::Execute {
                request_key: None,
                command: flotilla_protocol::Command::builder().action(action).build(),
                trace_context: Default::default(),
            };
            authorize(&mut request, &placed).expect("own session logs");
            let Request::Execute { command, .. } = request else { unreachable!("an execute") };
            assert!(matches!(
                command.action,
                CommandAction::QuerySessionLogs { convoy: Some(convoy) } | CommandAction::QuerySessionLog { convoy: Some(convoy), .. }
                    if convoy == "own-convoy"
            ));
        }
    }

    // The relay waits on its own command's completion, not the daemon-wide
    // broadcast: traffic that lags every broadcast receiver past the outcome
    // still leaves the outcome deliverable. Only a closed sink is unknown.
    #[tokio::test]
    async fn command_relay_returns_own_completion_after_broadcast_lag() {
        use flotilla_daemon_api::event_sink::{BroadcastEventSink, EventSink};
        fn finished(id: u64) -> DaemonEvent {
            DaemonEvent::CommandFinished {
                command_id: id,
                node_id: flotilla_protocol::NodeId::new("local"),
                repo_identity: flotilla_protocol::RepoIdentity { authority: "local".into(), path: String::new() },
                repo: None,
                result: flotilla_protocol::CommandValue::Ok,
                ran_at: None,
            }
        }
        let capacity = 4;
        let sink = BroadcastEventSink::new(tokio::sync::broadcast::channel(capacity).0);
        let mut broadcast = sink.subscribe();
        let (completion, unfinished) = (sink.capture_completion(), sink.capture_completion());
        sink.emit(finished(99));
        sink.emit(finished(1));
        for _ in 0..capacity * 4 {
            sink.emit(DaemonEvent::CommandStarted {
                command_id: 2,
                node_id: flotilla_protocol::NodeId::new("local"),
                repo_identity: empty_repo_identity(),
                repo: None,
                description: "unrelated traffic".into(),
            });
        }
        assert!(matches!(broadcast.recv().await, Err(tokio::sync::broadcast::error::RecvError::Lagged(_))), "the broadcast lags");
        let own = tokio::time::timeout(std::time::Duration::from_secs(1), command_completion(completion, 1))
            .await
            .expect("own completion is retained")
            .expect("own outcome");
        assert!(matches!(own, DaemonEvent::CommandFinished { command_id: 1, .. }));

        drop(sink);
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), command_completion(unfinished, 3)).await.expect("no hang");
        assert!(result.expect_err("unknown outcome").starts_with("EnvironmentCompletionLost:"));
    }

    // Selection may narrow an environment's placed roles, but cannot invent a
    // role or resolve two matching sessions arbitrarily. Alternating roles span
    // empty, singleton, distinct roles and duplicate-role sessions.
    #[hegel::test]
    fn role_selection_requires_exactly_one_placed_session(tc: hegel::TestCase) {
        let sample_count = tc.draw(gs::integers::<usize>().min_value(0).max_value(6));
        let sample_selector = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
        for (count, selector) in
            (0..7).flat_map(|count| (0..4).map(move |selector| (count, selector))).chain(std::iter::once((sample_count, sample_selector)))
        {
            let role = [None, Some("coder"), Some("reviewer"), Some("foreign")][selector];
            let crews = (0..count)
                .map(|index| CallerCrew {
                    role: if index % 2 == 0 { "coder" } else { "reviewer" }.into(),
                    crew_id: format!("crew-{index}"),
                    ..placed()
                })
                .collect();
            let candidates = match selector {
                0 => count,
                1 => count.div_ceil(2),
                2 => count / 2,
                _ => 0,
            };
            let claims = role.map(|role| HashMap::from([("FLOTILLA_CREW_ROLE".into(), role.into())])).unwrap_or_default();
            assert_eq!(super::super::caller::check_claims(crews, &claims).is_ok(), candidates == 1);
        }
    }

    // Only the placed terminal may submit hooks, and caller attachable IDs
    // cannot retarget the hook's attribution to another agent.
    #[test]
    fn hooks_require_the_placed_terminal() {
        for terminal in [None, Some(("other", "own-terminal")), Some(("flotilla", "other-terminal")), Some(("flotilla", "own-terminal"))] {
            let mut request = Request::AgentHook {
                event: flotilla_protocol::AgentHookEvent::builder()
                    .attachable_id(flotilla_protocol::AttachableId::new("forged"))
                    .harness(flotilla_protocol::AgentHarness::Codex)
                    .event_type(flotilla_protocol::AgentEventType::Active)
                    .maybe_terminal(terminal.map(|(namespace, session)| flotilla_protocol::AgentHookTerminalRef {
                        namespace: namespace.into(),
                        session_name: session.into(),
                    }))
                    .build(),
            };
            let accepted = terminal == Some(("flotilla", "own-terminal"));
            assert_eq!(authorize(&mut request, &placed()).is_ok(), accepted);
            if accepted {
                assert!(
                    matches!(request, Request::AgentHook { event } if event.attachable_id == flotilla_protocol::AttachableId::new("terminal:flotilla/own-terminal"))
                );
            }
        }
    }
}
