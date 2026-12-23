//! `flotilla-mcp`, the MCP server harnesses launch as `flotilla mcp` (#4201, #4249 rulings 1-3):
//! stdio MCP whose tools are the daemon's verbs, generated from the verb list (`GET /verbs`, the
//! `verbs` table's rows as any verb caller may read them; an environment's crew may not read
//! `/tables`), and one tool that reads its tables. A verb's tool call is `POST /verbs/{name}` with the agent's own credentials, so the
//! agent is the caller the daemon checks and records. It is a sibling binary so that
//! flotilla-cli carries no MCP code; `flotilla` hands `mcp` to it.
//!
//! - [`tools`]: the verbs as tools, a call as an invocation, outcomes as a result.
//! - [`tables`]: the tool that reads tables.
//! - [`server`]: the JSON-RPC session over stdio.
//! - [`daemon`]: the verbs and tables over a daemon's socket, and the caller's context.
pub mod daemon;
pub mod server;
pub mod tables;
pub mod tools;

use std::{path::PathBuf, sync::Arc};

use color_eyre::{eyre::eyre, Result};
use flotilla_address::Address;
use flotilla_client::{endpoint::daemon_endpoint, DaemonEndpoint};

/// `flotilla-mcp`'s arguments. `flotilla mcp` passes the daemon it resolved, `--socket` or
/// `--daemon`, ahead of the user's own.
#[derive(clap::Parser, Debug)]
// The version names the build id, as `flotilla --version` does, so a release can check its siblings.
#[command(
    name = "flotilla-mcp",
    version = concat!(env!("CARGO_PKG_VERSION"), " (wire=", env!("FLOTILLA_BUILD_ID"), ")"),
    about = "Serve flotilla's verbs and tables as MCP tools over stdio, called as the agent that launched it")]
pub struct Args {
    /// Daemon socket (default: the vessel's FLOTILLA_DAEMON_SOCKET, else ${config_dir}/run/flotilla.sock)
    #[arg(long)]
    pub socket: Option<PathBuf>,
    /// Config directory, whose daemon socket is read
    #[arg(long)]
    pub config_dir: Option<PathBuf>,
    /// A home's front door through this machine's Tender,
    /// tender/<fingerprint>:flotilla/http/<fleet>/<home>
    #[arg(long, conflicts_with = "socket")]
    pub daemon: Option<String>,
    /// The address partial subject addresses complete under, such as project:flotilla (default:
    /// a crew's own role in its convoy)
    #[arg(long)]
    pub context: Option<String>,
    /// The person this agent works for, by the name the fleet's designation lists: recorded on the
    /// agent's session as its claim, and granting nothing (default: unknown)
    #[arg(long = "for", value_name = "PERSON")]
    pub works_for: Option<String>,
}

/// Serves MCP on stdin and stdout until stdin ends.
pub async fn run(args: Args) -> Result<()> {
    let explicit =
        args.context.as_deref().map(|text| text.parse::<Address>().map_err(|error| eyre!("--context `{text}`: {error}"))).transpose()?;
    let daemon =
        daemon_endpoint(args.daemon.as_deref(), args.socket.as_deref(), args.config_dir.as_deref()).map_err(|error| eyre!(error))?;
    if let DaemonEndpoint::Ssh(remote) = &daemon {
        return Err(eyre!("flotilla-mcp cannot serve {remote} over ssh; name a home's front door through this machine's Tender"));
    }
    let caller = daemon::caller_from(|key| std::env::var(key).ok());
    let claims = flotilla_protocol::crew_claims_from(|key| std::env::var(key).ok());
    let conversation = daemon::conversation_from(|key| std::env::var(key).ok());
    let verbs = daemon::SocketVerbs::new(daemon, claims).working_for(args.works_for);
    let context = daemon::resolve_context(&verbs, &caller, explicit).await.map_err(|error| eyre!(error))?;
    let server = Arc::new(server::Server::new(verbs, context, caller).in_conversation(conversation));
    server.serve(tokio::io::BufReader::new(tokio::io::stdin()), tokio::io::stdout()).await?;
    Ok(())
}
