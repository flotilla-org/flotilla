//! One invocation (#4182 rulings 6 and 7): check the request against the verb's declaration,
//! check that the caller may reach every subject, then for each subject check that it exists and
//! that its `when` holds of its current row, and run the verb once per subject (`one`, `each`) or
//! once with them all (`set`). A subject homed elsewhere is not read here: the verb runs at its
//! home, called with the subjects held there, and the home's outcomes are theirs. The invocation
//! id flows into the verb's effect; the route keeps no record of past invocations, so a repeat
//! runs again and the effect does nothing new.
use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use flotilla_address::Address;
use flotilla_protocol::{
    table::Row,
    verbs::{unanswered, Invocation, Invoked, Outcome},
    CommandCaller,
};
use flotilla_schema::by::asking;
use flotilla_verbs::{Call, Failure, ParamType, Params, Picks, Subject, VerbDeclaration, VerbEffect};
use serde_json::{Map, Value};
use tracing::Instrument;

use super::catalog::{Catalog, Entry, Subjects};
use crate::server::tables::Held;

/// Why an invocation was refused as a whole, before any subject ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// No verb has this name.
    UnknownVerb(String),
    /// The request does not fit the verb's declaration.
    Invalid(String),
    /// The verb failed its load check.
    Conflict(String),
    /// The caller may not run the verb on a subject (#4967): the subject and the reason.
    Unauthorized { subject: String, reason: String },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownVerb(name) => write!(f, "no verb `{name}`"),
            Self::Invalid(message) | Self::Conflict(message) => f.write_str(message),
            Self::Unauthorized { subject, reason } => write!(f, "{subject}: {reason}"),
        }
    }
}

/// Whether a caller may run a verb on a subject (#4182 ruling 6, #4967). The route asks before any
/// subject runs, of every subject the request names, wherever it is held; one refusal refuses
/// the invocation, naming that subject and the reason.
#[async_trait]
pub(crate) trait Policy: Send + Sync {
    async fn allows(&self, caller: &CommandCaller, namespace: &str, verb: &VerbDeclaration, subject: &Address) -> Result<(), String>;
}

/// Every caller reaches every subject: a router without a daemon to read subjects through.
pub(crate) struct AllowAll;

#[async_trait]
impl Policy for AllowAll {
    async fn allows(&self, _: &CommandCaller, _: &str, _: &VerbDeclaration, _: &Address) -> Result<(), String> {
        Ok(())
    }
}

/// The most text a span field carries. Longer params or outcomes are cut and end in `…`, so a
/// long text parameter cannot flood the trace and log pipeline.
pub(crate) const FIELD_LIMIT: usize = 4096;

/// The longest invocation id the route takes; a client id (a UUID is 36 bytes) needs no more.
pub(crate) const INVOCATION_LIMIT: usize = 256;

/// The most subjects one invocation names.
pub(crate) const SUBJECT_LIMIT: usize = 1024;

/// The way to the homes holding subjects this host does not.
#[async_trait::async_trait]
pub(crate) trait Homes: Send + Sync {
    /// What `request` came to at `home`, run there for `caller`.
    async fn invoke(&self, home: &str, caller: &CommandCaller, namespace: &str, verb: &str, request: Invocation)
        -> Result<Invoked, NotRun>;

    /// The name of `home`'s host, for a refusal naming it.
    async fn name(&self, home: &str) -> String;
}

/// Why a home did not run a verb it was called with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotRun {
    /// The home answered, refusing it for this reason.
    Refused(String),
    /// The home was not reached, for this reason.
    Unreached(String),
    /// The call ended before the home answered, for this reason: it may have run the verb.
    Lost(String),
}

/// Shim `verbs-by-former-name`: a host, a vessel's `flotilla` or a running `flotilla mcp` from
/// before flotilla-org/flotilla#5979 calls these verbs, and a parameter of one, by their former names.
fn renamed(name: &str, mut request: Invocation) -> (&str, Invocation) {
    let name = match name {
        "convoy.supervise" => "convoy.resolve_stall",
        "convoy.promise_verdict" => {
            if let Some(ruling) = request.params.remove("ruling") {
                request.params.insert("outcome".into(), ruling);
            }
            "convoy.settle_promise"
        }
        name => name,
    };
    (name, request)
}

/// Where an invocation came from: a client of this host, whose subjects homed elsewhere are
/// called at their homes, or another host's call, which is not passed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrival {
    Client,
    Call,
}

/// The verb route over a catalog, the subjects' rows, the policy and the way to other homes.
pub(crate) struct Verbs {
    pub catalog: Catalog,
    pub subjects: Arc<dyn Subjects>,
    pub policy: Arc<dyn Policy>,
    pub homes: Arc<dyn Homes>,
}

impl Verbs {
    /// Whether verb `name` holds a call from another host open: one run where its caller connects
    /// (`here`) reaches a subject's home only to wait there, as `convoy.wait` does (#5089).
    pub(crate) fn waits(&self, name: &str) -> bool {
        self.catalog.get(name).is_some_and(|entry| entry.declaration.here)
    }

    /// Whether verb `name` may change a record.
    pub(crate) fn changes(&self, name: &str) -> bool {
        self.catalog.get(name).is_some_and(|entry| entry.declaration.effect != VerbEffect::Read)
    }

    /// Runs one invocation inside its `verb.invocation` span, which is the intent record
    /// (#4197): the caller, verb, subjects, params and invocation id, then each subject's
    /// outcome or the request's refusal. The verb's own spans nest under it. A `done` outcome's
    /// `result` is the verb's answer to the caller, not part of the record, so the span leaves it
    /// out; every field taken from the request is bounded to [`FIELD_LIMIT`], since a request
    /// refused for its size is still traced. Subjects are read in `namespace`, and the verb is
    /// handed the caller the span names.
    pub(crate) async fn invoke(
        &self,
        arrival: Arrival,
        caller: &CommandCaller,
        namespace: &str,
        name: &str,
        request: Invocation,
    ) -> Result<Invoked, Refusal> {
        let (name, request) = renamed(name, request);
        let subjects = bounded(serde_json::to_string(&request.subjects).unwrap_or_default());
        let params = bounded(serde_json::to_string(&request.params).unwrap_or_default());
        let (name_field, id_field) = (bounded(name.to_owned()), bounded(request.invocation.clone()));
        let caller_field = caller.to_string();
        let (caller_kind, caller_id) = caller_kind(caller);
        let span = tracing::info_span!(
            "verb.invocation",
            verb.caller = caller_field,
            caller.kind = caller_kind,
            caller.id = caller_id,
            verb.name = name_field,
            verb.invocation = id_field,
            verb.subjects = subjects,
            verb.params = params,
            verb.outcomes = tracing::field::Empty,
            verb.refusal = tracing::field::Empty,
        );
        let invoked =
            asking(caller.by.clone(), self.invoke_inner(arrival, caller, namespace, name, request)).instrument(span.clone()).await;
        span.in_scope(|| match &invoked {
            Ok(invoked) => {
                let outcomes: Vec<_> = invoked.outcomes.iter().map(|outcome| Outcome { result: None, ..outcome.clone() }).collect();
                let outcomes = bounded(serde_json::to_string(&outcomes).unwrap_or_default());
                span.record("verb.outcomes", outcomes.as_str());
                tracing::info!(outcomes = %outcomes, "verb invoked");
            }
            Err(refusal) => {
                span.record("verb.refusal", tracing::field::debug(refusal));
                tracing::info!(?refusal, "verb refused");
            }
        });
        invoked
    }

    async fn invoke_inner(
        &self,
        arrival: Arrival,
        caller: &CommandCaller,
        namespace: &str,
        name: &str,
        request: Invocation,
    ) -> Result<Invoked, Refusal> {
        let entry = self.catalog.get(name).ok_or_else(|| Refusal::UnknownVerb(name.to_owned()))?;
        if let Some(broken) = &entry.broken {
            return Err(Refusal::Conflict(format!("verb `{name}` is broken: {broken}")));
        }
        let own = own_session(entry, caller)?;
        let request = match &own {
            Some(own) if request.subjects.is_empty() => Invocation { subjects: vec![own.to_string()], ..request },
            _ => request,
        };
        let addresses = self.addresses(entry, &request)?;
        if let Some(other) = own.as_ref().and_then(|own| addresses.iter().find(|address| *address != own)) {
            return Err(Refusal::Unauthorized { subject: other.to_string(), reason: format!("`{name}` is for the session that calls it") });
        }
        // Asked again at a convoy's home on the session's behalf, it is that home's to answer.
        if let (Some(instead), Some(session), None, Arrival::Client) = (entry.declaration.outside, heard_as(caller), &caller.crew, arrival)
        {
            let tool = instead.replace('.', "_");
            return Err(Refusal::Unauthorized {
                subject: session.to_string(),
                reason: format!(
                    "a session flotilla did not start hears what its convoys come to with `{instead}` (MCP tool `{tool}`), not `{name}`"
                ),
            });
        }
        let given = request.params.clone();
        let params = params(entry, request.params)?;
        for address in &addresses {
            if let Err(reason) = self.policy.allows(caller, namespace, &entry.declaration, address).await {
                return Err(Refusal::Unauthorized { subject: address.to_string(), reason });
            }
        }
        let run = Run { arrival, caller, namespace, entry, params: &params, given: &given, invocation: &request.invocation };
        let outcomes = self.run(run, &addresses).await;
        Ok(Invoked { invocation: request.invocation, outcomes })
    }

    /// The subjects' addresses: at least one and at most [`SUBJECT_LIMIT`], exactly one for
    /// `picks: one`, each of the verb's subject kind and none repeated.
    fn addresses(&self, entry: &Entry, request: &Invocation) -> Result<Vec<Address>, Refusal> {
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
        if entry.picks() == Picks::One && request.subjects.len() > 1 {
            return Err(Refusal::Invalid(format!("verb `{}` takes one subject", entry.declaration.name)));
        }
        let mut addresses: Vec<Address> = Vec::new();
        for subject in &request.subjects {
            let address: Address = subject.parse().map_err(|error| Refusal::Invalid(format!("subject `{subject}`: {error}")))?;
            if address.kind().token() != entry.declaration.subject {
                return Err(Refusal::Invalid(format!("subject `{subject}` is not a {}", entry.declaration.subject)));
            }
            if addresses.contains(&address) {
                return Err(Refusal::Invalid(format!("subject `{subject}` is listed twice")));
            }
            addresses.push(address);
        }
        Ok(addresses)
    }

    async fn run(&self, run: Run<'_>, addresses: &[Address]) -> Vec<Outcome> {
        let Run { arrival, caller, namespace, entry, params, invocation, .. } = run;
        let mut ready = Vec::new();
        let mut away: BTreeMap<String, Vec<Address>> = BTreeMap::new();
        let mut outcomes = BTreeMap::new();
        for address in addresses {
            let subject = address.to_string();
            let held = match self.subjects.held(namespace, address).await {
                Ok(held) => held,
                Err(error) => {
                    outcomes.insert(subject.clone(), Outcome::failed(subject, error));
                    continue;
                }
            };
            match held {
                Held::Here(row) => match check(entry, address, row) {
                    Ok(subject) => ready.push(subject),
                    Err(outcome) => {
                        outcomes.insert(subject, *outcome);
                    }
                },
                // A verb run where the caller connects (an artifact's, reading the crew's file and
                // session here) is not passed to the subject's home: only the record it names is
                // read from the subject, already checked against the caller.
                Held::At(_) if arrival == Arrival::Client && entry.declaration.here => match named(namespace, address) {
                    Some(row) => match check(entry, address, row) {
                        Ok(subject) => ready.push(subject),
                        Err(outcome) => {
                            outcomes.insert(subject, *outcome);
                        }
                    },
                    None => {
                        outcomes.insert(subject.clone(), Outcome::failed(subject, format!("`{address}` names no record")));
                    }
                },
                Held::At(home) if arrival == Arrival::Client => away.entry(home).or_default().push(address.clone()),
                Held::At(home) => {
                    let named = self.homes.name(&home).await;
                    let reason = format!("{subject} is held at its home on {named} (home {home}), not here: call that home's front door");
                    outcomes.insert(subject.clone(), Outcome::refused(subject, reason));
                }
                Held::Nowhere => {
                    let error = format!("no {} at `{address}`", entry.declaration.subject);
                    outcomes.insert(subject.clone(), Outcome::failed(subject, error));
                }
            }
        }
        if entry.picks() == Picks::Set {
            let places = away.len() + usize::from(!ready.is_empty());
            if outcomes.is_empty() && places == 1 {
                if let Some((home, subjects)) = away.pop_first() {
                    outcomes.extend(self.at_home(&run, &home, &subjects).await);
                } else {
                    // `ready` is not empty: the request names at least one subject, and none failed.
                    let ran = entry.handler.run(Call { caller, subjects: &ready, invocation }, params).await;
                    for subject in &ready {
                        outcomes.insert(subject.address.to_string(), outcome(subject, ran.clone()));
                    }
                }
            } else {
                let error = if outcomes.is_empty() {
                    "not run: the set's subjects are held at different homes"
                } else {
                    "not run: another subject of the set did not pass its checks"
                };
                let unrun = ready.iter().map(|subject| subject.address.clone()).chain(away.into_values().flatten());
                for address in unrun {
                    outcomes.insert(address.to_string(), Outcome::failed(address.to_string(), error.to_owned()));
                }
            }
        } else {
            for subject in ready {
                let ran = entry.handler.run(Call { caller, subjects: std::slice::from_ref(&subject), invocation }, params).await;
                outcomes.insert(subject.address.to_string(), outcome(&subject, ran));
            }
            for (home, subjects) in &away {
                outcomes.extend(self.at_home(&run, home, subjects).await);
            }
        }
        addresses.iter().filter_map(|address| outcomes.remove(&address.to_string())).collect()
    }

    /// The outcomes of `subjects`, run at `home`, which holds them: the home's own, or, where it
    /// ran none, why not.
    async fn at_home(&self, run: &Run<'_>, home: &str, subjects: &[Address]) -> BTreeMap<String, Outcome> {
        let request = Invocation {
            invocation: run.invocation.to_owned(),
            subjects: subjects.iter().map(ToString::to_string).collect(),
            params: run.given.clone(),
        };
        let answered = self.homes.invoke(home, run.caller, run.namespace, run.entry.declaration.name, request).await;
        let mut answers: BTreeMap<String, Outcome> = match &answered {
            Ok(invoked) => invoked.outcomes.iter().map(|outcome| (outcome.subject.clone(), outcome.clone())).collect(),
            Err(_) => BTreeMap::new(),
        };
        subjects
            .iter()
            .map(|address| {
                let subject = address.to_string();
                let outcome = match &answered {
                    Ok(_) => answers
                        .remove(&subject)
                        .unwrap_or_else(|| Outcome::failed(subject.clone(), "its home answered with no outcome for it".into())),
                    Err(NotRun::Refused(reason)) => Outcome::refused(subject.clone(), reason.clone()),
                    Err(NotRun::Unreached(reason)) => Outcome::failed(subject.clone(), reason.clone()),
                    Err(NotRun::Lost(reason)) => {
                        Outcome::failed(subject.clone(), unanswered(run.entry.declaration.name, run.invocation, reason))
                    }
                };
                (subject, outcome)
            })
            .collect()
    }
}

/// The row of a subject held at another home, for a verb run here: the record it names and
/// its namespace, which is all such a verb reads of it.
fn named(namespace: &str, address: &Address) -> Option<Row> {
    let record = flotilla_address::record_name(address)?;
    Some(Row::from([
        ("metadata.name".to_owned(), Value::String(record)),
        ("metadata.namespace".to_owned(), Value::String(namespace.to_owned())),
    ]))
}

/// The subject held here with its current row, once `when` holds of it.
fn check(entry: &Entry, address: &Address, row: Row) -> Result<Subject, Box<Outcome>> {
    if let Some(failing) = entry.when.iter().find(|condition| !condition.holds(&row)) {
        return Err(Box::new(Outcome::not_applicable(address.to_string(), failing.text.clone())));
    }
    Ok(Subject { address: address.clone(), row })
}

/// The session `caller` calls as, for a verb that acts on it; none for any other verb. A caller with
/// no session of its own, such as a person at a shell, is refused (#5459).
fn own_session(entry: &Entry, caller: &CommandCaller) -> Result<Option<Address>, Refusal> {
    if !entry.declaration.own_session || caller.crew.is_some() {
        return Ok(None);
    }
    let name = entry.declaration.name;
    let Some(session) = heard_as(caller) else {
        let reason = format!(
            "`{name}` is for an agent flotilla did not start, whose harness names its conversation to `flotilla mcp`; \
             a person's messages are in their inbox: `flotilla message inbox`"
        );
        return Err(Refusal::Unauthorized { subject: caller_kind(caller).1, reason });
    };
    Ok(Some(session))
}

/// The session `caller`'s messages reach it by on the connection it calls on.
fn heard_as(caller: &CommandCaller) -> Option<Address> {
    caller.session().filter(|_| caller.hears)
}

/// Who the caller is, as the invocation's span names it (#4967): `crew` and the crew's id,
/// `session` and the address of an agent's flotilla did not start (#5323), or `user` and
/// the person acting.
pub(crate) fn caller_kind(caller: &CommandCaller) -> (&'static str, String) {
    match (&caller.crew, caller.session()) {
        (Some(crew), _) => ("crew", crew.crew_id.clone()),
        (None, Some(session)) => ("session", session.to_string()),
        (None, None) => ("user", caller.who().to_owned()),
    }
}

/// One invocation's run: where it came from, for whom, its verb and its parameters, both as the
/// verb's own type and as given, which a call to a subject's home passes on.
#[derive(Clone, Copy)]
struct Run<'a> {
    arrival: Arrival,
    caller: &'a CommandCaller,
    namespace: &'a str,
    entry: &'a Entry,
    params: &'a Params,
    given: &'a Map<String, Value>,
    invocation: &'a str,
}

/// `text` cut to at most [`FIELD_LIMIT`] bytes on a character boundary, ending in `…` when cut.
fn bounded(mut text: String) -> String {
    if text.len() > FIELD_LIMIT {
        let mut end = FIELD_LIMIT - '…'.len_utf8();
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    text
}

fn outcome(subject: &Subject, ran: Result<Option<Value>, Failure>) -> Outcome {
    match ran {
        Ok(result) => Outcome::done(subject.address.to_string(), result),
        Err(Failure::Refused(reason)) => Outcome::refused(subject.address.to_string(), reason),
        Err(Failure::Failed(error)) => Outcome::failed(subject.address.to_string(), error),
    }
}

/// The request's parameters as the verb's own type. A null value is unset, and a literal default
/// fills an unset parameter; deserialization refuses a missing required parameter or a value of
/// the wrong type. The route checks what the type cannot: that every name is declared, that an
/// enum's value is one of its options, and that a subject parameter given as an address names its
/// kind.
fn params(entry: &Entry, given: Map<String, Value>) -> Result<Params, Refusal> {
    let declared = &entry.declaration.params;
    let mut params = entry.defaults.clone();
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
            (ParamType::Subject(kind), Value::String(text))
                if text.parse::<Address>().is_ok_and(|address| address.kind().token() != kind) =>
            {
                return Err(Refusal::Invalid(format!("parameter `{name}`: `{text}` is not a {kind}")));
            }
            _ => {}
        }
        params.insert(name, value);
    }
    entry.handler.params(params).map_err(|error| Refusal::Invalid(format!("parameters: {error}")))
}
