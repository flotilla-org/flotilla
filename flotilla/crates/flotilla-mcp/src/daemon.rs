//! The verbs and tables of a daemon reached over its Unix socket, or over this machine's Binding of
//! a home's front door, called with the agent's own credentials:
//! the socket's peer is the agent's process, and in a vessel the crew's claims ride in the claims
//! header, as the vessel CLI states them (#4967). The daemon records whoever that resolves to as
//! the caller. Nothing here assumes flotillad is the only service serving verbs.
use std::collections::BTreeMap;
#[cfg(unix)]
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use flotilla_address::{Address, Kind};
#[cfg(unix)]
use flotilla_client::{crew_verbs::Failed, reconnect::connect_with_retry};
use flotilla_client::{
    crew_verbs::{self, Ask, Seat},
    DaemonEndpoint,
};
use flotilla_protocol::{
    verbs::{Invocation, Invoked},
    SessionCall, SessionOpen,
};
#[cfg(unix)]
use rigging_stream::ByteStream;
use serde_json::Value;
#[cfg(unix)]
use tokio::{sync::Mutex, task::JoinHandle};

use crate::server::{Caller, Conversation, Verbs};
use crate::tools::Context;

/// A daemon's verbs and tables over its socket, as the caller its claims name.
pub struct SocketVerbs {
    daemon: DaemonEndpoint,
    claims: BTreeMap<String, String>,
    /// The name of the person the agent says it works for (`--for`).
    works_for: Option<String>,
    /// The session the daemon knows the agent by, from the first call.
    #[cfg(unix)]
    session: Mutex<Option<KeptSession>>,
}

/// A session kept until this is dropped: its stream is held open, and opened again when the daemon
/// closes it, as one that restarts does. The daemon ends a session whose client stays away, and an
/// agent may make no call for hours.
#[cfg(unix)]
struct KeptSession {
    stream: Arc<StdMutex<SessionStream>>,
    keeper: JoinHandle<()>,
}

#[cfg(unix)]
struct SessionStream {
    /// As last opened. None for a crew, which the daemon knows by its own session.
    address: Option<String>,
    open: bool,
}

#[cfg(unix)]
impl KeptSession {
    async fn open(daemon: DaemonEndpoint, open: SessionOpen, claims: BTreeMap<String, String>) -> Result<Self, Failed> {
        let (address, mut held) = open_stream(&daemon, &open, &claims).await?;
        let stream = Arc::new(StdMutex::new(SessionStream { address, open: true }));
        let kept = Arc::clone(&stream);
        let keeper = tokio::spawn(async move {
            loop {
                // Nothing more arrives: a read ends when the daemon closes the stream.
                let _ = tokio::io::copy(&mut held, &mut tokio::io::sink()).await;
                kept.lock().expect("the session's stream").open = false;
                // Only a daemon that is away is tried again: the next call tells the agent of a refusal.
                let opening = || async {
                    match open_stream(&daemon, &open, &claims).await {
                        Ok(opened) => Ok(Some(opened)),
                        Err(Failed::Unsent(why) | Failed::Unanswered(why)) => Err(why),
                        Err(Failed::Refused { .. } | Failed::Unreadable(_)) => Ok(None),
                    }
                };
                let Ok(Some((address, again))) = connect_with_retry(opening, |_| {}).await else { return };
                held = again;
                *kept.lock().expect("the session's stream") = SessionStream { address, open: true };
            }
        });
        Ok(Self { stream, keeper })
    }

    fn is_open(&self) -> bool {
        self.stream.lock().expect("the session's stream").open
    }

    fn address(&self) -> Option<String> {
        self.stream.lock().expect("the session's stream").address.clone()
    }
}

#[cfg(unix)]
impl Drop for KeptSession {
    fn drop(&mut self) {
        self.keeper.abort();
    }
}

/// Opens a session's stream: the session's address, and the stream.
#[cfg(unix)]
async fn open_stream(
    daemon: &DaemonEndpoint,
    open: &SessionOpen,
    claims: &BTreeMap<String, String>,
) -> Result<(Option<String>, ByteStream), Failed> {
    let (opened, stream) = crew_verbs::open_session(daemon.open().await.map_err(Failed::Unsent)?, open, claims).await?;
    Ok((opened.session, stream))
}

impl SocketVerbs {
    /// The verbs of `daemon`, called stating `claims` (empty for the user).
    pub fn new(daemon: DaemonEndpoint, claims: BTreeMap<String, String>) -> Self {
        Self {
            daemon,
            claims,
            works_for: None,
            #[cfg(unix)]
            session: Mutex::default(),
        }
    }

    /// These verbs, called by an agent that says it works for person `name`.
    pub fn working_for(mut self, name: Option<String>) -> Self {
        self.works_for = name;
        self
    }

    #[cfg(unix)]
    async fn stream(&self) -> Result<ByteStream, String> {
        self.daemon.open().await
    }
}

#[async_trait]
impl Verbs for SocketVerbs {
    async fn connect(&self, conversation: &Conversation) -> Result<(), String> {
        #[cfg(unix)]
        {
            let mut session = self.session.lock().await;
            if session.as_ref().is_some_and(KeptSession::is_open) {
                return Ok(());
            }
            let open = SessionOpen {
                harness: conversation.harness.clone(),
                conversation: conversation.id.clone(),
                on_behalf_of: self.works_for.clone(),
            };
            // Opened before the last one is dropped, whose keeper goes on trying if this fails.
            *session = Some(KeptSession::open(self.daemon.clone(), open, self.claims.clone()).await?);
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

    async fn invoke(&self, verb: &str, invocation: &Invocation, thread: Option<&str>) -> Result<Invoked, String> {
        #[cfg(unix)]
        {
            let session = self.session.lock().await.as_ref().and_then(KeptSession::address);
            let session = session.zip(thread).map(|(session, thread)| SessionCall { session, thread: thread.to_owned() });
            crew_verbs::post_as(self.stream().await?, verb, invocation, &self.claims, session.as_ref()).await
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

/// The conversation an environment names ([`flotilla_protocol::agent_from`]). Codex names it in
/// each call too, and that comes first ([`Conversation::of_call`]).
pub fn conversation_from(lookup: impl Fn(&str) -> Option<String>) -> Option<Conversation> {
    let agent = flotilla_protocol::agent_from(lookup)?;
    Some(Conversation { harness: agent.harness, id: agent.conversation })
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
    crew_verbs::crew_project(ask.value(verbs.invoke(call.verb, &call.invocation(), None).await?))
}
