//! The MCP server (`rigging-mcp`) over a daemon: its verbs and tables called as the agent, a crew
//! or an agent flotilla did not start, whose session is found again by the conversation its harness
//! names.
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use flotilla_protocol::verbs::{Invocation, Invoked};
use rigging_mcp::{
    tables::{Help, TOOL},
    About, Rules, Service,
};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncWrite};

use crate::tools::{Context, Seat};

/// What `table_read` says of flotilla's tables.
const TABLES: &str = "\
Read flotilla's tables. With no arguments it lists the tables; with `table` and `describe`, that table's columns; with `table`, its rows. \
A row's `address`, where its table has one, is the subject the verb tools take, unchanged.
Open messages: table `message`, where `state == \"Pending\"`. Those waiting for the user are in a person's inbox, which names no convoy: \
add `inbox == \"project:<project>/role:operator\"` or `inbox == \"fleet:<fleet>/role:operator\"`. Answer one with `message_answer` on its `address`.
Convoys: table `convoys`, with columns `address`, `status.phase`; those still going, where `!(status.phase in [\"Landed\", \"Failed\", \"Abandoned\"])`.
An answer is one page: when `more` is true, `next` says how to read on. Rows can be wide, so name the `columns` you need.";

/// Conditions over their columns.
const CONDITIONS: &str = r#"`state in ["Pending", "Awaiting"]`, `inbox.under("project:flotilla")`, `has(reason)` or `admitted_seq > 10`"#;

/// A daemon that serves verbs, and tables beside them: the verb list, `POST /verbs/{name}` and
/// the `/tables` routes, called as the agent.
#[async_trait]
pub trait Verbs: Send + Sync + 'static {
    /// Has the service know the agent by the session of `conversation` in its calls from here on,
    /// while this lives: made on the first call, and found again after. An error is its refusal.
    async fn connect(&self, conversation: &Conversation) -> Result<(), String>;

    /// The verbs listed to this caller: `{"verbs": [...]}`, as `GET /verbs` answers.
    async fn listing(&self) -> Result<Value, String>;

    /// Invokes `verb`, for the harness thread `thread` of the [`connect`](Self::connect)ed
    /// conversation, if any; an error is the route's refusal of the whole call, or an unreachable
    /// service.
    async fn invoke(&self, verb: &str, invocation: &Invocation, thread: Option<&str>) -> Result<Invoked, String>;

    /// The JSON values `GET path` answers with, `path` under `/tables`: a document, or a rows
    /// read's messages. An error is the route's refusal, or an unreachable service.
    async fn read(&self, path: &str) -> Result<Vec<Value>, String>;
}

/// Who calls, as the listing and the server's instructions say it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// The user, on this host's daemon socket.
    User,
    /// A crew, in its vessel: its role and convoy record.
    Crew { role: String, convoy: String },
}

/// The conversation an agent's harness says it is, by the harness's own id for it: what finds the
/// agent's session again (#5323).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    /// The harness, as session logs name it.
    pub harness: String,
    pub id: String,
}

impl Conversation {
    /// The conversation a `tools/call` names. Codex sends in the call's `_meta` its `sessionId`,
    /// the root thread's id, which every subagent's thread shares, and the calling thread's own
    /// `threadId`.
    fn of_call(params: &Map<String, Value>) -> Option<Self> {
        let id = meta(params, "sessionId").or_else(|| meta(params, "threadId"))?;
        Some(Self { harness: "codex".to_owned(), id: id.to_owned() })
    }
}

/// The text a `tools/call` gives as `key` in its `_meta`.
fn meta<'a>(params: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    params.get("_meta")?.get(key)?.as_str().filter(|id| !id.trim().is_empty())
}

/// A daemon's verbs and tables, called as one agent.
struct Agent<V> {
    verbs: V,
    seat: Seat,
    /// The conversation the agent's environment names, if any.
    environment: Option<Conversation>,
    /// The agent's conversation, once known: its first call's, else its environment's, which it
    /// may have inherited. A harness's subagents share the connection, so the first stands for all.
    conversation: OnceLock<Conversation>,
}

impl<V> Agent<V> {
    fn instructions(&self) -> String {
        let caller = match &self.seat.caller {
            Caller::User => {
                format!(
                    "Each tool but `{}` is a flotilla verb; a call runs it with what the user of this host may do, \
                     recorded as your own session when your harness names your conversation, else as the user's.",
                    TOOL
                )
            }
            Caller::Crew { role, convoy } => {
                format!("Each tool but `{}` is a flotilla verb; a call runs it as you, crew `{role}` of convoy `{convoy}`, and the daemon records you as the caller.", TOOL)
            }
        };
        let context = match &self.seat.context.address {
            Some(address) => format!(" Your context is {address}: a partial subject address completes under it."),
            None => " Name each subject by its whole address.".to_owned(),
        };
        format!("{caller}{context} A tool whose verb does not apply to its subject answers with an error naming the condition that failed.")
    }
}

#[async_trait]
impl<V: Verbs> Service for Agent<V> {
    /// The harness thread that calls, of the connected conversation.
    type Call = Option<String>;

    fn about(&self) -> About {
        About {
            name: "flotilla-mcp".into(),
            title: "Flotilla".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            instructions: self.instructions(),
            tables: Some(Help { description: TABLES.into(), conditions: CONDITIONS.into() }),
        }
    }

    fn rules(&self) -> &dyn Rules {
        &self.seat
    }

    async fn begin(&self, params: &Map<String, Value>) -> Result<Option<String>, String> {
        // A crew has its session already, and an agent that names no conversation has none.
        if self.seat.caller != Caller::User {
            return Ok(None);
        }
        if let Some(named) = Conversation::of_call(params).or_else(|| self.environment.clone()) {
            self.conversation.get_or_init(|| named);
        }
        let Some(conversation) = self.conversation.get() else { return Ok(None) };
        self.verbs.connect(conversation).await?;
        Ok(Some(meta(params, "threadId").unwrap_or(&conversation.id).to_owned()))
    }

    async fn listing(&self) -> Result<Value, String> {
        self.verbs.listing().await
    }

    async fn invoke(&self, verb: &str, invocation: &Invocation, thread: &Option<String>) -> Result<Invoked, String> {
        self.verbs.invoke(verb, invocation, thread.as_deref()).await
    }

    async fn read(&self, path: &str) -> Result<Vec<Value>, String> {
        self.verbs.read(path).await
    }
}

/// One MCP session over a daemon's verbs.
pub struct Server<V>(Arc<rigging_mcp::Server<Agent<V>>>);

impl<V: Verbs> Server<V> {
    pub fn new(verbs: V, context: Context, caller: Caller) -> Self {
        let seat = Seat { context, caller, named: false };
        Self(Arc::new(rigging_mcp::Server::new(Agent { verbs, seat, environment: None, conversation: OnceLock::new() })))
    }

    /// This server for an agent whose environment names its conversation.
    pub fn in_conversation(mut self, conversation: Option<Conversation>) -> Self {
        let agent = Arc::get_mut(&mut self.0).expect("a server is shared only once it serves").service_mut();
        agent.seat.named = conversation.is_some();
        agent.environment = conversation;
        self
    }

    /// Serves requests read from `input` until it ends ([`rigging_mcp::Server::serve`]).
    pub async fn serve(self: Arc<Self>, input: impl AsyncBufRead + Unpin, output: impl AsyncWrite + Unpin) -> std::io::Result<()> {
        Arc::clone(&self.0).serve(input, output).await
    }

    /// The answer to one message: a response to a request, nothing for a notification.
    pub async fn answer(&self, line: &str) -> Option<Value> {
        self.0.answer(line).await
    }
}
