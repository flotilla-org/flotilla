//! The MCP server over a byte stream (stdio, for a harness): newline-delimited JSON-RPC 2.0, as
//! MCP's stdio transport frames it. It answers `initialize`, `ping`, `tools/list` and
//! `tools/call`, and ignores notifications. The verb-derived tools are one part of it: a later
//! tool family (hook tools, #3581) joins the listing beside them.
use async_trait::async_trait;
use flotilla_protocol::verbs::{Invocation, Invoked};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::tools::{self, CallError, Context, Tools};

/// The MCP revisions this server speaks, newest first. A client asking for another is answered
/// with the newest, which it may refuse.
pub const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// JSON-RPC's error codes this server answers with.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;

/// A service that serves verbs: the verb list and `POST /verbs/{name}`, called as the agent.
#[async_trait]
pub trait Verbs: Send + Sync {
    /// The verbs listed to this caller: `{"verbs": [...]}`, as `GET /verbs` answers.
    async fn listing(&self) -> Result<Value, String>;

    /// Invokes `verb`; an error is the route's refusal of the whole call, or an unreachable
    /// service.
    async fn invoke(&self, verb: &str, invocation: &Invocation) -> Result<Invoked, String>;
}

/// Who calls, as the listing and the server's instructions say it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// The user, on this host's daemon socket.
    User,
    /// A crew, in its vessel: its role and convoy record.
    Crew { role: String, convoy: String },
}

/// One MCP session over a service of verbs.
pub struct Server<V> {
    verbs: V,
    context: Context,
    caller: Caller,
    /// The tools of the latest listing.
    tools: Tools,
}

impl<V: Verbs> Server<V> {
    pub fn new(verbs: V, context: Context, caller: Caller) -> Self {
        Self { verbs, context, caller, tools: Tools::default() }
    }

    /// Serves requests read from `input` until it ends, writing each answer to `output`.
    pub async fn serve(&mut self, input: impl AsyncBufRead + Unpin, mut output: impl AsyncWrite + Unpin) -> std::io::Result<()> {
        let mut lines = input.lines();
        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            if let Some(answer) = self.answer(&line).await {
                let mut text = answer.to_string();
                text.push('\n');
                output.write_all(text.as_bytes()).await?;
                output.flush().await?;
            }
        }
        Ok(())
    }

    /// The answer to one message: a response to a request, nothing for a notification.
    pub async fn answer(&mut self, line: &str) -> Option<Value> {
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(error) => return Some(failure(Value::Null, PARSE_ERROR, format!("not JSON: {error}"))),
        };
        let Value::Object(message) = message else {
            return Some(failure(Value::Null, INVALID_REQUEST, "a message is one JSON-RPC object".into()));
        };
        let method = message.get("method").and_then(Value::as_str);
        let Some(id) = message.get("id").cloned() else {
            // A notification (`notifications/initialized`, `notifications/cancelled`) or a stray
            // response: nothing answers it.
            return None;
        };
        let Some(method) = method else {
            return Some(failure(id, INVALID_REQUEST, "a request names its method".into()));
        };
        let params = message.get("params").and_then(Value::as_object).cloned().unwrap_or_default();
        let answer = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => self.list().await.map(|tools| json!({ "tools": tools })),
            "tools/call" => self.call(&params).await,
            other => Err((METHOD_NOT_FOUND, format!("no method `{other}`"))),
        };
        Some(match answer {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => failure(id, code, message),
        })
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
            Caller::User => "Each tool is a flotilla verb; a call runs it as the user on this host's daemon.".to_owned(),
            Caller::Crew { role, convoy } => {
                format!("Each tool is a flotilla verb; a call runs it as you, crew `{role}` of convoy `{convoy}`, and the daemon records you as the caller.")
            }
        };
        let context = match &self.context.address {
            Some(address) => format!(" Your context is {address}: a partial subject address completes under it."),
            None => " Name each subject by its whole address.".to_owned(),
        };
        format!("{caller}{context} A tool whose verb does not apply to its subject answers with an error naming the condition that failed.")
    }

    /// Lists the verbs again and keeps their tools.
    async fn list(&mut self) -> Result<Vec<Value>, (i64, String)> {
        let listing = self.verbs.listing().await.map_err(|error| (INTERNAL_ERROR, format!("the verb list: {error}")))?;
        let (tools, skipped) = Tools::new(&listing, &self.context, matches!(self.caller, Caller::Crew { .. }));
        for skipped in skipped {
            eprintln!("flotilla-mcp: {skipped}");
        }
        self.tools = tools;
        Ok(self.tools.list())
    }

    async fn call(&mut self, params: &Map<String, Value>) -> Result<Value, (i64, String)> {
        let Some(tool) = params.get("name").and_then(Value::as_str) else {
            return Err((INVALID_PARAMS, "tools/call names its tool".into()));
        };
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(arguments)) => arguments.clone(),
            Some(_) => return Err((INVALID_PARAMS, "tools/call's arguments are an object".into())),
        };
        // A client that calls before listing, or after the daemon gained a verb, lists again.
        if !self.tools.has(tool) {
            self.list().await?;
        }
        if !self.tools.has(tool) {
            return Err((INVALID_PARAMS, format!("Unknown tool: {tool}")));
        }
        let (verb, invocation) = match self.tools.invocation(tool, &arguments, &self.context) {
            Ok(called) => called,
            Err(CallError(message)) => return Ok(tools::error_result(&message)),
        };
        Ok(match self.verbs.invoke(&verb, &invocation).await {
            Ok(invoked) => tools::result(&invoked),
            Err(message) => tools::error_result(&message),
        })
    }
}

fn failure(id: Value, code: i64, message: String) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests;
