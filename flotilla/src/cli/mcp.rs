//! `flotilla mcp`: hands off to the flotilla-mcp sibling beside this binary (#4201), passing the
//! socket and config directory this CLI resolved ahead of the user's arguments. It starts no
//! daemon: its stdout is the MCP session, and a call to a daemon that is down answers as an error.

use color_eyre::Result;
use flotilla_cli::{
    cli::args::{Cli, McpArgs},
    frontend::mcp::run_mcp,
};
use flotilla_client::build_id;

use super::sibling::record_exit_status;

pub(crate) fn run_mcp_command(cli: &Cli, args: McpArgs) -> Result<()> {
    record_exit_status(run_mcp(cli, args, build_id())?);
    Ok(())
}
