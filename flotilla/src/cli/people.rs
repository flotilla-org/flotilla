//! `flotilla people`: hands off to the flotilla-people sibling beside this binary (#5370), with this
//! machine's own directories and socket. It acts from this machine, as the device this machine is, and
//! finds the fleets itself.

use std::ffi::OsString;

use color_eyre::{eyre::eyre, Result};
use flotilla_cli::cli::args::{Cli, PeopleArgs};
use flotilla_client::sibling::Sibling;

use super::sibling::run_sibling;

pub(crate) fn run_people(cli: &Cli, args: PeopleArgs) -> Result<()> {
    if cli.daemon.is_some() {
        return Err(eyre!("`flotilla people` acts from this machine, through no one daemon: name the fleet with --fleet"));
    }
    let paths = cli.client_paths().map_err(|error| eyre!(error))?;
    let mut handed: Vec<OsString> = vec!["--socket".into(), paths.socket_path.into()];
    handed.extend(["--config-dir".into(), paths.config_dir.into(), "--state-dir".into(), paths.state_dir.into()]);
    if cli.json {
        handed.push("--json".into());
    }
    if let Some(fleet) = &cli.fleet {
        handed.extend(["--fleet".into(), fleet.into()]);
    }
    handed.extend(args.args);
    run_sibling(Sibling::People, handed)
}
