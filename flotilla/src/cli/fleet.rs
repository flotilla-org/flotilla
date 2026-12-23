use color_eyre::Result;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_protocol::{commands::CommandValue, output::OutputFormat, Command, CommandAction};

use flotilla_cli::cli::args::{Cli, CliPaths};
#[cfg(unix)]
use flotilla_cli::frontend::verbs;
#[cfg(unix)]
use flotilla_client::crew_verbs::Ask;

use super::daemon::connect_cli_socket;
use super::resource::run_control_command;

pub(crate) async fn run_fleet_list(cli: &Cli, format: OutputFormat, project: Option<String>, all: bool) -> Result<()> {
    let (crew_id, convoy) = ls_crew_scope(project.as_deref(), all, |key| std::env::var(key).ok());
    #[cfg(unix)]
    if let Some(seat) = verbs::crew_seat().filter(|_| crew_id.is_none()) {
        verbs::print_answer(verbs::crew_ask(cli, &Ask::fleet(project, convoy.as_deref()), seat).await, format);
        return Ok(());
    }
    run_control_command(
        cli,
        Command {
            node_id: None,
            provisioning_target: None,
            context_repo: None,
            action: CommandAction::QueryFleetList { project, crew_id, convoy },
        },
        format,
    )
    .await
}

fn ls_crew_scope(project: Option<&str>, all: bool, env: impl Fn(&str) -> Option<String>) -> (Option<String>, Option<String>) {
    if project.is_some() || all {
        return (None, None);
    }
    let crew_id = env("FLOTILLA_CREW_ID");
    let convoy = if crew_id.is_none() { env("FLOTILLA_CONVOY") } else { None };
    (crew_id, convoy)
}

pub(crate) async fn query_installer_health(cli: &Cli) -> Result<CommandValue, String> {
    cli.require_local_daemon("fleet health").map_err(|error| error.to_string())?;
    let CliPaths { config_dir, state_dir, socket_path } = cli.client_paths()?;
    // Readiness belongs to the daemon already running: never spawn or restart one during install
    // confirmation.
    let daemon = connect_cli_socket(None, &socket_path, &config_dir, &state_dir, true).await?;
    daemon
        .execute_query(
            Command { node_id: None, provisioning_target: None, context_repo: None, action: CommandAction::QueryFleetHealth {} },
            uuid::Uuid::new_v4(),
        )
        .await
}

pub(crate) async fn run_fleet_health(cli: &Cli, format: OutputFormat) -> Result<()> {
    run_control_command(
        cli,
        Command { node_id: None, provisioning_target: None, context_repo: None, action: CommandAction::QueryFleetHealth {} },
        format,
    )
    .await
}

#[cfg(test)]
mod tests {
    #[test]
    fn ls_scope_defaults_to_crew_and_explicit_flags_win() {
        let env = |key: &str| match key {
            "FLOTILLA_CREW_ID" => Some("crew-1".to_string()),
            "FLOTILLA_CONVOY" => Some("convoy-1".to_string()),
            _ => None,
        };
        assert_eq!(super::ls_crew_scope(None, false, env), (Some("crew-1".to_string()), None));
        assert_eq!(super::ls_crew_scope(Some("island"), false, env), (None, None));
        assert_eq!(super::ls_crew_scope(None, true, env), (None, None));
        assert_eq!(super::ls_crew_scope(None, false, |_| None), (None, None));
        assert_eq!(
            super::ls_crew_scope(None, false, |key| (key == "FLOTILLA_CONVOY").then(|| "convoy-1".to_string())),
            (None, Some("convoy-1".to_string()))
        );
    }
}
