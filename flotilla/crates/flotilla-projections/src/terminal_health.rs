//! Shared crew-session condition projection for convoy explanations and surfaces.

use flotilla_protocol::ExplainedTerminalCondition;
use flotilla_resources::{
    crew_sessions::{CrewSession, CrewState},
    terminal_records::PROCESS_EXITED,
};

/// What is wrong with `session`, if anything is.
pub fn condition(session: &CrewSession) -> Option<ExplainedTerminalCondition> {
    let ended = |otherwise: &str| session.not_running().unwrap_or_else(|| otherwise.into());
    match session.state() {
        CrewState::Failed => Some(ExplainedTerminalCondition::ProcessFailed { message: ended("terminal launch failed") }),
        CrewState::Lost => Some(ExplainedTerminalCondition::SessionLost { message: ended("external session is absent") }),
        CrewState::Stopped if session.launch().exited() => {
            Some(ExplainedTerminalCondition::ProcessExited { message: ended(PROCESS_EXITED) })
        }
        _ => {
            // A turn this home gave it and holds unconfirmed (#3108).
            let delivery = session.delivery();
            let unconfirmed = delivery.unconfirmed_since.map(|since| ExplainedTerminalCondition::DeliveryUnconfirmed {
                message: match &delivery.unconfirmable {
                    Some(why) => format!("a turn sent at {} is held and is not sent again: {why}", since.to_rfc3339()),
                    None => format!(
                        "a turn sent at {} is held; it is not sent again until the agent's record confirms it or the hold runs out",
                        since.to_rfc3339()
                    ),
                },
            });
            // The environment it runs in, or waits on, cannot serve it; else (#3618) a crew that
            // cannot reach its daemon loses hooks and settlement; else its launch waits on something.
            let unreachable = || session.terminal()?.observation.daemon_unreachable.as_deref();
            let unavailable = session.environment_unavailable().or_else(unreachable).or_else(|| session.launch().waiting());
            unconfirmed
                .or_else(|| unavailable.map(|message| ExplainedTerminalCondition::ProviderUnavailable { message: message.to_owned() }))
        }
    }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::CrewAttention;
    use flotilla_provisioning_testkit::{EngineFixture, EngineReads, FeedersFixture, TerminalsFixture};
    use flotilla_resources::{
        crew_sessions::CrewLaunch, feeder_records::FeederRecords, launch_observations::DeliveryObservation,
        terminal_records::TerminalObservation,
    };

    use super::*;

    /// An agent's launch in a terminal, requested and then taken through `steps`.
    fn typed(steps: impl FnOnce(&TerminalsFixture, &str)) -> CrewLaunch {
        let engine = EngineFixture::at("home");
        let terminals = &engine.terminals;
        let launch = terminals.request(&TerminalsFixture::agent(&engine.vessels.request("convoy", "work", "home"), "coder", "env"));
        steps(terminals, &launch);
        terminals.record(&launch).into()
    }

    /// An agent's launch as a feeder, requested and then taken through `steps`.
    fn fed(steps: impl FnOnce(&FeedersFixture, &str)) -> CrewLaunch {
        let home = EngineReads::open("home");
        let feeders = home.engine.feeders.as_ref().expect("a home that runs feeders");
        let launch = feeders.request("vessel", "coder", "env");
        steps(feeders, &launch);
        feeders.feeders.get(&launch).expect("read").expect("feeder").into()
    }

    fn running() -> [CrewLaunch; 2] {
        [typed(|terminals, launch| terminals.ready(launch, "crew-session", &Default::default())), fed(FeedersFixture::ready)]
    }

    fn unavailable(message: &str) -> Option<ExplainedTerminalCondition> {
        Some(ExplainedTerminalCondition::ProviderUnavailable { message: message.into() })
    }

    /// A turn held unconfirmed.
    fn holding() -> DeliveryObservation {
        DeliveryObservation { unconfirmed_since: Some(flotilla_store_testkit::fixed_now()), ..Default::default() }
    }

    // What a running session's crew needs, first to last, however it runs: its held turn, then its
    // environment. With neither it has no condition.
    #[tokio::test]
    async fn a_running_session_explains_what_holds_it_up() {
        for launch in running() {
            let built = |delivery, environment: Option<&str>| {
                let environment = environment.map(str::to_owned);
                CrewSession::builder()
                    .launch(launch.clone())
                    .here(true)
                    .delivery(delivery)
                    .maybe_environment_unavailable(environment)
                    .build()
            };
            assert_eq!(condition(&built(Default::default(), None)), None);
            let oom = "environment env: cgroup_oom";
            assert_eq!(condition(&built(Default::default(), Some(oom))), unavailable(oom));
            let held = built(holding(), Some(oom));
            assert!(matches!(condition(&held), Some(ExplainedTerminalCondition::DeliveryUnconfirmed { .. })));
            assert_eq!(held.attention(None), Some(CrewAttention::DeliveryUnconfirmed));
        }
    }

    // #3618: a crew in a terminal that cannot reach its daemon loses hooks and settlement.
    #[tokio::test]
    async fn a_running_terminal_explains_a_lost_way_to_its_daemon() {
        let [typed, _] = running();
        let lost = "daemon forward down: ssh exited";
        let observation = TerminalObservation { daemon_unreachable: Some(lost.into()), ..Default::default() };
        let session = CrewSession::builder().launch(typed).here(true).observation(observation).build();
        assert_eq!(condition(&session), unavailable(lost));
    }

    #[tokio::test]
    async fn a_session_waiting_for_its_environment_explains_it() {
        for launch in [typed(|_, _| {}), fed(|_, _| {})] {
            let waits = "environment env: being realised";
            let starting = CrewSession::builder().launch(launch).here(true).environment_unavailable(waits.into()).build();
            assert_eq!(condition(&starting), unavailable(waits));
        }
    }

    // An ended session explains how it ended, whatever was observed of it before; an exited agent
    // is resumable in its checkout (#3108).
    #[tokio::test]
    async fn an_ended_session_explains_how_it_ended() {
        let ended = |launch: CrewLaunch| {
            let session = CrewSession::builder().launch(launch).here(true).delivery(holding()).build();
            assert_ne!(session.attention(None), Some(CrewAttention::DeliveryUnconfirmed), "an ended session holds no turn");
            condition(&session).expect("condition")
        };
        let typed = |end: &dyn Fn(&TerminalsFixture, &str)| {
            ended(self::typed(|terminals, launch| {
                terminals.ready(launch, "crew-session", &Default::default());
                end(terminals, launch);
            }))
        };
        let exit = "agent exited with code 3; resume relaunches it in the existing checkout";
        let exited = typed(&|terminals, launch| terminals.exited(launch, exit));
        assert_eq!(exited, ExplainedTerminalCondition::ProcessExited { message: format!("process exited: {exit}") });
        assert_eq!(exited.to_string(), format!("crew process exited: {exit}"));
        assert_eq!(
            typed(&|terminals, launch| terminals.lost(launch, "cleat daemon gone")),
            ExplainedTerminalCondition::SessionLost { message: "cleat daemon gone".into() }
        );
        assert!(matches!(
            typed(&|terminals, launch| terminals.failed(launch, "no such binary")),
            ExplainedTerminalCondition::ProcessFailed { message } if message.contains("no such binary")
        ));
        let fed = ended(fed(|feeders, launch| {
            feeders.ready(launch);
            feeders.exited(launch);
        }));
        assert!(matches!(fed, ExplainedTerminalCondition::ProcessExited { .. }), "{fed:?}");
    }
}
