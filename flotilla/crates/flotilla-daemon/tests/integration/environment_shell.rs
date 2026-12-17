//! `flotilla environment <env> shell`: a tool terminal session started in a live environment at
//! its home, answered by its address for the CLI to view.

use flotilla_address::{record_name, Address, Kind};
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_resources::{terminal_records::launch_of, Environment, ResourceObject, TerminalSession, TerminalSessionPhase};

// A shell in a crew's live environment is a terminal session in no vessel, addressed under this
// home by its launch name, and it runs; an environment this home does not hold is refused, named.
#[tokio::test(start_paused = true)]
async fn a_shell_starts_in_a_live_environment_and_an_unknown_one_is_refused() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let crews = format!("env-{}-", flotilla_resources::convoy::launch_of(&convoy));
    let environment = daemon
        .wait("the crew's environment ready", |environment: &ResourceObject<Environment>| {
            environment.metadata.name.starts_with(&crews)
                && environment.status.as_ref().is_some_and(|status| status.phase == flotilla_resources::EnvironmentPhase::Ready)
        })
        .await
        .metadata
        .name;

    let started = daemon.execute(CommandAction::EnvironmentShell { environment: format!("prov:{environment}") }).await;
    let CommandValue::TerminalStarted { address } = &started else { panic!("a shell starts: {started:?}") };
    let address: Address = address.parse().expect("a canonical address");
    assert_eq!(address.kind(), Kind::Terminal);
    assert_eq!(address.get(Kind::Host), Some(daemon.home().as_str()));
    let launch = record_name(&address).expect("the launch it names");
    let session = daemon
        .wait("the shell running", |session: &ResourceObject<TerminalSession>| {
            launch_of(session) == Some(launch.as_str())
                && session.status.as_ref().is_some_and(|status| status.phase == TerminalSessionPhase::Running)
        })
        .await;
    assert_eq!(session.spec.env_ref, environment);
    assert_eq!(session.spec.role, "shell");
    assert!(matches!(&session.spec.source, flotilla_resources::TerminalSessionSource::Tool { command } if command.contains("SHELL")));

    let refused = daemon.execute(CommandAction::EnvironmentShell { environment: "prov:no-such-env".into() }).await;
    let CommandValue::Error { message } = &refused else { panic!("an unknown environment is refused: {refused:?}") };
    assert!(message.contains("no-such-env"), "{message}");
}
