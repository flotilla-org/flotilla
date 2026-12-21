//! `flotilla-mcp`, the MCP server harnesses launch as `flotilla mcp` (#4201, #4249 rulings 1-3):
//! stdio MCP whose tools are the daemon's verbs, generated from the verb list (`GET /verbs`, the
//! `verbs` table's rows as any verb caller may read them; an environment's crew may not read
//! `/tables`). A tool call is `POST /verbs/{name}` with the agent's own credentials, so the
//! agent is the caller the daemon checks and records. It is a sibling binary so that
//! flotilla-cli carries no MCP code; `flotilla` hands `mcp` to it.
//!
//! - [`tools`]: the verbs as tools, a call as an invocation, outcomes as a result.
//! - [`server`]: the JSON-RPC session over stdio.
//! - [`daemon`]: the verbs over a daemon's socket, and the caller's context.
pub mod daemon;
pub mod server;
pub mod tools;

use std::path::PathBuf;

use color_eyre::{eyre::eyre, Result};
use flotilla_address::Address;
use flotilla_client::endpoint::{client_socket_path, remote_daemon_from};

/// `flotilla-mcp`'s arguments. `flotilla mcp` passes the socket and config directory it resolved
/// ahead of the user's own.
#[derive(clap::Parser, Debug)]
// The version names the build id, as `flotilla --version` does, so a release can check its siblings.
#[command(
    name = "flotilla-mcp",
    version = concat!(env!("CARGO_PKG_VERSION"), " (wire=", env!("FLOTILLA_BUILD_ID"), ")"),
    about = "Serve flotilla's verbs as MCP tools over stdio, called as the agent that launched it")]
pub struct Args {
    /// Daemon socket (default: the vessel's FLOTILLA_DAEMON_SOCKET, else ${config_dir}/run/flotilla.sock)
    #[arg(long)]
    pub socket: Option<PathBuf>,
    /// Config directory, whose daemon socket is read
    #[arg(long)]
    pub config_dir: Option<PathBuf>,
    /// The address partial subject addresses complete under, such as project:flotilla (default:
    /// a crew's own role in its convoy)
    #[arg(long)]
    pub context: Option<String>,
    /// A daemon on another host, which this can't serve yet
    #[arg(long, conflicts_with = "socket")]
    pub daemon: Option<String>,
}

/// Serves MCP on stdin and stdout until stdin ends.
pub async fn run(args: Args) -> Result<()> {
    let remote = remote_daemon_from(args.daemon.as_deref(), std::env::var("FLOTILLA_DAEMON").ok().as_deref(), args.socket.is_some())
        .map_err(|error| eyre!(error))?;
    if let Some(remote) = remote {
        return Err(eyre!("flotilla-mcp serves this host's daemon and cannot serve {remote}; drop --daemon or unset FLOTILLA_DAEMON"));
    }
    let explicit =
        args.context.as_deref().map(|text| text.parse::<Address>().map_err(|error| eyre!("--context `{text}`: {error}"))).transpose()?;
    let socket = client_socket_path(args.socket.as_deref(), args.config_dir.as_deref());
    let caller = daemon::caller_from(|key| std::env::var(key).ok());
    let claims = flotilla_protocol::crew_claims_from(|key| std::env::var(key).ok());
    let verbs = daemon::SocketVerbs::new(socket, claims);
    let context = daemon::resolve_context(&verbs, &caller, explicit).await.map_err(|error| eyre!(error))?;
    let mut server = server::Server::new(verbs, context, caller);
    server.serve(tokio::io::BufReader::new(tokio::io::stdin()), tokio::io::stdout()).await?;
    Ok(())
}
