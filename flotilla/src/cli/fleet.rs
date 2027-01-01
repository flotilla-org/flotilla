use color_eyre::{eyre::eyre, Result};
use fleet_doors::{Door, Fleet};
use flotilla_client::{fleets::Fleets, DaemonEndpoint, SocketDaemon};
use flotilla_config::ConfigStore;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_paths::path_policy::PathPolicy;
use flotilla_protocol::{commands::CommandValue, output::OutputFormat, Command, CommandAction};
use rigging_process::ProcessEnvVars;
use serde_json::json;

use flotilla_cli::cli::args::Cli;
#[cfg(unix)]
use flotilla_cli::frontend::verbs;
#[cfg(unix)]
use flotilla_client::crew_verbs::Ask;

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

/// `flotilla fleet list`: the fleets this machine can use.
pub(crate) async fn run_fleets(format: OutputFormat) -> Result<()> {
    let known =
        Fleets::ask(&PathPolicy::from_process_env().config_dir.into_path_buf(), &ProcessEnvVars).await.map_err(|error| eyre!(error))?;
    if format == OutputFormat::Json {
        let homes = |fleet: &Fleet| -> Vec<_> {
            let home = |door: &Door| json!({ "machine": door.machine, "publication": door.publication.to_string(), "own": door.own, "reachable": door.reachable });
            fleet.doors.iter().map(home).collect()
        };
        let fleet = |fleet: &Fleet| json!({ "name": fleet.label, "default": known.is_default(fleet), "homes": homes(fleet) });
        let fleets: Vec<_> = known.fleets.iter().map(fleet).collect();
        println!("{}", serde_json::to_string_pretty(&json!({ "kind": "fleets", "default": known.default, "fleets": fleets }))?);
        return Ok(());
    }
    if known.fleets.is_empty() {
        println!("no fleets: this machine's Tender holds no front door, and no flotillad runs here");
    } else {
        println!("{}", known.lines(&known.fleets));
    }
    if let Some(default) = known.default.as_ref().filter(|_| !known.fleets.iter().any(|fleet| known.is_default(fleet))) {
        println!("the default, {default}, names no one of them");
    }
    Ok(())
}

/// `flotilla fleet use`: makes the fleet `name` names the default.
pub(crate) async fn run_fleet_use(name: &str, format: OutputFormat) -> Result<()> {
    let config_dir = PathPolicy::from_process_env().config_dir.into_path_buf();
    let known = Fleets::ask(&config_dir, &ProcessEnvVars).await.map_err(|error| eyre!(error))?;
    let fleet = known.choose(Some(name)).map_err(|error| eyre!(error))?.ok_or_else(|| eyre!("this machine can use no fleet"))?;
    ConfigStore::with_base(config_dir).save_fleet(&fleet.label).map_err(|error| eyre!(error))?;
    match format {
        OutputFormat::Json => println!("{}", json!({ "kind": "fleet_default", "name": fleet.label })),
        OutputFormat::Human => println!("commands on this machine now act on {} by default", fleet.label),
    }
    Ok(())
}

pub(crate) async fn query_installer_health(cli: &Cli) -> Result<CommandValue, String> {
    cli.require_local_daemon("fleet health").map_err(|error| error.to_string())?;
    // Readiness belongs to the daemon already running: its service is not asked to start one during
    // install confirmation.
    let daemon = SocketDaemon::connect_endpoint(&DaemonEndpoint::Local(cli.client_paths()?.socket_path)).await?;
    daemon
        .execute_query(
            Command { node_id: None, provisioning_target: None, context_repo: None, action: CommandAction::QueryFleetHealth {} },
            uuid::Uuid::new_v4(),
        )
        .await
}

pub(crate) async fn run_old_names(cli: &Cli, format: OutputFormat) -> Result<()> {
    run_control_command(cli, Command::builder().action(CommandAction::QueryOldNames {}).build(), format).await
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
