//! `flotilla table`: hands off to the flotilla-table sibling beside this binary (#4249), passing
//! the global flags this CLI resolved ahead of the user's arguments.

use color_eyre::Result;
use flotilla_cli::{
    cli::args::{Cli, TableArgs},
    frontend::{
        connection::connect_daemon,
        table::{asks_for_help, run_table},
    },
};
use flotilla_client::{build_id, DaemonEndpoint};

use super::sibling::record_exit_status;

pub(crate) async fn run_table_command(cli: &Cli, args: TableArgs) -> Result<()> {
    // Reach the daemon first, as other commands do, asking this host's service for it if need be;
    // the sibling only reads it. Not for help, nor over ssh, which the sibling refuses.
    let ssh = matches!(cli.daemon_endpoint().map_err(|error| color_eyre::eyre::eyre!(error))?, DaemonEndpoint::Ssh(_));
    if !ssh && cfg!(unix) && !asks_for_help(&args.args) {
        drop(connect_daemon(cli).await?);
    }
    record_exit_status(run_table(cli, args, build_id())?);
    Ok(())
}
