//! Sessions flotilla did not start (#5323): an agent such as a conversation in Claude desktop or
//! Codex, whose MCP server holds a connection open here while it runs. The first connection a
//! conversation makes creates its session, and the harness's own id for the conversation finds it
//! again. A session is attached while it has a connection and detached once its last one closes;
//! nothing polls or times it. Its inbox is its own address, bound while it is attached. A detached
//! session ends once nothing holds it ([`Sessions::end_disconnected`]).

use std::{collections::BTreeSet, sync::Arc};

use flotilla_address::Address;
use flotilla_inbox::{InboxBackend, Observations};
use flotilla_schema::{reads::carry, Timestamp};
use flotilla_state_machines::{
    machines::agent_session::{
        is_outside, outside_name, AgentSession, Attach, Channel, ChannelPresence, Detach, EndReason, MemoryAgentSessionWorld,
        SessionRequest,
    },
    Ref, Resource,
};

use crate::{outside_address, MessagePrimitives, Sessions};

/// A conversation as its harness names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conversation {
    /// The harness, as session logs name it.
    pub harness: String,
    /// Its own id for the conversation.
    pub id: String,
}

impl Sessions {
    /// The live session of `conversation`, attached with one more connection: the one it had, or
    /// a new one working for `on_behalf_of`. A session's `on_behalf_of` never changes, so the one
    /// it had keeps its own.
    fn connect(
        &self,
        conversation: &Conversation,
        on_behalf_of: Option<Address>,
        now: Timestamp,
    ) -> Result<Resource<AgentSession>, String> {
        let mut connections = self.connections.lock().expect("session connections");
        let known = self
            .live_outside()?
            .into_iter()
            .find(|session| session.state().identity() == Some((conversation.harness.as_str(), conversation.id.as_str())));
        let name = match known {
            Some(session) => session.name().to_owned(),
            None => {
                let name = outside_name(&uuid::Uuid::new_v4().simple().to_string());
                self.ensure(&name, SessionRequest::Outside { on_behalf_of }, now)?;
                self.identify(&name, &conversation.harness, &conversation.id, now)?;
                name
            }
        };
        if !connections.contains_key(&name) {
            self.observe_channel(&name, Channel::Attached, now)?;
        }
        *connections.entry(name.clone()).or_default() += 1;
        self.get(&name)?.ok_or_else(|| format!("AgentSession `{name}` is gone"))
    }

    /// One connection of session `name` closed: whether it was the last, which detaches it.
    fn disconnect(&self, name: &str, now: Timestamp) -> Result<bool, String> {
        let mut connections = self.connections.lock().expect("session connections");
        match connections.get_mut(name) {
            Some(count) if *count > 1 => {
                *count -= 1;
                return Ok(false);
            }
            _ => connections.remove(name),
        };
        self.observe_channel(name, Channel::Detached, now)?;
        Ok(true)
    }

    /// Whether session `name` is one flotilla did not start with a connection open here now.
    pub fn connected(&self, name: &str) -> bool {
        self.connections.lock().expect("session connections").contains_key(name)
    }

    /// Records each session a daemon that stopped left attached as detached: its connection was to
    /// that daemon, and none is open when this one starts.
    pub fn detach_unconnected(&self, now: Timestamp) -> Result<(), String> {
        let connections = self.connections.lock().expect("session connections");
        for session in self.live_outside()? {
            if session.state().channel() == Some(Channel::Attached) && !connections.contains_key(session.name()) {
                self.observe_channel(session.name(), Channel::Detached, now)?;
            }
        }
        Ok(())
    }

    /// The live sessions flotilla did not start that have no connection.
    pub fn disconnected(&self) -> Result<Vec<Resource<AgentSession>>, String> {
        let live = self.live_outside()?;
        Ok(live.into_iter().filter(|session| session.state().channel() == Some(Channel::Detached)).collect())
    }

    /// Ends disconnected session `name` as completed when `holds`, read once it cannot come back,
    /// finds nothing holding it; else what holds it. A session with a connection is left alone.
    pub fn end_disconnected<E: ToString>(
        &self,
        name: &str,
        holds: impl FnOnce(&Resource<AgentSession>) -> Result<BTreeSet<String>, E>,
        now: Timestamp,
    ) -> Result<BTreeSet<String>, String> {
        let connections = self.connections.lock().expect("session connections");
        let Some(session) = self.get(name)?.filter(|_| is_outside(name) && !connections.contains_key(name)) else {
            return Ok(BTreeSet::new());
        };
        if session.state().channel() != Some(Channel::Detached) {
            return Ok(BTreeSet::new());
        }
        let holds = holds(&session).map_err(|error| format!("session `{name}`'s holds: {}", error.to_string()))?;
        if holds.is_empty() {
            self.end(name, EndReason::Completed, now)?;
        }
        Ok(holds)
    }

    fn live_outside(&self) -> Result<Vec<Resource<AgentSession>>, String> {
        let (_, live) = self.live();
        let sessions = live.iter().filter(|name| is_outside(name)).map(|name| self.get(name));
        sessions.filter_map(Result::transpose).collect()
    }

    /// Records session `name`'s channel as `channel`, when it is not already.
    fn observe_channel(&self, name: &str, channel: Channel, now: Timestamp) -> Result<(), String> {
        let Some(session) = self.get(name)?.filter(|session| session.state().channel().is_some_and(|held| held != channel)) else {
            return Ok(());
        };
        let observed = Ref::<ChannelPresence>::new(name);
        let mut world = MemoryAgentSessionWorld::default();
        world.channels.put(&observed, channel == Channel::Attached);
        let applied = match channel {
            Channel::Attached => self.home.apply_to(&session, Attach { observed }, &world, now),
            Channel::Detached => self.home.apply_to(&session, Detach { observed }, &world, now),
        };
        applied.map(drop).map_err(|error| format!("AgentSession `{name}`: {error:?}"))
    }
}

/// A connection of a session flotilla did not start, open until it is dropped.
pub struct Connection {
    primitives: Arc<MessagePrimitives>,
    session: String,
    /// The session's address, which is also its inbox.
    pub address: Address,
    /// Whom it was made to work for; none is unknown.
    pub on_behalf_of: Option<Address>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Without a runtime the daemon is gone; the next one's start detaches the session.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let (primitives, session, address) = (Arc::clone(&self.primitives), self.session.clone(), self.address.clone());
        runtime.spawn(async move {
            if let Err(error) = primitives.disconnect_outside(&session, &address).await {
                tracing::warn!(%session, %error, "a session's connection closed, and its detach was not recorded");
            }
        });
    }
}

impl MessagePrimitives {
    /// Opens a connection for `conversation`, whose session works for `on_behalf_of` when this
    /// makes it ([`Sessions::connect`]).
    pub async fn connect_outside(
        self: &Arc<Self>,
        conversation: Conversation,
        on_behalf_of: Option<Address>,
    ) -> Result<Connection, String> {
        let primitives = Arc::clone(self);
        // A task of its own: a caller that gives up part way drops the connection it made.
        let connected = tokio::spawn(async move {
            let _turn = primitives.connecting.lock().await;
            let (sessions, now) = (Arc::clone(&primitives.sessions), primitives.world.now());
            let connect = move || sessions.connect(&conversation, on_behalf_of, now);
            let session = tokio::task::spawn_blocking(carry(connect)).await.map_err(|error| error.to_string())??;
            let name = session.name().to_owned();
            let address = outside_address(&primitives.home, &name).ok_or_else(|| format!("session `{name}` has no address"))?;
            let connection = Connection {
                primitives: Arc::clone(&primitives),
                session: name.clone(),
                address: address.clone(),
                on_behalf_of: session.spec().on_behalf_of.clone(),
            };
            let consumer = primitives.consumer(&name);
            primitives.register_receipts(&name, &consumer).await?;
            primitives.inbox.bind(address, consumer).await.map_err(|error| error.to_string())?;
            Ok(connection)
        });
        connected.await.map_err(|error| error.to_string())?
    }

    async fn disconnect_outside(&self, name: &str, inbox: &Address) -> Result<(), String> {
        let _turn = self.connecting.lock().await;
        let (sessions, session, now) = (Arc::clone(&self.sessions), name.to_owned(), self.world.now());
        let last = tokio::task::spawn_blocking(carry(move || sessions.disconnect(&session, now))).await;
        if last.map_err(|error| error.to_string())?? {
            self.inbox.unbind(inbox, &self.consumer(name)).await.map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}
