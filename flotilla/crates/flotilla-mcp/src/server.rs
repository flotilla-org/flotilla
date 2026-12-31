//! The MCP server over a byte stream (stdio, for a harness): newline-delimited JSON-RPC 2.0, as
//! MCP's stdio transport frames it. It answers `initialize`, `ping`, `tools/list` and
//! `tools/call`, each as a task of its own, so a call that waits holds up no other. A
//! `notifications/cancelled`, or the input's end, drops the request's task and with it the
//! connection its daemon call runs on, which ends the call there. The verb-derived tools are one
//! part of it: a later tool family (hook tools, #3581) joins the listing beside them.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use async_trait::async_trait;
use flotilla_protocol::verbs::{Invocation, Invoked};
use serde_json::{json, Map, Value};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt},
    task::{AbortHandle, JoinSet},
};

use crate::{
    tables,
    tools::{self, CallError, Context, Tools},
};

/// The MCP revisions this server speaks, newest first. A client asking for another is answered
/// with the newest, which it may refuse.
pub const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// JSON-RPC's error codes this server answers with.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;

/// A service that serves verbs, and tables beside them: the verb list, `POST /verbs/{name}` and
/// the `/tables` routes, called as the agent.
#[async_trait]
pub trait Verbs: Send + Sync {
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

/// One MCP session over a service of verbs.
pub struct Server<V> {
    verbs: V,
    context: Context,
    caller: Caller,
    /// The conversation the agent's environment names, if any.
    environment: Option<Conversation>,
    /// The agent's conversation, once known: its first call's, else its environment's, which it
    /// may have inherited. A harness's subagents share the connection, so the first stands for all.
    conversation: OnceLock<Conversation>,
    /// The tools of the latest listing.
    tools: Mutex<Arc<Tools>>,
}

/// One line of input, as the session acts on it.
enum Incoming {
    Request(Request),
    /// The client gave up on the request of this id.
    Cancelled(Value),
    /// A line that is no request, and its error.
    Invalid(Value),
    /// Another notification, or a stray response: nothing answers it.
    Ignored,
}

struct Request {
    id: Value,
    method: String,
    params: Map<String, Value>,
}

impl Incoming {
    fn read(line: &str) -> Self {
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(error) => return Self::Invalid(failure(Value::Null, PARSE_ERROR, format!("not JSON: {error}"))),
        };
        let Value::Object(mut message) = message else {
            return Self::Invalid(failure(Value::Null, INVALID_REQUEST, "a message is one JSON-RPC object".into()));
        };
        let method = message.get("method").and_then(Value::as_str).map(str::to_owned);
        let mut params = match message.remove("params") {
            Some(Value::Object(params)) => params,
            _ => Map::new(),
        };
        match (message.remove("id"), method) {
            (Some(id), Some(method)) => Self::Request(Request { id, method, params }),
            (Some(id), None) => Self::Invalid(failure(id, INVALID_REQUEST, "a request names its method".into())),
            (None, Some(method)) if method == "notifications/cancelled" => {
                params.remove("requestId").map_or(Self::Ignored, Self::Cancelled)
            }
            (None, _) => Self::Ignored,
        }
    }
}

impl<V: Verbs + 'static> Server<V> {
    pub fn new(verbs: V, context: Context, caller: Caller) -> Self {
        Self { verbs, context, caller, environment: None, conversation: OnceLock::new(), tools: Mutex::default() }
    }

    /// This server for an agent whose environment names its conversation.
    pub fn in_conversation(mut self, conversation: Option<Conversation>) -> Self {
        self.environment = conversation;
        self
    }

    /// Serves requests read from `input` until it ends, writing each answer to `output` as its
    /// request finishes. Requests unfinished when it ends are dropped, unanswered.
    pub async fn serve(self: Arc<Self>, input: impl AsyncBufRead + Unpin, mut output: impl AsyncWrite + Unpin) -> std::io::Result<()> {
        let mut lines = input.lines();
        let mut tasks = JoinSet::new();
        // The unanswered requests, by id as JSON text: `1` and `"1"` are two ids.
        let mut unanswered: HashMap<String, AbortHandle> = HashMap::new();
        loop {
            tokio::select! {
                line = lines.next_line() => {
                    let Some(line) = line? else { break };
                    if line.trim().is_empty() {
                        continue;
                    }
                    match Incoming::read(&line) {
                        Incoming::Request(request) => {
                            let id = request.id.to_string();
                            let server = Arc::clone(&self);
                            let task = tasks.spawn(async move { (request.id.to_string(), server.respond(request).await) });
                            unanswered.insert(id, task);
                        }
                        Incoming::Cancelled(id) => {
                            if let Some(task) = unanswered.remove(&id.to_string()) {
                                task.abort();
                            }
                        }
                        Incoming::Invalid(answer) => write_line(&mut output, &answer).await?,
                        Incoming::Ignored => {}
                    }
                }
                Some(finished) = tasks.join_next() => match finished {
                    // A request cancelled as it finished is no longer among the unanswered.
                    Ok((id, answer)) => {
                        if unanswered.remove(&id).is_some() {
                            write_line(&mut output, &answer).await?;
                        }
                    }
                    Err(error) => {
                        if let Ok(panic) = error.try_into_panic() {
                            std::panic::resume_unwind(panic);
                        }
                    }
                },
            }
        }
        tasks.shutdown().await;
        Ok(())
    }

    /// The answer to one message: a response to a request, nothing for a notification.
    pub async fn answer(&self, line: &str) -> Option<Value> {
        match Incoming::read(line) {
            Incoming::Request(request) => Some(self.respond(request).await),
            Incoming::Invalid(answer) => Some(answer),
            Incoming::Cancelled(_) | Incoming::Ignored => None,
        }
    }

    async fn respond(&self, Request { id, method, params }: Request) -> Value {
        let answer = match method.as_str() {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => self.list().await.map(|tools| {
                let mut listed = tools.list(self.caller == Caller::User && self.environment.is_some());
                listed.push(tables::tool());
                json!({ "tools": listed })
            }),
            "tools/call" => self.call(&params).await,
            other => Err((METHOD_NOT_FOUND, format!("no method `{other}`"))),
        };
        match answer {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => failure(id, code, message),
        }
    }

    fn initialize(&self, params: &Map<String, Value>) -> Value {
        let asked = params.get("protocolVersion").and_then(Value::as_str);
        let version = asked.filter(|asked| PROTOCOL_VERSIONS.contains(asked)).unwrap_or(PROTOCOL_VERSIONS[0]);
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "flotilla-mcp", "title": "Flotilla", "version": env!("CARGO_PKG_VERSION")},
            "instructions": self.instructions(),
        })
    }

    /// What the agent should know: whom its calls run as, and its context.
    fn instructions(&self) -> String {
        let caller = match &self.caller {
            Caller::User => {
                format!(
                    "Each tool but `{}` is a flotilla verb; a call runs it with what the user of this host may do, \
                     recorded as your own session when your harness names your conversation, else as the user's.",
                    tables::TOOL
                )
            }
            Caller::Crew { role, convoy } => {
                format!("Each tool but `{}` is a flotilla verb; a call runs it as you, crew `{role}` of convoy `{convoy}`, and the daemon records you as the caller.", tables::TOOL)
            }
        };
        let context = match &self.context.address {
            Some(address) => format!(" Your context is {address}: a partial subject address completes under it."),
            None => " Name each subject by its whole address.".to_owned(),
        };
        format!("{caller}{context} A tool whose verb does not apply to its subject answers with an error naming the condition that failed.")
    }

    /// Lists the verbs again and keeps their tools.
    async fn list(&self) -> Result<Arc<Tools>, (i64, String)> {
        let listing = self.verbs.listing().await.map_err(|error| (INTERNAL_ERROR, format!("the verb list: {error}")))?;
        let (tools, skipped) = Tools::new(&listing, &self.context, matches!(self.caller, Caller::Crew { .. }));
        for skipped in skipped {
            eprintln!("flotilla-mcp: {skipped}");
        }
        let tools = Arc::new(tools);
        *self.tools.lock().expect("the tools' lock is held across no panic") = Arc::clone(&tools);
        Ok(tools)
    }

    async fn call(&self, params: &Map<String, Value>) -> Result<Value, (i64, String)> {
        let Some(tool) = params.get("name").and_then(Value::as_str) else {
            return Err((INVALID_PARAMS, "tools/call names its tool".into()));
        };
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(arguments)) => arguments.clone(),
            Some(_) => return Err((INVALID_PARAMS, "tools/call's arguments are an object".into())),
        };
        let mut thread = None;
        // A crew has its session already, and an agent that names no conversation has none.
        if self.caller == Caller::User {
            if let Some(named) = Conversation::of_call(params).or_else(|| self.environment.clone()) {
                self.conversation.get_or_init(|| named);
            }
            if let Some(conversation) = self.conversation.get() {
                if let Err(message) = self.verbs.connect(conversation).await {
                    return Ok(tools::error_result(&message));
                }
                thread = Some(meta(params, "threadId").unwrap_or(&conversation.id));
            }
        }
        if tool == tables::TOOL {
            return Ok(match tables::read(&self.verbs, &arguments).await {
                Ok(answer) => json!({
                    "content": [{"type": "text", "text": answer.to_string()}],
                    "structuredContent": answer,
                    "isError": false,
                }),
                Err(CallError(message)) => tools::error_result(&message),
            });
        }
        // A client that calls before listing, or after the daemon gained a verb, lists again.
        let mut tools = Arc::clone(&self.tools.lock().expect("the tools' lock is held across no panic"));
        if !tools.has(tool) {
            tools = self.list().await?;
        }
        if !tools.has(tool) {
            return Err((INVALID_PARAMS, format!("Unknown tool: {tool}")));
        }
        let (verb, invocation) = match tools.invocation(tool, &arguments, &self.context) {
            Ok(called) => called,
            Err(CallError(message)) => return Ok(tools::error_result(&message)),
        };
        Ok(match self.verbs.invoke(&verb, &invocation, thread).await {
            Ok(invoked) => tools::result(&invoked),
            Err(message) => tools::error_result(&message),
        })
    }
}

async fn write_line(output: &mut (impl AsyncWrite + Unpin), answer: &Value) -> std::io::Result<()> {
    output.write_all(format!("{answer}\n").as_bytes()).await?;
    output.flush().await
}

fn failure(id: Value, code: i64, message: String) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests;
