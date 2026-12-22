//! The verbs and tables of a daemon reached over its Unix socket, called with the agent's own credentials:
//! the socket's peer is the agent's process, and in a vessel the crew's claims ride in the claims
//! header, as the vessel CLI states them (#4967). The daemon records whoever that resolves to as
//! the caller. Nothing here assumes flotillad is the only service serving verbs.
use std::{collections::BTreeMap, path::PathBuf};

use async_trait::async_trait;
use flotilla_address::{Address, Kind};
use flotilla_client::crew_verbs::{self, Seat};
use flotilla_protocol::{
    verbs::{Invocation, Invoked},
    CommandAction, CommandValue,
};
use serde_json::Value;

use crate::server::{Caller, Verbs};
use crate::tools::Context;

/// A daemon's verbs and tables over its socket, as the caller its claims name.
pub struct SocketVerbs {
    socket: PathBuf,
    claims: BTreeMap<String, String>,
}

impl SocketVerbs {
    /// The verbs at `socket`, called stating `claims` (empty for the user).
    pub fn new(socket: PathBuf, claims: BTreeMap<String, String>) -> Self {
        Self { socket, claims }
    }

    #[cfg(unix)]
    async fn stream(&self) -> Result<tokio::net::UnixStream, String> {
        tokio::net::UnixStream::connect(&self.socket)
            .await
            .map_err(|error| format!("could not reach the daemon at {}: {error}", self.socket.display()))
    }
}

#[async_trait]
impl Verbs for SocketVerbs {
    async fn listing(&self) -> Result<Value, String> {
        #[cfg(unix)]
        {
            crew_verbs::verbs(self.stream().await?, &self.claims).await
        }
        #[cfg(not(unix))]
        {
            Err(NO_UNIX_SOCKET.into())
        }
    }

    async fn invoke(&self, verb: &str, invocation: &Invocation) -> Result<Invoked, String> {
        #[cfg(unix)]
        {
            crew_verbs::post(self.stream().await?, verb, invocation, &self.claims).await
        }
        #[cfg(not(unix))]
        {
            let _ = (verb, invocation);
            Err(NO_UNIX_SOCKET.into())
        }
    }

    async fn read(&self, path: &str) -> Result<Vec<Value>, String> {
        #[cfg(unix)]
        {
            crew_verbs::read(self.stream().await?, path, &self.claims, "the table read").await
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            Err(NO_UNIX_SOCKET.into())
        }
    }
}

/// Why this platform reaches no daemon.
#[cfg(not(unix))]
const NO_UNIX_SOCKET: &str = "flotilla-mcp reaches the daemon over a local Unix socket, which this platform does not host";

/// The caller an environment names: a crew where it names a crew role and convoy, else the user.
pub fn caller_from(lookup: impl Fn(&str) -> Option<String>) -> Caller {
    let var = |key: &str| lookup(key).filter(|value| !value.trim().is_empty());
    match (var("FLOTILLA_CREW_ROLE"), var("FLOTILLA_CONVOY")) {
        (Some(role), Some(convoy)) => Caller::Crew { role, convoy },
        _ => Caller::User,
    }
}

/// The caller's context, resolved once: `explicit` when given; for a crew, its role in its
/// convoy within its convoy's project, which its own crew list names (without it, the convoy at
/// the root); for the user, none.
pub async fn resolve_context(verbs: &SocketVerbs, caller: &Caller, explicit: Option<Address>) -> Result<Context, String> {
    if explicit.is_some() {
        return Ok(Context::new(explicit));
    }
    let Caller::Crew { role, convoy } = caller else { return Ok(Context::default()) };
    let project = match crew_project(verbs, convoy).await {
        Ok(project) => project,
        Err(error) => {
            eprintln!("flotilla-mcp: the crew's project is not known ({error}); subjects complete under its convoy alone");
            None
        }
    };
    crew_context(project.as_deref(), convoy, role).map(|address| Context::new(Some(address)))
}

/// `project:P/convoy:C/role:R`, or `convoy:C/role:R` with no project.
pub fn crew_context(project: Option<&str>, convoy: &str, role: &str) -> Result<Address, String> {
    let convoy = match project {
        Some(project) => Address::project(project).and_then(|project| project.child(Kind::Convoy, convoy)),
        None => Address::root(Kind::Convoy, convoy),
    };
    convoy.and_then(|convoy| convoy.child(Kind::Role, role)).map_err(|error| format!("the crew's context: {error}"))
}

/// The crew's convoy's project, as its crew list (`convoy.crew` on its own convoy) names it.
async fn crew_project(verbs: &SocketVerbs, convoy: &str) -> Result<Option<String>, String> {
    let action = CommandAction::QueryCrewList { context: Default::default() };
    let seat = Seat { convoy: convoy.to_owned(), project: None };
    let call = crew_verbs::crew_call(&action, &seat)?.ok_or("the crew list is no verb")?;
    match crew_verbs::value_of(&action, verbs.invoke(call.verb, &call.invocation()).await?) {
        CommandValue::CrewList(list) => Ok(list.project.map(|project| project.name)),
        CommandValue::Error { message } => Err(message),
        _ => Err("the crew list did not answer".into()),
    }
}
