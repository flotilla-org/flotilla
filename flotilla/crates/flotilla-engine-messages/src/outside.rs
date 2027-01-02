//! Sessions flotilla did not start (#5323): an agent such as a conversation in Claude desktop or
//! Codex, whose MCP server holds a connection open here while it runs. The first connection a
//! conversation makes creates its session, and the harness's own id for the conversation finds it
//! again. A session is attached while it has a connection and detached once its last one closes.
//! Its inbox is its own address, bound while it is attached. A detached session ends once nothing
//! holds it and its client has had [`RETURNS_WITHIN`] to come back ([`Sessions::end_disconnected`]).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use flotilla_address::Address;
use flotilla_inbox::{InboxBackend, Observations};
use flotilla_schema::{
    reads::{carry, carry_task, inherit},
    Timestamp,
};
use flotilla_state_machines::{
    machines::agent_session::{
        is_outside, outside_name, AgentSession, Attach, Channel, ChannelPresence, Detach, EndReason, MemoryAgentSessionWorld,
        SessionRequest,
    },
    Ref, Resource,
};

use crate::{outside_address, MessagePrimitives, Sessions};

/// How long a session that nothing holds keeps its address for a client that lost its connection,
/// counted from when it closed, or from this daemon's start if that is later. A daemon that stops
/// closes every connection, so its clients, which try again at most 30 seconds apart, find their own
/// sessions when it is back, however long it was away.
pub const RETURNS_WITHIN: Duration = Duration::from_secs(5 * 60);

/// What this daemon knows of the connections of sessions flotilla did not start, by session.
#[derive(Default)]
pub(crate) struct Connections {
    /// How many each has open.
    open: BTreeMap<String, usize>,
    /// When each that has none was first known to have none.
    closed: BTreeMap<String, Timestamp>,
}

/// Why a disconnected session goes on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// Its client may come back until then.
    Until(Timestamp),
    /// These hold it.
    Held(BTreeSet<String>),
}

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
        if !connections.open.contains_key(&name) {
            self.observe_channel(&name, Channel::Attached, now)?;
        }
        connections.closed.remove(&name);
        *connections.open.entry(name.clone()).or_default() += 1;
        self.get(&name)?.ok_or_else(|| format!("AgentSession `{name}` is gone"))
    }

    /// One connection of session `name` closed: whether it was the last, which detaches it.
    fn disconnect(&self, name: &str, now: Timestamp) -> Result<bool, String> {
        let mut connections = self.connections.lock().expect("session connections");
        match connections.open.get_mut(name) {
            Some(count) if *count > 1 => {
                *count -= 1;
                return Ok(false);
            }
            _ => connections.open.remove(name),
        };
        connections.closed.insert(name.to_owned(), now);
        self.observe_channel(name, Channel::Detached, now)?;
        Ok(true)
    }

    /// Whether session `name` is one flotilla did not start with a connection open here now.
    pub fn connected(&self, name: &str) -> bool {
        self.connections.lock().expect("session connections").open.contains_key(name)
    }

    /// Records each session a daemon that stopped left attached as detached: its connection was to
    /// that daemon, and none is open when this one starts.
    pub fn detach_unconnected(&self, now: Timestamp) -> Result<(), String> {
        let connections = self.connections.lock().expect("session connections");
        for session in self.live_outside()? {
            if session.state().channel() == Some(Channel::Attached) && !connections.open.contains_key(session.name()) {
                self.observe_channel(session.name(), Channel::Detached, now)?;
            }
        }
        Ok(())
    }

    /// The live sessions flotilla did not start that have no connection.
    pub fn disconnected(&self) -> Result<Vec<String>, String> {
        let live = self.live_outside()?;
        Ok(live
            .into_iter()
            .filter(|session| session.state().channel() == Some(Channel::Detached))
            .map(|session| session.name().to_owned())
            .collect())
    }

    /// Ends disconnected session `name` as completed when its client did not come back in time
    /// and `holds`, read while it cannot, finds nothing holding it; else why it goes on. None once
    /// it has ended, and for a session with a connection, which is left alone.
    pub fn end_disconnected<E: ToString>(
        &self,
        name: &str,
        holds: impl FnOnce(&Resource<AgentSession>) -> Result<BTreeSet<String>, E>,
        now: Timestamp,
    ) -> Result<Option<Kept>, String> {
        let mut connections = self.connections.lock().expect("session connections");
        let Some(session) = self.get(name)?.filter(|_| is_outside(name) && !connections.open.contains_key(name)) else {
            return Ok(None);
        };
        if session.state().channel() != Some(Channel::Detached) {
            return Ok(None);
        }
        let closed = *connections.closed.entry(name.to_owned()).or_insert(now);
        let until = closed.saturating_add(RETURNS_WITHIN.as_micros() as i64);
        if now < until {
            return Ok(Some(Kept::Until(until)));
        }
        let holds = holds(&session).map_err(|error| format!("session `{name}`'s holds: {}", error.to_string()))?;
        if !holds.is_empty() {
            return Ok(Some(Kept::Held(holds)));
        }
        self.end(name, EndReason::Completed, now)?;
        connections.closed.remove(name);
        Ok(None)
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
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Without a runtime the daemon is gone; the next one's start detaches the session.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let (primitives, session, address) = (Arc::clone(&self.primitives), self.session.clone(), self.address.clone());
        runtime.spawn(inherit(async move {
            if let Err(error) = primitives.disconnect_outside(&session, &address).await {
                tracing::warn!(%session, %error, "a session's connection closed, and its detach was not recorded");
            }
        }));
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
        let connected = tokio::spawn(carry_task(async move {
            let _turn = primitives.connecting.lock().await;
            let (sessions, now) = (Arc::clone(&primitives.sessions), primitives.world.now());
            let connect = move || sessions.connect(&conversation, on_behalf_of, now);
            let session = tokio::task::spawn_blocking(carry(connect)).await.map_err(|error| error.to_string())??;
            let name = session.name().to_owned();
            let address = outside_address(&primitives.home, &name).ok_or_else(|| format!("session `{name}` has no address"))?;
            let connection = Connection { primitives: Arc::clone(&primitives), session: name.clone(), address: address.clone() };
            let consumer = primitives.consumer(&name);
            primitives.register_receipts(&name, &consumer).await?;
            primitives.inbox.bind(address, consumer).await.map_err(|error| error.to_string())?;
            Ok(connection)
        }));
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
