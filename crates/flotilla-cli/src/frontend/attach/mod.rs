//! `flotilla attach`: selects one existing terminal facet by reading this host's daemon's tables,
//! then views it as a cleat client over this host's Tender Binding of the Cleat daemon that
//! publishes it. It creates nothing and resolves no route: Tender reaches the publishing host.

mod select;
mod stream;
mod view;

use color_eyre::{eyre::eyre, Result};
use flotilla_protocol::{commands::AttachMode, output::OutputFormat, AttachBinding};

pub use select::{choose, Candidate, Facet, Refusal, Tables, CLEAT_SESSION};
pub use view::{seat_name, view, Attach, Cleat, Ended, Note, Reach, Seat, TerminalClient, RECONNECT_STATUS};

use super::connection::{connect_daemon, reset_sigpipe};
use crate::cli::args::{attach_mode, AttachArgs, Cli};

pub async fn run_attach(cli: &Cli, args: AttachArgs, format: OutputFormat) -> Result<()> {
    reset_sigpipe();
    let mode = attach_mode(args.watch, args.strict, args.take);
    if format == OutputFormat::Json {
        let reach = reach(cli).await?;
        let selected = choose(&Tables::read(&reach.daemon).await.map_err(|error| eyre!(error))?.candidates(), &args.reference);
        match selected {
            Ok(facet) => println!("{}", flotilla_protocol::output::json_pretty(&facet)),
            Err(refusal) => {
                let message = refusal.to_string();
                println!("{}", flotilla_protocol::output::json_pretty(&flotilla_protocol::CommandValue::Error { message }));
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    view_from_cli(cli, &args.reference, mode, args.follow).await
}

/// Views what `reference` selects at this terminal, then exits with how viewing ended.
pub async fn view_from_cli(cli: &Cli, reference: &str, mode: AttachMode, follow: bool) -> Result<()> {
    let reach = reach(cli).await?;
    let attach = Attach { reference: reference.to_owned(), mode, follow };
    let mut waiting = None;
    let mut note = |note: Note<'_>| match note {
        Note::Selected(facet) => {
            waiting = None;
            tokio::spawn(stamp_pane(facet.address.clone()));
        }
        Note::Waiting(refusal) => {
            let said = refusal.to_string();
            if waiting.as_ref() != Some(&said) {
                eprintln!("flotilla: waiting: {said}");
                waiting = Some(said);
            }
        }
        Note::Reconnecting(facet) => eprintln!("flotilla: the connection to {} dropped; reconnecting", facet.address),
        Note::Followed(why) => eprintln!("flotilla: {why}; selecting {reference} again"),
    };
    match view(&attach, &reach, &Cleat, &mut note).await {
        Ok(Ended::Exited(status)) => std::process::exit(status.unwrap_or(1)),
        Ok(Ended::Facet(why)) | Err(why) => {
            eprintln!("flotilla: {why}");
            std::process::exit(1);
        }
    }
}

/// This host's daemon, started if it is not running, and its Tender. Attach reads this host's
/// tables and Bindings, so another host's daemon is refused.
async fn reach(cli: &Cli) -> Result<Reach> {
    if let Some(remote) = cli.remote_daemon().map_err(|error| eyre!(error))? {
        return Err(eyre!("attach reads this host's daemon and Tender, not {remote}; drop --daemon or unset FLOTILLA_DAEMON"));
    }
    drop(connect_daemon(cli).await?);
    let tender = tender_types::paths::runtime_dir_from_env().map_err(|error| eyre!("this host's Tender: {error}"))?;
    Ok(Reach { daemon: cli.socket_path(), tender })
}

/// Stamps the facet's address onto the pane-manager pane this runs in, which it did not open, so
/// the pane manager reads the facet's convoy, vessel, role and phase live. Best-effort: a pane
/// manager that is absent or refuses never stops the viewer.
async fn stamp_pane(address: String) {
    use flotilla_manifest::{pm::PmInstance, stamp::pane_stamp};
    let Some(pm) = PmInstance::detect(&|key| std::env::var(key).ok()) else { return };
    let Some(pane) = pm.current_pane() else { return };
    if let Err(error) = pm.sink().send(&pane_stamp(pane, &AttachBinding { address })).await {
        eprintln!("warning: could not stamp the pane: {error}");
    }
}
