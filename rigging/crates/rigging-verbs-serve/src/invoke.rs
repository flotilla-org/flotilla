//! The steps of one invocation that every service takes alike. The service resolves the caller,
//! asks its policy and finds each subject's row between them.
use std::{fmt, slice};

use rigging_old_names::{Kind as OldKind, used};
use rigging_verbs::wire::{Invocation, Outcome, Renamed};
use serde_json::{Map, Value};

use crate::{Call, Entry, Failure, ParamType, Params, Picks, Row, Service, Subject};

/// The longest invocation id taken; a client id (a UUID is 36 bytes) needs no more.
pub const INVOCATION_LIMIT: usize = 256;

/// The most subjects one invocation names.
pub const SUBJECT_LIMIT: usize = 1024;

/// Why an invocation was refused as a whole, before any subject ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// No verb has this name.
    UnknownVerb(String),
    /// The request does not fit the verb's declaration.
    Invalid(String),
    /// The verb failed its load check.
    Conflict(String),
    /// The caller may not run the verb on a subject: the subject and the reason.
    Unauthorized { subject: String, reason: String },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownVerb(name) => write!(f, "no verb `{name}`"),
            Self::Invalid(message) | Self::Conflict(message) => f.write_str(message),
            Self::Unauthorized { subject, reason } => write!(f, "{subject}: {reason}"),
        }
    }
}

impl std::error::Error for Refusal {}

impl<S: Service> Entry<S> {
    /// Gives each of `params` that was given by an old name its present one, and says which names
    /// of the call, `called` the verb's own, were old. Each is counted. A parameter given by both
    /// its names keeps both, and is refused as one not declared.
    pub fn renamed(&self, called: &str, params: &mut Map<String, Value>) -> Vec<Renamed> {
        let verb = self.declaration.name;
        let mut renamed = Vec::new();
        let mut note = |kind: OldKind, of: &str, name: &str, now: &str| {
            used(kind, of, name);
            renamed.push(Renamed { kind: kind.to_string(), name: name.to_owned(), now: now.to_owned() });
        };
        if called != verb {
            note(OldKind::Verb, "", called, verb);
        }
        for param in &self.declaration.params {
            let Some(was) = param.was.iter().find(|was| params.contains_key(was.name)) else { continue };
            if !params.contains_key(param.name) {
                let value = params.remove(was.name).expect("it was found");
                params.insert(param.name.into(), value);
                note(OldKind::Parameter, verb, was.name, param.name);
            }
        }
        renamed
    }

    /// The subjects' addresses: at least one and at most [`SUBJECT_LIMIT`], exactly one for
    /// `picks: one`, each of the verb's subject kind and none repeated.
    pub fn addresses(&self, request: &Invocation) -> Result<Vec<S::Address>, Refusal> {
        if request.invocation.is_empty() {
            return Err(Refusal::Invalid("an invocation id is required".into()));
        }
        if request.invocation.len() > INVOCATION_LIMIT {
            return Err(Refusal::Invalid(format!("an invocation id is at most {INVOCATION_LIMIT} bytes")));
        }
        if request.subjects.is_empty() {
            return Err(Refusal::Invalid("at least one subject is required".into()));
        }
        if request.subjects.len() > SUBJECT_LIMIT {
            return Err(Refusal::Invalid(format!("an invocation names at most {SUBJECT_LIMIT} subjects")));
        }
        if self.picks() == Picks::One && request.subjects.len() > 1 {
            return Err(Refusal::Invalid(format!("verb `{}` takes one subject", self.declaration.name)));
        }
        let mut addresses = Vec::new();
        for subject in &request.subjects {
            let address = S::address(subject).map_err(|error| Refusal::Invalid(format!("subject `{subject}`: {error}")))?;
            if S::kind(&address) != self.declaration.subject {
                return Err(Refusal::Invalid(format!("subject `{subject}` is not a {}", self.declaration.subject)));
            }
            if addresses.contains(&address) {
                return Err(Refusal::Invalid(format!("subject `{subject}` is listed twice")));
            }
            addresses.push(address);
        }
        Ok(addresses)
    }

    /// The request's parameters as the verb's own type. A null value is unset, and a literal default
    /// fills an unset parameter; deserialization refuses a missing required parameter or a value of
    /// the wrong type. Checked here is what the type cannot: that every name is declared, that an
    /// enum's value is one of its options, and that a subject parameter given as an address names its
    /// kind.
    pub fn params(&self, given: Map<String, Value>) -> Result<Params, Refusal> {
        let declared = &self.declaration.params;
        let mut params = self.defaults.clone();
        for (name, value) in given {
            let Some(param) = declared.iter().find(|param| param.name == name) else {
                return Err(Refusal::Invalid(format!("no parameter `{name}`")));
            };
            match (param.ty, &value) {
                (_, Value::Null) => continue,
                (ParamType::Enum, Value::String(text)) if !param.options.contains(&text.as_str()) => {
                    return Err(Refusal::Invalid(format!("parameter `{name}`: `{text}` is not one of {}", param.options.join(", "))));
                }
                // Text that is no address is a name the verb resolves.
                (ParamType::Subject(kind), Value::String(text)) if S::address(text).is_ok_and(|address| S::kind(&address) != kind) => {
                    return Err(Refusal::Invalid(format!("parameter `{name}`: `{text}` is not a {kind}")));
                }
                _ => {}
            }
            params.insert(name, value);
        }
        self.handler.params(params).map_err(|error| Refusal::Invalid(format!("parameters: {error}")))
    }

    /// The subject with its current row, once `when` holds of it; else its outcome.
    pub fn subject(&self, address: &S::Address, row: Row) -> Result<Subject<S::Address>, Box<Outcome>> {
        if let Some(failing) = self.when.iter().find(|when| !when.holds_of(|column| row.get(column))) {
            return Err(Box::new(Outcome::not_applicable(address.to_string(), failing.text().to_owned())));
        }
        Ok(Subject { address: address.clone(), row })
    }

    /// Runs the verb on the `subjects` that passed their checks, once with them all under
    /// `picks: set` and once for each otherwise: an outcome for each, in their order.
    pub async fn run(&self, caller: &S::Caller, subjects: &[Subject<S::Address>], invocation: &str, params: &Params) -> Vec<Outcome> {
        let mut outcomes = Vec::with_capacity(subjects.len());
        if self.picks() == Picks::Set {
            if !subjects.is_empty() {
                let ran = self.handler.run(Call { caller, subjects, invocation }, params).await;
                outcomes.extend(subjects.iter().map(|subject| outcome(subject, ran.clone())));
            }
        } else {
            for subject in subjects {
                let ran = self.handler.run(Call { caller, subjects: slice::from_ref(subject), invocation }, params).await;
                outcomes.push(outcome(subject, ran));
            }
        }
        outcomes
    }
}

fn outcome<A: fmt::Display>(subject: &Subject<A>, ran: Result<Option<Value>, Failure>) -> Outcome {
    let subject = subject.address.to_string();
    match ran {
        Ok(result) => Outcome::done(subject, result),
        Err(Failure::Refused(reason)) => Outcome::refused(subject, reason),
        Err(Failure::RefusedWith { reason, detail }) => Outcome::refused(subject, reason).with_detail(detail),
        Err(Failure::Failed(error)) => Outcome::failed(subject, error),
    }
}
