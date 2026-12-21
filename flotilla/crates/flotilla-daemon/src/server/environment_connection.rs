//! Framed crew transport: a crew's agent hooks. No HTTP, peer traffic, commands, global
//! subscriptions or administrative requests cross this interface; a crew acts through verbs
//! (#4967).
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::{
    versions::{Interface, VersionRange},
    CallerCrew, CommandCaller, EnvironmentId, Message, PrincipalRef, Request,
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

/// The one request a crew sends on this transport: its agent's hook event, accepted only from
/// the placed terminal it names, whose attribution it keeps. Everything else a crew does is a verb
/// (#4967): it calls `POST /verbs/{name}` as itself, where each verb checks its subjects.
pub(super) fn placed_hook(request: &mut Request, crew: &CallerCrew) -> Result<(), String> {
    match request {
        Request::AgentHook { event }
            if event.terminal.as_ref().is_some_and(|terminal| {
                terminal.namespace == crew.namespace && Some(&terminal.session_name) == crew.terminal_session.as_ref()
            }) =>
        {
            event.attachable_id = flotilla_agent::attachable::terminal_hook_id(None, event.terminal.as_ref());
            Ok(())
        }
        Request::AgentHook { .. } => Err("EnvironmentIdentityMismatch: hook names another terminal".into()),
        _ => Err("EnvironmentCommandDenied: a crew calls verbs (POST /verbs/{name}); this transport serves its hooks only".into()),
    }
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
            placed_hook(&mut request, &crew)?;
            Ok::<_, String>(crew)
        }
        .await;
        let crew = match identity {
            Ok(crew) => crew,
            Err(error) => {
                tracing::warn!(%error, environment = %environment, "environment caller refused");
                if session.write(Message::error_response(id, error)).await.is_err() {
                    return;
                }
                continue;
            }
        };
        let caller = CommandCaller {
            principal_ref: PrincipalRef::implicit_for_namespace(&crew.namespace),
            process: None,
            crew: Some(crew),
            host: None,
            via: None,
        };
        let dispatcher = RequestDispatcher::new_with_caller(
            &daemon,
            &router,
            daemon.agent_state_store(),
            uuid::Uuid::new_v4(),
            Default::default(),
            caller,
        )
        .with_placed_terminal_hooks();
        let span = tracing::info_span!("environment_connection.serve", environment = %environment, request = id);
        let response = tracing::Instrument::instrument(dispatcher.dispatch(id, request), span).await;
        if session.write(response).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flotilla_protocol::{CommandAction, CrewCommandContext};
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

    // #4967: a crew acts through verbs, so this transport refuses every request but its hook,
    // the commands its allowlist once admitted among them, before any reaches the dispatcher.
    #[test]
    fn every_request_but_a_hook_is_refused() {
        let execute = |action| Request::Execute {
            request_key: None,
            command: flotilla_protocol::Command::builder().action(action).build(),
            trace_context: Default::default(),
        };
        let context = CrewCommandContext::default();
        for mut request in [
            Request::Shutdown,
            Request::GetStatus,
            Request::ListRepos,
            execute(CommandAction::CrewStall {
                context: context.clone(),
                reason: flotilla_protocol::StallReason::Infra,
                proposed_disposition: None,
                message: "stalled".into(),
            }),
            execute(CommandAction::QueryCrewList { context: context.clone() }),
            execute(CommandAction::QueryExplainConvoy { namespace: None, name: "own-convoy".into() }),
            execute(CommandAction::CrewSupervise {
                namespace: None,
                convoy: "own-convoy".into(),
                vessel: "work".into(),
                role: "coder".into(),
                operation: flotilla_protocol::CrewSupervisionAction::Resume,
                message: "resume".into(),
                actor_crew_id: None,
            }),
            Request::ArtifactList { convoy: None, kind: None, subject: None },
            Request::ArtifactPut {
                kind: "decision-ledger".into(),
                subject: String::new(),
                summary: Default::default(),
                media_type: "text/markdown".into(),
                source_path: "/tmp/ledger.md".into(),
            },
        ] {
            let refused = placed_hook(&mut request, &placed()).expect_err("refused");
            assert!(refused.starts_with("EnvironmentCommandDenied:"), "{refused}");
        }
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
            assert_eq!(placed_hook(&mut request, &placed()).is_ok(), accepted);
            if accepted {
                assert!(
                    matches!(request, Request::AgentHook { event } if event.attachable_id == flotilla_protocol::AttachableId::new("terminal:flotilla/own-terminal"))
                );
            }
        }
    }
}
