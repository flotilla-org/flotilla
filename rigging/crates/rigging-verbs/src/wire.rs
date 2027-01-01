//! The verb route's wire, for the client and the service alike:
//! `POST /verbs/{name}` takes an [`Invocation`] and answers `200` with an
//! [`Invoked`], one [`Outcome`] per subject, or `202` with an [`Accepted`]
//! (flotilla#4217) once the runs outlast the route's deadline. The command's
//! outcomes are later read from `/v1/commands/{id}` as an [`Invoked`].
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// One invocation of a verb. A field it does not know is ignored, so a later
/// client can add one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invoked {
    pub invocation: String,
    pub outcomes: Vec<Outcome>,
    /// The old names the call used, for its caller to stop using.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub renamed: Vec<Renamed>,
}

/// An old name a call used, which still works for a while, and what it is called now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Renamed {
    /// What was renamed: `verb` or `parameter`.
    pub kind: String,
    pub name: String,
    pub now: String,
}

impl fmt::Display for Renamed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the {} `{}` is now called `{}`; the old name will stop working", self.kind, self.name, self.now)
    }
}

/// The `202` answer: the runs continue as the command `command`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// What a refusing verb says beyond its reason, for a program to act on: its own shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl Outcome {
    fn new(subject: String, status: Status) -> Self {
        Self { subject, status, condition: None, reason: None, error: None, result: None, detail: None }
    }

    pub fn done(subject: String, result: Option<Value>) -> Self {
        Self { result, ..Self::new(subject, Status::Done) }
    }

    pub fn not_applicable(subject: String, condition: String) -> Self {
        Self { condition: Some(condition), ..Self::new(subject, Status::NotApplicable) }
    }

    pub fn refused(subject: String, reason: String) -> Self {
        Self { reason: Some(reason), ..Self::new(subject, Status::Refused) }
    }

    pub fn with_detail(self, detail: Value) -> Self {
        Self { detail: Some(detail), ..self }
    }

    pub fn failed(subject: String, error: String) -> Self {
        Self { error: Some(error), ..Self::new(subject, Status::Failed) }
    }
}

/// Why an outcome is not done.
#[derive(Debug, Clone, PartialEq)]
pub struct NotDone {
    /// What became of it: `not applicable`, `refused` or `failed`.
    pub status: &'static str,
    pub why: String,
}

impl fmt::Display for NotDone {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.status, self.why)
    }
}

/// `outcome`'s result when it is done, else why it is not: what every client reads an outcome by.
pub fn read_outcome(outcome: &Outcome) -> Result<Option<&Value>, NotDone> {
    let why = |given: &Option<String>, status: &'static str| NotDone { status, why: given.as_deref().unwrap_or(status).to_owned() };
    match outcome.status {
        Status::Done => Ok(outcome.result.as_ref()),
        Status::NotApplicable => {
            Err(NotDone { status: "not applicable", why: format!("`{}` does not hold", outcome.condition.as_deref().unwrap_or_default()) })
        }
        Status::Refused => Err(why(&outcome.reason, "refused")),
        Status::Failed => Err(why(&outcome.error, "failed")),
    }
}

/// A new invocation id, a version 4 UUID made from `random`. The caller
/// supplies the randomness, so the crate stays free of I/O on every target.
pub fn new_invocation_id(random: [u8; 16]) -> String {
    uuid::Builder::from_random_bytes(random).into_uuid().to_string()
}
