//! `flotilla table`'s handoff to the flotilla-table sibling beside this binary (#4249), shared by
//! the operator CLI and the pushed vessel CLI, which both ship it beside them.

use std::ffi::OsString;

use color_eyre::{eyre::eyre, Result};
use flotilla_client::{
    sibling::{hand_off, Sibling},
    DaemonEndpoint,
};

use crate::cli::args::{Cli, TableArgs};

/// Runs flotilla-table with `args` after the daemon this CLI resolved, telling it this `build`. On
/// Unix this replaces the process and returns only an error; elsewhere it returns the status the
/// sibling exited with.
pub fn run_table(cli: &Cli, args: TableArgs, build: &str) -> Result<i32> {
    let endpoint = cli.daemon_endpoint().map_err(|error| eyre!(error))?;
    let handed = [endpoint_args(&endpoint), json_arg(cli.json), args.args].concat();
    hand_off(Sibling::Table, handed, build).map_err(|error| eyre!(error))
}

/// Whether `args` only ask flotilla-table for its help or version, which need no daemon.
pub fn asks_for_help(args: &[OsString]) -> bool {
    args.iter().any(|arg| ["-h", "--help", "-V", "--version"].iter().any(|flag| arg == flag))
}

/// The arguments that name `endpoint` to a sibling, resolved here so the sibling chooses no other.
pub fn endpoint_args(endpoint: &DaemonEndpoint) -> Vec<OsString> {
    match endpoint {
        DaemonEndpoint::Local(socket) => vec!["--socket".into(), socket.into()],
        DaemonEndpoint::Tender(_) | DaemonEndpoint::Ssh(_) => vec!["--daemon".into(), endpoint.to_string().into()],
    }
}

fn json_arg(json: bool) -> Vec<OsString> {
    json.then(|| "--json".into()).into_iter().collect()
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::cli::args::SubCommand;

    fn table_args(cli: &Cli) -> Vec<OsString> {
        match &cli.command {
            Some(SubCommand::Table(table)) => table.args.clone(),
            _ => panic!("not the table command"),
        }
    }

    #[test]
    fn table_passes_its_arguments_through_after_the_resolved_globals() {
        let cli = Cli::try_parse_from(["flotilla", "--json", "table", "convoys", "--where", "status.phase==Landed", "--help"])
            .expect("table parses");
        let user = table_args(&cli);
        assert_eq!(user, ["convoys", "--where", "status.phase==Landed", "--help"], "flotilla-table's flags, its --help included");
        assert!(asks_for_help(&user));

        assert_eq!(json_arg(cli.json), ["--json"]);
        assert_eq!(endpoint_args(&DaemonEndpoint::Local("/c/run/flotilla.sock".into())), ["--socket", "/c/run/flotilla.sock"]);
        for named in ["ssh://udder", "tender/ab12:flotilla/http/lab/home-1"] {
            let endpoint = DaemonEndpoint::parse(named, &rigging_process::ProcessEnvVars).expect("endpoint");
            assert_eq!(endpoint_args(&endpoint), ["--daemon", named]);
        }

        let cli = Cli::try_parse_from(["flotilla", "table"]).expect("bare table lists");
        assert!(table_args(&cli).is_empty());
    }
}
