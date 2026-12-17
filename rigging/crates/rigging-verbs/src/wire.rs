//! The verb route's wire, matching flotilla-protocol's `verbs.rs`:
//! `POST /verbs/{name}` takes an [`Invocation`] and answers `200` with an
//! [`Invoked`], one [`Outcome`] per subject, or `202` with an [`Accepted`]
//! (flotilla#4217) once the runs outlast the route's deadline. The command's
//! outcomes are later read from `/v1/commands/{id}` as an [`Invoked`].
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// One invocation of a verb.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    /// The client's invocation id, from [`new_invocation_id`]. A repeat runs
    /// again and the effect does nothing new; a retry the user asks for takes
    /// a new id.
    pub invocation: String,
    /// The subjects' ADR 0066 addresses.
    pub subjects: Vec<String>,
    #[serde(default)]
    pub params: Map<String, Value>,
}

/// What an invocation came to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Invoked {
    pub invocation: String,
    pub outcomes: Vec<Outcome>,
}

/// The `202` answer: the runs continue as the command `command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Accepted {
    pub invocation: String,
    pub command: String,
}

/// How one subject's run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Done,
    NotApplicable,
    Refused,
    Failed,
}

/// One subject's outcome; the field beside `status` says why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub subject: String,
    pub status: Status,
    /// `not_applicable`: the `when` condition that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// `refused`: why policy refused it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// `failed`: what went wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `done`: what a verb that answers returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

/// A new invocation id, a version 4 UUID made from `random`. The caller
/// supplies the randomness, so the crate stays free of I/O on every target.
pub fn new_invocation_id(random: [u8; 16]) -> String {
    uuid::Builder::from_random_bytes(random).into_uuid().to_string()
}
