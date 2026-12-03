//! Who calls on the main socket. Tender connects to the published main socket from a client socket
//! of its own, one per connection, and names the instance behind it out of band. A process of this
//! machine connects without binding a name, and keeps the main socket's authentication.

use std::path::{Path, PathBuf};

use flotilla_protocol::CallerHost;
use tokio::net::UnixStream;

use crate::runtime::tender_link::TenderControl;

/// The caller on one connection to the main socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MainSocketCaller {
    /// A process of this machine.
    Local,
    /// Another host's flotillad, through this host's front door.
    Host(CallerHost),
}

/// The caller on `stream`, a connection to the main socket, or why it is refused. A connection from
/// a named socket is Tender's, and is refused unless `tender`, this account's Tender runtime
/// directory, names a member of its Trusted Group behind it.
pub async fn main_socket_caller(stream: &UnixStream, tender: &Result<PathBuf, String>) -> Result<MainSocketCaller, String> {
    let peer = stream.peer_addr().map_err(|error| format!("the caller's socket address is unavailable: {error}"))?;
    match peer.as_pathname() {
        None => Ok(MainSocketCaller::Local),
        Some(socket) => named_caller(socket, tender).await.map(MainSocketCaller::Host),
    }
}

async fn named_caller(socket: &Path, tender: &Result<PathBuf, String>) -> Result<CallerHost, String> {
    let unnamed = |why: String| format!("the caller at {} is refused: {why}", socket.display());
    let runtime = tender.as_ref().map_err(|reason| unnamed(format!("this host reaches no Tender instance to name it ({reason})")))?;
    // Tender is another process: the runtime waits on it as its own work.
    let _busy = rigging_process::busy::busy();
    let control = TenderControl::open(runtime).map_err(unnamed)?;
    let caller = control
        .caller(socket)
        .await
        .map_err(|error| unnamed(format!("this host's Tender instance did not answer who it is ({error})")))?
        .ok_or_else(|| unnamed("this host's Tender instance names no caller there".to_owned()))?;
    let members =
        control.trusted().await.map_err(|error| unnamed(format!("this host's Tender instance did not list its members ({error})")))?;
    let member = members
        .into_iter()
        .find(|member| member.fingerprint == caller.instance)
        .ok_or_else(|| unnamed(format!("instance {} is no member of this host's Trusted Group", caller.instance.0)))?;
    Ok(CallerHost { name: member.instance.name, instance: caller.instance.0 })
}
