//! `flotilla attach`: selects one existing terminal facet from the daemon's described tables,
//! then views it with the client its recipe names, over this host's Tender Binding of the
//! publication its endpoint names. It creates nothing and resolves no route: Tender reaches the
//! publishing host. The tables are read from the daemon the command names.

pub(crate) mod http;
pub(super) mod select;
mod socket_watch;
pub(super) mod tables;
mod view;

use std::{future::Future, io::Write, time::Duration};

use color_eyre::{eyre::eyre, Report, Result};
use flotilla_protocol::{commands::AttachMode, output::OutputFormat, AttachBinding};
use rigging_process::{EnvVars, ProcessEnvVars};
use serde::Serialize;

pub use select::{Facet, Match, Refusal};
pub use view::{select_once, view, Attach, Cleat, Ended, Note, Reach, Seat, TerminalClient, RECONNECT_STATUS};

use super::connection::{connect_daemon, reset_sigpipe};
use crate::{
    cli::args::{attach_mode, AttachArgs, Cli},
    terminal::told::input_closed,
};

/// How long an attach keeps what was piped to it, once its input closed, for a client yet to open.
pub const UNREAD_KEPT: Duration = Duration::from_secs(10);

/// A refusal as `--json` prints it: its message beside its matches.
#[derive(Debug, Serialize)]
struct Refused<'a> {
    message: String,
    #[serde(flatten)]
    refusal: &'a Refusal,
}

pub async fn run_attach(cli: &Cli, args: AttachArgs, format: OutputFormat) -> Result<()> {
    reset_sigpipe();
    let mode = attach_mode(args.watch, args.strict, args.take);
    if format == OutputFormat::Json {
        let reach = answering(cli).await?;
        match Box::pin(select_once(&reach, &args.reference)).await.map_err(|error| eyre!(error))? {
            Ok(facet) => println!("{}", flotilla_protocol::output::json_pretty(&facet)),
            Err(refusal) => {
                println!("{}", flotilla_protocol::output::json_pretty(&Refused { message: refusal.to_string(), refusal: &refusal }));
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    view_from_cli(cli, &args.reference, mode, args.follow, args.follow).await
}

/// Views what `reference` selects at this terminal, then exits with how viewing ended. With
/// `wait`, selection waits while the session has yet to appear or start, as after
/// creating it.
pub async fn view_from_cli(cli: &Cli, reference: &str, mode: AttachMode, follow: bool, wait: bool) -> Result<()> {
    // What is piped to a session just created is for it, however long it takes to start.
    let unread_kept = if wait && !follow { Duration::MAX } else { UNREAD_KEPT };
    let attach = Attach { reference: reference.to_owned(), mode, follow, wait };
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
        Note::Unadopted(why) => eprintln!("flotilla: waiting: {why}"),
        Note::Unbound(facet, why) => eprintln!("flotilla: waiting for {}: {why}", facet.address),
        Note::Reconnecting(facet) => eprintln!("flotilla: the connection to {} dropped; reconnecting", facet.address),
        Note::Followed(why) => eprintln!("flotilla: {why}; selecting {reference} again"),
        Note::Lost(why) => eprintln!("flotilla: {why}; reaching it again"),
    };
    // Boxed, so no other command's stack holds the viewer's state: Windows' main thread has 1 MiB.
    let viewing = Box::pin(async {
        let reach = answering(cli).await?;
        Ok::<_, Report>(view(&attach, &reach, &[&Cleat::default()], &mut note).await)
    });
    match while_input_is_open(unread_kept, viewing).await? {
        Ok(Ended::Exited(status)) => std::process::exit(status.unwrap_or(1)),
        Ok(Ended::Facet(why)) | Err(why) => {
            eprintln!("flotilla: {why}");
            std::process::exit(1);
        }
    }
}

/// What `doing` comes to, unless this process's input closes first: nobody is left to view anything,
/// and it exits, once `doing` has let go of what it holds. What a closed input still holds unread
/// keeps it open for `unread_kept`.
pub async fn while_input_is_open<T>(unread_kept: Duration, doing: impl Future<Output = T>) -> T {
    let done = tokio::select! {
        biased;
        done = doing => Some(done),
        () = input_closed(unread_kept) => None,
    };
    let Some(done) = done else {
        // What it says goes to the terminal that closed, if it had one.
        let _ = writeln!(std::io::stderr(), "flotilla: its input closed");
        std::process::exit(1);
    };
    done
}

/// [`reach`] from this process's environment, once the daemon answers: this host's installed
/// service is asked to start it when it does not.
async fn answering(cli: &Cli) -> Result<Reach> {
    drop(connect_daemon(cli).await?);
    reach(cli, &ProcessEnvVars).map_err(|error| eyre!(error))
}

/// Where `cli` reads the tables, and this host's Tender, each as `env` finds it. The Bindings
/// are always this host's, whichever daemon the tables are read from.
pub fn reach(cli: &Cli, env: &dyn EnvVars) -> Result<Reach, String> {
    let daemon = cli.daemon_endpoint_in(env)?;
    let tender = tender_types::paths::runtime_dir(env).map_err(|error| format!("this host's Tender: {error}"))?;
    Ok(Reach { daemon, tender })
}

/// Stamps the facet onto the pane-manager pane this runs in, which it did not open, as the
/// pane's entity, so the pane manager reads its convoy, vessel, role and phase live. Best-effort:
/// a pane manager that is absent or refuses never stops the viewer.
async fn stamp_pane(address: String) {
    use flotilla_manifest::{pm::PmInstance, stamp::pane_stamp};
    let Some(pm) = PmInstance::detect(&|key| std::env::var(key).ok()) else { return };
    let Some(pane) = pm.current_pane() else { return };
    let stamped = match pane_stamp(pane, &AttachBinding { address }) {
        Ok(patch) => pm.sink().send(&patch).await.map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    if let Err(error) = stamped {
        eprintln!("warning: could not stamp the pane: {error}");
    }
}
