//! An MCP server for any service that serves verbs and tables: `GET /verbs`, `POST /verbs/{name}`
//! and the `/tables` routes. Each listed verb is a tool, a call is that verb's invocation, and one
//! more tool, `table_read`, reads the tables.
//!
//! - [`Service`]: the service, however it is reached: its listing, its invocations, its reads, and
//!   what it takes from a call about who makes it.
//! - [`Rules`]: what the service's listing means beyond the columns every service's has: which verbs
//!   this caller is offered, and how a subject's address is completed and described.
//! - [`Server`]: the JSON-RPC session over stdio.
//! - [`Tools`]: the verbs as tools, a call as an invocation, outcomes as a result.
//! - [`tables`]: the tool that reads tables.
mod server;
pub mod tables;
pub mod tools;

use async_trait::async_trait;
use rigging_verbs::wire::{Invocation, Invoked};
use serde_json::{Map, Value};
pub use server::{PROTOCOL_VERSIONS, Server};
pub use tools::{CallError, Tools};

/// A service that serves verbs, and tables beside them, called as the agent.
#[async_trait]
pub trait Service: Send + Sync + 'static {
    /// What the service took from one `tools/call` about who makes it.
    type Call: Send + Sync;

    /// How the server introduces itself and the service.
    fn about(&self) -> About;

    fn rules(&self) -> &dyn Rules;

    /// Reads who makes a call from its `params` (such as their `_meta`), before anything runs. An
    /// error is the call's result.
    async fn begin(&self, params: &Map<String, Value>) -> Result<Self::Call, String>;

    /// The verbs listed to this caller: `{"verbs": [...]}`, as `GET /verbs` answers.
    async fn listing(&self) -> Result<Value, String>;

    /// Invokes `verb`; an error is the route's refusal of the whole call, or an unreachable
    /// service.
    async fn invoke(&self, verb: &str, invocation: &Invocation, call: &Self::Call) -> Result<Invoked, String>;

    /// The JSON values `GET path` answers with, `path` under `/tables`: a document, or a rows
    /// read's messages. An error is the route's refusal, or an unreachable service.
    async fn read(&self, path: &str) -> Result<Vec<Value>, String>;
}

/// How a server introduces itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub name: String,
    pub title: String,
    pub version: String,
    /// What the agent should know: whom its calls run as, and how to name a subject.
    pub instructions: String,
    /// How `table_read` is described; none for a service that serves no tables, which has no such
    /// tool.
    pub tables: Option<tables::Help>,
}

/// How a service reads its own listing. Each default is that of a service adding nothing to it.
pub trait Rules: Send + Sync {
    /// Whether a listed verb, its row `row`, is a tool for this caller.
    fn offers(&self, _row: &Value) -> bool {
        true
    }

    /// Whether `tools/list` shows an offered verb. One it hides is still sent when called, and the
    /// route answers.
    fn shows(&self, _row: &Value) -> bool {
        true
    }

    /// Whether the service knows the verb's subject by who calls, so that a call need name none.
    fn knows_subject(&self, _row: &Value) -> bool {
        false
    }

    /// Whether the service does nothing more when a verb is called again with the same invocation
    /// id. Where it doesn't, the tool takes no id, and so promises nothing of a repeat.
    fn repeats(&self) -> bool {
        true
    }

    /// The whole address for the one `typed`; `Err` is why it cannot be completed.
    fn complete(&self, typed: &str) -> Result<String, String> {
        Ok(typed.to_owned())
    }

    /// An address of `kind`, as an argument's description says it.
    fn address(&self, kind: &str) -> String {
        format!("{kind} address, e.g. {kind}:<name>")
    }
}

/// The [`Rules`] of a service that adds none.
#[derive(Debug, Clone, Copy, Default)]
pub struct Plain;

impl Rules for Plain {}
