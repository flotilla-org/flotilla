//! The stdio feeder interface (docs/feeders.md): what the server writes to a
//! feeder's stdin, and the replies it reads back from its stdout among the
//! contract events.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Control {
    pub id: String,
    #[serde(flatten)]
    pub kind: ControlKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "control", rename_all = "kebab-case")]
pub enum ControlKind {
    /// `input` is the body of `POST …/run`, as it came.
    #[serde(rename_all = "camelCase")]
    Run { thread_id: String, input: Value },
    #[serde(rename_all = "camelCase")]
    Stop { thread_id: String },
    /// `message_id` is the queued run message's `id`.
    #[serde(rename_all = "camelCase")]
    Withdraw { thread_id: String, message_id: String },
    #[serde(rename_all = "camelCase")]
    StopTask { thread_id: String, task_id: String },
    #[serde(rename_all = "camelCase")]
    ReadOutput { thread_id: String, task_id: String },
    #[serde(rename_all = "camelCase")]
    Search { thread_id: String, query: String, limit: u32 },
}

/// A line answering the control with the same `id`: a `result` or an
/// `error`. With `more`, further replies to it follow.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Reply {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Refusal>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub more: bool,
}

impl Reply {
    pub fn ok(id: &str, result: Value) -> Reply {
        Reply { id: id.to_owned(), result: Some(result), ..Reply::default() }
    }

    pub fn refused(id: &str, kind: RefusalKind, reason: impl Into<String>) -> Reply {
        Reply { id: id.to_owned(), error: Some(Refusal { kind, reason: reason.into() }), ..Reply::default() }
    }
}

/// Shaped as drydock's protocol errors, `{"kind", "reason"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Refusal {
    pub kind: RefusalKind,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalKind {
    /// The control can't be carried out as asked: 400.
    Refused,
    NotFound,
    /// It conflicts with the thread's state, as input to a subagent: 409.
    Conflict,
    Unavailable,
    #[serde(other)]
    Internal,
}

/// A task's output, in one or more replies to `read-output`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputPart {
    #[serde(default)]
    pub data: String,
    /// Read from the first part only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !value
}
