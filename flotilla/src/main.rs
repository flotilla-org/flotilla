use std::process::ExitCode;

use color_eyre::Result;
use flotilla_cli::cli::args::{
    Cli, CompleteArgs, CompletionsArgs, DaemonArgs, DaemonSubCommand, DomainCommand, FleetSubCommand, HookArgs, LogsArgs, LsArgs,
    SubCommand, ViewArgs, WaitArgs,
};
use flotilla_client::binary_version;
use flotilla_protocol::{commands::CommandValue, output::OutputFormat, Command, CommandAction};
use flotilla_provider_runtime::ProcessCommandRunner;

mod cli;
mod fleet_health;
mod fleet_prune;

use cli::{
    query_installer_health, run_allocations_command, run_artifact_command, run_attach, run_complete, run_completions, run_control_command,
    run_daemon, run_daemon_bridge, run_daemon_dev_mode, run_daemon_stop, run_domain_command, run_fleet_health, run_fleet_list,
    run_fleet_use, run_fleets, run_hook, run_hooks_command, run_image_command, run_logs, run_manifest_command, run_mcp_command,
    run_memory_command, run_old_names, run_people, run_reconcile_command, run_resource_command, run_status, run_store_command,
    run_table_command, run_tui, run_verb_command, run_wait, run_watch, run_web_command, while_input_is_open,
};

// Parsing and dispatch run in sequence rather than nested: clap's derived
// builders and the dispatch future both need large frames in unoptimised
// builds, and stacking them overflowed Windows' 1 MiB main thread (#2588).
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        // The form every other refusal takes: its causes on one line, for a person or a caller.
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    flotilla_daemon_api::build_info::initialize_build_id(env!("FLOTILLA_BUILD_ID"));
    rigging_tls::install_default_provider();
    color_eyre::install()?;
    let mut cli = Cli::try_parse_with_version(env!("CARGO_PKG_VERSION"), binary_version(env!("CARGO_PKG_VERSION")))
        .unwrap_or_else(|error| exit_cli_parse_error(error));
    let format = OutputFormat::from_json_flag(cli.json);
    let command = cli.command.take();

    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let result = runtime.block_on(Box::pin(run_command(cli, command, format)));
    // The runtime shuts down before this exits with the status of a sibling it ran as a child.
    drop(runtime);
    if let Some(status) = cli::handoff_exit_status() {
        std::process::exit(status);
    }

    result
}

async fn run_command(mut cli: Cli, mut command: Option<SubCommand>, format: OutputFormat) -> Result<()> {
    if let Some(command) = command.as_mut() {
        cli.fleet = command.take_fleet().or(cli.fleet);
        let views = matches!(command, SubCommand::Attach(_)) && format == OutputFormat::Human;
        let finding = find_fleet(&mut cli, command);
        match views {
            true => while_input_is_open(finding).await?,
            false => finding.await?,
        }
    }
    match command {
        Some(SubCommand::View(ViewArgs { address })) => {
            // Parse before handing off so a bad address in a recipe fails
            // loudly at the shell (ADR 0013).
            if let Err(e) = address.parse::<flotilla_protocol::ViewAddress>() {
                eprintln!("error: {e}");
                std::process::exit(2);
            }
            run_tui()
        }
        Some(SubCommand::Daemon(DaemonArgs { command: Some(DaemonSubCommand::Stop), .. })) => run_daemon_stop(&cli).await,
        Some(SubCommand::Daemon(DaemonArgs { command: Some(DaemonSubCommand::DevMode { command }), .. })) => {
            run_daemon_dev_mode(&cli, command).await
        }
        Some(SubCommand::Daemon(DaemonArgs { command: None, timeout, http_listen })) => {
            run_daemon(&cli, timeout, http_listen.as_deref()).await
        }
        Some(SubCommand::Status) => run_status(&cli, format).await,
        Some(SubCommand::Watch) => run_watch(&cli, format).await,
        Some(SubCommand::Wait(args)) if args.leaves.is_empty() => flotilla_cli::frontend::wait::run_wait(&cli, args, format).await,
        Some(SubCommand::Wait(WaitArgs { leaves, namespace, fresher_than, timeout, .. })) => {
            let namespace = namespace.unwrap_or_else(|| "flotilla".into());
            run_wait(&cli, leaves, namespace, fresher_than, timeout, format).await
        }
        Some(SubCommand::Logs(LogsArgs { host, since, level, target })) => run_logs(&cli, host.as_deref(), since, level, target).await,
        Some(SubCommand::Allocations(args)) => run_allocations_command(&cli, args, format).await,
        Some(SubCommand::Memory) => run_memory_command(&cli, format).await,
        Some(SubCommand::Fleet { command: None }) => run_fleet_health(&cli, format).await,
        Some(SubCommand::Fleet { command: Some(FleetSubCommand::Check) }) => {
            let attention = fleet_health::check(query_installer_health(&cli).await).map_err(|error| color_eyre::eyre::eyre!(error))?;
            attention.lines().for_each(|line| eprintln!("{line}"));
            if !attention.healthy() {
                std::process::exit(fleet_health::NOT_THE_BUILD_EXIT);
            }
            Ok(())
        }
        Some(SubCommand::Fleet { command: Some(FleetSubCommand::Spread) }) => {
            let result = query_installer_health(&cli).await;
            match &result {
                Err(error) | Ok(CommandValue::Error { message: error }) => eprintln!("fleet status: {error}"),
                _ => {}
            }
            print!("{}", fleet_health::spread(result));
            Ok(())
        }
        Some(SubCommand::Fleet { command: Some(FleetSubCommand::OldNames) }) => run_old_names(&cli, format).await,
        Some(SubCommand::Fleet { command: Some(FleetSubCommand::List) }) => run_fleets(format).await,
        Some(SubCommand::Fleet { command: Some(FleetSubCommand::Use { name }) }) => run_fleet_use(&name, format).await,
        Some(SubCommand::Fleet { command: Some(FleetSubCommand::Status) }) => {
            cli.require_local_daemon("fleet status")?;
            let paths = cli.client_paths().map_err(|error| color_eyre::eyre::eyre!(error))?;
            // scripts/fleet-install appends to the same file in its DAEMON_CONFIG_DIR.
            let log = match std::fs::read_to_string(paths.config_dir.join("fleet-rolls.log")) {
                Ok(log) => log,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(error) => return Err(color_eyre::eyre::eyre!("cannot read the fleet roll log: {error}")),
            };
            let host = flotilla_protocol::HostName::local();
            print!("{}", fleet_health::rolls(host.as_str(), &log, 3));
            Ok(())
        }
        Some(SubCommand::Fleet { command: Some(FleetSubCommand::Prune { fleet_root, keep_others, dry_run }) }) => {
            if cli.daemon.is_some() {
                return Err(color_eyre::eyre::eyre!("fleet prune operates on local generations; drop --daemon"));
            }
            fleet_prune::run(&fleet_root, &keep_others, dry_run, &ProcessCommandRunner)
                .await
                .map_err(|error| color_eyre::eyre::eyre!(error))
        }
        Some(SubCommand::Fleet { command: Some(FleetSubCommand::PostInstall { cleat_bin, generation, diagnostics_dir }) }) => {
            cli.require_local_daemon("fleet post-install")?;
            run_control_command(
                &cli,
                Command {
                    node_id: None,
                    provisioning_target: None,
                    context_repo: None,
                    action: CommandAction::FleetPostInstall { cleat_bin, generation, diagnostics_dir },
                },
                format,
            )
            .await
        }
        Some(SubCommand::Fleet { command: Some(FleetSubCommand::ForgetHome { home }) }) => {
            run_control_command(
                &cli,
                Command {
                    node_id: None,
                    provisioning_target: None,
                    context_repo: None,
                    action: CommandAction::FleetForgetHome { home: flotilla_protocol::NodeId::new(home) },
                },
                format,
            )
            .await
        }
        Some(SubCommand::Ls(LsArgs { project, all })) => run_fleet_list(&cli, format, project, all).await,
        Some(SubCommand::Attach(args)) => run_attach(&cli, args, format).await,
        Some(SubCommand::Hook(HookArgs { harness, event_type })) => run_hook(&cli, &harness, &event_type).await,
        Some(SubCommand::Hooks { command }) => run_hooks_command(&command).await,
        Some(SubCommand::Verb { command }) => run_verb_command(&cli, command, format).await,
        Some(SubCommand::Web { command }) => run_web_command(&cli, command).await,
        Some(SubCommand::Table(args)) => run_table_command(&cli, args).await,
        Some(SubCommand::Mcp(args)) => run_mcp_command(&cli, args),
        Some(SubCommand::People(args)) => run_people(&cli, args),
        Some(SubCommand::Tui(_)) => run_tui(),
        Some(SubCommand::Resource { command }) => run_resource_command(&cli, command, format),
        Some(SubCommand::Manifest { command }) => run_manifest_command(&cli, command, format).await,
        Some(SubCommand::Reconcile(args)) => run_reconcile_command(&cli, args, format).await,
        Some(SubCommand::Artifact { command }) => run_artifact_command(&cli, command, format).await,
        Some(SubCommand::Store(args)) => run_store_command(&cli, args),
        Some(SubCommand::Archive { command }) => flotilla_cli::frontend::archive::run_archive_command(&cli, command, format).await,
        Some(SubCommand::SessionLog { command }) => {
            flotilla_cli::frontend::session_log::run_session_log_command(&cli, command, format).await
        }
        Some(SubCommand::Domain(DomainCommand::Image(noun))) => run_image_command(&cli, noun, format).await,
        Some(SubCommand::Domain(command)) => run_domain_command(&cli, command, format).await,

        Some(SubCommand::DaemonBridge) => run_daemon_bridge(&cli).await,
        Some(SubCommand::Complete(CompleteArgs { line, cursor_pos })) => {
            run_complete(&cli, &line, cursor_pos).await;
            Ok(())
        }
        Some(SubCommand::Completions(CompletionsArgs { shell })) => {
            run_completions(shell);
            Ok(())
        }

        None => run_tui(),
    }
}

/// Finds the fleet `command` acts on and, when this machine can use several, says which on stderr.
/// Completion offers nothing where another command would refuse.
async fn find_fleet(cli: &mut Cli, command: &SubCommand) -> Result<()> {
    if !command.acts_on_a_fleet() {
        // The dashboard's process reads the same arguments and finds it, and flotilla-people is told it.
        let finds_it = matches!(command, SubCommand::View(_) | SubCommand::Tui(_) | SubCommand::People(_));
        return match cli.fleet.as_ref().filter(|_| !finds_it) {
            Some(fleet) => Err(color_eyre::eyre::eyre!("this command acts on this machine, not on a fleet; drop --fleet {fleet}")),
            None => Ok(()),
        };
    }
    let completing = matches!(command, SubCommand::Complete(_));
    match cli.find_fleet().await {
        Ok(Some(fleet)) if !completing => eprintln!("fleet: {fleet}"),
        Ok(_) => {}
        Err(_) if completing => std::process::exit(0),
        Err(error) => return Err(color_eyre::eyre::eyre!(error)),
    }
    Ok(())
}

fn exit_cli_parse_error(error: clap::Error) -> ! {
    let hint = flotilla_commands::subject_parse_hint(&error);
    let exit_code = error.exit_code();
    if let Err(print_error) = error.print() {
        eprintln!("failed to print command-line error: {print_error}");
    }
    if let Some(hint) = hint {
        eprintln!("\n{hint}");
    }
    std::process::exit(exit_code)
}
