//! The verbs and tables of a daemon reached over its Unix socket, called with the agent's own credentials:
//! the socket's peer is the agent's process, and in a vessel the crew's claims ride in the claims
//! header, as the vessel CLI states them (#4967). The daemon records whoever that resolves to as
//! the caller. Nothing here assumes flotillad is the only service serving verbs.
use std::{collections::BTreeMap, path::PathBuf};

use async_trait::async_trait;
use flotilla_address::{Address, Kind};
use flotilla_client::crew_verbs::{self, Ask, Seat};
use flotilla_protocol::{
    verbs::{Invocation, Invoked},
    SessionOpen,
};
use serde_json::Value;
use tokio::{sync::Mutex, task::JoinHandle};

use crate::server::{Caller, Conversation, Verbs};
use crate::tools::Context;

/// A daemon's verbs and tables over its socket, as the caller its claims name.
pub struct SocketVerbs {
    socket: PathBuf,
    claims: BTreeMap<String, String>,
    /// The name of the person the agent says it works for (`--for`).
    works_for: Option<String>,
    /// The session the daemon knows the agent by, while its stream is open.
    session: Mutex<Option<OpenSession>>,
}

/// A session's stream, open until this is dropped or the daemon closes it.
struct OpenSession {
    /// None for a crew, which the daemon knows by its own session.
    address: Option<String>,
    /// Ends when the daemon closes the stream; holds it open until then.
    open: JoinHandle<()>,
}

impl Drop for OpenSession {
    fn drop(&mut self) {
        self.open.abort();
    }
}

impl SocketVerbs {
    /// The verbs at `socket`, called stating `claims` (empty for the user).
    pub fn new(socket: PathBuf, claims: BTreeMap<String, String>) -> Self {
        Self { socket, claims, works_for: None, session: Mutex::default() }
    }

    /// These verbs, called by an agent that says it works for person `name`.
    pub fn working_for(mut self, name: Option<String>) -> Self {
        self.works_for = name;
        self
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
    async fn connect(&self, conversation: &Conversation) -> Result<(), String> {
        #[cfg(unix)]
        {
            let mut session = self.session.lock().await;
            if session.as_ref().is_some_and(|session| !session.open.is_finished()) {
                return Ok(());
            }
            // Dropped first: a daemon that restarted closed the last one's stream.
            *session = None;
            let open = SessionOpen {
                harness: conversation.harness.to_owned(),
                conversation: conversation.id.clone(),
                on_behalf_of: self.works_for.clone(),
            };
            let (opened, mut stream) = crew_verbs::open_session(self.stream().await?, &open, &self.claims).await?;
            if let (Some(address), Some(name)) = (&opened.session, &self.works_for) {
                let asked = Address::root(Kind::Person, name).ok().map(|person| person.to_string());
                if asked != opened.on_behalf_of {
                    let kept = opened.on_behalf_of.as_deref().unwrap_or("nobody known");
                    eprintln!("flotilla-mcp: {address} was made working for {kept}, which does not change; `--for {name}` is not recorded");
                }
            }
            let open = tokio::spawn(async move {
                // Nothing more arrives: a read ends when the daemon closes the stream.
                let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
            });
            *session = Some(OpenSession { address: opened.session, open });
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = conversation;
            Err(NO_UNIX_SOCKET.into())
        }
    }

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
            let session = self.session.lock().await.as_ref().and_then(|session| session.address.clone());
            crew_verbs::post_as(self.stream().await?, verb, invocation, &self.claims, session.as_deref()).await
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

/// The conversation an environment names: Claude Code gives its stdio MCP servers its session id,
/// `CLAUDE_CODE_SESSION_ID`, which names the conversation across a `--resume`. Codex names its
/// conversation in each call instead ([`Conversation::of_call`]).
pub fn conversation_from(lookup: impl Fn(&str) -> Option<String>) -> Option<Conversation> {
    let id = lookup("CLAUDE_CODE_SESSION_ID").filter(|id| !id.trim().is_empty())?;
    Some(Conversation { harness: "claude-code", id })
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
    let ask = Ask::crew(&Default::default());
    let call = ask.from(&Seat { convoy: convoy.to_owned(), project: None })?;
    crew_verbs::crew_project(ask.value(verbs.invoke(call.verb, &call.invocation()).await?))
}
