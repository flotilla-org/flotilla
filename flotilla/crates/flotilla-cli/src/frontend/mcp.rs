//! `flotilla mcp`'s handoff to the flotilla-mcp sibling beside this binary (#4201, #4249 rulings
//! 1-3), shared by the operator CLI and the pushed vessel CLI. Harness config names
//! `flotilla mcp`; this crate carries no MCP code.

use std::ffi::OsString;

use color_eyre::{eyre::eyre, Result};
use flotilla_client::sibling::{hand_off, Sibling};

use crate::cli::args::{Cli, CliPaths, McpArgs};

/// Runs flotilla-mcp with `args` after this host's daemon socket and config directory, telling it
/// this `build`. On Unix this replaces the process and returns only an error; elsewhere it returns
/// the status the sibling exited with. It serves this host's daemon only, so a remote one is
/// refused here.
pub fn run_mcp(cli: &Cli, args: McpArgs, build: &str) -> Result<i32> {
    if let Some(remote) = cli.remote_daemon().map_err(|error| eyre!(error))? {
        return Err(eyre!("flotilla mcp serves this host's daemon and cannot serve {remote}; drop --daemon or unset FLOTILLA_DAEMON"));
    }
    let paths = cli.client_paths().map_err(|error| eyre!(error))?;
    hand_off(Sibling::Mcp, handoff_args(&paths, args.args), build).map_err(|error| eyre!(error))
}

/// flotilla-mcp's arguments: the socket and config directory this CLI resolved, then `user`'s.
fn handoff_args(paths: &CliPaths, user: Vec<OsString>) -> Vec<OsString> {
    let mut args: Vec<OsString> =
        vec!["--socket".into(), paths.socket_path.clone().into(), "--config-dir".into(), paths.config_dir.clone().into()];
    args.extend(user);
    args
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use clap::Parser;

    use super::*;
    use crate::cli::args::SubCommand;

    // Behaviour: `flotilla mcp` passes every argument through, its --help included, after the
    // socket and config directory it resolved.
    #[test]
    fn mcp_passes_its_arguments_through_after_the_resolved_socket() {
        let cli = Cli::try_parse_from(["flotilla", "mcp", "--context", "project:flotilla", "--help"]).expect("mcp parses");
        let Some(SubCommand::Mcp(args)) = cli.command else { panic!("not the mcp command") };
        let paths = CliPaths {
            config_dir: PathBuf::from("/c"),
            state_dir: PathBuf::from("/s"),
            socket_path: PathBuf::from("/c/run/flotilla.sock"),
        };
        assert_eq!(
            handoff_args(&paths, args.args),
            ["--socket", "/c/run/flotilla.sock", "--config-dir", "/c", "--context", "project:flotilla", "--help"]
        );
    }
}
