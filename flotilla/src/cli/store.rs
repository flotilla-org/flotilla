use std::ffi::OsString;

use color_eyre::{eyre::eyre, Result};
use flotilla_cli::cli::args::{Cli, StoreArgs};
use flotilla_client::{build_id, sibling::hand_off_to_daemon_binary};

use super::sibling::record_exit_status;

/// Runs `flotillad store` beside this binary, over the state directory this command resolved.
pub(crate) fn run_store_command(cli: &Cli, args: StoreArgs) -> Result<()> {
    cli.require_local_daemon("store")?;
    let paths = cli.client_paths().map_err(|error| eyre!(error))?;
    let mut handed: Vec<OsString> = vec!["--state-dir".into(), paths.state_dir.into(), "store".into()];
    handed.extend(args.args);
    record_exit_status(hand_off_to_daemon_binary("`flotilla store`", handed, build_id()).map_err(|error| eyre!(error))?);
    Ok(())
}
