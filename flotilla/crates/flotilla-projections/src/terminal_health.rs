//! Shared terminal-condition projection for convoy explanations and surfaces.

use flotilla_protocol::ExplainedTerminalCondition;
use flotilla_resources::{
    terminal_reads::{TerminalRead, TerminalState},
    terminal_records::PROCESS_EXITED,
};

/// What is wrong with `session`, if anything is.
pub fn condition(session: &TerminalRead) -> Option<ExplainedTerminalCondition> {
    let ended = |otherwise: &str| session.launch.not_running().unwrap_or_else(|| otherwise.into());
    match session.state() {
        TerminalState::Failed => Some(ExplainedTerminalCondition::ProcessFailed { message: ended("terminal launch failed") }),
        TerminalState::Lost => Some(ExplainedTerminalCondition::SessionLost { message: ended("external session is absent") }),
        TerminalState::Stopped if session.launch.exited() => {
            Some(ExplainedTerminalCondition::ProcessExited { message: ended(PROCESS_EXITED) })
        }
        _ => {
            // A turn this home typed and holds unconfirmed (#3108).
            let unconfirmed = session.observation.delivery_unconfirmed_since.map(|since| ExplainedTerminalCondition::DeliveryUnconfirmed {
                message: match &session.observation.delivery_unconfirmable {
                    Some(why) => format!("a turn typed at {} is held and is not retyped: {why}", since.to_rfc3339()),
                    None => format!(
                        "a turn typed at {} is held; it is not retyped until the agent's record confirms it or the hold runs out",
                        since.to_rfc3339()
                    ),
                },
            });
            // The environment it runs in, or waits on, cannot serve it; else (#3618) a crew that
            // cannot reach its daemon loses hooks and settlement.
            let unavailable = session.environment_unavailable.as_ref().or(session.observation.daemon_unreachable.as_ref());
            unconfirmed.or_else(|| unavailable.map(|message| ExplainedTerminalCondition::ProviderUnavailable { message: message.clone() }))
        }
    }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::CrewAttention;
    use flotilla_provisioning_testkit::{EngineFixture, TerminalsFixture};
    use flotilla_resources::{crew_attention, terminal_reads};

    use super::*;

    /// An agent's session, requested and then taken through `steps`.
    fn session(steps: impl FnOnce(&TerminalsFixture, &str)) -> TerminalRead {
        let engine = EngineFixture::at("home");
        let terminals = &engine.terminals;
        let launch = terminals.request(&TerminalsFixture::agent(&engine.vessels.request("convoy", "work", "home"), "coder", "env"));
        steps(terminals, &launch);
        let mut session = terminal_reads::of_launch(engine.reads().as_ref(), terminals.record(&launch)).expect("read");
        // The fixture holds no environment for it.
        session.environment_unavailable = None;
        session
    }

    fn running() -> TerminalRead {
        session(|terminals, launch| terminals.ready(launch, "crew-session", &Default::default()))
    }

    // What a running session's crew needs, first to last: its held turn, its environment, then
    // (#3618) its way to this daemon. With none of them it has no condition.
    #[tokio::test]
    async fn a_running_session_explains_what_holds_it_up() {
        let unavailable = |message: &str| Some(ExplainedTerminalCondition::ProviderUnavailable { message: message.into() });
        let mut session = running();
        assert_eq!(condition(&session), None);
        session.observation.daemon_unreachable = Some("daemon forward down: ssh exited".into());
        assert_eq!(condition(&session), unavailable("daemon forward down: ssh exited"));
        session.environment_unavailable = Some("environment env: cgroup_oom".into());
        assert_eq!(condition(&session), unavailable("environment env: cgroup_oom"));
        session.observation.delivery_unconfirmed_since = Some(flotilla_store_testkit::fixed_now());
        assert!(matches!(condition(&session), Some(ExplainedTerminalCondition::DeliveryUnconfirmed { .. })));
        assert_eq!(crew_attention(&session, None), Some(CrewAttention::DeliveryUnconfirmed));
    }

    #[tokio::test]
    async fn a_session_waiting_for_its_environment_explains_it() {
        let mut starting = self::session(|_, _| {});
        starting.environment_unavailable = Some("environment env: being realised".into());
        assert_eq!(
            condition(&starting),
            Some(ExplainedTerminalCondition::ProviderUnavailable { message: "environment env: being realised".into() })
        );
    }

    // An ended session explains how it ended, whatever was observed of it before; an exited agent
    // is resumable in its checkout (#3108).
    #[tokio::test]
    async fn an_ended_session_explains_how_it_ended() {
        let exit = "agent exited with code 3; resume relaunches it in the existing checkout";
        let ended = |end: &dyn Fn(&TerminalsFixture, &str)| {
            let mut session = self::session(|terminals, launch| {
                terminals.ready(launch, "crew-session", &Default::default());
                end(terminals, launch);
            });
            session.observation.delivery_unconfirmed_since = Some(flotilla_store_testkit::fixed_now());
            assert_ne!(crew_attention(&session, None), Some(CrewAttention::DeliveryUnconfirmed), "an ended session holds no turn");
            condition(&session)
        };
        let exited = ended(&|terminals, launch| terminals.exited(launch, exit)).expect("condition");
        assert_eq!(exited, ExplainedTerminalCondition::ProcessExited { message: format!("process exited: {exit}") });
        assert_eq!(exited.to_string(), format!("crew process exited: {exit}"));
        assert_eq!(
            ended(&|terminals, launch| terminals.lost(launch, "cleat daemon gone")),
            Some(ExplainedTerminalCondition::SessionLost { message: "cleat daemon gone".into() })
        );
        assert!(matches!(
            ended(&|terminals, launch| terminals.failed(launch, "no such binary")),
            Some(ExplainedTerminalCondition::ProcessFailed { message }) if message.contains("no such binary")
        ));
    }
}
