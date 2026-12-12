//! An independent row's "Attach temporarily", resolved as the TUI resolves it, names its session's
//! facet as `flotilla attach` selects it: the row's action through the CLI's own selection.
#![cfg(unix)]

use clap::Parser;
use flotilla_cli::{
    cli::args::Cli,
    frontend::attach::{reach, select_once},
};
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::CrewMix;
use flotilla_protocol::{
    commands::CommandValue,
    result_set::{QueryId, Rows},
    view_address::ViewAddress,
    CommandAction,
};
use flotilla_tui::table_view::{project, QueryRows, TableIntent, TableRows};

// A shell in the host's environment is an independent session; its row's attach action selects it.
#[tokio::test(start_paused = true)]
async fn an_independent_rows_attach_selects_its_session() {
    let daemon = TestDaemon::builder().host_direct(true).agent("stall_rate = 1.0").start().await;
    let kinds = daemon.list::<flotilla_resources::FulfilmentKind>().await;
    let kind = kinds
        .iter()
        .find(|kind| kind.spec.realisation == flotilla_resources::FulfilmentRealisation::HostDirect)
        .expect("a host-direct kind");
    daemon.dispatch(CrewMix::Coder, &kind.metadata.name).await;
    let crew = daemon
        .wait_row("the crew's terminal running", "terminal_session", "", |row| {
            row.get("openable").and_then(|v| v.as_str()) == Some("Realised")
        })
        .await;
    let environment = crew.get("environment").and_then(|v| v.as_str()).expect("the host's environment").to_owned();
    let started = daemon.execute(CommandAction::EnvironmentShell { environment: format!("prov:{environment}") }).await;
    let CommandValue::TerminalStarted { address } = started else { panic!("a shell starts: {started:?}") };
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    for row in daemon.rows("terminal_session", "").await {
        eprintln!("TERM {}", serde_json::to_string(&row).unwrap());
    }
    let query = QueryId::Independents { scope: None };
    let result = daemon
        .wait_query(
            query.clone(),
            |result| matches!(&result.rows, Rows::Independents { rows, .. } if rows.iter().any(|row| row.attach.is_some())),
        )
        .await;
    let Rows::Independents { rows, .. } = &result.rows else { unreachable!() };
    let sockets = tempfile::Builder::new().prefix("ia").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("d.sock");
    let _served = daemon.serve_socket(&socket);
    let cli = Cli::try_parse_from(["flotilla", "--socket", &socket.display().to_string()]).expect("the CLI's arguments");
    let reach = reach(&cli, &rigging_process::ProcessEnvVars).expect("the CLI reaches it");

    let data = TableRows { independent_results: vec![QueryRows { query: &query, rows, state: &result.state }], ..TableRows::default() };
    let view = project(&ViewAddress::Independents { scope: None }, &data).expect("the independents table");
    let action = view.rows.iter().flat_map(|row| &row.actions).find(|action| action.id == "attach").expect("an attach action");
    let TableIntent::Attach { reference } = &action.intent else { panic!("an attach: {:?}", action.intent) };
    let selected = select_once(&reach, reference).await.expect("the tables are read");

    assert_eq!(selected.map(|facet| facet.address), Ok(address));
}
