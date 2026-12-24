use std::ffi::OsString;

use color_eyre::{eyre::eyre, Result};
use flotilla_cli::cli::args::{Cli, ResourceSubCommand, ValidateArgs};
pub(crate) use flotilla_cli::frontend::resource::{exit_command_error, run_artifact_command, run_control_command, run_domain_command};
use flotilla_client::{build_id, sibling::hand_off_to_daemon_binary};
use flotilla_protocol::output::OutputFormat;

use super::sibling::record_exit_status;

pub(crate) async fn run_resource_command(cli: &Cli, command: ResourceSubCommand, format: OutputFormat) -> Result<()> {
    match command {
        ResourceSubCommand::Validate(args) => run_validate(cli, args),
        command => flotilla_cli::frontend::resource::run_resource_command(cli, command, format).await,
    }
}

/// Runs `flotillad validate` beside this binary, over the directories and socket this command
/// resolved. Shim `resource-validate-handoff`: scripts from before
/// `flotillad validate` call the next generation by this name.
fn run_validate(cli: &Cli, args: ValidateArgs) -> Result<()> {
    let paths = cli.client_paths().map_err(|error| eyre!(error))?;
    let mut handed: Vec<OsString> = vec!["validate".into()];
    handed.extend(["--config-dir".into(), paths.config_dir.into(), "--state-dir".into(), paths.state_dir.into()]);
    handed.extend(["--socket".into(), paths.socket_path.into()]);
    handed.extend(args.args);
    record_exit_status(hand_off_to_daemon_binary("`flotilla resource validate`", handed, build_id()).map_err(|error| eyre!(error))?);
    Ok(())
}
