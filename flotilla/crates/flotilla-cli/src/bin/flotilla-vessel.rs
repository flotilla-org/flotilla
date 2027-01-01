//! The pushed flotilla CLI. Its dependency graph has neither the daemon nor TUI; `table` hands off
//! to the flotilla-table sibling published beside it (#4261), and `mcp` to flotilla-mcp (#4201).
use color_eyre::{eyre::eyre, Result};
use flotilla_cli::{
    cli::args::{Cli, SubCommand},
    frontend,
};
use flotilla_protocol::output::OutputFormat;

fn main() -> Result<()> {
    std::env::set_var("FLOTILLA_CONTAINED_HOST_DAEMON", "1");
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(run())
}

async fn run() -> Result<()> {
    // The siblings `table` and `mcp` hand off to check this is their build (#5116).
    flotilla_daemon_api::build_info::initialize_build_id(env!("FLOTILLA_BUILD_ID"));
    color_eyre::install()?;
    // Every target/repository helper connects to the vessel's host endpoint.
    // A missing host socket is an error, never a request to spawn flotillad.
    let mut cli = Cli::try_parse_with_version(env!("CARGO_PKG_VERSION"), env!("CARGO_PKG_VERSION")).unwrap_or_else(|error| error.exit());
    if let Some(fleet) = &cli.fleet {
        return Err(color_eyre::eyre::eyre!("a vessel acts on the fleet its convoy belongs to; drop --fleet {fleet}"));
    }
    let format = OutputFormat::from_json_flag(cli.json);
    match cli.command.take() {
        Some(SubCommand::Domain(command)) => frontend::resource::run_domain_command(&cli, command, format).await,
        Some(SubCommand::Attach(args)) => frontend::attach::run_attach(&cli, args, format).await,
        Some(SubCommand::Resource { command }) => frontend::resource::run_resource_command(command, format),
        Some(SubCommand::Manifest { command }) => frontend::manifest::run_manifest_command(&cli, command, format).await,
        Some(SubCommand::Reconcile(args)) => frontend::manifest::run_reconcile_command(&cli, args, format).await,
        Some(SubCommand::Table(args)) => {
            // Never spawns a daemon: the sibling reads the vessel's host socket, as every command here does.
            let status = frontend::table::run_table(&cli, args, flotilla_daemon_api::build_info::build_id())?;
            std::process::exit(status)
        }
        Some(SubCommand::Mcp(args)) => {
            // The sibling reads the vessel's host socket and calls verbs as this crew.
            let status = frontend::mcp::run_mcp(&cli, args, flotilla_daemon_api::build_info::build_id())?;
            std::process::exit(status)
        }
        Some(SubCommand::Status) => frontend::logs::run_status(&cli, format).await,
        Some(SubCommand::Watch) => frontend::logs::run_watch(&cli, format).await,
        Some(SubCommand::Wait(args)) if args.leaves.is_empty() => Err(eyre!(frontend::wait::TYPED_TO_A_CREW)),
        Some(SubCommand::Wait(args)) => {
            let namespace = args.namespace.unwrap_or_else(|| "flotilla".into());
            frontend::logs::run_wait(&cli, args.leaves, namespace, args.fresher_than, args.timeout, format).await
        }
        Some(SubCommand::Logs(args)) => frontend::logs::run_logs(&cli, args.host.as_deref(), args.since, args.level, args.target).await,
        Some(SubCommand::Hook(args)) => frontend::hooks::run_hook(&cli, &args.harness, &args.event_type).await,
        Some(SubCommand::Hooks { command }) => frontend::hooks::run_hooks_command(&command).await,
        Some(SubCommand::Artifact { command }) => frontend::artifact::run_artifact_command(&cli, command, format).await,
        Some(SubCommand::SessionLog { command }) => frontend::session_log::run_session_log_command(&cli, command, format).await,
        Some(SubCommand::Verb { command }) => frontend::verbs::run_verb_command(&cli, command, format).await,
        Some(SubCommand::Complete(args)) => {
            frontend::hooks::run_complete(&cli, &args.line, args.cursor_pos).await;
            Ok(())
        }
        Some(SubCommand::Completions(args)) => {
            frontend::hooks::run_completions(args.shell);
            Ok(())
        }
        _ => Err(eyre!(
            "this vessel CLI provides domain commands, verbs, tables, MCP, artifacts, session logs and hooks; use the host CLI for operator surfaces"
        )),
    }
}
