//! `flotilla mcp`'s handoff to the flotilla-mcp sibling beside this binary (#4201, #4249 rulings
//! 1-3), shared by the operator CLI and the pushed vessel CLI. Harness config names
//! `flotilla mcp`; this crate carries no MCP code.

use std::ffi::OsString;

use color_eyre::{eyre::eyre, Result};
use flotilla_client::{
    sibling::{hand_off, Sibling},
    DaemonEndpoint,
};

use super::table::endpoint_args;
use crate::cli::args::{Cli, McpArgs};

/// Runs flotilla-mcp with `args` after the daemon this CLI resolved, telling it this `build`. On
/// Unix this replaces the process and returns only an error; elsewhere it returns the status the
/// sibling exited with.
pub fn run_mcp(cli: &Cli, args: McpArgs, build: &str) -> Result<i32> {
    let endpoint = cli.daemon_endpoint().map_err(|error| eyre!(error))?;
    hand_off(Sibling::Mcp, handoff_args(&endpoint, args.args), build).map_err(|error| eyre!(error))
}

/// flotilla-mcp's arguments: the daemon this CLI resolved, then `user`'s.
fn handoff_args(endpoint: &DaemonEndpoint, user: Vec<OsString>) -> Vec<OsString> {
    [endpoint_args(endpoint), user].concat()
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::cli::args::SubCommand;

    // Behaviour: `flotilla mcp` passes every argument through, its --help included, after the
    // daemon it resolved.
    #[test]
    fn mcp_passes_its_arguments_through_after_the_resolved_socket() {
        let cli = Cli::try_parse_from(["flotilla", "mcp", "--context", "project:flotilla", "--help"]).expect("mcp parses");
        let Some(SubCommand::Mcp(args)) = cli.command else { panic!("not the mcp command") };
        assert_eq!(
            handoff_args(&DaemonEndpoint::Local("/c/run/flotilla.sock".into()), args.args),
            ["--socket", "/c/run/flotilla.sock", "--context", "project:flotilla", "--help"]
        );
    }
}
